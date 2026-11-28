"""pptx and xlsx readers for office_gt: python-pptx and openpyxl walks into blocks, plus chart parts."""

from __future__ import annotations

import io
import posixpath
import re
import zipfile
from pathlib import Path
from typing import IO, Any
from xml.etree import ElementTree as ET

from office_gt_blocks import SECTION_HEADING_LEVEL, Block, alpha, collapse, roman, trim_grid
from office_gt_numfmt import format_value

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
            out += chart_xml_blocks(shape.chart_part.blob)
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


_C = "{http://schemas.openxmlformats.org/drawingml/2006/chart}"
_S = "{http://schemas.openxmlformats.org/spreadsheetml/2006/main}"
_PKG_REL = "{http://schemas.openxmlformats.org/package/2006/relationships}"
_AXES = {f"{_C}{name}" for name in ("catAx", "valAx", "dateAx", "serAx")}


def chart_xml_blocks(xml: bytes) -> list[Block]:
    """Title, axis titles, category labels and series names of a DrawingML chart part (`c:chartSpace`)."""
    root = ET.fromstring(xml)

    def rich(element: Any) -> str:
        if element is None:
            return ""
        paragraphs = ["".join(t.text or "" for t in p.iter(f"{_A}t")) for p in element.iter(f"{_A}p")]
        return collapse(" ".join(paragraphs) or " ".join(v.text or "" for v in element.iter(f"{_C}v")))

    chart = root.find(f"{_C}chart")
    if chart is None:
        return []
    texts = [rich(chart.find(f"{_C}title"))]
    plot = chart.find(f"{_C}plotArea")
    axes = [child for child in plot if child.tag in _AXES] if plot is not None else []
    texts += [rich(axis.find(f"{_C}title")) for axis in axes]
    out: list[Block] = [("para", text) for text in texts if text]
    series = list(root.iter(f"{_C}ser"))
    category = series[0].find(f"{_C}cat") if series else None
    labels = [collapse(v.text or "") for v in category.iter(f"{_C}v")] if category is not None else []
    if any(labels):
        out.append(("para", " ".join(label for label in labels if label)))
    names = [rich(s.find(f"{_C}tx")) for s in series]
    if any(names):
        out.append(("para", " ".join(name for name in names if name)))
    return out


def _resolve_target(folder: str, target: str) -> str:
    """A relationship target as a package path: absolute targets from the root, others from `folder`."""
    return posixpath.normpath(target.lstrip("/") if target.startswith("/") else posixpath.join(folder, target))


def _relationships(archive: zipfile.ZipFile, part: str) -> list[tuple[str, str]]:
    """(type suffix, resolved target) for each relationship of a package part."""
    folder, name = posixpath.split(part)
    try:
        root = ET.fromstring(archive.read(posixpath.join(folder, "_rels", f"{name}.rels")))
    except KeyError:
        return []
    return [
        (rel.get("Type", "").rsplit("/", 1)[-1], _resolve_target(folder, rel.get("Target", "")))
        for rel in root.iter(f"{_PKG_REL}Relationship")
        if rel.get("TargetMode") != "External"
    ]


def _sheet_charts(archive: zipfile.ZipFile) -> dict[str, list[Block]]:
    """Chart blocks per sheet name, through sheet -> drawing -> chart relationships."""
    workbook = ET.fromstring(archive.read("xl/workbook.xml"))
    targets = {}
    root = ET.fromstring(archive.read("xl/_rels/workbook.xml.rels"))
    for rel in root.iter(f"{_PKG_REL}Relationship"):
        targets[rel.get("Id")] = _resolve_target("xl", rel.get("Target", ""))
    charts: dict[str, list[Block]] = {}
    for sheet in workbook.iter(f"{_S}sheet"):
        part = targets.get(sheet.get(f"{_R}id"), "")
        blocks: list[Block] = []
        for kind, drawing in _relationships(archive, part):
            if kind != "drawing":
                continue
            for chart_kind, chart in _relationships(archive, drawing):
                if chart_kind == "chart":
                    blocks += chart_xml_blocks(archive.read(chart))
        charts[sheet.get("name", "")] = blocks
    return charts


def xlsx_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """Each visible sheet as a heading, its used range of displayed values and its charts' text."""
    from openpyxl import load_workbook

    data = Path(source).read_bytes() if isinstance(source, (str, Path)) else source.read()
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        charts = _sheet_charts(archive)
    workbook = load_workbook(io.BytesIO(data), read_only=True, data_only=True)
    date1904 = workbook.epoch.year == 1904
    out: list[Block] = []
    try:
        for name in workbook.sheetnames:
            sheet = workbook[name]
            if getattr(sheet, "sheet_state", "visible") != "visible":
                continue
            out.append(("heading", SECTION_HEADING_LEVEL, name))
            if hasattr(sheet, "iter_rows"):
                # Declared dimensions can claim millions of empty cells; read only the rows that exist. ~keep
                sheet.reset_dimensions()
                grid = trim_grid([[_cell_text(cell, date1904) for cell in row] for row in sheet.iter_rows()])
                if grid:
                    out.append(("table", grid))
            out += charts.get(name, [])
    finally:
        workbook.close()
    return out
