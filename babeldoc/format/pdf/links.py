"""Put the links of the original PDF back into the finished files.

The links are removed before the translation, because the translated text is laid out anew: a
link left at its old place would lie on other words. The writer reports where every letter of
the translated paragraphs is, and each link moves to the words in the translation that belong
to it: the same number, author and year, or address, in the same paragraph. A link whose
words cannot be found is left out. In the side-by-side file the original half keeps all links.
"""

import json
import logging
import re
import unicodedata
from contextlib import nullcontext

import pymupdf

logger = logging.getLogger(__name__)

# What stands before a number tells what it refers to, in both languages.
KINDS = (
    ("figure", r"(?:figures?|figs?)\.?\s*$", r"图\s*$"),
    ("table", r"(?:tables?|tabs?)\.?\s*$", r"表\s*$"),
    ("section", r"(?:sections?|secs?\.|sec|§+)\s*$", r"(?:第|节|§+|部分)\s*$"),
    ("equation", r"(?:equations?|eqs?)\.?\s*\(?\s*$", r"(?:式|方程|公式)\s*[(（]?\s*$"),
    ("appendix", r"(?:appendix|appendices|app\.)\s*$", r"附录\s*$"),
    ("algorithm", r"(?:algorithms?|algs?\.)\s*$", r"算法\s*$"),
    ("statement", r"(?:theorem|lemma|proposition|corollary|definition|assumption|remark)s?\s*$",
     r"(?:定理|引理|命题|推论|定义|假设|注记?)\s*$"),
    ("citation", r"\[[\d\s,;–—-]*$", r"[\[［【][\d\s,;，；、–—-]*$"),
)  # fmt: skip
NOT_NAMES = re.compile(
    r"^(?:Fig|Figure|Figs|Table|Tab|Section|Sec|Eq|Eqs|Equation|Appendix|Algorithm|Theorem"
    r"|Lemma|Proposition|Corollary|Definition|Assumption|Remark|The|In|See)s?$"
)


class TextPlaces:
    """Where the text of each page is, before and after. One object for all parts."""

    def __init__(self):
        # Page of the whole document -> [(box in the original, letters, their boxes, number)]
        self.paragraphs: dict[int, list] = {}
        # Page of the whole document -> number of the paragraph -> what it is, such as "title"
        self.kinds: dict[int, dict[int, str]] = {}
        # Page of the whole document -> [(old box, matrix)] of drawings that moved
        self.drawings: dict[int, list] = {}
        # Page of the whole document -> matrices onto the original and translated half
        self.halves: dict[int, tuple[pymupdf.Matrix, pymupdf.Matrix]] = {}

    def add_kinds(self, first_page, kinds):
        """Called by the translation, which still knows the layout of the page."""
        for page, number, kind in kinds:
            self.kinds.setdefault(first_page + page, {})[number] = kind


class _Text:
    """Letters in reading order with their boxes, searchable as one string."""

    def __init__(self, letters):
        self.string, self.boxes = "", []
        for text, box in letters:
            # NFKC turns ligatures into letters, but "´" into a space and an accent.
            text = unicodedata.normalize("NFKC", text) if text != "´" else text
            self.string += text
            self.boxes += [box] * len(text)

    def rects(self, start, end):
        """One box for each line. The text runs up or down on a sideways page."""
        boxes = [
            pymupdf.Rect(self.boxes[i])
            for i in range(start, end)
            if not self.string[i].isspace()
        ]
        steps = [
            abs(b.y0 - a.y0) > abs(b.x0 - a.x0)
            for a, b in zip(boxes, boxes[1:], strict=False)
        ]
        across = 0 if sum(steps) > len(steps) / 2 else 1
        out = []
        for box in boxes:
            middle = (box[across] + box[across + 2]) / 2
            if out and out[-1][across] < middle < out[-1][across + 2]:
                out[-1] |= box
            else:
                out.append(box)
        return out


def _spaced(text):
    """A pattern for the text with any spaces, and with or without its hyphens."""
    return r"\s*".join(
        r"[-‐–]?" if c in "-‐" else re.escape(c) for c in text if not c.isspace()
    )


def _kind(before, language):
    # "Sec-" at the end of a line and "tion" on the next one
    before = re.sub(r"(?<=[a-z])[-‐]\s+(?=[a-z])", "", before[-24:])
    return next(
        (k[0] for k in KINDS if re.search(k[language], before, re.IGNORECASE)), None
    )


def _counterparts(pattern, source, target, flags=0):
    """Pair the places of the same words in both texts: {start in source: match in target}."""
    a = [(m, _kind(source.string[: m.start()], 1)) for m in re.finditer(pattern, source.string, flags)]  # fmt: skip
    b = [(m, _kind(target.string[: m.start()], 2)) for m in re.finditer(pattern, target.string, flags)]  # fmt: skip
    pairs = {}
    for kind in {k for _, k in a}:
        same_a = [m for m, k in a if k == kind]
        same_b = [m for m, k in b if k == kind]
        if len(same_a) == len(same_b):
            pairs.update({x.start(): y for x, y in zip(same_a, same_b, strict=True)})
    used = {m.start() for m in pairs.values()}
    # The rest: the nearest place that is still free, first of the same kind.
    na, nb = max(len(source.string), 1), max(len(target.string), 1)
    rest = sorted(
        (abs(x.start() / na - y.start() / nb) + (0 if ka == kb else 1), x.start(), i)
        for x, ka in a
        if x.start() not in pairs
        for i, (y, kb) in enumerate(b)
        # A figure is never a table, but the word can be missing on one side.
        if y.start() not in used and (ka == kb or None in (ka, kb))
    )
    for _, start, i in rest:
        match = b[i][0]
        if start not in pairs and match.start() not in used:
            pairs[start] = match
            used.add(match.start())
    return pairs


def _find(source, start, end, target):
    """The range in the translation for the words source[start:end] of a link."""
    string = source.string
    while start < end and (string[start].isspace() or string[start] in "([,;，–—-"):
        start += 1
    while start < end and (
        string[end - 1].isspace() or string[end - 1] in "()[],;.:，–—-"
    ):
        end -= 1
    # The box of a link can be a little too narrow for its number.
    while 0 < start < end and string[start - 1 : start + 1].isdigit():
        start -= 1
    while start < end < len(string) and string[end - 1 : end + 1].isdigit():
        end += 1
    words = string[start:end]
    if not words:
        return None

    def paired(pattern, at, flags=0):
        match = _counterparts(pattern, source, target, flags).get(at)
        return match and match.span()

    number = re.search(r"\d+(?:\.\d+)*[a-z]?$", words)
    # A number, also with the word before it: "12", "3.2", "Figure 4a", "Appendix B"
    label = re.fullmatch(
        r"(?:[A-Za-z.§]+(?:[-‐]\s*[a-z]+)?\s*\(?)?"
        r"(\d+(?:\.\d+)*[a-z]?|(?<![A-Za-z])(?:[IVX]+|[A-Z](?:\.?\d+)*))",
        words,
    )
    if label and (number or len(label.group(1)) < 4):
        text = label.group(1)
        side = r"\d" if text[0].isdigit() else r"A-Za-z"
        found = paired(rf"(?<![{side}])(?<!\d\.){re.escape(text)}(?![{side}])(?!\.\d)", start + label.start(1))  # fmt: skip
        if found:
            return found
        if text[-1].islower() and len(text) > 1:
            found = paired(rf"(?<!\d){re.escape(text)}", start + label.start(1))
        return found or None

    # The same words, such as an address or a name
    found = paired(_spaced(words), start, re.IGNORECASE)
    if found:
        return found

    if re.match(r"Creative Commons", words):
        match = re.search(
            r"(?:知识共享|创作共用)[^，。；,;]{0,24}?许可(?:协议|证)?", target.string
        )
        if match:
            return match.span()

    # Author and year: "Lewis et al., 2020" is "Lewis 等人，2020" in the translation.
    names = [
        m for m in re.finditer(r"[^\W\d_a-z][\w'’´`-]+(?:-\s*[a-z]+)?", words)
        if not NOT_NAMES.match(m.group())
    ]  # fmt: skip
    if names:
        name = names[0]
        year = re.search(r"\d{4}[a-z]?", words[name.end() :])
        tail = r"[^\d()（）;；]{0,60}?[(（]?\s*" + year.group() if year else ""
        if tail:
            full = r"[^\d;；]{0,60}?[(（]?\s*" + year.group()
            for end_pattern in (tail, full):
                found = paired(
                    _spaced(name.group()) + end_pattern, start + name.start()
                )
                if found:
                    return found
        found = paired(_spaced(name.group()), start + name.start())
        if found:
            more = re.match(r"\s*(?:等人?|et al\.?)", target.string[found[1] :])
            return found[0], found[1] + (more.end() if more else 0)
    # A title, for example in a table of contents: nearly the whole paragraph is the link.
    if len(words) > 0.7 * len(string.strip()):
        return 0, len(target.string)
    return None


def _letters(page):
    to_pdf = ~_onto(page)
    out = []
    for block in page.get_text("rawdict", flags=0)["blocks"]:
        for line in block.get("lines", ()):
            for span in line["spans"]:
                for char in span["chars"]:
                    out.append((char["c"], pymupdf.Rect(char["bbox"]) * to_pdf))
            if out and not out[-1][0].isspace():
                out.append((" ", out[-1][1]))
    return out


def _inside(box, letter):
    x, y = (letter[0] + letter[2]) / 2, (letter[1] + letter[3]) / 2
    return box[0] <= x <= box[2] and box[1] <= y <= box[3]


def _point(doc, link):
    """The point a link leads to, as it stands in the file."""
    for key in ("Dest", "A/D"):
        _, value = doc.xref_get_key(link["xref"], key)
        match = re.match(r"\[\s*\d+ \d+ R\s*/(\w+)([^\]]*)", value)
        if match:
            numbers = [0 if n == "null" else float(n) for n in match.group(2).split()]
            if match.group(1) == "XYZ" and len(numbers) >= 2 and numbers[1]:
                return numbers[0], numbers[1]
            if match.group(1) in ("FitH", "FitBH") and numbers and numbers[0]:
                return 0, numbers[0]
            if match.group(1) == "FitR" and len(numbers) == 4:
                return numbers[0], numbers[3]
    # The whole page
    return 0, doc[link["page"]].mediabox.y1


def _plain(page):
    """Without rotation and crop box, the coordinates are those of the file. Only in memory."""
    doc, box = page.parent, page.mediabox
    page.set_rotation(0)
    doc.xref_set_key(page.xref, "CropBox", f"[{box.x0} {box.y0} {box.x1} {box.y1}]")
    return doc.reload_page(page)


def _onto(page):
    """From the coordinates of the file to those of a `_plain` page."""
    return pymupdf.Matrix(1, 0, 0, -1, -page.mediabox.x0, page.mediabox.y1)


def _targets(doc):
    """Read all links: page -> [(box, destination)], in the coordinates of the PDF."""
    names = doc.resolve_names()
    out = {}
    for page in doc:
        page = _plain(page)
        for link in page.get_links():
            kind, goal = link["kind"], None
            if kind == pymupdf.LINK_URI:
                goal = link.get("uri")
            elif kind == pymupdf.LINK_LAUNCH:
                # Some publishers leave out "https://".
                address = link.get("file") or ""
                if re.match(r"(?:www\.|(?:[\w-]+\.)+[a-z]{2,}/)", address):
                    goal = "https://" + address
            elif kind == pymupdf.LINK_NAMED:
                name = names.get(link.get("nameddest") or link.get("name") or "")
                if name and name.get("page", -1) >= 0:
                    goal = (name["page"], *(name.get("to") or (0, 0))[:2])
            elif kind == pymupdf.LINK_GOTO and 0 <= link.get("page", -1) < len(doc):
                goal = (link["page"], *_point(doc, link))
            if goal:
                _, box = doc.xref_get_key(link["xref"], "Rect")
                box = pymupdf.Rect([float(x) for x in box.strip("[]").split()])
                out.setdefault(page.number, []).append((box.normalize(), goal))
    return out


def _moved(box, drawings):
    """A link on an icon goes where the icon went, see `inline_icons.rs`."""
    middle = ((box.x0 + box.x1) / 2, (box.y0 + box.y1) / 2)
    for old, matrix in drawings:
        if old.x0 - 2 < middle[0] < old.x1 + 2 and old.y0 - 2 < middle[1] < old.y1 + 2:
            return box * matrix
    return box


def _covered(source, box):
    """The words in the box, not the edges of the lines above and below that reach into it."""
    runs = []
    for i, letter in enumerate(source.boxes):
        if not _inside(box, letter):
            continue
        area = abs((pymupdf.Rect(letter) & box).get_area())
        if runs and i - runs[-1][1] <= 2:
            runs[-1][1:] = [i + 1, runs[-1][2] + area]
        else:
            runs.append([i, i + 1, area])
    return max(runs, key=lambda r: r[2], default=(None,))[:2]


def _translated(page, links, paragraphs, drawings=(), finished=None):
    """The links of one page, moved to the words of the translation."""
    if not links:
        return []
    letters = _letters(page)
    texts, jobs, out = {}, [], []
    boxes = [pymupdf.Rect(p[0]) for p in paragraphs]
    for box, goal in links:
        held = sorted(
            (i for i, b in enumerate(boxes) if _inside(b, box)),
            key=lambda i: abs(boxes[i].get_area()),
        )
        places = []
        # Boxes of paragraphs can overlap, so there can be more than one candidate.
        for n in held:
            if n not in texts:
                near = boxes[n] + (-2, -3, 2, 3)
                texts[n] = (
                    _Text([x for x in letters if _inside(near, x[1])]),
                    _Text(zip(paragraphs[n][1], paragraphs[n][2], strict=True)),
                )
            words = _covered(texts[n][0], box)
            if len(words) == 2:
                places.append((n, *words))
        if not places:
            # Not translated, or a picture
            out.append((_moved(box, drawings), goal))
            continue
        last = jobs[-1] if jobs else None
        # A link that runs over two lines, or over the author and the year, has several boxes.
        if (
            last
            and last[1] == goal
            and last[0][0][0] == places[0][0]
            and 0 <= places[0][1] - last[0][0][2] <= 3
        ):
            n, start, end = last[0][0]
            last[0][0] = (n, start, max(end, places[0][2]))
            last[2].append(box)
        else:
            jobs.append((places, goal, [box]))
    for places, goal, old in jobs:
        for n, start, end in places:
            found = _find(texts[n][0], start, end, texts[n][1])
            if found:
                out += [(box, goal) for box in texts[n][1].rects(*found)]
                break
        else:
            if finished and _unchanged(page, finished, old):
                out += [(box, goal) for box in old]
    return out


def _unchanged(page, finished, boxes):
    """Whether the same words are still in the same place, such as the number arXiv adds."""
    texts = [
        [p.get_textbox(box * _onto(p)).split() for box in boxes]
        for p in (page, finished)
    ]
    return texts[0] == texts[1]


def _add(doc, page, links, matrix, goals):
    refs = []
    for box, goal in links:
        box = pymupdf.Rect(box) * matrix
        if isinstance(goal, str):
            action = f"/A<</S/URI/URI{pymupdf.get_pdf_str(goal)}>>"
        else:
            number, x, y = goal
            if number not in goals:
                continue
            goal_page, onto = goals[number]
            point = pymupdf.Point(x, y) * onto
            action = f"/Dest[{doc.page_xref(goal_page)} 0 R/XYZ {point.x:.2f} {point.y:.2f} null]"  # fmt: skip
        xref = doc.get_new_xref()
        doc.update_object(
            xref,
            f"<</Type/Annot/Subtype/Link/Border[0 0 0]/Rect[{box.x0:.2f} {box.y0:.2f}"
            f" {box.x1:.2f} {box.y1:.2f}]{action}>>",
        )
        refs.append(f"{xref} 0 R")
    if refs:
        doc.xref_set_key(page.xref, "Annots", f"[{' '.join(refs)}]")
    return len(refs)


def halves(original, translated, rotation, translated_first):
    """How `create_side_by_side_dual_pdf` places the two pages, in PDF coordinates."""
    size = [pymupdf.Rect(p.rect) for p in (original, translated)]
    height = max(s.height for s in size)
    left = size[1 if translated_first else 0].width
    total = size[0].width + size[1].width
    sides = [pymupdf.Rect(0, 0, left, height), pymupdf.Rect(left, 0, total, height)]
    if translated_first:
        sides.reverse()
    out = []
    for page, side in zip((original, translated), sides, strict=True):
        old = page.rotation
        page.set_rotation(0)
        box = page.rect * ~page.transformation_matrix
        page.set_rotation(old)
        turn = pymupdf.Matrix(-rotation)
        middle = (box.tl + box.br) / 2
        goal = (side.tl + side.br) / 2
        m = pymupdf.Matrix(1, 0, 0, 1, -middle.x, -middle.y) * turn
        turned = box * m
        scale = min(side.width / turned.width, side.height / turned.height)
        out.append(
            m
            * pymupdf.Matrix(scale, scale)
            * pymupdf.Matrix(1, 0, 0, 1, goal.x, goal.y)
        )
    return tuple(out)


def record_paragraphs(places, first_page, pages, turned_back):
    """Keep what the writer reports. `turned_back`: page -> matrix, for sideways pages."""
    same = (1, 0, 0, 1, 0, 0)
    for number, paragraphs, drawings in json.loads(pages):
        back = pymupdf.Matrix(*turned_back.get(number, same))
        if number in turned_back:
            paragraphs = [
                (
                    tuple(pymupdf.Rect(box) * back),
                    letters,
                    [tuple(pymupdf.Rect(b) * back) for b in boxes],
                    number_in_file,
                )
                for box, letters, boxes, number_in_file in paragraphs
            ]
        places.paragraphs[first_page + number] = paragraphs
        places.drawings[first_page + number] = [
            (pymupdf.Rect(box) * ~matrix * back, ~back * matrix * back)
            for box, matrix in ((b, pymupdf.Matrix(*m)) for b, m in drawings)
        ]


def restore_links(config, result) -> None:
    places = config.text_places
    with pymupdf.open(config.input_file) as original:
        links = _targets(original)
        if not links:
            return
        kept = [
            n
            for n in range(len(original))
            if not config.only_include_translated_page
            or config.should_translate_page(n + 1)
        ]
        finished = result.no_watermark_mono_pdf_path or result.mono_pdf_path
        with pymupdf.open(finished) if finished else nullcontext() as done:
            moved = {}
            for i, n in enumerate(kept):
                moved[n] = _translated(
                    _plain(original[n]),
                    links.get(n),
                    places.paragraphs.get(n, ()),
                    places.drawings.get(n, ()),
                    done and _plain(done[i]),
                )
        same = pymupdf.Matrix(1, 0, 0, 1, 0, 0)
        for path in {result.mono_pdf_path, result.no_watermark_mono_pdf_path} - {None}:
            goals = {n: (i, same) for i, n in enumerate(kept)}
            with pymupdf.open(path) as doc:
                count = sum(
                    _add(doc, doc[i], moved[n], same, goals) for i, n in enumerate(kept)
                )
                if count:
                    doc.saveIncr()
        if config.use_alternating_pages_dual:
            return
        for path in {result.dual_pdf_path, result.no_watermark_dual_pdf_path} - {None}:
            with pymupdf.open(path) as doc:
                shown = {n: i for i, n in enumerate(kept) if n in places.halves}
                for n, i in shown.items():
                    page_links = []
                    # Each half leads to the same half of the page it refers to.
                    for half, found in ((0, links.get(n, ())), (1, moved[n])):
                        onto = places.halves[n][half]
                        for box, goal in found:
                            if not isinstance(goal, str):
                                if goal[0] not in shown:
                                    continue
                                point = (
                                    pymupdf.Point(goal[1:])
                                    * places.halves[goal[0]][half]
                                )
                                goal = (goal[0], point.x, point.y)
                            page_links.append((pymupdf.Rect(box) * onto, goal))
                    _add(
                        doc,
                        doc[i],
                        page_links,
                        same,
                        {n: (i, same) for n, i in shown.items()},
                    )
                doc.saveIncr()
    logger.info(
        "links: %s in the original, %s boxes in the translation",
        sum(len(v) for v in links.values()),
        sum(len(v) for v in moved.values()),
    )
