"""Pages whose text runs sideways, such as a wide table on a landscape page.

Only horizontal text is translated. Such a page is turned upright before it is parsed, and
turned back in the finished files, so that its size, rotation and links stay as they were.
"""

import logging
from collections import Counter

import pymupdf

logger = logging.getLogger(__name__)

MIN_LETTERS = 20
MIN_SHARE = 0.6


def _direction(page: pymupdf.Page) -> str | None:
    """Return "up" or "down" when most of the page's letters run that way."""
    letters = Counter()
    for block in page.get_text("dict", flags=0)["blocks"]:
        for line in block.get("lines", ()):
            x, y = line["dir"]
            # The y axis points down here.
            way = "up" if y < -0.99 else "down" if y > 0.99 else "other"
            letters[way] += sum(len(s["text"].replace(" ", "")) for s in line["spans"])
    total = letters.total()
    for way in ("up", "down"):
        if letters[way] >= max(MIN_LETTERS, total * MIN_SHARE):
            return way
    return None


def _prepend(doc: pymupdf.Document, page_xref: int, matrix: str) -> None:
    xref = doc.get_new_xref()
    doc.update_object(xref, "<<>>")
    doc.update_stream(xref, f"{matrix} cm\n".encode())
    contents = " ".join(f"{x} 0 R" for x in doc[_number(doc, page_xref)].get_contents())
    doc.xref_set_key(page_xref, "Contents", f"[{xref} 0 R {contents}]")


def _number(doc: pymupdf.Document, page_xref: int) -> int:
    return next(i for i in range(doc.page_count) if doc.page_xref(i) == page_xref)


def turn_upright(doc: pymupdf.Document, should_translate) -> dict[int, dict]:
    """Turn the sideways pages. Every page box must start at 0 0 (see `fix_media_box`).

    Returns what `turn_back` needs, by the xref of the page.
    """
    turned = {}
    for number in range(doc.page_count):
        if not should_translate(number + 1):
            continue
        try:
            page = doc[number]
            way = _direction(page)
            if way is None:
                continue
            box = page.mediabox
            if box.x0 or box.y0:
                continue
            w, h = box.width, box.height
            before = {
                key: value if kind != "null" else "null"
                for key in ("MediaBox", "Rotate")
                for kind, value in [doc.xref_get_key(page.xref, key)]
            }
            upright, back = f"0 -1 1 0 0 {w:g}", f"0 1 -1 0 {w:g} 0"
            if way == "down":
                upright, back = f"0 1 -1 0 {h:g} 0", f"0 -1 1 0 0 {h:g}"
            _prepend(doc, page.xref, upright)
            doc.xref_set_key(page.xref, "MediaBox", f"[0 0 {h:g} {w:g}]")
            doc.xref_set_key(page.xref, "Rotate", "0")
            turned[page.xref] = {"matrix": back, "keys": before}
        except Exception:
            logger.exception("could not turn page %s upright", number + 1)
    if turned:
        logger.info("turned %s sideways pages upright", len(turned))
    return turned


def turn_back(doc: pymupdf.Document, turned: dict[int, dict]) -> None:
    for xref, state in turned.items():
        _prepend(doc, xref, state["matrix"])
        for key, value in state["keys"].items():
            doc.xref_set_key(xref, key, value)
