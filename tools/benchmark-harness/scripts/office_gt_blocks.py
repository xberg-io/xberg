"""Block model and markdown/plaintext rendering shared by the office_gt readers."""

from __future__ import annotations

import re
from dataclasses import dataclass, field
from typing import Any

# A block is one of:
#   ("heading", level, text) | ("para", text) | ("table", rows) | ("image",) | ("code", text)
#   ("item", depth, ordered, text[, label[, number]])
#       label: the marker a reader displays ("3.", "a)", "iv."), number: its numeric value
#   ("sub", depth, block): a block nested inside the last list item at `depth`
#   ("math", latex, plain): display math
# Text may hold inline math made by `inline_math`.
Block = tuple

# Slide titles and sheet names stay level-2 headings, the convention the existing pptx and xlsx ground
# truth uses, so a rewrite changes content rather than heading levels. ~keep
SECTION_HEADING_LEVEL = 2

_MATH_OPEN, _MATH_SEP, _MATH_CLOSE = "\x01", "\x02", "\x03"
_MATH_SPAN = re.compile("\x01([^\x02\x03]*)\x02([^\x03]*)\x03")


def collapse(text: str) -> str:
    return " ".join(text.split())


def inline_math(latex: str, plain: str) -> str:
    """Inline math inside block text: `$latex$` in markdown, `plain` in plaintext."""
    return f"{_MATH_OPEN}{collapse(latex)}{_MATH_SEP}{collapse(plain)}{_MATH_CLOSE}"


def only_math(text: str) -> list[tuple[str, str]] | None:
    """The (latex, plain) spans when `text` holds nothing but inline math, else None."""
    spans = _MATH_SPAN.findall(text)
    return spans if spans and not _MATH_SPAN.sub("", text).strip() else None


def plain_text(text: str) -> str:
    """Block text with inline math replaced by its plaintext."""
    return collapse(_MATH_SPAN.sub(lambda m: f" {m.group(2)} ", text))


# ---------------------------------------------------------------------------------------------
# Rendering
# ---------------------------------------------------------------------------------------------

_INLINE_SPECIAL = re.compile(r"([\\`*_\[\]<>$~|#&])")
_ORDERED_START = re.compile(r"^(\d{1,9})([.)])")


def escape_inline(text: str) -> str:
    """Backslash-escape characters that CommonMark/GFM (with math) would read as markup."""
    return _INLINE_SPECIAL.sub(r"\\\1", text)


def escape_block(text: str) -> str:
    """Escape inline markup plus a leading list or thematic-break marker."""
    text = escape_inline(text)
    if text.startswith(("-", "+")):
        return "\\" + text
    return _ORDERED_START.sub(r"\1\\\2", text, count=1)


def _markdown_text(text: str, *, block_start: bool = False, cell: bool = False) -> str:
    """Escape block text and write its inline math as `$latex$`."""
    parts, last = [], 0
    for match in _MATH_SPAN.finditer(text):
        parts.append(("text", text[last : match.start()]))
        parts.append(("math", match.group(1)))
        last = match.end()
    parts.append(("text", text[last:]))
    out = []
    for index, (kind, value) in enumerate(parts):
        if kind == "math":
            latex = value.replace("\\|", "\\Vert ").replace("|", "\\vert ") if cell else value
            out.append(f"${latex.strip()}$" if latex.strip() else "")
        elif block_start and index == 0:
            out.append(escape_block(value))
        else:
            out.append(escape_inline(value))
    return "".join(out)


def _grouped(blocks: list[Block]) -> list[list[Block]]:
    groups: list[list[Block]] = []
    for block in blocks:
        listy = block[0] in {"item", "sub"}
        if listy and groups and groups[-1][0][0] == "item":
            groups[-1].append(block)
        elif block[0] == "sub":
            groups.append([block[2]])
        else:
            groups.append([block])
    return groups


def _item(block: Block) -> tuple[int, bool, str, str | None, int | None]:
    padded = (*block[1:], None, None)
    return padded[0], padded[1], padded[2], padded[3], padded[4]


def _list_lines(group: list[Block]) -> list[tuple[int, str | None, str, Block]]:
    """(indent, marker, text, block) per entry; a nested entry's indent is its item's content column.

    Items carry no marker (`None`) when they are `sub` blocks. Ordered markers use the item's number
    when the reader knows it and a running count otherwise.
    """
    lines: list[tuple[int, str | None, str, Block]] = []
    columns: list[int] = []
    counters: list[list] = []
    for block in group:
        if block[0] == "sub":
            depth = min(block[1], len(columns) - 1)
            lines.append((columns[depth] if depth >= 0 else 0, None, "", block[2]))
            continue
        depth, ordered, text, _label, number = _item(block)
        depth = min(depth, len(columns))
        del columns[depth:]
        del counters[depth + 1 :]
        if len(counters) == depth:
            counters.append([ordered, 0])
        elif counters[depth][0] != ordered:
            counters[depth] = [ordered, 0]
        counters[depth][1] = number if number is not None else counters[depth][1] + 1
        indent = columns[depth - 1] if depth else 0
        marker = f"{counters[depth][1]}." if ordered else "-"
        lines.append((indent, marker, text, block))
        columns.append(indent + len(marker) + 1)
    return lines


def _table_grid(rows: list[list[str]]) -> list[list[str]]:
    width = max((len(row) for row in rows), default=0)
    return [[collapse(cell) for cell in row] + [""] * (width - len(row)) for row in rows]


def _fence(text: str) -> str:
    longest = max((len(run) for run in re.findall(r"`+", text)), default=0)
    return "`" * max(3, longest + 1)


def _render_list_markdown(group: list[Block]) -> str:
    out: list[str] = []
    for indent, marker, text, block in _list_lines(group):
        if marker is not None:
            out.append(f"{' ' * indent}{marker} {_markdown_text(text, block_start=True)}".rstrip())
            continue
        nested = _render_block_markdown(block)
        if nested:
            if out and out[-1]:
                out.append("")
            out += [f"{' ' * indent}{line}" if line else "" for line in nested.split("\n")]
            out.append("")
    while out and not out[-1]:
        out.pop()
    return "\n".join(out)


def _render_block_markdown(block: Block) -> str:
    kind = block[0]
    if kind == "heading":
        return f"{'#' * block[1]} {_markdown_text(block[2])}"
    if kind == "para":
        return _markdown_text(block[1], block_start=True)
    if kind == "table":
        grid = _table_grid(block[1])
        if not grid or not grid[0] or not any(cell for row in grid for cell in row):
            return ""
        escaped = [[_markdown_text(cell, cell=True) for cell in row] for row in grid]
        lines = ["| " + " | ".join(escaped[0]) + " |", "| " + " | ".join(["---"] * len(escaped[0])) + " |"]
        lines += ["| " + " | ".join(row) + " |" for row in escaped[1:]]
        return "\n".join(lines)
    if kind == "image":
        return "![](image)"
    if kind == "code":
        fence = _fence(block[1])
        return f"{fence}\n{block[1]}\n{fence}"
    if kind == "math":
        latex = collapse(block[1])
        return f"$${latex}$$" if latex else ""
    return ""


def render_markdown(blocks: list[Block]) -> str:
    """Render blocks as GFM in the scorer's conventions."""
    parts: list[str] = []
    for group in _grouped(blocks):
        rendered = _render_list_markdown(group) if group[0][0] == "item" else _render_block_markdown(group[0])
        if rendered:
            parts.append(rendered)
    return "\n\n".join(parts) + "\n" if parts else ""


def _render_block_text(block: Block) -> list[str]:
    kind = block[0]
    if kind == "heading":
        return [plain_text(block[2])]
    if kind == "para":
        return [plain_text(block[1])]
    if kind == "table":
        return [" ".join(plain_text(cell) for cell in row if cell) for row in _table_grid(block[1])]
    if kind == "code":
        return block[1].splitlines()
    if kind == "math":
        return [collapse(block[2])]
    return []


def render_text(blocks: list[Block]) -> str:
    """Render blocks as plaintext: no markup, ordered items keep their label, table rows on one line."""
    lines: list[str] = []
    for group in _grouped(blocks):
        if group[0][0] != "item":
            lines += _render_block_text(group[0])
            continue
        for _, marker, text, block in _list_lines(group):
            if marker is None:
                lines += _render_block_text(block)
                continue
            label = _item(block)[3]
            if label:
                lines.append(f"{label} {plain_text(text)}")
            else:
                lines.append(f"{marker} {plain_text(text)}" if marker != "-" else plain_text(text))
    kept = [line.rstrip() for line in lines if line.strip()]
    return "\n".join(kept) + "\n" if kept else ""


def trim_grid(rows: list[list[str]]) -> list[list[str]]:
    """Cut a sheet's rows to the bounding box of its non-empty cells."""
    filled = [(r, c) for r, row in enumerate(rows) for c, cell in enumerate(row) if cell]
    if not filled:
        return []
    top, bottom = min(r for r, _ in filled), max(r for r, _ in filled)
    left, right = min(c for _, c in filled), max(c for _, c in filled)
    return [(row + [""] * (right + 1 - len(row)))[left : right + 1] for row in rows[top : bottom + 1]]


def paragraph_blocks(text: str) -> list[Block]:
    """A paragraph, or display math blocks when the paragraph holds nothing but math."""
    text = collapse(text)
    if not text:
        return []
    spans = only_math(text)
    if spans:
        return [("math", latex, plain) for latex, plain in spans]
    return [("para", text)]


@dataclass
class Inline:
    """Inline text, images and nested containers gathered while walking one paragraph."""

    text: list[str] = field(default_factory=list)
    images: int = 0
    images_before: int = 0
    boxes: list[Any] = field(default_factory=list)
    drawings: list[Any] = field(default_factory=list)


_ROMAN = [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl")]
_ROMAN += [(10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")]


def roman(number: int) -> str:
    """Lower-case roman numeral (the number itself outside 1..3999)."""
    if not 0 < number < 4000:
        return str(number)
    out = []
    for value, letters in _ROMAN:
        while number >= value:
            out.append(letters)
            number -= value
    return "".join(out)


def alpha(number: int) -> str:
    """Lower-case spreadsheet-style letters: 1 a, 26 z, 27 aa."""
    if number < 1:
        return str(number)
    out = ""
    while number:
        number, rest = divmod(number - 1, 26)
        out = chr(ord("a") + rest) + out
    return out
