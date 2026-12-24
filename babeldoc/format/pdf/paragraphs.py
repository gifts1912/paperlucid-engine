"""Write `paragraphs.json`: every paragraph with its original text, its translation and its place.

A reader can show both files side by side with it and find the paragraph that belongs to a
click. The places are in points in the coordinates of the PDF, with the origin at the bottom
left, in the original file and in the file that has only the translation.

{"version": 1, "pages": [{"page": 1, "size": [x0, y0, x1, y1], "rotation": 0}],
 "paragraphs": [{"page": 1, "kind": "title", "box": [x0, y0, x1, y1],
                 "lines": [[x0, y0, x1, y1]], "source": text, "target": text}]}

`box` is the place in the original and `lines` are those in the translation. The paragraphs
are in reading order. `kind` is what the layout model calls it, for example "title", "plain
text", "figure_caption", "table" or "reference". A paragraph that keeps its original text has
the same text twice.
"""

import json
import re
from pathlib import Path

import pymupdf

from babeldoc.format.pdf.links import _inside
from babeldoc.format.pdf.links import _letters
from babeldoc.format.pdf.links import _plain
from babeldoc.format.pdf.links import _Text


def _tidy(text):
    # A word that is cut at the end of a line; "low-" and "cost" keep the hyphen by chance.
    text = re.sub(r"(?<=[a-z])[-‐\u00ad]\s+(?=[a-z])", "", text)
    return re.sub(r"\s+", " ", text).strip()


def _source_texts(page, boxes):
    """The letters of the page, each given to the smallest paragraph that holds it."""
    near = [pymupdf.Rect(b) + (-1, -1, 1, 1) for b in boxes]
    order = sorted(range(len(near)), key=lambda i: abs(near[i].get_area()))
    texts = [[] for _ in boxes]
    last = None
    for letter, box in _letters(page):
        if letter.isspace():
            if last is not None:
                texts[last].append(" ")
            continue
        last = next((i for i in order if _inside(near[i], box)), None)
        if last is not None:
            texts[last].append(letter)
    return [_tidy("".join(t)) for t in texts]


def _short(box):
    return [round(v, 1) for v in box]


def write_paragraphs(config, path: Path) -> Path:
    places = config.text_places
    pages, out = [], []
    with pymupdf.open(config.input_file) as original:
        for n in sorted(places.paragraphs):
            rotation = original[n].rotation
            page = _plain(original[n])
            pages.append(
                {"page": n + 1, "size": _short(page.mediabox), "rotation": rotation}
            )
            paragraphs = places.paragraphs[n]
            sources = _source_texts(page, [p[0] for p in paragraphs])
            for (box, letters, boxes, number), source in zip(
                paragraphs, sources, strict=True
            ):
                target = _Text(zip(letters, boxes, strict=True))
                text = _tidy(target.string)
                if not source and not text:
                    continue
                out.append(
                    {
                        "page": n + 1,
                        "kind": places.kinds.get(n, {}).get(number, ""),
                        "box": _short(box),
                        "lines": [
                            _short(b) for b in target.rects(0, len(target.string))
                        ],
                        "source": source,
                        "target": text,
                    }
                )
    path.write_text(
        json.dumps(
            {"version": 1, "pages": pages, "paragraphs": out}, ensure_ascii=False
        ),
        encoding="utf-8",
    )
    return path
