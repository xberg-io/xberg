"""reStructuredText reader for office_gt: a docutils doctree walk into blocks."""

from __future__ import annotations

import io
from typing import IO, TYPE_CHECKING, Any

from office_gt_blocks import Block, alpha, collapse, inline_math, paragraph_blocks, roman
from office_gt_markup import html_blocks
from office_gt_text_common import decode_text, fold_item, read_bytes, span_grid

if TYPE_CHECKING:
    from pathlib import Path

_SKIPPED = {
    "comment", "substitution_definition", "target", "pending", "system_message", "transition", "meta",
    "decoration",
}  # fmt: skip
_ADMONITIONS = {"attention", "caution", "danger", "error", "hint", "important", "note", "tip", "warning"}
_UNSHOWN_INLINE = {"footnote_reference", "system_message", "substitution_definition"}


def _enum_label(node: Any, number: int) -> str:
    kind = node.get("enumtype", "arabic")
    if kind == "loweralpha":
        value = alpha(number)
    elif kind == "upperalpha":
        value = alpha(number).upper()
    elif kind == "lowerroman":
        value = roman(number)
    elif kind == "upperroman":
        value = roman(number).upper()
    else:
        value = str(number)
    return f"{node.get('prefix', '')}{value}{node.get('suffix', '.')}"


class _RstWalker:
    def __init__(self) -> None:
        self.blocks: list[Block] = []
        self.notes: list[Block] = []
        self.images = 0
        self.level = 0
        self.depth = 0

    def text(self, node: Any) -> str:
        from docutils import nodes

        if isinstance(node, nodes.Text):
            return node.astext()
        tag = node.tagname
        if tag in _UNSHOWN_INLINE:
            return ""
        if tag == "citation_reference":
            return f"[{node.astext()}]"
        if tag == "math":
            return inline_math(node.astext(), node.astext())
        if tag == "image":
            self.images += 1
            return ""
        return "".join(self.text(child) for child in node.children)

    def para(self, text: str) -> None:
        self.blocks += paragraph_blocks(text)
        self.blocks += [("image",)] * self.images
        self.images = 0

    def walk(self, node: Any) -> None:
        for child in node.children:
            self.node(child)

    def node(self, node: Any) -> None:
        tag = node.tagname
        handler = getattr(self, f"on_{tag}", None)
        if handler is not None:
            handler(node)
        elif tag in _ADMONITIONS:
            self.para(tag.capitalize())
            self.walk(node)
        elif tag not in _SKIPPED and tag != "#text":
            self.walk(node)

    def on_title(self, node: Any) -> None:
        self.para(self.text(node))

    on_paragraph = on_title
    on_rubric = on_title
    on_attribution = on_title
    on_caption = on_title
    on_subtitle = on_title

    def on_section(self, node: Any) -> None:
        outer = self.level
        self.level += 1
        for child in node.children:
            if child.tagname == "title":
                self.blocks.append(("heading", min(self.level, 6), collapse(self.text(child))))
            else:
                self.node(child)
        self.level = outer

    def on_literal_block(self, node: Any) -> None:
        text = node.astext().strip("\n")
        if text.strip():
            self.blocks.append(("code", text))

    on_doctest_block = on_literal_block

    def on_math_block(self, node: Any) -> None:
        latex = node.astext().strip()
        if latex:
            self.blocks.append(("math", latex, latex))

    def on_line_block(self, node: Any) -> None:
        for child in node.children:
            if child.tagname == "line":
                self.para(self.text(child))
            else:
                self.node(child)

    def on_image(self, _node: Any) -> None:
        self.blocks.append(("image",))

    def on_raw(self, node: Any) -> None:
        if "html" in node.get("format", "").split():
            self.blocks += html_blocks(node.astext())

    def on_bullet_list(self, node: Any) -> None:
        self.items(node, ordered=False)

    def on_enumerated_list(self, node: Any) -> None:
        self.items(node, ordered=True)

    def items(self, node: Any, *, ordered: bool) -> None:
        depth, number = self.depth, int(node.get("start", 1))
        self.depth += 1
        for item in node.children:
            begin = len(self.blocks)
            self.walk(item)
            label = _enum_label(node, number) if ordered else None
            fold_item(self.blocks, begin, depth, ordered, label=label, number=number)
            number += 1
        self.depth = depth

    def on_definition_list(self, node: Any) -> None:
        depth = self.depth
        self.depth += 1
        for item in node.children:
            begin = len(self.blocks)
            terms = [self.text(child) for child in item.children if child.tagname in {"term", "classifier"}]
            self.para(" : ".join(terms))
            for child in item.children:
                if child.tagname == "definition":
                    self.walk(child)
            fold_item(self.blocks, begin, depth, ordered=False)
        self.depth = depth

    def field(self, node: Any) -> None:
        name = next((c for c in node.children if c.tagname == "field_name"), None)
        body = next((c for c in node.children if c.tagname == "field_body"), None)
        label = self.text(name) if name is not None else ""
        value = " ".join(self.text(child) for child in body.children) if body is not None else ""
        self.para(f"{label}: {value}")

    def on_field_list(self, node: Any) -> None:
        for child in node.children:
            self.field(child)

    def on_docinfo(self, node: Any) -> None:
        for child in node.children:
            if child.tagname == "field":
                self.field(child)
            else:
                parts = [self.text(sub) for sub in child.children] if child.tagname == "authors" else [self.text(child)]
                self.para(f"{child.tagname.capitalize()}: {'; '.join(parts)}")

    def on_option_list(self, node: Any) -> None:
        depth = self.depth
        for item in node.children:
            begin = len(self.blocks)
            self.para(" ".join(self.text(child) for child in item.children))
            fold_item(self.blocks, begin, depth, ordered=False)

    def on_table(self, node: Any) -> None:
        for child in node.children:
            if child.tagname == "title":
                self.para(self.text(child))
            elif child.tagname == "tgroup":
                self.tgroup(child)

    def tgroup(self, node: Any) -> None:
        rows = []
        for section in node.children:
            if section.tagname not in {"thead", "tbody"}:
                continue
            for row in section.children:
                cells = []
                for entry in row.children:
                    text = " ".join(self.text(child) for child in entry.children)
                    cells.append((text, int(entry.get("morerows", 0)) + 1, int(entry.get("morecols", 0)) + 1))
                rows.append(cells)
        grid = span_grid(rows)
        self.images = 0
        if grid:
            self.blocks.append(("table", grid))

    def on_footnote(self, node: Any) -> None:
        note = _RstWalker()
        for child in node.children:
            if child.tagname != "label":
                note.node(child)
        label = next((c.astext() for c in node.children if c.tagname == "label"), "")
        if note.blocks and note.blocks[0][0] == "para" and label:
            note.blocks[0] = ("para", f"{label} {note.blocks[0][1]}")
        self.notes += note.blocks

    on_citation = on_footnote


def rst_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """Blocks of a reStructuredText document parsed by docutils.

    The document title is a level-1 heading and sections nest below it; docinfo and field lists are
    `name: value` paragraphs, admonitions open with their kind, raw HTML is walked while other raw
    formats, comments, substitution definitions and directives docutils does not know (Sphinx's among
    them) are excluded, and footnotes and citations follow the body.
    """
    from docutils.core import publish_doctree

    settings = {
        "report_level": 5,
        "halt_level": 5,
        "warning_stream": io.StringIO(),
        "file_insertion_enabled": False,
        "raw_enabled": True,
        "syntax_highlight": "none",
    }
    document = publish_doctree(decode_text(read_bytes(source)), settings_overrides=settings)
    walker = _RstWalker()
    for child in document.children:
        if child.tagname == "title":
            walker.blocks.append(("heading", 1, collapse(walker.text(child))))
            walker.level = 1
        else:
            walker.node(child)
    return walker.blocks + walker.notes
