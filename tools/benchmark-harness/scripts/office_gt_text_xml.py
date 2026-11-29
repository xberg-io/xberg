"""OPML, DocBook, JATS and FictionBook readers for office_gt: stdlib ElementTree walks into blocks.

Tags match by local name, so DocBook 4 and 5 (namespaced) and namespaced fragments read alike.
Footnotes are lifted out of the text and follow the body as paragraphs.
"""

from __future__ import annotations

import re
from typing import IO, TYPE_CHECKING, ClassVar

from office_gt_blocks import Block, alpha, collapse, inline_math, paragraph_blocks, roman
from office_gt_math import from_etree, mathml_to_latex
from office_gt_text_common import fold_item, local, parse_xml, span_grid

if TYPE_CHECKING:
    from pathlib import Path
    from xml.etree.ElementTree import Element

_XML_ID = "{http://www.w3.org/XML/1998/namespace}id"
_TAGS = re.compile(r"<[^>]+>")


def _children(element: Element, *names: str) -> list[Element]:
    return [child for child in element if local(child.tag) in names]


def _child(element: Element, *names: str) -> Element | None:
    return next(iter(_children(element, *names)), None)


def _marker(style: str, number: int) -> str | None:
    """The displayed label of an ordered item for a numbering style, None for arabic numbers."""
    if style in {"loweralpha", "alpha-lower"}:
        return f"{alpha(number)}."
    if style in {"upperalpha", "alpha-upper"}:
        return f"{alpha(number).upper()}."
    if style in {"lowerroman", "roman-lower"}:
        return f"{roman(number)}."
    if style in {"upperroman", "roman-upper"}:
        return f"{roman(number).upper()}."
    return None


def _span(element: Element, name: str) -> int:
    value = (element.get(name) or "1").strip()
    return min(max(int(value), 1), 1000) if value.isdigit() else 1


def html_table_rows(table: Element) -> list[list[tuple[str, int, int]]]:
    """(cell element, rowspan, colspan) rows of an HTML-model table (`tr`/`th`/`td`)."""
    rows = []
    for section in [table, *_children(table, "thead", "tbody", "tfoot")]:
        for tr in _children(section, "tr"):
            rows.append([(cell, _span(cell, "rowspan"), _span(cell, "colspan")) for cell in _children(tr, "td", "th")])
    return rows


class _Walker:
    """Mixed-content walk: a block child flushes the pending inline text as a paragraph."""

    BLOCKS: ClassVar[set[str]] = set()
    SKIP: ClassVar[set[str]] = set()
    NOTES: ClassVar[set[str]] = set()
    IMAGES: ClassVar[set[str]] = set()

    def __init__(self) -> None:
        self.blocks: list[Block] = []
        self.notes: list[Block] = []
        self.inline: list[str] = []
        self.images = 0
        self.depth = 0
        self.level = 0

    # Inline -----------------------------------------------------------------------------------

    def text_of(self, element: Element) -> str:
        parts = [element.text or ""]
        for child in element:
            gap = " " if local(child.tag) in self.BLOCKS else ""
            parts += [gap, self.inline_child(child), gap, child.tail or ""]
        return "".join(parts)

    def inline_child(self, child: Element) -> str:
        tag = local(child.tag)
        if not tag or tag in self.SKIP:
            return ""
        if tag in self.NOTES:
            self.note(child)
            return ""
        if tag in self.IMAGES:
            self.images += 1
            return ""
        special = self.inline_special(tag, child)
        return special if special is not None else self.text_of(child)

    def inline_special(self, _tag: str, _element: Element) -> str | None:
        """Text for an inline element that is not its plain content, or None."""
        return None

    def note(self, element: Element) -> None:
        walker = type(self).__new__(type(self))
        walker.__dict__ |= self.__dict__ | {"blocks": [], "notes": [], "inline": [], "images": 0, "depth": 0}
        walker.mixed(element)
        self.notes += walker.blocks + walker.notes

    def cell_text(self, element: Element) -> str:
        images = self.images
        text = collapse(self.text_of(element))
        self.images = images
        return text

    # Blocks -----------------------------------------------------------------------------------

    def flush(self) -> None:
        text = collapse("".join(self.inline))
        self.inline = []
        self.blocks += paragraph_blocks(text)
        self.blocks += [("image",)] * self.images
        self.images = 0

    def mixed(self, element: Element) -> None:
        self.inline.append(element.text or "")
        for child in element:
            tag = local(child.tag)
            if tag in self.BLOCKS:
                self.flush()
                self.block(tag, child)
            else:
                self.inline.append(self.inline_child(child))
            self.inline.append(child.tail or "")
        self.flush()

    def walk(self, element: Element) -> None:
        """Walk the children of a container as blocks; stray text becomes paragraphs."""
        self.mixed(element)

    def block(self, tag: str, element: Element) -> None:
        handler = getattr(self, f"on_{tag.replace('-', '_')}", None)
        if handler is not None:
            handler(element)
        else:
            self.walk(element)

    def para(self, text: str) -> None:
        self.blocks += paragraph_blocks(text)

    def heading(self, level: int, text: str) -> None:
        if collapse(text):
            self.blocks.append(("heading", max(1, min(level, 6)), collapse(text)))

    def items(self, items: list[Element], ordered: bool, style: str = "", start: int = 1) -> None:
        depth = self.depth
        self.depth += 1
        for offset, item in enumerate(items):
            begin = len(self.blocks)
            self.list_item(item)
            number = start + offset
            label = _marker(style, number) if ordered else None
            fold_item(self.blocks, begin, depth, ordered, label=label, number=number)
        self.depth = depth

    def list_item(self, item: Element) -> None:
        self.walk(item)

    def table(self, rows: list[list[tuple[Element, int, int] | tuple[Element, int, int, int | None]]]) -> None:
        grid = span_grid([[(self.cell_text(cell), *shape) for cell, *shape in row] for row in rows])
        if grid:
            self.blocks.append(("table", grid))

    def finish(self) -> list[Block]:
        self.flush()
        return self.blocks + self.notes


# ---------------------------------------------------------------------------------------------
# OPML
# ---------------------------------------------------------------------------------------------


def _markup_text(value: str | None) -> str:
    return collapse(_TAGS.sub(" ", value or ""))


def _outline(outline: Element, depth: int, out: list[Block]) -> None:
    out.append(("item", depth, False, _markup_text(outline.get("text") or outline.get("title"))))
    for paragraph in re.split(r"\n\s*\n", outline.get("_note") or ""):
        if collapse(paragraph):
            out.append(("sub", depth, ("para", _markup_text(paragraph))))
    for child in _children(outline, "outline"):
        _outline(child, depth + 1, out)


def opml_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """The head title as a heading, then the outline as nested list items with their notes."""
    root = parse_xml(source)
    out: list[Block] = []
    for opml in _children(root, "opml"):
        head_title = _child(_child(opml, "head"), "title") if _child(opml, "head") is not None else None
        title = collapse("".join(head_title.itertext())) if head_title is not None else ""
        if title:
            out.append(("heading", 1, title))
        for body in _children(opml, "body"):
            for outline in _children(body, "outline"):
                _outline(outline, 0, out)
    return out


# ---------------------------------------------------------------------------------------------
# DocBook
# ---------------------------------------------------------------------------------------------

_DB_SECTIONS = {
    "set", "book", "article", "part", "chapter", "preface", "appendix", "section", "sect1", "sect2", "sect3",
    "sect4", "sect5", "simplesect", "refentry", "refsection", "refsect1", "refsect2", "refsect3", "glossary",
    "bibliography", "colophon", "dedication", "reference", "acknowledgements", "topic",
}  # fmt: skip
_DB_INFO = {"info", "bookinfo", "articleinfo", "chapterinfo", "sectioninfo", "prefaceinfo", "appendixinfo", "partinfo"}
_DB_INFO |= {f"sect{n}info" for n in range(1, 6)} | {"refentryinfo", "refsectioninfo", "setinfo", "docinfo"}
_DB_LISTS = {"itemizedlist", "orderedlist", "simplelist", "procedure", "substeps", "variablelist", "calloutlist"}
_DB_LISTS |= {"stepalternatives", "glosslist", "segmentedlist"}
_DB_CODE = {"programlisting", "screen", "literallayout", "synopsis", "address", "programlistingco", "screenco"}
_DB_PARAS = {"para", "simpara", "cmdsynopsis", "funcsynopsis", "attribution", "bridgehead", "subtitle"}
_DB_CONTAINERS = {
    "formalpara", "blockquote", "note", "warning", "tip", "caution", "important", "danger", "sidebar", "example",
    "informalexample", "epigraph", "abstract", "highlights", "partintro", "qandaset", "qandadiv", "qandaentry",
    "question", "answer", "glossdiv", "glossentry", "glossdef", "bibliodiv", "biblioentry", "bibliomixed",
    "listitem", "step", "legalnotice", "task", "tasksummary", "taskprereq", "taskrelated", "procedure",
}  # fmt: skip
_DB_FIGURES = {"figure", "informalfigure", "mediaobject", "screenshot", "mediaobjectco"}
_DB_TABLES = {"table", "informaltable"}
_DB_EQUATIONS = {"equation", "informalequation"}


class _DocBookWalker(_Walker):
    BLOCKS: ClassVar[set[str]] = (
        _DB_SECTIONS | _DB_LISTS | _DB_CODE | _DB_PARAS | _DB_CONTAINERS | _DB_FIGURES | _DB_TABLES | _DB_EQUATIONS
    ) | {"title", "glossterm"}
    SKIP: ClassVar[set[str]] = _DB_INFO | {"indexterm", "remark", "titleabbrev", "anchor", "toc", "lot", "index"}
    NOTES: ClassVar[set[str]] = {"footnote"}
    IMAGES: ClassVar[set[str]] = {"inlinemediaobject", "inlinegraphic", "graphic"}

    def __init__(self, root: Element) -> None:
        super().__init__()
        self.ids = {
            element.get("id") or element.get(_XML_ID): element
            for element in root.iter()
            if element.get("id") or element.get(_XML_ID)
        }

    def title_of(self, element: Element) -> str:
        title = _child(element, "title")
        if title is None:
            info = _child(element, *_DB_INFO)
            title = _child(info, "title") if info is not None else None
        return collapse(self.text_of(title)) if title is not None else ""

    def inline_special(self, tag: str, element: Element) -> str | None:
        if tag == "inlineequation":
            plain = collapse("".join(element.itertext()))
            return inline_math(plain, plain)
        if tag != "xref":
            return None
        if element.get("endterm") in self.ids:
            return self.text_of(self.ids[element.get("endterm")])
        target = self.ids.get(element.get("linkend") or "")
        if target is None:
            return ""
        return target.get("xreflabel") or self.title_of(target)

    def on_section(self, element: Element) -> None:
        title = self.title_of(element)
        level = self.level + 1 if title else self.level
        self.heading(level, title)
        outer, self.level = self.level, level
        for child in element:
            tag = local(child.tag)
            if tag in {"title", "subtitle"} or tag in self.SKIP:
                continue
            if tag in self.BLOCKS:
                self.block(tag, child)
            else:
                self.para(self.inline_child(child))
        self.level = outer

    def block(self, tag: str, element: Element) -> None:
        if tag in _DB_SECTIONS:
            self.on_section(element)
        elif tag in _DB_LISTS:
            self.on_list(tag, element)
        elif tag in _DB_CODE:
            text = "".join(element.itertext()).strip("\n")
            if text.strip():
                self.blocks.append(("code", text))
        elif tag in _DB_PARAS or tag in {"title", "glossterm"}:
            self.mixed(element)
        elif tag in _DB_TABLES:
            self.on_table(element)
        elif tag in _DB_FIGURES:
            self.on_figure(element)
        elif tag in _DB_EQUATIONS:
            self.on_equation(element)
        else:
            self.walk(element)

    def on_list(self, tag: str, element: Element) -> None:
        title = _child(element, "title")
        if title is not None:
            self.para(self.text_of(title))
        if tag == "variablelist":
            self.items(_children(element, "varlistentry"), ordered=False)
        elif tag == "simplelist":
            self.items(_children(element, "member"), ordered=False)
        elif tag == "glosslist":
            self.items(_children(element, "glossentry"), ordered=False)
        elif tag == "orderedlist":
            start = element.get("startingnumber") or "1"
            numbering = element.get("numeration") or ""
            self.items(_children(element, "listitem"), True, numbering, int(start) if start.isdigit() else 1)
        elif tag in {"procedure", "substeps"}:
            self.items(_children(element, "step"), ordered=True)
        else:
            self.items(_children(element, "listitem", "step", "callout", "seglistitem"), ordered=False)

    def list_item(self, item: Element) -> None:
        if local(item.tag) == "varlistentry":
            self.para(" ".join(collapse(self.text_of(term)) for term in _children(item, "term")))
            for content in _children(item, "listitem"):
                self.walk(content)
            return
        self.walk(item)

    def on_table(self, element: Element) -> None:
        title = _child(element, "title", "caption")
        if title is not None:
            self.para(self.text_of(title))
        for tgroup in _children(element, "tgroup"):
            self.table(self.cals_rows(tgroup))
        if _child(element, "tr", "thead", "tbody") is not None:
            self.table(html_table_rows(element))

    @staticmethod
    def cals_rows(tgroup: Element) -> list[list[tuple[Element, int, int, int | None]]]:
        """(entry, rows spanned, columns spanned, start column) rows; the start is None when unplaced."""
        columns = {spec.get("colname"): index for index, spec in enumerate(_children(tgroup, "colspec"))}
        spans = {
            spec.get("spanname"): (spec.get("namest"), spec.get("nameend")) for spec in _children(tgroup, "spanspec")
        }
        rows = []
        for section in _children(tgroup, "thead", "tbody", "tfoot"):
            for row in _children(section, "row"):
                cells = []
                for entry in _children(row, "entry", "entrytbl"):
                    start, end = spans.get(entry.get("spanname"), (entry.get("namest"), entry.get("nameend")))
                    start = entry.get("colname") or start
                    column = columns.get(start)
                    width = columns[end] - column + 1 if column is not None and end in columns else 1
                    more = entry.get("morerows") or "0"
                    cells.append((entry, int(more) + 1 if more.isdigit() else 1, max(width, 1), column))
                rows.append(cells)
        return rows

    def on_figure(self, element: Element) -> None:
        if local(element.tag) in {"mediaobject", "mediaobjectco"}:
            self.blocks += [("image",)] * max(1, len(_children(element, "imageobject", "imageobjectco")))
            for caption in _children(element, "caption"):
                self.walk(caption)
            return
        for child in element:
            tag = local(child.tag)
            if tag in self.BLOCKS:
                self.block(tag, child)
            elif tag in self.IMAGES:
                self.blocks.append(("image",))

    def on_equation(self, element: Element) -> None:
        title = _child(element, "title")
        if title is not None:
            self.para(self.text_of(title))
        alt = _child(element, "alt")
        body = [child for child in element if local(child.tag) not in {"title", "alt", "info"}]
        plain = collapse(" ".join("".join(child.itertext()) for child in body))
        latex = collapse("".join(alt.itertext())) if alt is not None else plain
        if latex or plain:
            self.blocks.append(("math", latex or plain, plain or latex))


def docbook_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """Sections as headings by depth (titled ones only), paragraphs, lists, CALS and HTML tables, code,
    images and equations; info blocks, index terms and remarks are excluded, cross references show their
    target's label or title and footnotes follow the body.
    """
    root = parse_xml(source)
    walker = _DocBookWalker(root)
    walker.walk(root)
    return walker.finish()


# ---------------------------------------------------------------------------------------------
# JATS
# ---------------------------------------------------------------------------------------------


def jats_formula(node: Element) -> tuple[str, str]:
    """(latex, plain) of a `disp-formula` or `inline-formula`: its `tex-math` when present, else its
    MathML converted to LaTeX, else its plain content for both.
    """
    tex = next((element for element in node.iter() if local(element.tag) == "tex-math"), None)
    plain = collapse(
        " ".join(
            "".join(child.itertext()) for child in node if local(child.tag) not in {"label", "tex-math", "alternatives"}
        )
    )
    alternatives = _child(node, "alternatives")
    if not plain and alternatives is not None:
        plain = collapse(" ".join("".join(c.itertext()) for c in alternatives if local(c.tag) != "tex-math"))
    math = next((element for element in node.iter() if local(element.tag) == "math"), None)
    if tex is None and math is not None:
        return mathml_to_latex(from_etree(math))
    if tex is not None:
        latex = re.sub(r"^\s*\\\[|\\\]\s*$|^\s*\$+|\$+\s*$", "", "".join(tex.itertext()))
        return collapse(latex), plain or collapse(latex)
    return plain, plain


_JATS_SKIP = {
    "journal-meta", "permissions", "kwd-group", "contrib-group", "aff", "author-notes", "pub-date", "history",
    "funding-group", "custom-meta-group", "counts", "related-article", "object-id", "alt-text", "long-desc",
    "processing-meta", "article-id", "article-categories", "volume", "issue", "fpage", "lpage", "elocation-id",
    "trans-abstract", "trans-title-group", "self-uri", "product", "conference", "supplement", "isbn",
    "issue-title", "author-comment", "label",
}  # fmt: skip
_JATS_LIST_STYLES = {"order", "alpha-lower", "alpha-upper", "roman-lower", "roman-upper"}


class _JatsWalker(_Walker):
    BLOCKS: ClassVar[set[str]] = {
        "p", "sec", "list", "def-list", "table-wrap", "table", "fig", "fig-group", "table-wrap-group", "disp-formula",
        "disp-formula-group", "disp-quote", "boxed-text", "preformat", "code", "statement", "fn-group", "ref-list",
        "ack", "app", "app-group", "glossary", "supplementary-material", "caption", "graphic", "media",
        "verse-group", "verse-line", "speech", "title", "abstract", "notes", "body", "back", "front",
        "article-meta", "sub-article", "response", "table-wrap-foot", "attrib", "array", "question", "answer",
    }  # fmt: skip
    SKIP: ClassVar[set[str]] = _JATS_SKIP
    NOTES: ClassVar[set[str]] = {"fn"}
    IMAGES: ClassVar[set[str]] = {"inline-graphic"}

    def labelled(self, element: Element) -> str:
        """`label` and caption `title` of a figure or table, as one line."""
        label = _child(element, "label")
        caption = _child(element, "caption")
        title = _child(caption, "title") if caption is not None else None
        parts = [self.text_of(part) for part in (label, title) if part is not None]
        return collapse(" ".join(parts))

    def inline_special(self, tag: str, element: Element) -> str | None:
        if tag == "inline-formula":
            return inline_math(*jats_formula(element))
        return None

    def on_front(self, element: Element) -> None:
        for meta in _children(element, "article-meta"):
            self.on_article_meta(meta)

    def on_article_meta(self, element: Element) -> None:
        group = _child(element, "title-group")
        for holder in (element, group) if group is not None else (element,):
            for title in _children(holder, "article-title"):
                self.heading(1, self.text_of(title))
            for subtitle in _children(holder, "subtitle"):
                self.para(self.text_of(subtitle))
        for abstract in _children(element, "abstract"):
            self.on_abstract(abstract)

    def on_abstract(self, element: Element) -> None:
        if _child(element, "title") is None:
            self.heading(2, "Abstract")
            outer, self.level = self.level, 2
            self.walk(element)
            self.level = outer
        else:
            self.on_sec(element)

    def on_sec(self, element: Element) -> None:
        label = _child(element, "label")
        title = _child(element, "title")
        text = collapse(" ".join(self.text_of(part) for part in (label, title) if part is not None))
        level = self.level + 1 if text else self.level
        self.heading(max(level, 2), text)
        outer, self.level = self.level, max(level, 2) if text else level
        for child in element:
            tag = local(child.tag)
            if tag in {"title", "label", "sec-meta"}:
                continue
            if tag in self.BLOCKS:
                self.block(tag, child)
            elif tag not in self.SKIP:
                self.para(self.inline_child(child))
        self.level = outer

    on_app = on_sec
    on_ack = on_sec
    on_notes = on_sec
    on_glossary = on_sec

    def on_ref_list(self, element: Element) -> None:
        self.on_sec_like_list(element)

    def on_sec_like_list(self, element: Element) -> None:
        title = _child(element, "title")
        level = self.level + 1 if self.level else 2
        if title is not None:
            self.heading(level, self.text_of(title))
        refs = _children(element, "ref")
        depth = self.depth
        for number, ref in enumerate(refs, 1):
            label = _child(ref, "label")
            text = collapse(" ".join(self.citation_text(c) for c in ref if local(c.tag) != "label"))
            marker = collapse(self.text_of(label)) if label is not None else None
            self.blocks.append(("item", depth, True, text, marker, number))
        for child in element:
            if local(child.tag) in self.BLOCKS - {"title"}:
                self.block(local(child.tag), child)

    def citation_text(self, element: Element) -> str:
        if local(element.tag) == "mixed-citation":
            return self.cell_text(element)
        return collapse(" ".join(element.itertext()))

    def on_list(self, element: Element) -> None:
        title = _child(element, "title")
        if title is not None:
            self.para(self.text_of(title))
        style = element.get("list-type") or "bullet"
        self.items(_children(element, "list-item"), style in _JATS_LIST_STYLES, style)

    def on_def_list(self, element: Element) -> None:
        self.items(_children(element, "def-item"), ordered=False)

    def list_item(self, item: Element) -> None:
        for child in item:
            tag = local(child.tag)
            if tag == "term":
                self.para(self.text_of(child))
            elif tag in self.BLOCKS or tag == "def":
                self.block(tag, child)

    def on_table_wrap(self, element: Element) -> None:
        self.para(self.labelled(element))
        caption = _child(element, "caption")
        for paragraph in _children(caption, "p") if caption is not None else []:
            self.mixed(paragraph)
        for child in element:
            tag = local(child.tag)
            if tag == "table":
                self.on_table(child)
            elif tag in {"table-wrap-foot", "alternatives"}:
                self.walk(child)

    def on_table(self, element: Element) -> None:
        tgroups = _children(element, "tgroup")
        for tgroup in tgroups:
            self.table(_DocBookWalker.cals_rows(tgroup))
        if not tgroups:
            self.table(html_table_rows(element))

    def on_fig(self, element: Element) -> None:
        graphics = [g for g in element.iter() if local(g.tag) in {"graphic", "media"}]
        self.blocks += [("image",)] * max(1, len(graphics))
        self.para(self.labelled(element))
        caption = _child(element, "caption")
        for paragraph in _children(caption, "p") if caption is not None else []:
            self.mixed(paragraph)

    def on_graphic(self, _element: Element) -> None:
        self.blocks.append(("image",))

    on_media = on_graphic

    def on_supplementary_material(self, element: Element) -> None:
        self.para(self.labelled(element))
        caption = _child(element, "caption")
        for paragraph in _children(caption, "p") if caption is not None else []:
            self.mixed(paragraph)

    def on_disp_formula(self, element: Element) -> None:
        latex, plain = jats_formula(element)
        if latex or plain:
            self.blocks.append(("math", latex, plain))

    def on_preformat(self, element: Element) -> None:
        text = "".join(element.itertext()).strip("\n")
        if text.strip():
            self.blocks.append(("code", text))

    on_code = on_preformat

    def on_fn_group(self, element: Element) -> None:
        for fn in _children(element, "fn"):
            self.note(fn)


def jats_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """The article title, abstract, body sections by depth, back matter (acknowledgments, appendices,
    references as a numbered list) and footnotes last; journal and article metadata are excluded.
    """
    root = parse_xml(source)
    walker = _JatsWalker()
    for article in root.iter():
        if local(article.tag) == "article":
            walker.walk(article)
            break
    else:
        walker.walk(root)
    return walker.finish()


# ---------------------------------------------------------------------------------------------
# FictionBook
# ---------------------------------------------------------------------------------------------


class _Fb2Walker(_Walker):
    BLOCKS: ClassVar[set[str]] = {
        "section", "title", "p", "poem", "stanza", "v", "subtitle", "epigraph", "cite", "table", "image",
        "text-author", "date", "annotation", "empty-line",
    }  # fmt: skip
    SKIP: ClassVar[set[str]] = {"binary", "stylesheet", "description"}
    IMAGES: ClassVar[set[str]] = {"image"}

    def title_text(self, element: Element) -> str:
        return collapse(" ".join(self.text_of(part) for part in _children(element, "p")) or self.text_of(element))

    def on_section(self, element: Element) -> None:
        outer, self.level = self.level, self.level + 1
        for child in element:
            tag = local(child.tag)
            if tag == "title":
                self.heading(self.level + 1, self.title_text(child))
            elif tag in self.BLOCKS:
                self.block(tag, child)
        self.level = outer

    def on_poem(self, element: Element) -> None:
        for child in element:
            tag = local(child.tag)
            if tag == "title":
                self.heading(self.level + 2, self.title_text(child))
            elif tag in self.BLOCKS:
                self.block(tag, child)

    on_stanza = on_poem

    def on_subtitle(self, element: Element) -> None:
        self.heading(self.level + 2, self.text_of(element))

    def on_title(self, element: Element) -> None:
        for paragraph in _children(element, "p"):
            self.mixed(paragraph)

    def on_image(self, _element: Element) -> None:
        self.blocks.append(("image",))

    def on_empty_line(self, _element: Element) -> None:
        return

    def on_table(self, element: Element) -> None:
        self.table(html_table_rows(element))


def fb2_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    """The book title, body titles and sections as headings by depth, paragraphs, poems (one paragraph
    per verse), epigraphs, citations, tables and images; the description other than the book title and
    embedded binaries are excluded, and note bodies follow the main body as paragraphs.
    """
    root = parse_xml(source)
    book = next((element for element in root.iter() if local(element.tag) == "FictionBook"), root)
    out: list[Block] = []
    title_info = next((element for element in book.iter() if local(element.tag) == "title-info"), None)
    book_title = _child(title_info, "book-title") if title_info is not None else None
    book_title_text = collapse("".join(book_title.itertext())) if book_title is not None else ""
    if book_title_text:
        out.append(("heading", 1, book_title_text))
    notes: list[Block] = []
    for body in _children(book, "body"):
        walker = _Fb2Walker()
        for child in body:
            tag = local(child.tag)
            if tag == "title":
                text = walker.title_text(child)
                if text and text != book_title_text:
                    walker.heading(1, text)
            elif tag in walker.BLOCKS:
                walker.block(tag, child)
        if body.get("name") in {"notes", "comments", "footnotes"}:
            notes += [("para", block[2]) if block[0] == "heading" else block for block in walker.finish()]
        else:
            out += walker.finish()
    return out + notes
