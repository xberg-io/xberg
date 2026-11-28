"""docx, pptx and xlsx readers for office_gt: python-docx, python-pptx and openpyxl walks into blocks."""

from __future__ import annotations

import contextlib
import datetime as dt
import re
from typing import IO, TYPE_CHECKING, Any

from office_gt_blocks import SECTION_HEADING_LEVEL, Block, Inline, collapse, trim_grid

if TYPE_CHECKING:
    from pathlib import Path

# ---------------------------------------------------------------------------------------------
# DOCX (python-docx)
# ---------------------------------------------------------------------------------------------

_W = "{http://schemas.openxmlformats.org/wordprocessingml/2006/main}"
_MC = "{http://schemas.openxmlformats.org/markup-compatibility/2006}"
_A_BLIP = "{http://schemas.openxmlformats.org/drawingml/2006/main}blip"
_V_IMAGEDATA = "{urn:schemas-microsoft-com:vml}imagedata"
_M_T = "{http://schemas.openxmlformats.org/officeDocument/2006/math}t"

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


def _wval(element: Any, child: str) -> str | None:
    if element is None:
        return None
    found = element.find(f"{_W}{child}")
    return None if found is None else found.get(f"{_W}val")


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


def _vanished(run: Any) -> bool:
    """Whether a run carries direct hidden-text formatting."""
    vanish = run.find(f"{_W}rPr/{_W}vanish")
    return vanish is not None and vanish.get(f"{_W}val") not in _FALSE_VALUES


def _under_fallback(element: Any, stop: Any) -> bool:
    node = element.getparent()
    while node is not None and node is not stop:
        if node.tag == f"{_MC}Fallback":
            return True
        node = node.getparent()
    return False


class _DocxReader:
    """Walks a python-docx document body into blocks."""

    def __init__(self, document: Any) -> None:
        self.styles = {s.get(f"{_W}styleId"): s for s in document.styles.element.iter(f"{_W}style")}
        self.default_style = next(
            (
                sid
                for sid, s in self.styles.items()
                if s.get(f"{_W}type") == "paragraph" and s.get(f"{_W}default") in {"1", "true", "on"}
            ),
            None,
        )
        numbering = None
        with contextlib.suppress(Exception):
            numbering = document.part.numbering_part.element
        self.nums: dict[str, Any] = {}
        self.abstracts: dict[str, Any] = {}
        if numbering is not None:
            self.nums = {n.get(f"{_W}numId"): n for n in numbering.iter(f"{_W}num")}
            self.abstracts = {a.get(f"{_W}abstractNumId"): a for a in numbering.iter(f"{_W}abstractNum")}

    def _style_chain(self, style_id: str | None) -> list[Any]:
        chain, seen = [], set()
        while style_id and style_id not in seen and style_id in self.styles:
            seen.add(style_id)
            style = self.styles[style_id]
            chain.append(style)
            style_id = _wval(style, "basedOn")
        return chain

    def _paragraph_chain(self, paragraph: Any) -> list[Any]:
        return self._style_chain(_wval(paragraph.find(f"{_W}pPr"), "pStyle") or self.default_style)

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

    def list_info(self, paragraph: Any) -> tuple[int, bool] | None:
        """(level, ordered) for a numbered paragraph, from direct numPr or the style chain."""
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
        level = int(ilvl) if ilvl and ilvl.isdigit() else 0
        return level, self._num_format(num_id, level) not in {"bullet", "none", ""}

    def _num_format(self, num_id: str, level: int, hops: int = 0) -> str:
        num = self.nums.get(num_id)
        if num is None:
            return ""
        for override in num.iter(f"{_W}lvlOverride"):
            lvl = override.find(f"{_W}lvl")
            if override.get(f"{_W}ilvl") == str(level) and lvl is not None and _wval(lvl, "numFmt"):
                return _wval(lvl, "numFmt") or ""
        abstract = self.abstracts.get(_wval(num, "abstractNumId") or "")
        if abstract is None:
            return ""
        link = _wval(abstract, "numStyleLink")
        if link and hops < 3:
            for style in self._style_chain(link):
                linked = _wval(style.find(f"{_W}pPr/{_W}numPr"), "numId")
                if linked:
                    return self._num_format(linked, level, hops + 1)
        for lvl in abstract.iter(f"{_W}lvl"):
            if lvl.get(f"{_W}ilvl") == str(level):
                return _wval(lvl, "numFmt") or "decimal"
        return ""

    def _inline(self, element: Any, state: Inline) -> None:
        for child in element:
            tag = child.tag
            if not isinstance(tag, str) or tag in _DOCX_SKIP:
                continue
            if tag in {f"{_W}t", _M_T}:
                state.text.append(child.text or "")
            elif tag in _DOCX_BREAKS:
                state.text.append(" ")
            elif tag == f"{_W}noBreakHyphen":
                state.text.append("-")
            elif tag == f"{_W}r" and _vanished(child):
                continue
            elif tag == f"{_MC}AlternateContent":
                choice = child.find(f"{_MC}Choice")
                self._inline(choice if choice is not None else child, state)
            elif tag in {f"{_W}drawing", f"{_W}pict", f"{_W}object"}:
                if any(True for _ in child.iter(_A_BLIP, _V_IMAGEDATA)):
                    state.images += 1
                state.boxes += [box for box in child.iter(f"{_W}txbxContent") if not _under_fallback(box, child)]
            elif tag == f"{_W}p":
                self._inline(child, state)
                state.text.append(" ")
            else:
                self._inline(child, state)

    def _plain(self, element: Any) -> str:
        state = Inline()
        self._inline(element, state)
        return collapse(" ".join(["".join(state.text), *(self._plain(box) for box in state.boxes)]))

    def _paragraph(self, paragraph: Any, out: list[Block]) -> None:
        state = Inline()
        self._inline(paragraph, state)
        text = collapse("".join(state.text))
        if text:
            level = self.heading_level(paragraph)
            listed = None if level else self.list_info(paragraph)
            if level:
                out.append(("heading", level, text))
            elif listed:
                out.append(("item", listed[0], listed[1], text))
            else:
                out.append(("para", text))
        out += [("image",)] * state.images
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
        """Append the blocks of a body, cell or text-box container in document order."""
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


def docx_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """Body blocks of a .docx; headers, footers, footnotes, comments and deleted text are excluded."""
    from docx import Document

    document = Document(source)
    out: list[Block] = []
    _DocxReader(document).blocks(document.element.body, out)
    return out


# ---------------------------------------------------------------------------------------------
# PPTX (python-pptx)
# ---------------------------------------------------------------------------------------------

_P = "{http://schemas.openxmlformats.org/presentationml/2006/main}"
_A = "{http://schemas.openxmlformats.org/drawingml/2006/main}"
_PPTX_TITLES = {"title", "ctrTitle"}
_PPTX_SKIPPED_PLACEHOLDERS = {"dt", "ftr", "hdr", "sldNum"}


def _ph_type(shape: Any) -> str | None:
    """The placeholder type of a shape (`obj` when a placeholder names none), or None."""
    ph = shape._element.find(f"./*/{_P}nvPr/{_P}ph")
    return None if ph is None else ph.get("type", "obj")


def _bullet_kind(p_pr: Any) -> str | None:
    if p_pr is None:
        return None
    for child in p_pr:
        if child.tag == f"{_A}buNone":
            return "none"
        if child.tag == f"{_A}buAutoNum":
            return "auto"
        if child.tag in {f"{_A}buChar", f"{_A}buBlip"}:
            return "char"
    return None


def _shape_position(shape: Any) -> tuple[int, int]:
    try:
        return shape.top or 0, shape.left or 0
    except Exception:
        return 0, 0


class _PptxSlide:
    """Walks one python-pptx slide into blocks."""

    def __init__(self, slide: Any) -> None:
        self.slide = slide
        master = slide.slide_layout.slide_master
        self.tx_styles = master._element.find(f"{_P}txStyles")

    def _list_styles(self, shape: Any) -> list[Any]:
        """List-style sources in inheritance order: shape, layout and master placeholders, master text styles."""
        styles, current = [], shape
        for _ in range(3):
            body = current._element.find(f"{_P}txBody")
            if body is not None and body.find(f"{_A}lstStyle") is not None:
                styles.append(body.find(f"{_A}lstStyle"))
            try:
                current = current._base_placeholder
            except Exception:
                break
            if current is None:
                break
        if self.tx_styles is not None:
            ph = _ph_type(shape)
            name = "titleStyle" if ph in _PPTX_TITLES else "bodyStyle" if ph else "otherStyle"
            style = self.tx_styles.find(f"{_P}{name}")
            if style is not None:
                styles.append(style)
        return styles

    def _bullet(self, paragraph: Any, styles: list[Any]) -> str | None:
        kind = _bullet_kind(paragraph._p.pPr)
        if kind:
            return kind
        tag = f"{_A}lvl{paragraph.level + 1}pPr"
        for style in styles:
            kind = _bullet_kind(style.find(tag))
            if kind:
                return kind
        return None

    def _text_frame(self, shape: Any, out: list[Block]) -> None:
        styles = self._list_styles(shape)
        for paragraph in shape.text_frame.paragraphs:
            text = collapse(paragraph.text)
            if not text:
                continue
            kind = self._bullet(paragraph, styles)
            if kind in {"auto", "char"}:
                out.append(("item", paragraph.level, kind == "auto", text))
            else:
                out.append(("para", text))

    def shape(self, shape: Any, out: list[Block]) -> None:
        """Append one shape's blocks; hidden shapes and footer, date and slide-number placeholders are skipped."""
        properties = shape._element.find(f"./*/{_P}cNvPr")
        hidden = properties is not None and properties.get("hidden") in {"1", "true"}
        if hidden or _ph_type(shape) in _PPTX_SKIPPED_PLACEHOLDERS:
            return
        tag = shape._element.tag
        if tag == f"{_P}grpSp":
            for child in sorted(shape.shapes, key=_shape_position):
                self.shape(child, out)
        elif tag == f"{_P}graphicFrame":
            if getattr(shape, "has_table", False):
                rows = [
                    ["" if getattr(cell, "is_spanned", False) else collapse(cell.text) for cell in row.cells]
                    for row in shape.table.rows
                ]
                if rows:
                    out.append(("table", rows))
        elif tag == f"{_P}pic":
            out.append(("image",))
        elif getattr(shape, "has_text_frame", False):
            self._text_frame(shape, out)

    def blocks(self, out: list[Block]) -> None:
        """Title placeholders first as headings, then other shapes top-to-bottom, left-to-right."""
        shapes = list(self.slide.shapes)
        titles = [s for s in shapes if _ph_type(s) in _PPTX_TITLES]
        for title in titles:
            text = collapse(" ".join(p.text for p in title.text_frame.paragraphs))
            if text:
                out.append(("heading", SECTION_HEADING_LEVEL, text))
        for shape in sorted((s for s in shapes if _ph_type(s) not in _PPTX_TITLES), key=_shape_position):
            self.shape(shape, out)


def pptx_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """Slide blocks in slide order; speaker notes and footer/date/number placeholders are excluded."""
    from pptx import Presentation

    out: list[Block] = []
    for slide in Presentation(source).slides:
        _PptxSlide(slide).blocks(out)
    return out


# ---------------------------------------------------------------------------------------------
# XLSX (openpyxl)
# ---------------------------------------------------------------------------------------------


def _number(value: float) -> str:
    if isinstance(value, float) and value.is_integer() and abs(value) < 1e15:
        return str(int(value))
    return format(value, ".15g") if isinstance(value, float) else str(value)


def _cell_text(value: Any, number_format: str | None) -> str:
    """A cached cell value as displayed text: integral floats without `.0`, percent formats scaled."""
    if value is None:
        return ""
    if isinstance(value, bool):
        return "TRUE" if value else "FALSE"
    if isinstance(value, dt.datetime):
        return value.date().isoformat() if value.time() == dt.time() else value.isoformat(sep=" ")
    if isinstance(value, (dt.date, dt.time)):
        return value.isoformat()
    if isinstance(value, (int, float)):
        if "%" in re.sub(r'"[^"]*"', "", number_format or ""):
            return _number(value * 100) + "%"
        return _number(value)
    return collapse(str(value))


def xlsx_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """Each visible worksheet as a heading plus a table of its used range of cached values."""
    from openpyxl import load_workbook

    workbook = load_workbook(source, read_only=True, data_only=True)
    out: list[Block] = []
    try:
        for sheet in workbook.worksheets:
            if getattr(sheet, "sheet_state", "visible") != "visible":
                continue
            # Declared dimensions can claim millions of empty cells; read only the rows that exist. ~keep
            sheet.reset_dimensions()
            rows = [
                [_cell_text(cell.value, getattr(cell, "number_format", None)) for cell in row]
                for row in sheet.iter_rows()
            ]
            out.append(("heading", SECTION_HEADING_LEVEL, sheet.title))
            grid = trim_grid(rows)
            if grid:
                out.append(("table", grid))
    finally:
        workbook.close()
    return out
