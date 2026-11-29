"""docx reader for office_gt: a python-docx body walk into blocks.

Numbering follows ECMA-376 Part 1, 17.9 (numbering): `w:num` instances over `w:abstractNum`
definitions, `w:lvl` with `w:start`, `w:numFmt`, `w:lvlText`, `w:lvlRestart`, `w:isLgl`, and
`w:lvlOverride`/`w:startOverride`. Counters are kept per numbering instance (`w:num`), so every
`numId` has its own sequence even when several share one abstract definition, a list that reuses a
`numId` continues across an unnumbered paragraph, and a `w:startOverride` restarts it where its
`w:num` is first used.
"""

from __future__ import annotations

import contextlib
import re
from typing import IO, TYPE_CHECKING, Any

from office_gt_blocks import Block, Inline, collapse, inline_math, paragraph_blocks, roman
from office_gt_math import omml_to_latex

if TYPE_CHECKING:
    from pathlib import Path

_W = "{http://schemas.openxmlformats.org/wordprocessingml/2006/main}"
_MC = "{http://schemas.openxmlformats.org/markup-compatibility/2006}"
_M = "{http://schemas.openxmlformats.org/officeDocument/2006/math}"
_A_BLIP = "{http://schemas.openxmlformats.org/drawingml/2006/main}blip"
_V_IMAGEDATA = "{urn:schemas-microsoft-com:vml}imagedata"

# Deleted or moved-away revisions, field instructions, note/comment anchors: none is visible body text.
_DOCX_SKIP = {
    f"{_W}{tag}"
    for tag in (
        "pPr",
        "rPr",
        "del",
        "moveFrom",
        "instrText",
        "delText",
        "delInstrText",
        "footnoteReference",
        "endnoteReference",
        "commentReference",
        "annotationRef",
        "sdtPr",
        "fldData",
    )
}
_DOCX_BREAKS = {f"{_W}{tag}" for tag in ("tab", "ptab", "br", "cr")}
_FALSE_VALUES = {"0", "false", "off"}
_UNNUMBERED = {"bullet", "none"}
_ORDINAL_SUFFIX = {1: "st", 2: "nd", 3: "rd"}


def _wval(element: Any, child: str) -> str | None:
    if element is None:
        return None
    found = element.find(f"{_W}{child}")
    return None if found is None else found.get(f"{_W}val")


def _flag(element: Any) -> bool | None:
    """A toggle property's value: None when absent, True unless its `w:val` is false."""
    return None if element is None else element.get(f"{_W}val") not in _FALSE_VALUES


def _docx_children(element: Any, tag: str):
    """Direct children named `tag`, looking through content controls and custom XML wrappers."""
    for child in element:
        if child.tag == tag:
            yield child
        elif child.tag == f"{_W}sdt":
            content = child.find(f"{_W}sdtContent")
            if content is not None:
                yield from _docx_children(content, tag)
        elif child.tag == f"{_W}customXml":
            yield from _docx_children(child, tag)


def _nested_under(element: Any, stop: Any, tags: set[str]) -> bool:
    node = element.getparent()
    while node is not None and node is not stop:
        if node.tag in tags:
            return True
        node = node.getparent()
    return False


def _format_number(value: int, fmt: str) -> str:
    """One level's number in a `w:numFmt` (17.18.59); unlisted formats fall back to decimal."""
    if fmt == "decimalZero":
        return f"{value:02d}"
    if fmt in {"lowerRoman", "upperRoman"}:
        text = roman(value)
        return text.upper() if fmt == "upperRoman" else text
    if fmt in {"lowerLetter", "upperLetter"}:
        # Word repeats the letter past z: y, z, aa, bb. ~keep
        text = chr(ord("a") + (value - 1) % 26) * ((value - 1) // 26 + 1) if value > 0 else str(value)
        return text.upper() if fmt == "upperLetter" else text
    if fmt == "ordinal":
        suffix = "th" if 10 <= value % 100 <= 20 else _ORDINAL_SUFFIX.get(value % 10, "th")
        return f"{value}{suffix}"
    if fmt == "none":
        return ""
    return str(value)


class _Numbering:
    """Generated list labels for numbered paragraphs, in document order."""

    def __init__(self, numbering: Any, style_num_id: Any) -> None:
        self.nums = {n.get(f"{_W}numId"): n for n in numbering.iter(f"{_W}num")} if numbering is not None else {}
        self.abstracts = (
            {a.get(f"{_W}abstractNumId"): a for a in numbering.iter(f"{_W}abstractNum")}
            if numbering is not None
            else {}
        )
        self.style_num_id = style_num_id
        self.counters: dict[str, list[int | None]] = {}
        self.overridden: set[tuple[str, int]] = set()

    def _abstract(self, num_id: str, hops: int = 0) -> tuple[str, Any] | None:
        num = self.nums.get(num_id)
        abstract_id = _wval(num, "abstractNumId") or ""
        abstract = self.abstracts.get(abstract_id)
        if abstract is None:
            return None
        link = _wval(abstract, "numStyleLink")
        linked = self.style_num_id(link) if link and hops < 3 else None
        if linked and linked != num_id:
            return self._abstract(linked, hops + 1) or (abstract_id, abstract)
        return abstract_id, abstract

    def _level(self, num_id: str, abstract: Any, ilvl: int) -> Any:
        num = self.nums.get(num_id)
        for override in num.iter(f"{_W}lvlOverride") if num is not None else ():
            lvl = override.find(f"{_W}lvl")
            if override.get(f"{_W}ilvl") == str(ilvl) and lvl is not None:
                return lvl
        return next((lvl for lvl in abstract.iter(f"{_W}lvl") if lvl.get(f"{_W}ilvl") == str(ilvl)), None)

    def _start_override(self, num_id: str, ilvl: int) -> int | None:
        num = self.nums.get(num_id)
        for override in num.iter(f"{_W}lvlOverride") if num is not None else ():
            value = _wval(override, "startOverride")
            if override.get(f"{_W}ilvl") == str(ilvl) and value and value.lstrip("-").isdigit():
                return int(value)
        return None

    def next(self, num_id: str, ilvl: int) -> tuple[str, int, str] | None:
        """(label, number, numFmt) of the next paragraph numbered by `num_id` at `ilvl`."""
        found = self._abstract(num_id)
        if found is None:
            return None
        _, abstract = found
        lvl = self._level(num_id, abstract, ilvl)
        if lvl is None:
            return None
        counters = self.counters.setdefault(num_id, [None] * 9)
        override = self._start_override(num_id, ilvl)
        if override is not None and (num_id, ilvl) not in self.overridden:
            self.overridden.add((num_id, ilvl))
            counters[ilvl] = override
        elif counters[ilvl] is None:
            counters[ilvl] = self._start(lvl)
        else:
            counters[ilvl] += 1
        for deeper in range(ilvl + 1, 9):
            deeper_lvl = self._level(num_id, abstract, deeper)
            # ECMA-376 17.9.10: lvlRestart k restarts this level only after a level numbered k or lower. ~keep
            restart = _wval(deeper_lvl, "lvlRestart")
            if restart is None or (restart.isdigit() and int(restart) >= ilvl + 1):
                counters[deeper] = None
        legal = _flag(lvl.find(f"{_W}isLgl")) is True
        template = _wval(lvl, "lvlText")
        template = f"%{ilvl + 1}." if template is None else template

        def level_text(match: re.Match) -> str:
            index = int(match.group(1)) - 1
            level = self._level(num_id, abstract, index)
            value = counters[index] if counters[index] is not None else self._start(level)
            return _format_number(value, "decimal" if legal else (_wval(level, "numFmt") or "decimal"))

        fmt = _wval(lvl, "numFmt") or "decimal"
        label = template if fmt == "bullet" else re.sub(r"%([1-9])", level_text, template)
        return label.strip(), counters[ilvl] or 0, fmt

    @staticmethod
    def _start(lvl: Any) -> int:
        value = _wval(lvl, "start")
        return int(value) if value and value.lstrip("-").isdigit() else 0


class _DocxReader:
    """Walks a python-docx document body into blocks."""

    def __init__(self, document: Any) -> None:
        styles = document.styles.element
        self.styles = {s.get(f"{_W}styleId"): s for s in styles.iter(f"{_W}style")}
        self.default_style = next(
            (
                sid
                for sid, s in self.styles.items()
                if s.get(f"{_W}type") == "paragraph" and s.get(f"{_W}default") in {"1", "true", "on"}
            ),
            None,
        )
        self.default_hidden = _flag(styles.find(f"{_W}docDefaults/{_W}rPrDefault/{_W}rPr/{_W}vanish")) is True
        numbering = None
        with contextlib.suppress(Exception):
            numbering = document.part.numbering_part.element
        self.numbering = _Numbering(numbering, self._style_num_id)
        self.paragraph_hidden = False

    def _style_chain(self, style_id: str | None) -> list[Any]:
        chain, seen = [], set()
        while style_id and style_id not in seen and style_id in self.styles:
            seen.add(style_id)
            style = self.styles[style_id]
            chain.append(style)
            style_id = _wval(style, "basedOn")
        return chain

    def _style_num_id(self, style_id: str) -> str | None:
        for style in self._style_chain(style_id):
            num_id = _wval(style.find(f"{_W}pPr/{_W}numPr"), "numId")
            if num_id:
                return num_id
        return None

    def _paragraph_chain(self, paragraph: Any) -> list[Any]:
        return self._style_chain(_wval(paragraph.find(f"{_W}pPr"), "pStyle") or self.default_style)

    def _chain_hidden(self, chain: list[Any]) -> bool | None:
        for style in chain:
            hidden = _flag(style.find(f"{_W}rPr/{_W}vanish"))
            if hidden is not None:
                return hidden
        return None

    def _run_hidden(self, run: Any) -> bool:
        """Hidden text: direct `w:vanish`, then the run's character style, then the paragraph's style."""
        direct = _flag(run.find(f"{_W}rPr/{_W}vanish"))
        if direct is not None:
            return direct
        styled = self._chain_hidden(self._style_chain(_wval(run.find(f"{_W}rPr"), "rStyle")))
        return self.paragraph_hidden if styled is None else styled

    def heading_level(self, paragraph: Any) -> int | None:
        """Heading level from direct outline level, then the style chain's name or outline level."""
        outline = _wval(paragraph.find(f"{_W}pPr"), "outlineLvl")
        if outline is not None:
            return min(int(outline) + 1, 6) if outline.isdigit() and int(outline) < 9 else None
        for style in self._paragraph_chain(paragraph):
            name = (_wval(style, "name") or "").strip().lower()
            if name == "title":
                return 1
            match = re.fullmatch(r"heading\s*([1-9])", name)
            if match:
                return min(int(match.group(1)), 6)
            outline = _wval(style.find(f"{_W}pPr"), "outlineLvl")
            if outline is not None:
                return min(int(outline) + 1, 6) if outline.isdigit() and int(outline) < 9 else None
        return None

    def numbered(self, paragraph: Any) -> tuple[int, str, int, str] | None:
        """(level, label, number, numFmt) for a numbered paragraph, advancing its list counter."""
        num_pr = paragraph.find(f"{_W}pPr/{_W}numPr")
        num_id, ilvl = _wval(num_pr, "numId"), _wval(num_pr, "ilvl")
        if num_id is None:
            for style in self._paragraph_chain(paragraph):
                style_num = style.find(f"{_W}pPr/{_W}numPr")
                if style_num is not None and _wval(style_num, "numId") is not None:
                    num_id = _wval(style_num, "numId")
                    ilvl = ilvl or _wval(style_num, "ilvl")
                    break
        if num_id in {None, "0"}:
            return None
        level = min(int(ilvl), 8) if ilvl and ilvl.isdigit() else 0
        found = self.numbering.next(num_id, level)
        return None if found is None else (level, *found)

    def _start_paragraph(self, paragraph: Any) -> bool:
        previous = self.paragraph_hidden
        hidden = self._chain_hidden(self._paragraph_chain(paragraph))
        self.paragraph_hidden = self.default_hidden if hidden is None else hidden
        return previous

    def _drawing(self, drawing: Any, state: Inline) -> None:
        stops = {f"{_MC}Fallback", f"{_W}txbxContent"}
        if any(not _nested_under(image, drawing, stops) for image in drawing.iter(_A_BLIP, _V_IMAGEDATA)):
            state.images += 1
            if not "".join(state.text).strip():
                state.images_before += 1
        state.boxes += [box for box in drawing.iter(f"{_W}txbxContent") if not _nested_under(box, drawing, stops)]

    def _inline(self, element: Any, state: Inline) -> None:
        for child in element:
            tag = child.tag
            if not isinstance(tag, str) or tag in _DOCX_SKIP:
                continue
            if tag == f"{_W}t":
                state.text.append(child.text or "")
            elif tag in _DOCX_BREAKS:
                state.text.append(" ")
            elif tag == f"{_W}noBreakHyphen":
                state.text.append("-")
            elif tag == f"{_W}r" and self._run_hidden(child):
                continue
            elif tag == f"{_M}oMath":
                state.text.append(inline_math(*omml_to_latex(child)))
            elif tag == f"{_MC}AlternateContent":
                choice = child.find(f"{_MC}Choice")
                self._inline(choice if choice is not None else child, state)
            elif tag in {f"{_W}drawing", f"{_W}pict", f"{_W}object"}:
                self._drawing(child, state)
            elif tag == f"{_W}p":
                previous = self._start_paragraph(child)
                numbered = self.numbered(child)
                if numbered and numbered[3] not in _UNNUMBERED and numbered[1]:
                    state.text.append(f"{numbered[1]} ")
                self._inline(child, state)
                state.text.append(" ")
                self.paragraph_hidden = previous
            else:
                self._inline(child, state)

    def _plain(self, element: Any) -> str:
        state = Inline()
        self._inline(element, state)
        return collapse(" ".join(["".join(state.text), *(self._plain(box) for box in state.boxes)]))

    def _paragraph(self, paragraph: Any, out: list[Block]) -> None:
        state = Inline()
        previous = self._start_paragraph(paragraph)
        numbered = self.numbered(paragraph)
        self._inline(paragraph, state)
        self.paragraph_hidden = previous
        text = collapse("".join(state.text))
        out += [("image",)] * state.images_before
        if text:
            level = self.heading_level(paragraph)
            fmt = numbered[3] if numbered else "none"
            if level:
                labelled = numbered and fmt not in _UNNUMBERED and numbered[1]
                out.append(("heading", level, f"{numbered[1]} {text}" if labelled else text))
            elif numbered and fmt != "none":
                ordered = fmt != "bullet"
                label = numbered[1] if ordered else None
                out.append(("item", numbered[0], ordered, text, label, numbered[2] if ordered else None))
            else:
                out += paragraph_blocks(text)
        out += [("image",)] * (state.images - state.images_before)
        for box in state.boxes:
            self.blocks(box, out)

    def _table(self, table: Any, out: list[Block]) -> None:
        rows = []
        for tr in _docx_children(table, f"{_W}tr"):
            before = _wval(tr.find(f"{_W}trPr"), "gridBefore")
            row = [""] * (int(before) if before and before.isdigit() else 0)
            for tc in _docx_children(tr, f"{_W}tc"):
                tc_pr = tc.find(f"{_W}tcPr")
                span = _wval(tc_pr, "gridSpan")
                merge = tc_pr.find(f"{_W}vMerge") if tc_pr is not None else None
                continued = merge is not None and merge.get(f"{_W}val") != "restart"
                row.append("" if continued else self._plain(tc))
                row += [""] * ((int(span) if span and span.isdigit() else 1) - 1)
            rows.append(row)
        if rows:
            out.append(("table", rows))

    def blocks(self, container: Any, out: list[Block]) -> None:
        """Append the blocks of a body, cell, note or text-box container in document order."""
        for child in container:
            if child.tag == f"{_W}p":
                self._paragraph(child, out)
            elif child.tag == f"{_W}tbl":
                self._table(child, out)
            elif child.tag == f"{_W}sdt":
                content = child.find(f"{_W}sdtContent")
                if content is not None:
                    self.blocks(content, out)
            elif child.tag == f"{_W}customXml":
                self.blocks(child, out)


def _note_parts(document: Any) -> list[Any]:
    """Footnote then endnote roots, when the document has them."""
    from docx.opc.constants import RELATIONSHIP_TYPE
    from docx.oxml.parser import parse_xml

    roots = []
    for relationship in (RELATIONSHIP_TYPE.FOOTNOTES, RELATIONSHIP_TYPE.ENDNOTES):
        with contextlib.suppress(KeyError):
            roots.append(parse_xml(document.part.part_related_by(relationship).blob))
    return roots


def docx_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """Body blocks of a .docx, then footnotes and endnotes; headers, footers, comments and deleted text are excluded."""
    from docx import Document

    document = Document(source)
    reader = _DocxReader(document)
    out: list[Block] = []
    reader.blocks(document.element.body, out)
    for root in _note_parts(document):
        for note in root:
            if note.get(f"{_W}type") in {None, "normal"}:
                reader.blocks(note, out)
    return out
