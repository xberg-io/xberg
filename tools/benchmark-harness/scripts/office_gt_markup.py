"""html and epub readers for office_gt: stdlib html.parser and zipfile walks into blocks."""

from __future__ import annotations

import posixpath
import re
import sys
import zipfile
from dataclasses import dataclass, field
from html.parser import HTMLParser
from pathlib import Path
from typing import IO, TYPE_CHECKING
from urllib.parse import unquote
from xml.etree import ElementTree as ET

from office_gt_blocks import Block, alpha, collapse, inline_math, paragraph_blocks, roman
from office_gt_math import mathml_is_block, mathml_to_latex

if TYPE_CHECKING:
    from collections.abc import Iterator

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


def _math(node: _Node) -> str:
    return inline_math(*mathml_to_latex(node))


def _html_text(node: _Node, out: list[str], skip_lists: bool = False) -> None:
    for child in node.children:
        if isinstance(child, str):
            out.append(child)
        elif _hidden(child) or (skip_lists and child.tag in _LISTS):
            continue
        elif child.tag == "br":
            out.append(" ")
        elif child.tag.rsplit(":", 1)[-1] == "math":
            out.append(f" {_math(child)} ")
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


def _ordinal(value: int, kind: str) -> str:
    """An `<ol type>` number: 1, a, A, i or I."""
    if kind in {"a", "A"}:
        text = alpha(value)
        return text.upper() if kind == "A" else text
    if kind in {"i", "I"}:
        text = roman(value)
        return text.upper() if kind == "I" else text
    return str(value)


def _main_region(node: _Node) -> _Node | None:
    """The page's `<main>` (or `role="main"`) element: the article without site navigation around it."""
    for child in node.children:
        if isinstance(child, str) or _hidden(child):
            continue
        if child.tag == "main" or child.attrs.get("role") == "main":
            return child
        found = _main_region(child)
        if found is not None:
            return found
    return None


class _HtmlWalker:
    """Turns a DOM into blocks: inline runs become paragraphs, block elements break them."""

    def __init__(self, list_depth: int = 0) -> None:
        self.blocks: list[Block] = []
        self.inline: list[str] = []
        self.images = 0
        self.list_depth = list_depth

    def flush(self) -> None:
        """Emit buffered inline text as a paragraph, then any images seen inside it."""
        text = collapse("".join(self.inline))
        self.inline = []
        self.blocks += paragraph_blocks(text)
        self.blocks += [("image",)] * self.images
        self.images = 0

    def _list(self, node: _Node, depth: int) -> None:
        """List items with their HTML numbers (`start`, `type`, `value`); blocks inside an item nest under it."""
        ordered = node.tag == "ol"
        kind = node.attrs.get("type", "1")
        start = node.attrs.get("start", "1").strip()
        counter = (int(start) if start.lstrip("-").isdigit() else 1) - 1
        for child in node.children:
            if isinstance(child, str) or _hidden(child):
                continue
            if child.tag in _LISTS:
                self._list(child, depth + 1)
                continue
            value = child.attrs.get("value", "").strip()
            counter = int(value) if value.lstrip("-").isdigit() else counter + 1
            inner = _HtmlWalker(list_depth=depth + 1)
            inner.walk(child)
            inner.flush()
            content = inner.blocks
            text = content[0][1] if content and content[0][0] == "para" else ""
            content = content[1:] if text else content
            if ordered:
                self.blocks.append(("item", depth, True, text, f"{_ordinal(counter, kind)}.", counter))
            elif text or content:
                self.blocks.append(("item", depth, False, text))
            self.blocks += [block if block[0] in {"item", "sub"} else ("sub", depth, block) for block in content]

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
                self._list(child, self.list_depth)
            elif tag.rsplit(":", 1)[-1] == "math" and mathml_is_block(child):
                self.flush()
                self.blocks.append(("math", *mathml_to_latex(child)))
            elif tag.rsplit(":", 1)[-1] == "math":
                self.inline.append(f" {_math(child)} ")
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
    walker.walk(_main_region(builder.root) or builder.root)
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
            if itemref.get("linear", "yes") == "no":
                continue
            href, media = manifest.get(itemref.get("idref"), ("", ""))
            if media not in _HTML_MEDIA:
                continue
            member = posixpath.normpath(posixpath.join(base, unquote(href.split("#", 1)[0])))
            if member not in names:
                print(f"warning: spine item {member} is missing from the archive", file=sys.stderr)
                continue
            out += html_blocks(decode_html(archive.read(member)))
    return out
