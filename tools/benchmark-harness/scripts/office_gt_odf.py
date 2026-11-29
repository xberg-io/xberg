"""odt, ods and odp reader for office_gt: an odfpy element walk into blocks.

List and heading numbers follow ODF 1.3 Part 3: `text:list-level-style-number` (`style:num-format`,
`style:num-prefix`, `style:num-suffix`, `text:start-value`, `text:display-levels`), `text:outline-style`
for headings, `text:continue-numbering`/`text:continue-list` to resume a list, and `text:start-value`
on a list item. Formula objects (`draw:object` pointing at a sub-document whose content is MathML)
become math; footnotes and endnotes (`text:note`) are emitted after the body.
"""

from __future__ import annotations

import io
import re
import zipfile
from dataclasses import dataclass
from pathlib import Path
from typing import IO, Any
from xml.etree import ElementTree as ET

from office_gt_blocks import (
    SECTION_HEADING_LEVEL,
    Block,
    Inline,
    alpha,
    collapse,
    inline_math,
    paragraph_blocks,
    render_text,
    roman,
    trim_grid,
)
from office_gt_math import from_etree, mathml_to_latex

_ODF_UNITS_MM = {"mm": 1.0, "cm": 10.0, "in": 25.4, "pt": 25.4 / 72, "pc": 25.4 / 6, "px": 25.4 / 96, "": 1.0}
_ODF_SKIPPED_CLASSES = {"page-number", "footer", "date-time", "header"}
# Repeated rows and cells are expanded in full so later content keeps its position; a table past these
# limits is reported rather than silently truncated into a different table. ~keep
_MAX_TABLE_ROWS = 100_000
_MAX_TABLE_CELLS = 2_000_000


def _check_table_size(rows: int, count: int, width: int) -> None:
    """Refuse a table that repeats past the sizes the renderer expands, rather than truncating it."""
    if rows + count > _MAX_TABLE_ROWS:
        raise ValueError(f"table repeats past {_MAX_TABLE_ROWS} rows")
    if (rows + count) * width > _MAX_TABLE_CELLS:
        raise ValueError(f"table repeats past {_MAX_TABLE_CELLS} cells")


_XLINK = "http://www.w3.org/1999/xlink"


def _odf_length(value: str | None) -> float:
    match = re.match(r"\s*(-?\d+(?:\.\d+)?)\s*([a-z]*)", value or "")
    return float(match.group(1)) * _ODF_UNITS_MM.get(match.group(2), 1.0) if match else 0.0


def format_odf_number(value: int, num_format: str) -> str:
    """One level's number in a `style:num-format` (1, a, A, i, I; empty shows none)."""
    if not num_format:
        return ""
    if num_format in {"a", "A"}:
        text = alpha(value)
        return text.upper() if num_format == "A" else text
    if num_format in {"i", "I"}:
        text = roman(value)
        return text.upper() if num_format == "I" else text
    return str(value)


def _int(value: str | None, default: int) -> int:
    return int(value) if value and value.lstrip("-").isdigit() else default


def _value(counter: int | None, start: int) -> int:
    return start if counter is None else counter


@dataclass
class _ListContext:
    depth: int
    style: str | None
    counters: list[int | None]


class _OdfNumbering:
    """Counters and labels for numbered lists and outline-numbered headings."""

    def __init__(self, list_styles: dict[str, dict[int, dict[str, Any]]], outline: dict[int, dict[str, Any]]) -> None:
        self.list_styles = list_styles
        self.outline = outline
        self.list_counters: dict[str, list[int | None]] = {}
        self.list_counters_by_id: dict[str, list[int | None]] = {}
        self.heading_counters: list[int | None] = [None] * 11

    def heading(self, level: int, restart: bool, start: str | None) -> str:
        """Advance the outline counter at `level` and return the label it displays."""
        spec = self.outline.get(level)
        current = self.heading_counters[level]
        if restart or start:
            current = _int(start, spec["start"] if spec else 1)
        else:
            current = current + 1 if current is not None else (spec["start"] if spec else 1)
        self.heading_counters[level] = current
        self.heading_counters[level + 1 :] = [None] * (len(self.heading_counters) - level - 1)
        if not spec or not spec["numbered"]:
            return ""
        numbers = []
        for k in range(max(1, level - spec["display"] + 1), level + 1):
            level_spec = self.outline.get(k, spec)
            numbers.append(
                format_odf_number(_value(self.heading_counters[k], level_spec["start"]), level_spec["format"])
            )
        return f"{spec['prefix']}{'.'.join(numbers)}{spec['suffix']}"

    def level_spec(self, style: str | None, level: int) -> dict[str, Any] | None:
        levels = self.list_styles.get(style or "", {})
        defined = [lvl for lvl in levels if lvl <= level]
        return levels[max(defined)] if defined else None

    def counters(
        self, style: str | None, resumes: bool, continued: str | None = None, list_id: str | None = None
    ) -> list[int | None]:
        """The counters of a top-level list: those of the list `text:continue-list` names, its style's
        previous ones when it continues numbering implicitly, or fresh ones. The returned list is
        recorded under the list's `xml:id` so a later `continue-list` can resume from where it ended.
        """
        if continued is not None and continued in self.list_counters_by_id:
            counters = list(self.list_counters_by_id[continued])
        elif resumes and style in self.list_counters:
            counters = self.list_counters[style]
        else:
            counters = [None] * 11
        self.list_counters[style or ""] = counters
        if list_id:
            self.list_counters_by_id[list_id] = counters
        return counters

    def ordered(self, context: _ListContext) -> bool:
        spec = self.level_spec(context.style, context.depth + 1)
        return bool(spec and spec["ordered"])

    def advance(self, context: _ListContext, start_value: str | None) -> tuple[str | None, int | None]:
        """Count one list item and return (label, number) for an ordered level, else (None, None)."""
        counters, depth = context.counters, min(context.depth, 9)
        spec = self.level_spec(context.style, depth + 1)
        if start_value:
            counters[depth] = _int(start_value, 1)
        else:
            current = counters[depth]
            counters[depth] = current + 1 if current is not None else (spec["start"] if spec else 1)
        counters[depth + 1 :] = [None] * (len(counters) - depth - 1)
        if not spec or not spec["ordered"]:
            return None, None
        if not spec["numbered"]:
            return "", counters[depth]
        numbers = []
        for k in range(max(0, depth - spec["display"] + 1), depth + 1):
            level_spec = self.level_spec(context.style, k + 1) or spec
            numbers.append(format_odf_number(_value(counters[k], level_spec["start"]), level_spec["format"]))
        return f"{spec['prefix']}{'.'.join(numbers)}{spec['suffix']}", counters[depth]


class _OdfReader:
    """Walks an odfpy document into blocks."""

    def __init__(self, document: Any, archive: zipfile.ZipFile) -> None:
        from odf import namespaces as ns
        from odf.element import Node

        self.ns = ns
        self.archive = archive
        self.element_node = Node.ELEMENT_NODE
        self.text_node = Node.TEXT_NODE
        list_styles: dict[str, dict[int, dict[str, Any]]] = {}
        outline: dict[int, dict[str, Any]] = {}
        self.hidden_table_styles: set[str] = set()
        self.notes: list[Any] = []
        for container in (document.styles, document.automaticstyles):
            for style in self._elements(container):
                name = self._attr(style, ns.STYLENS, "name") or ""
                if style.qname == (ns.TEXTNS, "list-style"):
                    list_styles[name] = self._levels(style)
                elif style.qname == (ns.TEXTNS, "outline-style"):
                    outline = self._levels(style)
                elif style.qname == (ns.STYLENS, "style") and self._hides_table(style):
                    self.hidden_table_styles.add(name)
        self.numbering = _OdfNumbering(list_styles, outline)
        self.skipped = {
            (ns.TEXTNS, "tracked-changes"),
            (ns.TEXTNS, "note"),
            (ns.TEXTNS, "number"),
            (ns.TEXTNS, "sequence-decls"),
            (ns.TEXTNS, "variable-decls"),
            (ns.TEXTNS, "user-field-decls"),
            (ns.TEXTNS, "soft-page-break"),
            (ns.OFFICENS, "annotation"),
            (ns.OFFICENS, "annotation-end"),
            (ns.OFFICENS, "forms"),
            (ns.OFFICENS, "event-listeners"),
            (ns.TABLENS, "named-expressions"),
            (ns.TABLENS, "table-columns"),
            (ns.TABLENS, "table-column"),
            (ns.TABLENS, "table-header-columns"),
            (ns.PRESENTATIONNS, "notes"),
            (ns.SVGNS, "title"),
            (ns.SVGNS, "desc"),
            (ns.DRAWNS, "object"),
            (ns.DRAWNS, "object-ole"),
        }

    def _levels(self, style: Any) -> dict[int, dict[str, Any]]:
        """Per level: numbered or not, number format, prefix, suffix, start value and levels shown."""
        ns = self.ns
        levels = {}
        for level in self._elements(style):
            local = level.qname[1]
            if not (local.startswith("list-level-style-") or local == "outline-level-style"):
                continue
            numbered = local in {"list-level-style-number", "outline-level-style"}
            num_format = self._attr(level, ns.STYLENS, "num-format") or ""
            levels[_int(self._attr(level, ns.TEXTNS, "level"), 1)] = {
                "numbered": numbered and bool(num_format),
                "ordered": local == "list-level-style-number",
                "format": num_format,
                "prefix": self._attr(level, ns.STYLENS, "num-prefix") or "",
                "suffix": self._attr(level, ns.STYLENS, "num-suffix") or "",
                "start": _int(self._attr(level, ns.TEXTNS, "start-value"), 1),
                "display": _int(self._attr(level, ns.TEXTNS, "display-levels"), 1),
            }
        return levels

    def _hides_table(self, style: Any) -> bool:
        return any(
            props.qname == (self.ns.STYLENS, "table-properties")
            and self._attr(props, self.ns.TABLENS, "display") == "false"
            for props in self._elements(style)
        )

    def _elements(self, node: Any) -> list:
        return [child for child in node.childNodes if child.nodeType == self.element_node]

    @staticmethod
    def _attr(node: Any, namespace: str, name: str) -> str | None:
        return node.attributes.get((namespace, name))

    def _is_skipped(self, node: Any) -> bool:
        local = node.qname[1]
        return node.qname in self.skipped or local.endswith(("-source", "-template", "-decls"))

    def _formula(self, frame: Any) -> tuple[str, str] | None:
        """(LaTeX, plaintext) when a frame embeds a formula object, read from its MathML sub-document."""
        for child in self._elements(frame):
            if child.qname != (self.ns.DRAWNS, "object"):
                continue
            href = (self._attr(child, _XLINK, "href") or "").removeprefix("./").rstrip("/")
            try:
                root = ET.fromstring(self.archive.read(f"{href}/content.xml"))
            except (KeyError, ET.ParseError):
                continue
            math = next((e for e in root.iter() if e.tag.rsplit("}", 1)[-1] == "math"), None)
            if math is not None:
                return mathml_to_latex(from_etree(math))
        return None

    def _inline(self, node: Any, state: Inline) -> None:
        ns = self.ns
        for child in node.childNodes:
            if child.nodeType == self.text_node:
                state.text.append(child.data)
                continue
            if child.nodeType != self.element_node:
                continue
            qname = child.qname
            if qname == (ns.TEXTNS, "note"):
                self.notes += [body for body in self._elements(child) if body.qname == (ns.TEXTNS, "note-body")]
                continue
            if self._is_skipped(child):
                continue
            formula = self._formula(child) if qname == (ns.DRAWNS, "frame") else None
            if formula:
                state.text.append(inline_math(*formula))
            elif qname == (ns.TEXTNS, "s"):
                state.text.append(" " * _int(self._attr(child, ns.TEXTNS, "c"), 1))
            elif qname in {(ns.TEXTNS, "tab"), (ns.TEXTNS, "line-break")}:
                state.text.append(" ")
            elif qname[0] == ns.DRAWNS:
                state.drawings.append(child)
            elif qname in {(ns.TEXTNS, "p"), (ns.TEXTNS, "h")}:
                self._inline(child, state)
                state.text.append(" ")
            else:
                self._inline(child, state)

    def _plain(self, node: Any) -> str:
        state = Inline()
        self._inline(node, state)
        parts = ["".join(state.text)]
        for drawing in state.drawings:
            parts.append(render_text(self._drawing_blocks(drawing)))
        return collapse(" ".join(parts))

    def _drawing_blocks(self, drawing: Any) -> list[Block]:
        out: list[Block] = []
        self.block(drawing, out)
        return out

    def _paragraph(self, node: Any, out: list[Block], heading: bool) -> None:
        state = Inline()
        self._inline(node, state)
        text = collapse("".join(state.text))
        label = self._heading_label(node) if heading else ""
        if text and heading:
            level = min(max(_int(self._attr(node, self.ns.TEXTNS, "outline-level"), 1), 1), 6)
            out.append(("heading", level, f"{label} {text}" if label else text))
        elif text:
            out += paragraph_blocks(text)
        self._drawings(state, out)

    def _drawings(self, state: Inline, out: list[Block]) -> None:
        for drawing in state.drawings:
            self.block(drawing, out)

    def _heading_label(self, node: Any) -> str:
        """The number an outline-numbered heading displays, or ""."""
        ns = self.ns
        rendered = next((c for c in self._elements(node) if c.qname == (ns.TEXTNS, "number")), None)
        if rendered is not None:
            return collapse(self._plain(rendered))
        if self._attr(node, ns.TEXTNS, "is-list-header") == "true":
            return ""
        level = min(max(_int(self._attr(node, ns.TEXTNS, "outline-level"), 1), 1), 10)
        restart = self._attr(node, ns.TEXTNS, "restart-numbering") == "true"
        return self.numbering.heading(level, restart, self._attr(node, ns.TEXTNS, "start-value"))

    def _list(self, node: Any, context: _ListContext | None, out: list[Block]) -> None:
        ns = self.ns
        if context is None:
            style = self._attr(node, ns.TEXTNS, "style-name")
            resumes = self._attr(node, ns.TEXTNS, "continue-numbering") == "true"
            continued = self._attr(node, ns.TEXTNS, "continue-list")
            counters = self.numbering.counters(style, resumes, continued, self._attr(node, ns.XMLNS, "id"))
            context = _ListContext(0, style, counters)
        else:
            style = self._attr(node, ns.TEXTNS, "style-name") or context.style
            context = _ListContext(context.depth + 1, style, context.counters)
        for item in self._elements(node):
            if item.qname not in {(ns.TEXTNS, "list-item"), (ns.TEXTNS, "list-header")}:
                continue
            numbering: tuple[str | None, int | None] = (None, None)
            if item.qname == (ns.TEXTNS, "list-item"):
                numbering = self.numbering.advance(context, self._attr(item, ns.TEXTNS, "start-value"))
            self._list_item(item, context, numbering, out)

    def _list_item(
        self, item: Any, context: _ListContext, numbering: tuple[str | None, int | None], out: list[Block]
    ) -> None:
        ns = self.ns
        pending: list[str] = []
        first = [True]

        def flush() -> None:
            text = collapse(" ".join(pending))
            pending.clear()
            if not text:
                return
            if not first[0]:
                out.append(("sub", context.depth, ("para", text)))
                return
            label, number = numbering
            first[0] = False
            ordered = self.numbering.ordered(context)
            if label:
                out.append(("item", context.depth, ordered, text, label, number))
            else:
                out.append(("item", context.depth, ordered, text))

        for child in self._elements(item):
            if child.qname == (ns.TEXTNS, "p"):
                state = Inline()
                self._inline(child, state)
                pending.append("".join(state.text))
                if state.drawings:
                    flush()
                    self._drawings(state, out)
            elif child.qname == (ns.TEXTNS, "list"):
                flush()
                self._list(child, context, out)
            elif child.qname == (ns.TEXTNS, "h"):
                flush()
                self._paragraph(child, out, heading=True)
            else:
                flush()
                nested: list[Block] = []
                self.block(child, nested)
                out += [("sub", context.depth, block) for block in nested]
        flush()

    def _rows(self, table: Any):
        for child in self._elements(table):
            local = child.qname[1]
            if local == "table-row":
                yield child
            elif local in {"table-header-rows", "table-rows", "table-row-group"}:
                yield from self._rows(child)

    def _table_rows(self, table: Any) -> list[list[str]]:
        ns = self.ns
        rows: list[list[str]] = []
        pending_empty = 0
        for row in self._rows(table):
            cells: list[str] = []
            for cell in self._elements(row):
                if cell.qname[1] not in {"table-cell", "covered-table-cell"}:
                    continue
                count = max(_int(self._attr(cell, ns.TABLENS, "number-columns-repeated"), 1), 1)
                text = "" if cell.qname[1] == "covered-table-cell" else self._plain(cell)
                cells += [text] * count
            while cells and not cells[-1]:
                cells.pop()
            count = max(_int(self._attr(row, ns.TABLENS, "number-rows-repeated"), 1), 1)
            if not cells:
                pending_empty += count
                continue
            _check_table_size(len(rows), pending_empty + count, len(cells))
            rows += [[] for _ in range(pending_empty)]
            pending_empty = 0
            rows += [list(cells) for _ in range(count)]
        return rows

    def block(self, node: Any, out: list[Block]) -> None:
        """Append the blocks of one element (paragraph, heading, list, table, frame or container)."""
        ns = self.ns
        if node.nodeType != self.element_node or self._is_skipped(node):
            return
        qname = node.qname
        formula = self._formula(node) if qname == (ns.DRAWNS, "frame") else None
        if formula:
            out.append(("math", *formula))
        elif qname == (ns.TEXTNS, "h"):
            self._paragraph(node, out, heading=True)
        elif qname == (ns.TEXTNS, "p"):
            self._paragraph(node, out, heading=False)
        elif qname == (ns.TEXTNS, "list"):
            self._list(node, None, out)
        elif qname == (ns.TABLENS, "table"):
            rows = self._table_rows(node)
            if rows:
                out.append(("table", rows))
        elif qname == (ns.DRAWNS, "image"):
            out.append(("image",))
        else:
            for child in node.childNodes:
                self.block(child, out)

    def note_blocks(self, out: list[Block]) -> None:
        """Footnote and endnote bodies, in citation order, after the body."""
        seen = 0
        while seen < len(self.notes):
            body = self.notes[seen]
            seen += 1
            for child in body.childNodes:
                self.block(child, out)


def _spreadsheet(reader: _OdfReader, node: Any, out: list[Block]) -> None:
    """Each visible sheet as a heading plus a table trimmed to its used range."""
    ns = reader.ns
    for table in reader._elements(node):
        if table.qname != (ns.TABLENS, "table"):
            continue
        if (reader._attr(table, ns.TABLENS, "style-name") or "") in reader.hidden_table_styles:
            continue
        out.append(("heading", SECTION_HEADING_LEVEL, reader._attr(table, ns.TABLENS, "name") or ""))
        grid = trim_grid(reader._table_rows(table))
        if grid:
            out.append(("table", grid))


def _presentation(reader: _OdfReader, node: Any, out: list[Block]) -> None:
    """Each page: title frames as headings, then frames top-to-bottom, left-to-right; notes skipped."""
    ns = reader.ns
    for page in reader._elements(node):
        if page.qname != (ns.DRAWNS, "page"):
            continue
        shapes = [
            s
            for s in reader._elements(page)
            if not reader._is_skipped(s) and reader._attr(s, ns.PRESENTATIONNS, "class") not in _ODF_SKIPPED_CLASSES
        ]
        titles = [s for s in shapes if reader._attr(s, ns.PRESENTATIONNS, "class") == "title"]
        for title in titles:
            text = reader._plain(title)
            if text:
                out.append(("heading", SECTION_HEADING_LEVEL, text))
        others = [s for s in shapes if s not in titles]
        others.sort(
            key=lambda s: (_odf_length(reader._attr(s, ns.SVGNS, "y")), _odf_length(reader._attr(s, ns.SVGNS, "x")))
        )
        for shape in others:
            reader.block(shape, out)


def odf_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """Body blocks of an .odt/.ods/.odp, then its notes; master-page headers/footers and annotations are excluded."""
    from odf import namespaces as ns
    from odf.opendocument import load

    data = Path(source).read_bytes() if isinstance(source, (str, Path)) else source.read()
    document = load(io.BytesIO(data))
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        reader = _OdfReader(document, archive)
        out: list[Block] = []
        for child in reader._elements(document.body):
            if child.qname == (ns.OFFICENS, "spreadsheet"):
                _spreadsheet(reader, child, out)
            elif child.qname in {(ns.OFFICENS, "presentation"), (ns.OFFICENS, "drawing")}:
                _presentation(reader, child, out)
            else:
                reader.block(child, out)
        reader.note_blocks(out)
    return out
