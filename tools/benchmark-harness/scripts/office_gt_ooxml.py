"""pptx and xlsx readers for office_gt: python-pptx and openpyxl walks into blocks."""

from __future__ import annotations

import contextlib
import re
from typing import IO, TYPE_CHECKING, Any

from office_gt_blocks import SECTION_HEADING_LEVEL, Block, alpha, collapse, roman, trim_grid
from office_gt_numfmt import format_value

if TYPE_CHECKING:
    from pathlib import Path

# ---------------------------------------------------------------------------------------------
# PPTX (python-pptx)
# ---------------------------------------------------------------------------------------------

_P = "{http://schemas.openxmlformats.org/presentationml/2006/main}"
_A = "{http://schemas.openxmlformats.org/drawingml/2006/main}"
_DGM = "{http://schemas.openxmlformats.org/drawingml/2006/diagram}"
_R = "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}"
_PPTX_TITLES = {"title", "ctrTitle"}
_PPTX_SKIPPED_PLACEHOLDERS = {"dt", "ftr", "hdr", "sldNum"}


def _ph_type(shape: Any) -> str | None:
    """The placeholder type of a shape (`obj` when a placeholder names none), or None."""
    ph = shape._element.find(f"./*/{_P}nvPr/{_P}ph")
    return None if ph is None else ph.get("type", "obj")


def _bullet_kind(p_pr: Any) -> tuple[str, Any] | None:
    """("none" | "auto" | "char", the bullet element) set on one paragraph property element."""
    if p_pr is None:
        return None
    for child in p_pr:
        if child.tag == f"{_A}buNone":
            return "none", child
        if child.tag == f"{_A}buAutoNum":
            return "auto", child
        if child.tag in {f"{_A}buChar", f"{_A}buBlip"}:
            return "char", child
    return None


def autonumber_label(scheme: str, value: int) -> str:
    """The label of a `a:buAutoNum` scheme (ST_TextAutonumberScheme, ECMA-376 20.1.10.61)."""
    match = re.match(r"(alpha|arabic|roman)(Lc|Uc)?(ParenBoth|ParenR|Period|Plain)?", scheme)
    kind, case, wrap = match.groups() if match else ("arabic", None, "Period")
    text = alpha(value) if kind == "alpha" else roman(value) if kind == "roman" else str(value)
    text = text.upper() if case == "Uc" else text
    return {"ParenBoth": f"({text})", "ParenR": f"{text})", "Plain": text}.get(wrap or "", f"{text}.")


def _shape_position(shape: Any) -> tuple[int, int]:
    try:
        return shape.top or 0, shape.left or 0
    except Exception:
        return 0, 0


def smartart_blocks(data_model: bytes) -> list[Block]:
    """List items for a SmartArt data model (`dgm:dataModel`), nested by its parent-of connections."""
    from lxml import etree

    root = etree.fromstring(data_model)
    points = {pt.get("modelId"): pt for pt in root.iter(f"{_DGM}pt")}
    children: dict[str, list[tuple[int, str]]] = {}
    for cxn in root.iter(f"{_DGM}cxn"):
        if cxn.get("type", "parOf") == "parOf":
            children.setdefault(cxn.get("srcId"), []).append((int(cxn.get("srcOrd", "0")), cxn.get("destId")))
    out: list[Block] = []

    def walk(model_id: str, depth: int) -> None:
        for _, child_id in sorted(children.get(model_id, [])):
            point = points.get(child_id)
            if point is None or point.get("type", "node") not in {"node", "asst"}:
                continue
            text = collapse(" ".join("".join(t.text or "" for t in p.iter(f"{_A}t")) for p in point.iter(f"{_A}p")))
            if text:
                out.append(("item", depth, False, text))
            walk(child_id, depth + 1 if text else depth)

    for model_id, point in points.items():
        if point.get("type") == "doc":
            walk(model_id, 0)
    return out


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

    def _bullet(self, paragraph: Any, styles: list[Any]) -> tuple[str, Any] | None:
        found = _bullet_kind(paragraph._p.pPr)
        if found:
            return found
        tag = f"{_A}lvl{paragraph.level + 1}pPr"
        for style in styles:
            found = _bullet_kind(style.find(tag))
            if found:
                return found
        return None

    def _text_frame(self, shape: Any, out: list[Block]) -> None:
        """Paragraphs and list items; an auto-numbered run counts on until a paragraph at its level breaks it."""
        styles = self._list_styles(shape)
        counters: dict[int, tuple[str, int]] = {}
        for paragraph in shape.text_frame.paragraphs:
            text = collapse(paragraph.text)
            if not text:
                continue
            level = paragraph.level
            for deeper in [lvl for lvl in counters if lvl > level]:
                del counters[deeper]
            found = self._bullet(paragraph, styles)
            kind, element = found or ("none", None)
            if kind == "auto":
                scheme = element.get("type", "arabicPeriod")
                start = int(element.get("startAt", "1"))
                previous = counters.get(level)
                value = previous[1] + 1 if previous and previous[0] == scheme else start
                counters[level] = (scheme, value)
                out.append(("item", level, True, text, autonumber_label(scheme, value), value))
                continue
            counters.pop(level, None)
            if kind == "char":
                out.append(("item", level, False, text))
            else:
                out.append(("para", text))

    def _chart(self, chart: Any, out: list[Block]) -> None:
        """Chart title, axis titles, category labels and series names: the text a chart shows."""
        texts = []
        with contextlib.suppress(Exception):
            if chart.has_title:
                texts.append(chart.chart_title.text_frame.text)
        for axis in ("category_axis", "value_axis"):
            with contextlib.suppress(Exception):
                found = getattr(chart, axis)
                if found.has_title:
                    texts.append(found.axis_title.text_frame.text)
        out += [("para", collapse(text)) for text in texts if collapse(text)]
        with contextlib.suppress(Exception):
            categories = [collapse(str(label)) for label in chart.plots[0].categories]
            if any(categories):
                out.append(("para", " ".join(c for c in categories if c)))
        with contextlib.suppress(Exception):
            names = [collapse(series.name or "") for plot in chart.plots for series in plot.series]
            if any(names):
                out.append(("para", " ".join(n for n in names if n)))

    def _smartart(self, shape: Any, out: list[Block]) -> None:
        """SmartArt node text from the diagram data part the frame points at."""
        rel_ids = shape._element.find(f".//{_DGM}relIds")
        rel_id = rel_ids.get(f"{_R}dm") if rel_ids is not None else None
        if rel_id:
            out += smartart_blocks(shape.part.related_part(rel_id).blob)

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
        elif tag == f"{_P}graphicFrame" and getattr(shape, "has_chart", False):
            self._chart(shape.chart, out)
        elif tag == f"{_P}graphicFrame" and shape._element.find(f".//{_DGM}relIds") is not None:
            self._smartart(shape, out)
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


def _cell_text(cell: Any, date1904: bool) -> str:
    """A cached cell value as Excel displays it under the cell's number format."""
    style = getattr(cell, "style_array", None)
    builtin = style.numFmtId if style is not None else None
    return collapse(
        format_value(cell.value, getattr(cell, "number_format", None), date1904=date1904, builtin_id=builtin)
    )


def xlsx_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """Each visible worksheet as a heading plus a table of its used range of cached values."""
    from openpyxl import load_workbook

    workbook = load_workbook(source, read_only=True, data_only=True)
    date1904 = workbook.epoch.year == 1904
    out: list[Block] = []
    try:
        for sheet in workbook.worksheets:
            if getattr(sheet, "sheet_state", "visible") != "visible":
                continue
            # Declared dimensions can claim millions of empty cells; read only the rows that exist. ~keep
            sheet.reset_dimensions()
            rows = [[_cell_text(cell, date1904) for cell in row] for row in sheet.iter_rows()]
            out.append(("heading", SECTION_HEADING_LEVEL, sheet.title))
            grid = trim_grid(rows)
            if grid:
                out.append(("table", grid))
    finally:
        workbook.close()
    return out
