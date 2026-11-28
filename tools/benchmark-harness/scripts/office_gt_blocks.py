"""Block model and markdown/plaintext rendering shared by the office_gt readers."""

from __future__ import annotations

import re
from dataclasses import dataclass, field
from typing import Any

# A block is one of:
#   ("heading", level, text) | ("para", text) | ("item", depth, ordered, text)
#   ("table", rows) | ("image",) | ("code", text)
Block = tuple

# Slide titles and sheet names stay level-2 headings, the convention the existing pptx and xlsx ground
# truth uses, so a rewrite changes content rather than heading levels. ~keep
SECTION_HEADING_LEVEL = 2


def collapse(text: str) -> str:
    return " ".join(text.split())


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
    if text[:1] in "-+":
        return "\\" + text
    return _ORDERED_START.sub(r"\1\\\2", text, count=1)


def _grouped(blocks: list[Block]) -> list[list[Block]]:
    groups: list[list[Block]] = []
    for block in blocks:
        if block[0] == "item" and groups and groups[-1][0][0] == "item":
            groups[-1].append(block)
        else:
            groups.append([block])
    return groups


def _list_lines(items: list[Block]) -> list[tuple[int, str, str]]:
    """(indent, marker, text) per item; a child's indent is its parent's content column."""
    lines: list[tuple[int, str, str]] = []
    columns: list[int] = []
    counters: list[list] = []
    for _, depth, ordered, text in items:
        depth = min(depth, len(columns))
        del columns[depth:]
        del counters[depth + 1 :]
        if len(counters) == depth:
            counters.append([ordered, 0])
        elif counters[depth][0] != ordered:
            counters[depth] = [ordered, 0]
        counters[depth][1] += 1
        indent = columns[depth - 1] if depth else 0
        marker = f"{counters[depth][1]}." if ordered else "-"
        lines.append((indent, marker, text))
        columns.append(indent + len(marker) + 1)
    return lines


def _table_grid(rows: list[list[str]]) -> list[list[str]]:
    width = max((len(row) for row in rows), default=0)
    return [[collapse(cell) for cell in row] + [""] * (width - len(row)) for row in rows]


def _fence(text: str) -> str:
    longest = max((len(run) for run in re.findall(r"`+", text)), default=0)
    return "`" * max(3, longest + 1)


def render_markdown(blocks: list[Block]) -> str:
    """Render blocks as GFM in the scorer's conventions."""
    parts: list[str] = []
    for group in _grouped(blocks):
        block = group[0]
        kind = block[0]
        if kind == "item":
            parts.append(
                "\n".join(f"{' ' * indent}{marker} {escape_block(text)}" for indent, marker, text in _list_lines(group))
            )
        elif kind == "heading":
            parts.append(f"{'#' * block[1]} {escape_inline(block[2])}")
        elif kind == "para":
            parts.append(escape_block(block[1]))
        elif kind == "table":
            grid = _table_grid(block[1])
            if not grid or not grid[0] or not any(cell for row in grid for cell in row):
                continue
            escaped = [[escape_inline(cell) for cell in row] for row in grid]
            lines = ["| " + " | ".join(escaped[0]) + " |", "| " + " | ".join(["---"] * len(escaped[0])) + " |"]
            lines += ["| " + " | ".join(row) + " |" for row in escaped[1:]]
            parts.append("\n".join(lines))
        elif kind == "image":
            parts.append("![](image)")
        elif kind == "code":
            fence = _fence(block[1])
            parts.append(f"{fence}\n{block[1]}\n{fence}")
    return "\n\n".join(parts) + "\n" if parts else ""


def render_text(blocks: list[Block]) -> str:
    """Render blocks as plaintext: no markup, ordered items keep their number, table rows on one line."""
    lines: list[str] = []
    for group in _grouped(blocks):
        block = group[0]
        kind = block[0]
        if kind == "item":
            lines += [f"{marker} {text}" if marker != "-" else text for _, marker, text in _list_lines(group)]
        elif kind == "heading":
            lines.append(block[2])
        elif kind == "para":
            lines.append(block[1])
        elif kind == "table":
            lines += [" ".join(cell for cell in row if cell) for row in _table_grid(block[1])]
        elif kind == "code":
            lines += block[1].splitlines()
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


@dataclass
class Inline:
    """Inline text, images and nested containers gathered while walking one paragraph."""

    text: list[str] = field(default_factory=list)
    images: int = 0
    boxes: list[Any] = field(default_factory=list)
    drawings: list[Any] = field(default_factory=list)
