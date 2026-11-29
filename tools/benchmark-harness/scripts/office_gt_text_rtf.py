r"""RTF reader for office_gt: a stdlib tokenizer and group walker into blocks.

Paragraphs end at `\par` (and `\sect`, `\page`, a backslash-newline). A paragraph is a heading when
it carries `\outlinelevelN` or a paragraph style named "heading N"; a list item when it carries a
`\listtext`/`\pntext` marker, or a hanging indent whose text opens with a bullet or number and a tab.
`\trowd`...`\cell`...`\row` rows build a table. Font tables, colour tables, stylesheets, document
info, headers and footers, field instructions and ignorable `\*` destinations are excluded; field
results are kept, hidden text (`\v`) is dropped, `\caps` text is upper-cased, every picture is an
image and footnotes follow the body as paragraphs.
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field
from typing import IO, TYPE_CHECKING, Any

from office_gt_blocks import Block, collapse
from office_gt_text_common import read_bytes

if TYPE_CHECKING:
    from pathlib import Path

_TOKEN = re.compile(
    rb"\\([a-zA-Z]{1,32})(-?\d{1,10})? ?|\\'([0-9a-fA-F]{2})|\\([^a-zA-Z'])|([{}])|[\r\n]+|([^\\{}\r\n]+)",
)

# Destinations whose content is not document text. ~keep
_SKIP = {
    "fonttbl", "colortbl", "stylesheet", "info", "header", "headerl", "headerr", "headerf", "footer",
    "footerl", "footerr", "footerf", "fldinst", "listtable", "listoverridetable", "revtbl", "rsidtbl",
    "xmlnstbl", "filetbl", "pn", "nonshppict", "shprslt", "objdata", "themedata", "colorschememapping",
    "latentstyles", "datastore", "pgdsctbl", "generator", "private", "picprop", "fchars", "lchars",
}  # fmt: skip
# Ignorable `\*` destinations that hold visible content. ~keep
_KEEP_IGNORABLE = {"shppict", "shpinst", "shptxt", "fldrslt"}
_SYMBOLS = {
    "tab": "\t", "line": " ", "emdash": "\u2014", "endash": "\u2013", "lquote": "\u2018", "rquote": "\u2019",
    "ldblquote": "\u201c", "rdblquote": "\u201d", "bullet": "\u2022", "emspace": " ", "enspace": " ",
    "qmspace": " ", "zwj": "", "zwnj": "", "ltrmark": "", "rtlmark": "", "chftn": "", "chpgn": "",
}  # fmt: skip
_CONTROL_SYMBOLS = {"~": "\u00a0", "_": "\u2011", "-": "", "{": "{", "}": "}", "\\": "\\", "|": "", ":": ""}
_PARAGRAPH_BREAKS = {"par", "sect", "page"}
# Windows codepages of RTF `\fcharset` values. ~keep
_CHARSETS = {
    77: "mac_roman", 128: "cp932", 129: "cp949", 130: "johab", 134: "gbk", 136: "big5", 161: "cp1253",
    162: "cp1254", 163: "cp1258", 177: "cp1255", 178: "cp1256", 186: "cp1257", 204: "cp1251", 222: "cp874",
    238: "cp1250", 255: "cp437",
}  # fmt: skip
_ORDERED_MARKER = re.compile(r"^\(?(\d{1,9}|[a-zA-Z]|[ivxlcdmIVXLCDM]{1,8})[.)]$|^\d{1,9}$")
_BULLET_MARKERS = set("\u2022\u00b7\u25e6\u25aa\u25cf\u25a0\u2043\u2013-*o\u00a7\uf0b7\uf0a7\uf0d8\u27a2\u2713")
_HEADING_STYLE = re.compile(r"^heading\s+([1-9])$", re.IGNORECASE)


def _tokens(raw: bytes) -> list[tuple[str, Any, Any]]:
    r"""("w", word, param) | ("x", byte) | ("s", symbol) | ("{"|"}", ...) | ("t", bytes); `\binN` data dropped."""
    out: list[tuple[str, Any, Any]] = []
    pos = 0
    while pos < len(raw):
        match = _TOKEN.match(raw, pos)
        if match is None:
            pos += 1
            continue
        pos = match.end()
        word, param, hexa, symbol, brace, text = match.groups()
        if word is not None:
            number = int(param) if param is not None else None
            if word == b"bin" and number:
                pos += number
                continue
            out.append(("w", word.decode("ascii"), number))
        elif hexa is not None:
            out.append(("x", int(hexa, 16), None))
        elif symbol is not None:
            out.append(("s", symbol.decode("latin-1"), None))
        elif brace is not None:
            out.append((brace.decode("ascii"), None, None))
        elif text is not None:
            out.append(("t", text, None))
    return out


def _tree(tokens: list[tuple[str, Any, Any]]) -> list[Any]:
    """Nest tokens into groups: each group is a list of tokens and sub-groups."""
    root: list[Any] = []
    stack = [root]
    for token in tokens:
        if token[0] == "{":
            group: list[Any] = []
            stack[-1].append(group)
            stack.append(group)
        elif token[0] == "}":
            if len(stack) > 1:
                stack.pop()
        else:
            stack[-1].append(token)
    return root


def _destination(group: list[Any]) -> tuple[str | None, bool]:
    r"""(first control word, whether it is marked ignorable with `\*`) of a group."""
    ignorable = False
    for item in group[:2]:
        if isinstance(item, list):
            break
        if item[0] == "s" and item[1] == "*":
            ignorable = True
            continue
        if item[0] == "w":
            return item[1], ignorable
        break
    return None, ignorable


def _has_picture(group: list[Any]) -> bool:
    return any(isinstance(item, list) and (_destination(item)[0] == "pict" or _has_picture(item)) for item in group)


def _group_text(group: list[Any]) -> str:
    """Latin-1 text of a group's plain-text tokens, for stylesheet and font names."""
    parts: list[str] = []
    for item in group:
        if isinstance(item, list):
            continue
        if item[0] == "t":
            parts.append(item[1].decode("latin-1"))
        elif item[0] == "x":
            parts.append(chr(item[1]))
    return "".join(parts)


@dataclass
class _State:
    uc: int = 1
    codepage: str = "cp1252"
    intbl: bool = False
    outline: int | None = None
    style: int = 0
    ilvl: int | None = None
    hidden: bool = False
    caps: bool = False
    first_indent: int = 0
    left_indent: int = 0

    def copy(self) -> _State:
        return _State(**self.__dict__)

    def reset_paragraph(self) -> None:
        self.intbl, self.outline, self.style, self.ilvl = False, None, 0, None
        self.first_indent = self.left_indent = 0


@dataclass
class _Paragraph:
    text: list[str] = field(default_factory=list)
    marker: str | None = None
    images: int = 0


class _RtfWalker:
    def __init__(self) -> None:
        self.blocks: list[Block] = []
        self.footnotes: list[Block] = []
        self.ansi = "cp1252"
        self.fonts: dict[int, str] = {}
        self.heading_styles: dict[int, int] = {}
        self.paragraph = _Paragraph()
        self.pending = bytearray()
        self.skip = 0
        self.cell: list[str] = []
        self.row: list[str] = []
        self.table: list[list[str]] = []

    # Text -------------------------------------------------------------------------------------

    def flush_bytes(self, state: _State) -> None:
        if self.pending:
            self.add(bytes(self.pending).decode(state.codepage, errors="replace"), state, raw=True)
            self.pending.clear()

    def add(self, text: str, state: _State, *, raw: bool = False) -> None:
        if not raw and self.skip:
            dropped = min(self.skip, len(text))
            text, self.skip = text[dropped:], self.skip - dropped
        if state.hidden or not text:
            return
        self.paragraph.text.append(text.upper() if state.caps else text)

    def add_byte(self, value: int) -> None:
        if self.skip:
            self.skip -= 1
            return
        self.pending.append(value)

    # Blocks -----------------------------------------------------------------------------------

    def paragraph_text(self) -> str:
        joined = "".join(self.paragraph.text)
        return joined.encode("utf-16", "surrogatepass").decode("utf-16", errors="replace")

    def end_paragraph(self, state: _State) -> None:
        self.flush_bytes(state)
        text = self.paragraph_text()
        paragraph, self.paragraph = self.paragraph, _Paragraph()
        if state.intbl:
            if collapse(text):
                self.cell.append(collapse(text))
            return
        self.flush_table()
        self.emit_paragraph(text, paragraph, state)

    def emit_paragraph(self, text: str, paragraph: _Paragraph, state: _State) -> None:
        marker = collapse(paragraph.marker) if paragraph.marker is not None else None
        depth = state.ilvl or 0
        if marker is None and state.first_indent < 0 and "\t" in text:
            head, rest = text.split("\t", 1)
            if self.is_marker(collapse(head)):
                marker, text = collapse(head), rest
                depth = max(0, (state.left_indent - 1) // 360) if state.ilvl is None else depth
        text = collapse(text)
        level = self.heading_styles.get(state.style)
        if state.outline is not None and state.outline < 9:
            level = state.outline + 1
        if marker is not None and text:
            self.blocks.append(self.item(depth, marker, text))
        elif text and level:
            self.blocks.append(("heading", min(level, 6), text))
        elif text:
            self.blocks.append(("para", text))
        self.blocks += [("image",)] * paragraph.images

    @staticmethod
    def is_marker(text: str) -> bool:
        return bool(text) and (text in _BULLET_MARKERS or bool(_ORDERED_MARKER.match(text)))

    @staticmethod
    def item(depth: int, marker: str, text: str) -> Block:
        if not _ORDERED_MARKER.match(marker):
            return ("item", depth, False, text)
        digits = re.sub(r"\D", "", marker)
        return ("item", depth, True, text, marker, int(digits) if digits else None)

    def end_cell(self, state: _State) -> None:
        self.flush_bytes(state)
        text = collapse(self.paragraph_text())
        self.paragraph = _Paragraph()
        if text:
            self.cell.append(text)
        self.row.append(" ".join(self.cell))
        self.cell = []

    def end_row(self) -> None:
        if self.row:
            self.table.append(self.row)
        self.row, self.cell = [], []

    def flush_table(self) -> None:
        self.end_row()
        if self.table:
            self.blocks.append(("table", self.table))
        self.table = []

    # Walk -------------------------------------------------------------------------------------

    def walk(self, group: list[Any], state: _State) -> None:
        for item in group:
            if isinstance(item, list):
                self.flush_bytes(state)
                self.subgroup(item, state)
                continue
            kind, value, param = item
            if kind == "t":
                for byte in value:
                    self.add_byte(byte)
            elif kind == "x":
                self.add_byte(value)
            elif kind == "s":
                self.flush_bytes(state)
                self.symbol(value, state)
            else:
                self.flush_bytes(state)
                self.control(value, param, state)
        self.flush_bytes(state)

    def symbol(self, value: str, state: _State) -> None:
        if value in "\r\n":
            self.end_paragraph(state)
        elif value in _CONTROL_SYMBOLS:
            self.add(_CONTROL_SYMBOLS[value], state)

    def subgroup(self, group: list[Any], state: _State) -> None:
        word, ignorable = _destination(group)
        if word in {"listtext", "pntext"}:
            marker = _RtfWalker()
            marker.ansi, marker.fonts = self.ansi, self.fonts
            marker.walk(group, state.copy())
            self.paragraph.marker = marker.paragraph_text()
        elif word == "footnote":
            self.footnote(group, state)
        elif word == "pict":
            self.paragraph.images += 1
        elif word == "sp":
            self.paragraph.images += _has_picture(group)
        elif word == "fonttbl":
            self.font_table(group)
        elif word == "stylesheet":
            self.stylesheet(group)
        elif word in _SKIP or (ignorable and word not in _KEEP_IGNORABLE):
            return
        else:
            self.walk(group, state.copy())
            self.skip = 0

    def footnote(self, group: list[Any], state: _State) -> None:
        note = _RtfWalker()
        note.ansi, note.fonts, note.heading_styles = self.ansi, self.fonts, self.heading_styles
        inner = state.copy()
        inner.reset_paragraph()
        note.walk(group, inner)
        note.end_paragraph(inner)
        note.flush_table()
        self.footnotes += note.blocks + note.footnotes

    def font_table(self, group: list[Any]) -> None:
        entries = [entry for entry in group if isinstance(entry, list)] or [group]
        for entry in entries:
            words = {item[1]: item[2] for item in entry if not isinstance(item, list) and item[0] == "w"}
            if words.get("f") is not None and words.get("fcharset") in _CHARSETS:
                self.fonts[words["f"]] = _CHARSETS[words["fcharset"]]

    def stylesheet(self, group: list[Any]) -> None:
        for entry in group:
            if not isinstance(entry, list):
                continue
            words = {item[1]: item[2] for item in entry if not isinstance(item, list) and item[0] == "w"}
            name = _HEADING_STYLE.match(_group_text(entry).strip().rstrip(";").strip())
            if name and "cs" not in words and "ds" not in words and "ts" not in words:
                self.heading_styles[words.get("s") or 0] = int(name.group(1))

    def control(self, word: str, param: int | None, state: _State) -> None:
        if word in _PARAGRAPH_BREAKS:
            self.end_paragraph(state)
        elif word in _SYMBOLS:
            self.add(_SYMBOLS[word], state)
        elif word == "u" and param is not None:
            self.add(chr(param + 65536 if param < 0 else param), state, raw=True)
            self.skip = state.uc
            return
        elif word in {"cell", "nestcell"}:
            if word == "cell":
                self.end_cell(state)
            else:
                self.add(" ", state)
        elif word == "row":
            self.end_row()
        else:
            self.property(word, param, state)
        if self.skip:
            self.skip -= 1

    def property(self, word: str, param: int | None, state: _State) -> None:
        on = param is None or param != 0
        if word == "uc":
            state.uc = param or 0
        elif word == "ansicpg" and param:
            self.ansi = f"cp{param}"
            state.codepage = self.ansi
        elif word == "mac":
            self.ansi = state.codepage = "mac_roman"
        elif word == "pc":
            self.ansi = state.codepage = "cp437"
        elif word == "f" and param is not None:
            state.codepage = self.fonts.get(param, self.ansi)
        elif word == "pard":
            state.reset_paragraph()
        elif word == "plain":
            state.hidden = state.caps = False
        elif word == "intbl":
            state.intbl = True
        elif word == "outlinelevel":
            state.outline = param
        elif word == "s":
            state.style = param or 0
        elif word == "ilvl":
            state.ilvl = param
        elif word == "fi":
            state.first_indent = param or 0
        elif word == "li":
            state.left_indent = param or 0
        elif word == "v":
            state.hidden = on
        elif word == "caps":
            state.caps = on


def rtf_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """Blocks of an RTF document; footnotes follow the body."""
    tree = _tree(_tokens(read_bytes(source)))
    document = tree[0] if len(tree) == 1 and isinstance(tree[0], list) else tree
    walker = _RtfWalker()
    state = _State()
    walker.walk(document, state)
    walker.end_paragraph(state)
    walker.flush_table()
    return walker.blocks + walker.footnotes
