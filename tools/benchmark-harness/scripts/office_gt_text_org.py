"""Org-mode reader for office_gt: a line-based parser into blocks.

orgparse (BSD) only splits a file into headline nodes and their raw bodies, so lists, tables and
blocks would still need parsing; this module parses the whole syntax subset itself.
"""

from __future__ import annotations

import re
import textwrap
from typing import IO, TYPE_CHECKING

from office_gt_blocks import Block, collapse, inline_math, paragraph_blocks
from office_gt_markup import html_blocks
from office_gt_text_common import decode_text, read_bytes

if TYPE_CHECKING:
    from pathlib import Path

_HEADLINE = re.compile(r"^(\*+)\s+(.*?)\s*$")
_TODO = re.compile(r"^(?:TODO|DONE|NEXT|WAITING|CANCELLED|CANCELED)\s+")
_PRIORITY = re.compile(r"^\[#[A-Za-z0-9]\]\s*")
_TAGS = re.compile(r"\s+:[\w@#%:]+:\s*$")
_KEYWORD = re.compile(r"^\s*#\+(\w+)(?:\[[^\]]*\])?:\s?(.*)$")
_BLOCK_BEGIN = re.compile(r"^\s*#\+begin_(\w+)\b\s*(.*)$", re.IGNORECASE)
_DRAWER = re.compile(r"^\s*:[\w-]+:\s*$")
_PLANNING = re.compile(r"^\s*(?:SCHEDULED|DEADLINE|CLOSED):")
_ITEM = re.compile(r"^(\s*)([-+]|(?<=\s)\*|\d+[.)]|[A-Za-z][.)])\s+(.*)$")
_CHECKBOX = re.compile(r"^\[[ X\-]\]\s+")
_FOOTNOTE_DEF = re.compile(r"^\[fn:([\w-]+)\]\s*(.*)$")
_FOOTNOTE_REF = re.compile(r"\[fn:[\w-]*(?::[^\]]*)?\]")
_LINK = re.compile(r"\[\[([^\]]+)\](?:\[([^\]]*)\])?\]")
_EMPHASIS = re.compile(r"(^|[\s\-({'\"/])([*/_+])(\S|\S.*?\S)\2(?=[\s\-.,:!?;'\")}\]/]|$)")
_VERBATIM = re.compile(r"(?<![^\s\-({'\"])([=~])(\S|\S.*?\S)\1(?=[\s\-.,:!?;'\")}\]]|$)")
_INLINE_MATH = re.compile(
    r"\\\((.+?)\\\)|\\\[(.+?)\\\]|(?<![^\s(\[\"'])\$([^\s$.,;](?:[^$]*?[^\s$.,])?)\$(?=[\s.,;:!?'\")\]]|$)"
)
_RULE = re.compile(r"^\s*-{5,}\s*$")


def _plain(text: str) -> str:
    """Org inline markup reduced to the text a reader sees."""
    text = _FOOTNOTE_REF.sub("", text)
    text = _LINK.sub(lambda m: m.group(2) if m.group(2) is not None else m.group(1), text)
    previous = None
    while previous != text:
        previous, text = text, _EMPHASIS.sub(r"\1\3", text)
    return text


def _inline(text: str) -> str:
    """Plain text with verbatim `=..=`/`~..~` spans kept literally and math fragments as inline math."""
    out, last = [], 0
    for match in _VERBATIM.finditer(text):
        out += [_math(text[last : match.start()]), match.group(2)]
        last = match.end()
    out.append(_math(text[last:]))
    return collapse("".join(out))


def _math(text: str) -> str:
    r"""Plain text with `\(..\)`, `\[..\]` and `$..$` fragments as inline math."""
    out, last = [], 0
    for match in _INLINE_MATH.finditer(text):
        latex = next(group for group in match.groups() if group is not None)
        out += [_plain(text[last : match.start()]), inline_math(latex, latex)]
        last = match.end()
    out.append(_plain(text[last:]))
    return "".join(out)


def _headline_text(text: str) -> str:
    text = _PRIORITY.sub("", _TODO.sub("", text))
    return _inline(_TAGS.sub("", text))


class _OrgParser:
    def __init__(self, lines: list[str]) -> None:
        self.lines = lines
        self.pos = 0
        self.blocks: list[Block] = []
        self.notes: list[Block] = []
        self.shift = 0
        self.paragraph: list[str] = []
        self.list_columns: list[int] = []
        self.after_blank = True

    def flush(self) -> None:
        if self.paragraph:
            self.blocks += paragraph_blocks(_inline(" ".join(self.paragraph)))
        self.paragraph = []

    def end_list(self) -> None:
        self.list_columns = []

    def parse(self) -> list[Block]:
        while self.pos < len(self.lines):
            line = self.lines[self.pos]
            self.after_blank = self.pos == 0 or not self.lines[self.pos - 1].strip()
            self.pos += 1
            self.line(line)
        self.flush()
        return self.blocks + self.notes

    def line(self, line: str) -> None:
        if not line.strip():
            self.flush()
            return
        headline = _HEADLINE.match(line)
        if headline:
            self.flush()
            self.end_list()
            self.blocks.append(
                ("heading", min(len(headline.group(1)) + self.shift, 6), _headline_text(headline.group(2)))
            )
            return
        if self.special(line):
            return
        if self.list_columns and self.continuation(line):
            return
        item = _ITEM.match(line)
        if item and not _RULE.match(line):
            self.flush()
            self.item(len(item.group(1)), item.group(2), item.group(3))
            return
        if self.paragraph == [] and self.list_columns and len(line) - len(line.lstrip()) == 0:
            self.end_list()
        footnote = _FOOTNOTE_DEF.match(line)
        if footnote:
            self.flush()
            self.notes += paragraph_blocks(_inline(footnote.group(2)))
            return
        if not _RULE.match(line):
            self.paragraph.append(re.sub(r"\\\\$", "", line.strip()))

    def special(self, line: str) -> bool:
        """Handle keywords, blocks, drawers, planning lines, comments and tables; False for other lines."""
        stripped = line.strip()
        begin = _BLOCK_BEGIN.match(line)
        if begin:
            self.flush()
            self.block(begin.group(1).lower(), begin.group(2))
            return True
        keyword = _KEYWORD.match(line)
        if keyword:
            self.keyword(keyword.group(1).lower(), keyword.group(2))
            return True
        if stripped == "#" or stripped.startswith("# ") or _PLANNING.match(line):
            return True
        if _DRAWER.match(line) and stripped.upper() != ":END:":
            self.skip_drawer()
            return True
        if stripped.startswith("|"):
            self.flush()
            self.end_list()
            self.table(line)
            return True
        return False

    def keyword(self, name: str, value: str) -> None:
        if name == "title" and value.strip():
            self.flush()
            self.blocks.append(("heading", 1, _inline(value)))
            self.shift = 1
        elif name == "caption" and value.strip():
            self.flush()
            self.blocks += paragraph_blocks(_inline(value))

    def skip_drawer(self) -> None:
        while self.pos < len(self.lines):
            line = self.lines[self.pos]
            self.pos += 1
            if line.strip().upper() == ":END:":
                return

    def block_lines(self, kind: str) -> list[str]:
        end = re.compile(rf"^\s*#\+end_{re.escape(kind)}\b", re.IGNORECASE)
        body = []
        while self.pos < len(self.lines) and not end.match(self.lines[self.pos]):
            body.append(self.lines[self.pos])
            self.pos += 1
        self.pos += 1
        return body

    def block(self, kind: str, arguments: str) -> None:
        body = self.block_lines(kind)
        if kind in {"src", "example", "fixed"}:
            text = textwrap.dedent("\n".join(body)).strip("\n")
            if text.strip():
                self.blocks.append(("code", text))
        elif kind == "export":
            if arguments.split()[:1] == ["html"]:
                self.blocks += html_blocks("\n".join(body))
        elif kind == "verse":
            for line in body:
                self.blocks += paragraph_blocks(_inline(line))
        elif kind != "comment":
            inner = _OrgParser(body)
            inner.shift = self.shift
            self.blocks += inner.parse()

    def table(self, first: str) -> None:
        rows = []
        line = first
        while True:
            cells = line.strip().strip("|").split("|")
            if not re.fullmatch(r"[-+:|\s]*", line.strip()):
                rows.append([_inline(cell) for cell in cells])
            if self.pos >= len(self.lines) or not self.lines[self.pos].strip().startswith("|"):
                break
            line = self.lines[self.pos]
            self.pos += 1
        if rows:
            self.blocks.append(("table", rows))

    def item(self, column: int, marker: str, text: str) -> None:
        while self.list_columns and column < self.list_columns[-1]:
            self.list_columns.pop()
        if not self.list_columns or column > self.list_columns[-1]:
            self.list_columns.append(column)
        depth = len(self.list_columns) - 1
        text = _CHECKBOX.sub("", text)
        text = re.sub(r"\s+::(\s+|$)", ": ", text, count=1) if marker in "-+*" else text
        if marker in "-+*":
            self.blocks.append(("item", depth, False, _inline(text)))
            return
        number = int(marker[:-1]) if marker[:-1].isdigit() else None
        self.blocks.append(("item", depth, True, _inline(text), marker, number))

    def continuation(self, line: str) -> bool:
        """Append an indented line to the current item (or as a nested paragraph after a blank)."""
        indent = len(line) - len(line.lstrip())
        if indent <= self.list_columns[-1] or _ITEM.match(line):
            return False
        last = self.blocks[-1] if self.blocks else None
        depth = len(self.list_columns) - 1
        if last is not None and last[0] == "item" and not self.paragraph and not self.after_blank:
            self.blocks[-1] = (*last[:3], collapse(f"{last[3]} {_inline(line)}"), *last[4:])
            return True
        if last is not None and last[0] == "sub" and last[2][0] == "para" and not self.after_blank:
            self.blocks[-1] = ("sub", last[1], ("para", collapse(f"{last[2][1]} {_inline(line)}")))
            return True
        self.blocks += [("sub", depth, block) for block in paragraph_blocks(_inline(line))]
        return True


def org_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """Blocks of an Org document.

    `#+TITLE` is a level-1 heading and headlines nest below it (without TODO keywords, priorities or
    tags); `#+CAPTION` is a paragraph; other keywords, comments, drawers and planning lines are
    excluded. Lists, pipe tables (rule rows dropped), source and example blocks (as code), quote and
    verse blocks, HTML export blocks and inline math are kept; links show their description and
    footnote definitions follow the body.
    """
    text = decode_text(read_bytes(source))
    return _OrgParser(text.splitlines()).parse()
