"""Translate one PDF as a child process: `python -m babeldoc.tools.job`.

The caller writes one line of JSON, the request, to standard input and keeps the pipe
open. The job answers with one JSON object per line on standard output; the log goes to
standard error. When the pipe is closed, because the caller cancelled or is gone, the job
stops. This works on Windows too, and everything except the model runs on this computer.

Request:  {"input": path, "output_dir": path, "work_dir": path, "base_url": url,
           "api_key": key, "model": name, "lang_in": "en", "lang_out": "zh-CN",
           "pages": "1-3" or null, "workers": 30, "ignore_cache": false,
           "translate_figure_text": false, "glossary": path or null}
Answers:  {"type": "ready"}
          {"type": "progress", "stage": name, "current": n, "total": n, "overall": 0-100}
          {"type": "finish", "mono": path, "dual": path, "paragraphs": path or null,
           "seconds": n, "tokens": n,
           "failed_pages": [n], "kept_pages": [n],
           "small_text": [{"page": n, "scale": 0-1, "text": text}],
           "missing_letters": [{"page": n, "letters": text}]}
          {"type": "error", "code": name, "message": text}

`glossary` is a CSV file in UTF-8 with the columns "source" and "target". `paragraphs` is a
JSON file with the text and the place of every paragraph, see `format/pdf/paragraphs.py`.
`failed_pages` has the page number of each paragraph whose request failed; the same request
again translates only these, because the others are in the cache. `kept_pages` has those that
keep their original text because every translation lost a formula or other text, or could not
be printed. `small_text` has the paragraphs with less than 70 percent of their font size, and
`missing_letters` the letters of the translation that no font has. When requests failed for
more than a tenth of the text, the answer is the error "TranslationFailedError" and there is
no PDF.
"""

from __future__ import annotations

import asyncio
import json
import logging
import multiprocessing as mp
import os
import sys
import threading
from pathlib import Path

logger = logging.getLogger(__name__)


def _take_over_stdout():
    """Keep the real standard output for the answers; everything else prints to stderr."""
    answers = os.fdopen(os.dup(1), "w", encoding="utf-8", newline="\n")
    os.dup2(2, 1)
    sys.stdout = sys.stderr
    lock = threading.Lock()

    def send(**message) -> None:
        with lock:
            answers.write(json.dumps(message, ensure_ascii=False) + "\n")
            answers.flush()

    return send


def _take_over_stdin() -> int:
    """Move the pipe away from the standard input and return its new number.

    On Windows a thread that waits for a pipe blocks every other use of it, and each
    library that is loaded asks for the type of the standard input. With the pipe left
    in place the job would hang while it starts.
    """
    pipe = os.dup(0)
    nothing = os.open(os.devnull, os.O_RDONLY)
    os.dup2(nothing, 0)
    os.close(nothing)
    return pipe


def _stop_with_the_caller(pipe: int) -> None:
    while os.read(pipe, 4096):
        pass
    for child in mp.active_children():
        child.kill()
    os._exit(3)


def _translate(request: dict, send) -> None:
    import babeldoc.format.pdf.high_level as high_level
    from babeldoc.docvision.doclayout import DocLayoutModel
    from babeldoc.format.pdf.paragraphs import write_paragraphs
    from babeldoc.format.pdf.translation_config import TranslationConfig
    from babeldoc.format.pdf.translation_config import WatermarkOutputMode
    from babeldoc.glossary import Glossary
    from babeldoc.translator.translator import OpenAITranslator
    from babeldoc.translator.translator import set_translate_rate_limiter

    high_level.init()
    workers = int(request.get("workers") or 30)
    lang_in = request.get("lang_in") or "en"
    lang_out = request.get("lang_out") or "zh-CN"
    translator = OpenAITranslator(
        lang_in=lang_in,
        lang_out=lang_out,
        model=request["model"],
        base_url=request["base_url"],
        api_key=request["api_key"],
        ignore_cache=bool(request.get("ignore_cache")),
    )
    set_translate_rate_limiter(workers)
    glossary = request.get("glossary")
    layout = DocLayoutModel.load_onnx()
    config = TranslationConfig(
        input_file=request["input"],
        output_dir=request["output_dir"],
        working_dir=request["work_dir"],
        translator=translator,
        lang_in=lang_in,
        lang_out=lang_out,
        pages=request.get("pages"),
        qps=workers,
        pool_max_workers=workers,
        doc_layout_model=layout,
        watermark_output_mode=WatermarkOutputMode.NoWatermark,
        glossaries=[Glossary.from_csv(Path(glossary), lang_out)] if glossary else None,
        translate_figure_text=bool(request.get("translate_figure_text")),
        report_interval=0.3,
    )
    getattr(layout, "init_font_mapper", lambda _config: None)(config)
    send(type="ready")

    async def run():
        async for event in high_level.async_translate(config):
            kind = event.get("type")
            if kind == "finish":
                result = event["translate_result"]
                paragraphs = None
                try:
                    name = Path(request["input"]).stem + ".paragraphs.json"
                    paragraphs = str(
                        write_paragraphs(config, Path(request["output_dir"]) / name)
                    )
                except Exception:
                    logger.exception("could not write the paragraphs")
                send(
                    type="finish",
                    mono=str(result.mono_pdf_path),
                    dual=str(result.dual_pdf_path),
                    paragraphs=paragraphs,
                    seconds=round(result.total_seconds, 1),
                    tokens=translator.token_count.value,
                    failed_pages=result.failed_paragraph_pages,
                    kept_pages=result.kept_paragraph_pages,
                    small_text=[
                        {"page": page, "scale": round(scale, 2), "text": text}
                        for page, scale, text in result.small_text
                    ],
                    missing_letters=[
                        {"page": page, "letters": letters}
                        for page, letters in result.missing_letters
                    ],
                )
                return
            if kind == "error":
                error = event.get("error")
                if isinstance(error, Exception):
                    raise error
                raise RuntimeError(str(error))
            if "overall_progress" in event:
                send(
                    type="progress",
                    stage=event.get("stage"),
                    current=event.get("stage_current"),
                    total=event.get("stage_total"),
                    overall=round(event["overall_progress"], 1),
                )
        raise RuntimeError("the translation ended without a result")

    asyncio.run(run())


def main() -> int:
    send = _take_over_stdout()
    logging.basicConfig(level=logging.INFO)
    for name in ("httpx", "httpcore", "openai", "peewee"):
        logging.getLogger(name).setLevel(logging.CRITICAL)
    try:
        request = json.loads(sys.stdin.buffer.readline())
        for name in ("output_dir", "work_dir"):
            os.makedirs(request[name], exist_ok=True)
        threading.Thread(
            target=_stop_with_the_caller, args=(_take_over_stdin(),), daemon=True
        ).start()
        _translate(request, send)
        return 0
    except Exception as error:
        logger.exception("The job failed")
        send(type="error", code=type(error).__name__, message=str(error)[:500])
        return 1


if __name__ == "__main__":
    mp.set_start_method("spawn")
    code = main()
    sys.stderr.flush()
    # Model and worker threads that are still open must not keep the process alive.
    os._exit(code)
