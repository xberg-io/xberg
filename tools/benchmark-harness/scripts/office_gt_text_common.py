"""Input decoding, XML loading and list folding shared by the office_gt_text readers."""

from __future__ import annotations

import html
import re
from pathlib import Path
from typing import IO
from xml.etree import ElementTree as ET

from office_gt_blocks import Block, collapse, inline_math

_BOMS = ((b"\xef\xbb\xbf", "utf-8-sig"), (b"\xff\xfe", "utf-16"), (b"\xfe\xff", "utf-16"))


def read_bytes(source: str | Path | IO[bytes]) -> bytes:
    """The raw bytes of a path or binary file-like."""
    return Path(source).read_bytes() if isinstance(source, (str, Path)) else source.read()


def decode_text(raw: bytes, fallbacks: tuple[str, ...] = ("cp1252",)) -> str:
    """Decode by BOM, then strict UTF-8, then each fallback codepage in order, then latin-1."""
    for bom, encoding in _BOMS:
        if raw.startswith(bom):
            return raw.decode(encoding, errors="replace")
    for encoding in ("utf-8", *fallbacks):
        try:
            return raw.decode(encoding)
        except UnicodeDecodeError:
            continue
    return raw.decode("latin-1")


def local(tag: object) -> str:
    """An element's tag without its namespace (comments and processing instructions give "")."""
    return tag.rsplit("}", 1)[-1] if isinstance(tag, str) else ""


_XML_DECL = re.compile(r"<\?xml[^>]*\?>")
_DOCTYPE = re.compile(r"<!DOCTYPE[^\[>]*(\[.*?\]\s*)?>", re.DOTALL)
_ENTITY_DECL = re.compile(r"""<!ENTITY\s+([\w.-]+)\s+(?:"([^"]*)"|'([^']*)')\s*>""")
_ENTITY_REF = re.compile(r"&([A-Za-z_][\w.-]*);")
_XML_BUILTIN = {"amp", "lt", "gt", "quot", "apos"}
_WRAPPER = (
    '<office-gt-root xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:mml="http://www.w3.org/1998/Math/MathML"'
    ' xmlns:l="http://www.w3.org/1999/xlink" xmlns:xi="http://www.w3.org/2001/XInclude">'
)


def parse_xml(source: str | Path | IO[bytes]) -> ET.Element:
    """A wrapper element around the document's top-level elements.

    The wrapper accepts fragments with several root elements and the common undeclared prefixes; HTML
    named entities and entities from the internal DTD subset are resolved, since the parser loads no DTD.
    """
    raw = read_bytes(source)
    declared = re.match(rb"""\s*<\?xml[^>]+encoding\s*=\s*["']([\w.:-]+)""", raw)
    try:
        text = raw.decode(declared.group(1).decode("ascii")) if declared else decode_text(raw)
    except (LookupError, UnicodeDecodeError):
        text = decode_text(raw)
    text = text.lstrip("\ufeff")
    entities: dict[str, str] = {}
    doctype = _DOCTYPE.search(text)
    if doctype:
        for match in _ENTITY_DECL.finditer(doctype.group(0)):
            entities[match.group(1)] = match.group(2) if match.group(2) is not None else match.group(3)
        text = text[: doctype.start()] + text[doctype.end() :]
    text = _XML_DECL.sub("", text, count=1)

    def entity(match: re.Match[str]) -> str:
        name = match.group(1)
        if name in _XML_BUILTIN:
            return match.group(0)
        if name in entities:
            return entities[name]
        resolved = html.unescape(match.group(0))
        return html.escape(resolved, quote=False) if resolved != match.group(0) else f"&amp;{name};"

    text = _ENTITY_REF.sub(entity, text)
    return ET.fromstring(f"{_WRAPPER}{text}</office-gt-root>")


def fold_item(
    blocks: list[Block],
    start: int,
    depth: int,
    ordered: bool,
    *,
    label: str | None = None,
    number: int | None = None,
) -> None:
    """Turn `blocks[start:]`, the content of one list item, into the item and its nested blocks.

    A leading paragraph (or formula, which `paragraph_blocks` makes of a math-only paragraph) becomes the
    item text; nested items keep their own depth and every other block becomes a `sub` block of this item.
    """
    content = blocks[start:]
    del blocks[start:]
    text = ""
    if content and content[0][0] == "para":
        text = content.pop(0)[1]
    elif content and content[0][0] == "math":
        _, latex, plain = content.pop(0)
        text = inline_math(latex, plain)
    blocks.append(("item", depth, ordered, text, label, number))
    blocks.extend(block if block[0] in {"item", "sub"} else ("sub", depth, block) for block in content)


def span_grid(rows: list[list[tuple[str, int, int] | tuple[str, int, int, int | None]]]) -> list[list[str]]:
    """A table grid from rows of (text, rowspan, colspan[, start column]) cells; spanned positions are empty."""
    grid: dict[tuple[int, int], str] = {}
    for r, row in enumerate(rows):
        c = 0
        for cell in row:
            text, rowspan, colspan = cell[:3]
            if len(cell) > 3 and cell[3] is not None:
                c = cell[3]
            while (r, c) in grid:
                c += 1
            grid |= {(r + dr, c + dc): "" for dr in range(rowspan) for dc in range(colspan)}
            grid[(r, c)] = collapse(text)
            c += colspan
    if not grid:
        return []
    width = max(c for _, c in grid) + 1
    return [[grid.get((r, c), "") for c in range(width)] for r in range(len(rows))]
