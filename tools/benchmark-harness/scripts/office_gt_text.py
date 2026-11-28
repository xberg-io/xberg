"""csv/tsv, xls, ipynb and markdown readers for office_gt, plus the dispatch for every text-format reader.

`EXTRACTORS` maps a fixture `file_type` to its `ground_truth.source` name and reader; office_gt merges
it into its own dispatch. The RTF, XML (OPML, DocBook, JATS, FictionBook), reStructuredText, Org,
LaTeX and Word 97-2003 readers live in the office_gt_text_* modules.
"""

from __future__ import annotations

import csv
import datetime as dt
import io
import json
import re
from typing import IO, TYPE_CHECKING, Any

from office_gt_blocks import SECTION_HEADING_LEVEL, Block, collapse, inline_math, paragraph_blocks, trim_grid
from office_gt_markup import html_blocks
from office_gt_text_common import decode_text, read_bytes
from office_gt_text_doc import doc_blocks
from office_gt_text_latex import latex_blocks
from office_gt_text_org import org_blocks
from office_gt_text_rst import rst_blocks
from office_gt_text_rtf import rtf_blocks
from office_gt_text_xml import docbook_blocks, fb2_blocks, jats_blocks, opml_blocks

if TYPE_CHECKING:
    from collections.abc import Callable
    from pathlib import Path


# ---------------------------------------------------------------------------------------------
# CSV / TSV (stdlib csv)
# ---------------------------------------------------------------------------------------------

_DELIMITERS = ",;\t|"


def _delimited_blocks(source: str | Path | IO[bytes], default: str) -> list[Block]:
    # Shift-JIS before cp1252: a Japanese CSV is valid cp1252 byte for byte, the reverse rarely holds. ~keep
    text = decode_text(read_bytes(source), ("cp932", "cp1252"))
    sample = text[:16384]
    try:
        dialect: Any = csv.Sniffer().sniff(sample, delimiters=_DELIMITERS)
    except csv.Error:
        dialect = csv.excel_tab if default == "\t" else csv.excel
    rows = [[collapse(cell) for cell in row] for row in csv.reader(io.StringIO(text, newline=""), dialect)]
    rows = [row for row in rows if any(row)]
    return [("table", rows)] if rows else []


def csv_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """One table whose header is the first row; the delimiter is sniffed among `,;<tab>|`."""
    return _delimited_blocks(source, ",")


def tsv_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """A tab-separated file as one table, tab assumed unless the sniffer finds another delimiter."""
    return _delimited_blocks(source, "\t")


# ---------------------------------------------------------------------------------------------
# XLS (xlrd)
# ---------------------------------------------------------------------------------------------


def _number(value: float) -> str:
    if isinstance(value, float) and value.is_integer() and abs(value) < 1e15:
        return str(int(value))
    return format(value, ".15g")


def display_value(value: Any, cell_type: int, fmt_str: str, datemode: int) -> str:
    """A cell value as displayed: General numbers without a trailing `.0`, percent formats scaled by 100,
    date cells as ISO dates (with the time when it is not midnight), booleans as TRUE/FALSE and error
    cells as their Excel error text.
    """
    import xlrd

    if cell_type in (xlrd.XL_CELL_EMPTY, xlrd.XL_CELL_BLANK):
        return ""
    if cell_type == xlrd.XL_CELL_TEXT:
        return collapse(value)
    if cell_type == xlrd.XL_CELL_BOOLEAN:
        return "TRUE" if value else "FALSE"
    if cell_type == xlrd.XL_CELL_ERROR:
        return xlrd.error_text_from_code.get(value, "#ERR")
    if cell_type == xlrd.XL_CELL_DATE:
        try:
            stamp = xlrd.xldate_as_datetime(value, datemode)
        except (ValueError, OverflowError, xlrd.xldate.XLDateError):
            return _number(value)
        if value < 1:
            return stamp.time().isoformat()
        return stamp.date().isoformat() if stamp.time() == dt.time() else stamp.isoformat(sep=" ")
    if "%" in re.sub(r'"[^"]*"', "", fmt_str or ""):
        return _number(value * 100) + "%"
    return _number(value)


def _xls_cell(book: Any, cell: Any) -> str:
    fmt = book.format_map.get(book.xf_list[cell.xf_index].format_key) if cell.xf_index is not None else None
    return display_value(cell.value, cell.ctype, fmt.format_str if fmt else "", book.datemode)


def xls_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """Each visible worksheet as a heading plus a table of its used range of displayed values."""
    import xlrd

    book = xlrd.open_workbook(file_contents=read_bytes(source), formatting_info=True, on_demand=True)
    out: list[Block] = []
    try:
        for index in range(book.nsheets):
            sheet = book.sheet_by_index(index)
            if sheet.visibility != 0:
                continue
            rows = [[_xls_cell(book, sheet.cell(r, c)) for c in range(sheet.ncols)] for r in range(sheet.nrows)]
            out.append(("heading", SECTION_HEADING_LEVEL, sheet.name))
            grid = trim_grid(rows)
            if grid:
                out.append(("table", grid))
            book.unload_sheet(index)
    finally:
        book.release_resources()
    return out


# ---------------------------------------------------------------------------------------------
# Markdown (markdown-it-py, CommonMark + GFM tables + dollar math)
# ---------------------------------------------------------------------------------------------


def _markdown_parser():
    from markdown_it import MarkdownIt
    from mdit_py_plugins.dollarmath import dollarmath_plugin
    from mdit_py_plugins.front_matter import front_matter_plugin

    return MarkdownIt("commonmark").enable(["table", "strikethrough"]).use(front_matter_plugin).use(dollarmath_plugin)


class _MarkdownWalker:
    def __init__(self) -> None:
        self.blocks: list[Block] = []

    def inline(self, node: Any, images: list[int]) -> str:
        out: list[str] = []
        for child in node.children:
            kind = child.type
            if kind in {"text", "code_inline"}:
                out.append(child.content)
            elif kind in {"softbreak", "hardbreak"}:
                out.append(" ")
            elif kind == "image":
                images[0] += 1
            elif kind == "math_inline":
                out.append(inline_math(child.content, child.content))
            elif kind == "html_inline":
                continue
            else:
                out.append(self.inline(child, images))
        return "".join(out)

    def text_of(self, node: Any) -> tuple[str, int]:
        """(text, image count) of a paragraph, heading or table cell."""
        images = [0]
        parts = [self.inline(child, images) for child in node.children if child.type == "inline"]
        return collapse(" ".join(parts)), images[0]

    def emit(self, block: Block, depth: int | None) -> None:
        self.blocks.append(block if depth is None else ("sub", depth, block))

    def walk(self, nodes: list[Any], depth: int | None = None) -> None:
        for node in nodes:
            self.node(node, depth)

    def node(self, node: Any, depth: int | None) -> None:
        kind = node.type
        if kind == "heading":
            text, images = self.text_of(node)
            self.emit(("heading", int(node.tag[1]), text), depth)
            for _ in range(images):
                self.emit(("image",), depth)
        elif kind == "paragraph":
            text, images = self.text_of(node)
            for block in paragraph_blocks(text):
                self.emit(block, depth)
            for _ in range(images):
                self.emit(("image",), depth)
        elif kind in {"bullet_list", "ordered_list"}:
            self.list(node, 0 if depth is None else depth + 1)
        elif kind in {"fence", "code_block"}:
            self.emit(("code", node.content.rstrip("\n")), depth)
        elif kind in {"math_block", "math_block_label"}:
            self.emit(("math", node.content.strip(), node.content.strip()), depth)
        elif kind == "table":
            self.emit(("table", self.table(node)), depth)
        elif kind == "html_block":
            for block in html_blocks(node.content):
                self.emit(block, depth)
        elif kind == "blockquote":
            self.walk(node.children, depth)

    def list(self, node: Any, depth: int) -> None:
        ordered = node.type == "ordered_list"
        number = int(node.attrs.get("start", 1)) if ordered else None
        for item in node.children:
            children = list(item.children)
            text = ""
            if children and children[0].type == "paragraph":
                text, images = self.text_of(children.pop(0))
                children = [("image",)] * images + children
            self.blocks.append(("item", depth, ordered, text, None, number))
            for child in children:
                if isinstance(child, tuple):
                    self.blocks.append(("sub", depth, child))
                else:
                    self.node(child, depth)
            number = number + 1 if number is not None else None

    def table(self, node: Any) -> list[list[str]]:
        rows: list[list[str]] = []
        for section in node.children:
            for row in section.children:
                rows.append([self.text_of(cell)[0] for cell in row.children])
        return rows


def markdown_text_blocks(text: str) -> list[Block]:
    """Blocks of CommonMark text with GFM tables and `$`/`$$` math; YAML front matter is excluded."""
    from markdown_it.tree import SyntaxTreeNode

    walker = _MarkdownWalker()
    walker.walk(SyntaxTreeNode(_markdown_parser().parse(text)).children)
    return walker.blocks


def markdown_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """Blocks of a markdown file."""
    return markdown_text_blocks(decode_text(read_bytes(source)))


# ---------------------------------------------------------------------------------------------
# Jupyter notebooks (stdlib json)
# ---------------------------------------------------------------------------------------------

# The representation Jupyter renders when an output offers several; scripts are never shown as text. ~keep
_MIME_ORDER = (
    "text/html",
    "text/markdown",
    "text/latex",
    "image/svg+xml",
    "image/png",
    "image/jpeg",
    "image/gif",
    "application/pdf",
    "text/plain",
)
_ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
_LATEX_DELIMITERS = re.compile(r"^\s*(?:\$\$(.*)\$\$|\\\[(.*)\\\]|\$(.*)\$)\s*$", re.DOTALL)


def _joined(value: Any) -> str:
    return "".join(value) if isinstance(value, list) else str(value or "")


def _rich_output_blocks(data: dict[str, Any]) -> list[Block]:
    mime = next((name for name in _MIME_ORDER if name in data), None)
    if mime is None:
        return []
    value = _joined(data[mime])
    if mime == "text/html":
        blocks = html_blocks(value)
        # Jupyter typesets a delimited formula in HTML output with MathJax. ~keep
        match = _LATEX_DELIMITERS.match(blocks[0][1]) if blocks == [("para", blocks[0][-1])] else None
        if match is None:
            return blocks
        latex = next(group for group in match.groups() if group is not None).strip()
        return [("math", latex, collapse(_joined(data.get("text/plain"))) or latex)]
    if mime == "text/markdown":
        return markdown_text_blocks(value)
    if mime == "text/latex":
        match = _LATEX_DELIMITERS.match(value)
        latex = next((group for group in match.groups() if group is not None), value) if match else value
        plain = _joined(data.get("text/plain")) or latex
        return [("math", latex.strip(), plain.strip())]
    if mime.startswith(("image/", "application/pdf")):
        return [("image",)]
    return [("code", value.rstrip("\n"))] if value.strip() else []


def _output_blocks(output: dict[str, Any]) -> list[Block]:
    kind = output.get("output_type")
    if kind == "stream":
        text = _joined(output.get("text")).rstrip("\n")
        return [("code", text)] if text.strip() else []
    if kind == "error":
        text = _ANSI.sub("", "\n".join(output.get("traceback") or [])).rstrip("\n")
        return [("code", text)] if text.strip() else []
    if kind in {"execute_result", "display_data"}:
        return _rich_output_blocks(output.get("data") or {})
    return []


def ipynb_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """Markdown cells as markdown, code cells and their outputs in notebook order.

    Code sources, stream output, plain-text results and error tracebacks (ANSI colour stripped) are
    code blocks, as a notebook shows them in monospace; a rich output contributes the one representation
    Jupyter renders (HTML, markdown, LaTeX, then images, then plain text). Raw cells and cell metadata
    are not displayed and are excluded.
    """
    notebook = json.loads(decode_text(read_bytes(source)))
    out: list[Block] = []
    for cell in notebook.get("cells") or []:
        text = _joined(cell.get("source"))
        kind = cell.get("cell_type")
        if kind == "markdown":
            out += markdown_text_blocks(text)
        elif kind == "code":
            if text.strip():
                out.append(("code", text.rstrip("\n")))
            for output in cell.get("outputs") or []:
                out += _output_blocks(output)
    return out


# ---------------------------------------------------------------------------------------------
# Dispatch
# ---------------------------------------------------------------------------------------------

EXTRACTORS: dict[str, tuple[str, Callable[[Any], list[Block]]]] = {
    "csv": ("csv_module", csv_blocks),
    "tsv": ("csv_module", tsv_blocks),
    "xls": ("xlrd", xls_blocks),
    "ipynb": ("nbformat_json", ipynb_blocks),
    "md": ("markdown_it", markdown_blocks),
    "markdown": ("markdown_it", markdown_blocks),
    "rtf": ("rtf_tokenizer", rtf_blocks),
    "rst": ("docutils", rst_blocks),
    "opml": ("opml_xml", opml_blocks),
    "docbook": ("docbook_xml", docbook_blocks),
    "dbk": ("docbook_xml", docbook_blocks),
    "jats": ("jats_xml", jats_blocks),
    "fb2": ("fb2_xml", fb2_blocks),
    "org": ("org_parser", org_blocks),
    "latex": ("pylatexenc", latex_blocks),
    "tex": ("pylatexenc", latex_blocks),
    "doc": ("olefile_piece_table", doc_blocks),
}
