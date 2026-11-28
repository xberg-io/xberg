"""odt/ods/odp, html and epub readers for office_gt: odfpy and stdlib html.parser walks into blocks."""

from __future__ import annotations

import posixpath
import re
import sys
import zipfile
from dataclasses import dataclass, field
from html.parser import HTMLParser
from pathlib import Path
from typing import IO, TYPE_CHECKING, Any
from urllib.parse import unquote
from xml.etree import ElementTree as ET

from office_gt_blocks import SECTION_HEADING_LEVEL, Block, Inline, collapse, render_text, trim_grid

if TYPE_CHECKING:
    from collections.abc import Iterator

# ---------------------------------------------------------------------------------------------
# ODF (odfpy)
# ---------------------------------------------------------------------------------------------

_ODF_UNITS_MM = {"mm": 1.0, "cm": 10.0, "in": 25.4, "pt": 25.4 / 72, "pc": 25.4 / 6, "px": 25.4 / 96, "": 1.0}
_ODF_SKIPPED_CLASSES = {"page-number", "footer", "date-time", "header"}


def _odf_length(value: str | None) -> float:
    match = re.match(r"\s*(-?\d+(?:\.\d+)?)\s*([a-z]*)", value or "")
    return float(match.group(1)) * _ODF_UNITS_MM.get(match.group(2), 1.0) if match else 0.0


class _OdfReader:
    """Walks an odfpy document into blocks."""

    def __init__(self, document: Any) -> None:
        from odf import namespaces as ns
        from odf.element import Node

        self.ns = ns
        self.element_node = Node.ELEMENT_NODE
        self.text_node = Node.TEXT_NODE
        self.list_styles: dict[str, dict[int, bool]] = {}
        self.hidden_table_styles: set[str] = set()
        for container in (document.styles, document.automaticstyles):
            for style in self._elements(container):
                name = self._attr(style, ns.STYLENS, "name") or ""
                if style.qname == (ns.TEXTNS, "list-style"):
                    self.list_styles[name] = self._list_levels(style)
                elif style.qname == (ns.STYLENS, "style") and self._hides_table(style):
                    self.hidden_table_styles.add(name)
        self.skipped = {
            (ns.TEXTNS, "tracked-changes"),
            (ns.TEXTNS, "note"),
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

    def _list_levels(self, style: Any) -> dict[int, bool]:
        """Level number to whether that level of a list style is numbered."""
        levels = {}
        for level in self._elements(style):
            if level.qname[1].startswith("list-level-style-"):
                number = self._attr(level, self.ns.TEXTNS, "level") or "1"
                levels[int(number) if number.isdigit() else 1] = level.qname[1] == "list-level-style-number"
        return levels

    def _hides_table(self, style: Any) -> bool:
        return any(
            props.qname == (self.ns.STYLENS, "table-properties")
            and self._attr(props, self.ns.TABLENS, "display") == "false"
            for props in self._elements(style)
        )

    def _elements(self, node: Any):
        return [child for child in node.childNodes if child.nodeType == self.element_node]

    @staticmethod
    def _attr(node: Any, namespace: str, name: str) -> str | None:
        return node.attributes.get((namespace, name))

    def _is_skipped(self, node: Any) -> bool:
        local = node.qname[1]
        return node.qname in self.skipped or local.endswith(("-source", "-template", "-decls"))

    def _inline(self, node: Any, state: Inline) -> None:
        ns = self.ns
        for child in node.childNodes:
            if child.nodeType == self.text_node:
                state.text.append(child.data)
                continue
            if child.nodeType != self.element_node or self._is_skipped(child):
                continue
            qname = child.qname
            if qname == (ns.TEXTNS, "s"):
                count = self._attr(child, ns.TEXTNS, "c")
                state.text.append(" " * (int(count) if count and count.isdigit() else 1))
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
        if text and heading:
            level = self._attr(node, self.ns.TEXTNS, "outline-level")
            out.append(("heading", min(max(int(level) if level and level.isdigit() else 1, 1), 6), text))
        elif text:
            out.append(("para", text))
        self._drawings(state, out)

    def _drawings(self, state: Inline, out: list[Block]) -> None:
        for drawing in state.drawings:
            self.block(drawing, out)

    def _ordered(self, style: str | None, level: int) -> bool:
        levels = self.list_styles.get(style or "", {})
        defined = [lvl for lvl in levels if lvl <= level]
        return levels[max(defined)] if defined else False

    def _list(self, node: Any, depth: int, style: str | None, out: list[Block]) -> None:
        ns = self.ns
        style = self._attr(node, ns.TEXTNS, "style-name") or style
        ordered = self._ordered(style, depth + 1)
        for item in self._elements(node):
            if item.qname not in {(ns.TEXTNS, "list-item"), (ns.TEXTNS, "list-header")}:
                continue
            pending: list[str] = []

            def flush(pending: list[str] = pending) -> None:
                text = collapse(" ".join(pending))
                if text:
                    out.append(("item", depth, ordered, text))
                pending.clear()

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
                    self._list(child, depth + 1, style, out)
                else:
                    flush()
                    self.block(child, out)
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
                repeat = self._attr(cell, ns.TABLENS, "number-columns-repeated")
                count = min(int(repeat), 1024) if repeat and repeat.isdigit() else 1
                text = "" if cell.qname[1] == "covered-table-cell" else self._plain(cell)
                cells += [text] * count
            while cells and not cells[-1]:
                cells.pop()
            repeat = self._attr(row, ns.TABLENS, "number-rows-repeated")
            count = int(repeat) if repeat and repeat.isdigit() else 1
            if not cells:
                pending_empty += count
                continue
            rows += [[] for _ in range(min(pending_empty, 10_000))]
            pending_empty = 0
            rows += [list(cells) for _ in range(min(count, 10_000))]
        return rows

    def block(self, node: Any, out: list[Block]) -> None:
        """Append the blocks of one element (paragraph, heading, list, table, frame or container)."""
        ns = self.ns
        if node.nodeType != self.element_node or self._is_skipped(node):
            return
        qname = node.qname
        if qname == (ns.TEXTNS, "h"):
            self._paragraph(node, out, heading=True)
        elif qname == (ns.TEXTNS, "p"):
            self._paragraph(node, out, heading=False)
        elif qname == (ns.TEXTNS, "list"):
            self._list(node, 0, None, out)
        elif qname == (ns.TABLENS, "table"):
            rows = self._table_rows(node)
            if rows:
                out.append(("table", rows))
        elif qname == (ns.DRAWNS, "image"):
            out.append(("image",))
        else:
            for child in node.childNodes:
                self.block(child, out)

    def spreadsheet(self, node: Any, out: list[Block]) -> None:
        """Each visible sheet as a heading plus a table trimmed to its used range."""
        ns = self.ns
        for table in self._elements(node):
            if table.qname != (ns.TABLENS, "table"):
                continue
            if (self._attr(table, ns.TABLENS, "style-name") or "") in self.hidden_table_styles:
                continue
            out.append(("heading", SECTION_HEADING_LEVEL, self._attr(table, ns.TABLENS, "name") or ""))
            grid = trim_grid(self._table_rows(table))
            if grid:
                out.append(("table", grid))

    def presentation(self, node: Any, out: list[Block]) -> None:
        """Each page: title frames as headings, then frames top-to-bottom, left-to-right; notes skipped."""
        ns = self.ns
        for page in self._elements(node):
            if page.qname != (ns.DRAWNS, "page"):
                continue
            shapes = [
                s
                for s in self._elements(page)
                if not self._is_skipped(s) and self._attr(s, ns.PRESENTATIONNS, "class") not in _ODF_SKIPPED_CLASSES
            ]
            titles = [s for s in shapes if self._attr(s, ns.PRESENTATIONNS, "class") == "title"]
            for title in titles:
                text = self._plain(title)
                if text:
                    out.append(("heading", SECTION_HEADING_LEVEL, text))
            others = [s for s in shapes if s not in titles]
            others.sort(
                key=lambda s: (_odf_length(self._attr(s, ns.SVGNS, "y")), _odf_length(self._attr(s, ns.SVGNS, "x")))
            )
            for shape in others:
                self.block(shape, out)


def odf_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """Body blocks of an .odt/.ods/.odp; master-page headers/footers, notes and annotations are excluded."""
    from odf import namespaces as ns
    from odf.opendocument import load

    document = load(source)
    reader = _OdfReader(document)
    out: list[Block] = []
    for child in reader._elements(document.body):
        if child.qname == (ns.OFFICENS, "spreadsheet"):
            reader.spreadsheet(child, out)
        elif child.qname in {(ns.OFFICENS, "presentation"), (ns.OFFICENS, "drawing")}:
            reader.presentation(child, out)
        else:
            reader.block(child, out)
    return out


# ---------------------------------------------------------------------------------------------
# HTML (stdlib html.parser)
# ---------------------------------------------------------------------------------------------

_VOID = {
    "area",
    "base",
    "br",
    "col",
    "embed",
    "hr",
    "img",
    "input",
    "link",
    "meta",
    "param",
    "source",
    "track",
    "wbr",
}
_SKIPPED_TAGS = {"head", "script", "style", "noscript", "template", "title", "meta", "link", "svg", "iframe", "object"}
_HEADINGS = {f"h{n}": n for n in range(1, 7)}
_LISTS = {"ul", "ol", "menu", "dir"}
_BLOCKS = {
    "address",
    "article",
    "aside",
    "blockquote",
    "body",
    "caption",
    "center",
    "dd",
    "details",
    "dialog",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "header",
    "hgroup",
    "hr",
    "html",
    "legend",
    "li",
    "main",
    "nav",
    "p",
    "section",
    "summary",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
}
# Opening one of these closes an open <p>, as an HTML parser does. ~keep
_CLOSES_P = (_BLOCKS - {"body", "html", "td", "th", "tr", "tbody", "thead", "tfoot", "caption"}) | (
    _LISTS | set(_HEADINGS) | {"pre", "table"}
)
# tag -> (tags it implicitly closes, tags that bound the search) ~keep
_IMPLIED_END = {
    "li": ({"li"}, _LISTS),
    "dt": ({"dt", "dd"}, {"dl"}),
    "dd": ({"dt", "dd"}, {"dl"}),
    "tr": ({"tr", "td", "th"}, {"table"}),
    "td": ({"td", "th"}, {"tr", "table"}),
    "th": ({"td", "th"}, {"tr", "table"}),
    "thead": ({"thead", "tbody", "tfoot", "tr", "td", "th"}, {"table"}),
    "tbody": ({"thead", "tbody", "tfoot", "tr", "td", "th"}, {"table"}),
    "tfoot": ({"thead", "tbody", "tfoot", "tr", "td", "th"}, {"table"}),
    "option": ({"option"}, {"select"}),
}
_P_SCOPE = {"td", "th", "li", "dd", "dt", "table", "button", "caption"}


@dataclass
class _Node:
    tag: str
    attrs: dict[str, str]
    children: list = field(default_factory=list)


class _TreeBuilder(HTMLParser):
    """Builds a minimal DOM, applying the implied end tags HTML documents rely on."""

    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self.root = _Node("#root", {})
        self.stack = [self.root]

    def _close_last(self, names: set[str], bounds: set[str]) -> None:
        for index in range(len(self.stack) - 1, 0, -1):
            tag = self.stack[index].tag
            if tag in names:
                del self.stack[index:]
                return
            if tag in bounds:
                return

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        if tag in _CLOSES_P:
            self._close_last({"p"}, _P_SCOPE)
        if tag in _IMPLIED_END:
            self._close_last(*_IMPLIED_END[tag])
        node = _Node(tag, {name: value or "" for name, value in attrs})
        self.stack[-1].children.append(node)
        if tag not in _VOID:
            self.stack.append(node)

    def handle_startendtag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        if tag in _CLOSES_P:
            self._close_last({"p"}, _P_SCOPE)
        self.stack[-1].children.append(_Node(tag, {name: value or "" for name, value in attrs}))

    def handle_endtag(self, tag: str) -> None:
        for index in range(len(self.stack) - 1, 0, -1):
            if self.stack[index].tag == tag:
                del self.stack[index:]
                return

    def handle_data(self, data: str) -> None:
        self.stack[-1].children.append(data)


def _hidden(node: _Node) -> bool:
    style = node.attrs.get("style", "").replace(" ", "").lower()
    return node.tag in _SKIPPED_TAGS or "hidden" in node.attrs or "display:none" in style


def _html_text(node: _Node, out: list[str], skip_lists: bool = False) -> None:
    for child in node.children:
        if isinstance(child, str):
            out.append(child)
        elif _hidden(child) or (skip_lists and child.tag in _LISTS):
            continue
        elif child.tag == "br":
            out.append(" ")
        else:
            spaced = child.tag in _BLOCKS or child.tag in _HEADINGS or child.tag in _LISTS
            if spaced:
                out.append(" ")
            _html_text(child, out, skip_lists)
            if spaced:
                out.append(" ")


def _node_text(node: _Node, skip_lists: bool = False) -> str:
    out: list[str] = []
    _html_text(node, out, skip_lists)
    return collapse("".join(out))


def _raw_text(node: _Node) -> str:
    parts: list[str] = []
    for child in node.children:
        if isinstance(child, str):
            parts.append(child)
        elif child.tag == "br":
            parts.append("\n")
        elif not _hidden(child):
            parts.append(_raw_text(child))
    return "".join(parts)


def _nested_lists(node: _Node):
    """The outermost visible lists below `node`."""
    for child in node.children:
        if isinstance(child, _Node) and not _hidden(child):
            if child.tag in _LISTS:
                yield child
            else:
                yield from _nested_lists(child)


class _HtmlWalker:
    """Turns a DOM into blocks: inline runs become paragraphs, block elements break them."""

    def __init__(self) -> None:
        self.blocks: list[Block] = []
        self.inline: list[str] = []
        self.images = 0

    def flush(self) -> None:
        """Emit buffered inline text as a paragraph, then any images seen inside it."""
        text = collapse("".join(self.inline))
        self.inline = []
        if text:
            self.blocks.append(("para", text))
        self.blocks += [("image",)] * self.images
        self.images = 0

    def _list(self, node: _Node, depth: int) -> None:
        ordered = node.tag == "ol"
        for child in node.children:
            if isinstance(child, str) or _hidden(child):
                continue
            if child.tag in _LISTS:
                self._list(child, depth + 1)
                continue
            text = _node_text(child, skip_lists=True)
            if text:
                self.blocks.append(("item", depth, ordered, text))
            for nested in _nested_lists(child):
                self._list(nested, depth + 1)

    @staticmethod
    def _rows(table: _Node) -> Iterator[_Node]:
        for child in table.children:
            if isinstance(child, str):
                continue
            if child.tag == "tr":
                yield child
            elif child.tag in {"thead", "tbody", "tfoot"}:
                yield from _HtmlWalker._rows(child)

    @staticmethod
    def _span(node: _Node, name: str) -> int:
        value = node.attrs.get(name, "1").strip()
        return min(max(int(value), 1), 1000) if value.isdigit() else 1

    def _table(self, table: _Node) -> None:
        for child in table.children:
            if isinstance(child, _Node) and child.tag == "caption":
                caption = _node_text(child)
                if caption:
                    self.blocks.append(("para", caption))
        rows = list(self._rows(table))
        grid: dict[tuple[int, int], str] = {}
        for r, tr in enumerate(rows):
            c = 0
            for cell in tr.children:
                if isinstance(cell, str) or cell.tag not in {"td", "th"} or _hidden(cell):
                    continue
                while (r, c) in grid:
                    c += 1
                rowspan, colspan = self._span(cell, "rowspan"), self._span(cell, "colspan")
                spanned = {(r + dr, c + dc): "" for dr in range(rowspan) for dc in range(colspan)}
                grid |= spanned | {(r, c): _node_text(cell)}
                c += colspan
        if not grid:
            return
        width = max(c for _, c in grid) + 1
        self.blocks.append(("table", [[grid.get((r, c), "") for c in range(width)] for r in range(len(rows))]))

    def walk(self, node: _Node) -> None:
        """Walk a subtree, emitting headings, lists, tables, code and paragraphs in document order."""
        for child in node.children:
            if isinstance(child, str):
                self.inline.append(child)
                continue
            tag = child.tag
            if _hidden(child):
                continue
            if tag in _HEADINGS:
                self.flush()
                text = _node_text(child)
                if text:
                    self.blocks.append(("heading", _HEADINGS[tag], text))
            elif tag in _LISTS:
                self.flush()
                self._list(child, 0)
            elif tag == "table":
                self.flush()
                self._table(child)
            elif tag == "pre":
                self.flush()
                code = "\n".join(line.rstrip() for line in _raw_text(child).strip("\n").splitlines())
                if code.strip():
                    self.blocks.append(("code", code))
            elif tag == "img":
                self.images += 1
            elif tag == "br":
                self.inline.append(" ")
            elif tag in _BLOCKS:
                self.flush()
                self.walk(child)
                self.flush()
            else:
                self.walk(child)


def html_blocks(html: str) -> list[Block]:
    """Blocks of an HTML document; head, scripts, styles and hidden elements are excluded."""
    builder = _TreeBuilder()
    builder.feed(html)
    builder.close()
    walker = _HtmlWalker()
    walker.walk(builder.root)
    walker.flush()
    return walker.blocks


def decode_html(raw: bytes) -> str:
    """Decode HTML bytes by BOM, then a declared charset or XML encoding, then UTF-8."""
    for bom, encoding in ((b"\xef\xbb\xbf", "utf-8-sig"), (b"\xff\xfe", "utf-16"), (b"\xfe\xff", "utf-16")):
        if raw.startswith(bom):
            return raw.decode(encoding, errors="replace")
    head = raw[:4096]
    match = re.search(rb"""<meta[^>]+charset\s*=\s*["']?([\w.:-]+)""", head, re.IGNORECASE) or re.search(
        rb"""<\?xml[^>]+encoding\s*=\s*["']([\w.:-]+)""", head, re.IGNORECASE
    )
    encoding = match.group(1).decode("ascii") if match else "utf-8"
    try:
        return raw.decode(encoding, errors="replace")
    except LookupError:
        return raw.decode("utf-8", errors="replace")


def html_file_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """Blocks of an HTML file."""
    raw = Path(source).read_bytes() if isinstance(source, (str, Path)) else source.read()
    return html_blocks(decode_html(raw))


# ---------------------------------------------------------------------------------------------
# EPUB (stdlib zipfile + OPF spine)
# ---------------------------------------------------------------------------------------------

_CONTAINER_NS = "{urn:oasis:names:tc:opendocument:xmlns:container}"
_OPF_NS = "{http://www.idpf.org/2007/opf}"
_HTML_MEDIA = {"application/xhtml+xml", "text/html"}


def epub_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """Blocks of every spine document in spine order, each walked as HTML."""
    out: list[Block] = []
    with zipfile.ZipFile(source) as archive:
        container = ET.fromstring(archive.read("META-INF/container.xml"))
        rootfile = container.find(f".//{_CONTAINER_NS}rootfile")
        if rootfile is None or not rootfile.get("full-path"):
            raise ValueError("EPUB container.xml names no rootfile")
        opf_path = rootfile.get("full-path", "")
        package = ET.fromstring(archive.read(opf_path))
        base = posixpath.dirname(opf_path)
        manifest = {
            item.get("id"): (item.get("href", ""), item.get("media-type", ""))
            for item in package.iter(f"{_OPF_NS}item")
        }
        names = set(archive.namelist())
        for itemref in package.iter(f"{_OPF_NS}itemref"):
            href, media = manifest.get(itemref.get("idref"), ("", ""))
            if media not in _HTML_MEDIA:
                continue
            member = posixpath.normpath(posixpath.join(base, unquote(href.split("#", 1)[0])))
            if member not in names:
                print(f"warning: spine item {member} is missing from the archive", file=sys.stderr)
                continue
            out += html_blocks(decode_html(archive.read(member)))
    return out
