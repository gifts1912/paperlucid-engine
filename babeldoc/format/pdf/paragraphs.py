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

# A word that is cut at the end of a line, with the letters and hyphens before the cut
_CUT = re.compile(r"((?:[A-Za-z]+[-‐])*[A-Za-z]+)[-‐\u00ad]\s+([a-z]+)")
_WORD = re.compile(r"[a-z]+(?:-[a-z]+)*")


def _words(texts):
    """The words of the paper that stand in one line, in small letters."""
    words = set()
    for text in texts:
        for word in _WORD.findall(_CUT.sub(" ", text).replace("‐", "-").lower()):
            words.add(word)
            words.update(word.split("-"))
    return words


def _tidy(text, words=frozenset()):
    """Join the words that are cut at the end of a line.

    The hyphen belongs to the word, as in "low-cost", when the paper writes it like that
    elsewhere, or when it uses both parts but never the joined word. It also does behind an
    abbreviation, as in "RNA-based".
    """

    def join(cut):
        if cut[2] in ("and", "or", "to"):
            return cut[0]  # "pre- and post-operative"
        left, right = cut[1].replace("‐", "-").lower(), cut[2]
        last = left.rsplit("-", 1)[-1]
        joined = f"{left}{right}" in words or f"{last}{right}" in words
        parts = min(len(last), len(right)) > 2 and last in words and right in words
        compound = cut[1][-1].isupper() or f"{left}-{right}" in words
        keep = compound or (parts and not joined)
        return f"{cut[1]}{'-' if keep else ''}{right}"

    return re.sub(r"\s+", " ", _CUT.sub(join, text)).strip()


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
    return ["".join(t) for t in texts]


def _short(box):
    return [round(v, 1) for v in box]


def write_paragraphs(config, path: Path) -> Path:
    places = config.text_places
    pages, out, sources = [], [], {}
    with pymupdf.open(config.input_file) as original:
        for n in sorted(places.paragraphs):
            rotation = original[n].rotation
            page = _plain(original[n])
            sources[n] = _source_texts(page, [p[0] for p in places.paragraphs[n]])
            pages.append(
                {"page": n + 1, "size": _short(page.mediabox), "rotation": rotation}
            )
    words = _words(text for texts in sources.values() for text in texts)
    for n, texts in sources.items():
        for (box, letters, boxes, number), text in zip(
            places.paragraphs[n], texts, strict=True
        ):
            source = _tidy(text, words)
            translated = _Text(zip(letters, boxes, strict=True))
            target = _tidy(translated.string, words)
            if not source and not target:
                continue
            out.append(
                {
                    "page": n + 1,
                    "kind": places.kinds.get(n, {}).get(number, ""),
                    "box": _short(box),
                    "lines": [
                        _short(b) for b in translated.rects(0, len(translated.string))
                    ],
                    "source": source,
                    "target": target,
                }
            )
    path.write_text(
        json.dumps(
            {"version": 1, "pages": pages, "paragraphs": out}, ensure_ascii=False
        ),
        encoding="utf-8",
    )
    return path
