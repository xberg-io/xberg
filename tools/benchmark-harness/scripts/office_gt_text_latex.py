"""LaTeX reader for office_gt: a pylatexenc node walk into blocks.

pylatexenc's LatexWalker parses the source into nodes; this module walks the `document` environment
for structure (sections, lists, tables, display math, code, figures) and uses LatexNodes2Text for
the text of everything else (accents, symbols, ligatures such as `---` and quotes).
"""

from __future__ import annotations

import re
from typing import IO, TYPE_CHECKING, Any

from office_gt_blocks import Block, alpha, collapse, inline_math, paragraph_blocks, roman
from office_gt_text_common import decode_text, fold_item, read_bytes, span_grid

if TYPE_CHECKING:
    from pathlib import Path

_SECTIONS = {"part": 0, "chapter": 1, "section": 2, "subsection": 3, "subsubsection": 4, "paragraph": 5}
_SECTIONS["subparagraph"] = 6
_LISTS = {"itemize", "enumerate", "description", "compactitem", "compactenum", "thebibliography"}
_TABLES = {"tabular", "tabular*", "tabularx", "tabulary", "longtable", "longtable*", "supertabular", "tabu"}
_MATH = {
    "equation", "equation*", "displaymath", "align", "align*", "flalign", "flalign*", "alignat", "alignat*",
    "eqnarray", "eqnarray*", "gather", "gather*", "multline", "multline*", "math",
}  # fmt: skip
_ALIGNED = {"align", "align*", "flalign", "flalign*", "alignat", "alignat*", "eqnarray", "eqnarray*"}
_CODE = {"verbatim", "verbatim*", "Verbatim", "lstlisting", "minted", "alltt", "BVerbatim", "LVerbatim", "comment"}
# Macros whose output is not document text here: references and citations render numbers the source
# does not hold, layout and preamble commands render nothing. ~keep
_DROPPED = {
    "label", "ref", "eqref", "pageref", "autoref", "cref", "Cref", "cite", "citep", "citet", "nocite",
    "bibliographystyle", "bibliography", "addbibresource", "printbibliography", "usepackage", "documentclass",
    "newcommand", "renewcommand", "providecommand", "newenvironment", "renewenvironment", "setlength",
    "setcounter", "addtocounter", "hypersetup", "vspace", "hspace", "vskip", "hskip", "tightlist", "centering",
    "raggedright", "raggedleft", "noindent", "newpage", "clearpage", "cleardoublepage", "tableofcontents",
    "listoffigures", "listoftables", "pagestyle", "thispagestyle", "index", "hline", "cline", "toprule",
    "midrule", "bottomrule", "cmidrule", "endhead", "endfirsthead", "endfoot", "endlastfoot", "noalign",
    "addlinespace", "rule", "appendix", "title", "author", "date", "thanks", "linebreak", "pagebreak",
    "nopagebreak", "smallskip", "medskip", "bigskip", "rowcolor", "columncolor", "arraybackslash", "protect",
    "phantomsection", "addcontentsline", "graphicspath", "makeatletter", "makeatother", "frontmatter",
    "mainmatter", "backmatter", "maketitle", "item", "bibitem", "VerbatimFootnotes", "urlstyle", "caption",
}  # fmt: skip
_TEXT_WRAPPERS = {
    "textbf", "textit", "emph", "underline", "textsc", "textrm", "textsf", "texttt", "textup", "textmd",
    "textnormal", "textsl", "mbox", "hbox", "text", "uline", "sout", "uwave", "textsuperscript",
    "textsubscript", "hyperref", "fbox", "framebox", "makebox", "colorbox", "textcolor", "foreignlanguage",
    "enquote", "mathrm", "multirow", "href", "multicolumn",
}  # fmt: skip
_SYMBOLS = {
    "textgreater": ">", "textless": "<", "textbar": "|", "textbackslash": "\\", "textasciitilde": "~",
    "textasciicircum": "^", "textunderscore": "_", "textbraceleft": "{", "textbraceright": "}",
    "textquotedbl": '"', "textquotesingle": "'", "textendash": "\u2013", "textemdash": "\u2014",
}  # fmt: skip
_ENUM_LABELS = (
    lambda n: f"{n}.",
    lambda n: f"({alpha(n)})",
    lambda n: f"{roman(n)}.",
    lambda n: f"{alpha(n).upper()}.",
)
_BLANK_LINE = re.compile(r"\n[ \t]*\n")


def _context() -> Any:
    from pylatexenc.latexwalker import get_default_latex_context_db
    from pylatexenc.macrospec import EnvironmentSpec, MacroSpec

    db = get_default_latex_context_db()
    db.add_context_category(
        "office-gt",
        prepend=True,
        macros=[
            MacroSpec("multicolumn", "{{{"),
            MacroSpec("multirow", "{[{"),
            MacroSpec("href", "{{"),
            MacroSpec("rule", "[{{"),
            MacroSpec("textcolor", "{{"),
            MacroSpec("colorbox", "{{"),
            MacroSpec("foreignlanguage", "{{"),
            MacroSpec("caption", "[{"),
            MacroSpec("includegraphics", "*[{"),
            MacroSpec("addcontentsline", "{{{"),
            *(MacroSpec(name, "{") for name in ("bibliographystyle", "bibliography", "addbibresource", "pagestyle")),
            *(MacroSpec(name, "{") for name in ("thispagestyle", "hypersetup", "graphicspath", "urlstyle", "cline")),
            *(MacroSpec(name, "{{") for name in ("setlength", "setcounter", "addtocounter")),
            *(MacroSpec(name, "*{") for name in ("vspace", "hspace")),
            *(MacroSpec(name, "[{") for name in ("cmidrule", "rowcolor", "columncolor")),
        ],
        environments=[
            EnvironmentSpec("longtable", "[{"),
            EnvironmentSpec("longtable*", "[{"),
            EnvironmentSpec("minted", "[{"),
            EnvironmentSpec("tabulary", "{{"),
        ],
    )
    return db


def _args(node: Any) -> list[Any]:
    return [arg for arg in (node.nodeargd.argnlist if getattr(node, "nodeargd", None) else []) if arg is not None]


def _nodes_of(arg: Any) -> list[Any]:
    from pylatexenc.latexwalker import LatexGroupNode

    return list(arg.nodelist) if isinstance(arg, LatexGroupNode) else [arg]


class _LatexWalker:
    def __init__(self, source: str) -> None:
        from pylatexenc.latex2text import LatexNodes2Text

        self.source = source
        self.text_converter = LatexNodes2Text(math_mode="text", strict_latex_spaces=True)
        self.blocks: list[Block] = []
        self.notes: list[Block] = []
        self.inline: list[str] = []
        self.images = 0
        self.depth = 0
        self.enum_depth = 0
        self.level_base = 1
        self.title: dict[str, str] = {}

    # Inline -----------------------------------------------------------------------------------

    def plain(self, nodes: list[Any]) -> str:
        return collapse(self.text_converter.nodelist_to_text(nodes))

    def text(self, nodes: list[Any]) -> str:
        return "".join(self.inline_node(node) for node in nodes if node is not None)

    def inline_node(self, node: Any) -> str:
        from pylatexenc import latexwalker as lw

        if isinstance(node, lw.LatexCommentNode):
            return ""
        if isinstance(node, lw.LatexGroupNode):
            return self.text(node.nodelist)
        if isinstance(node, lw.LatexMathNode):
            latex = "".join(n.latex_verbatim() for n in node.nodelist)
            return inline_math(latex, self.plain(node.nodelist))
        if isinstance(node, lw.LatexMacroNode):
            return self.inline_macro(node)
        if isinstance(node, lw.LatexCharsNode):
            return node.chars
        if isinstance(node, lw.LatexEnvironmentNode):
            return self.text(node.nodelist)
        return self.text_converter.nodelist_to_text([node])

    def inline_macro(self, node: Any) -> str:
        name = node.macroname
        if name in _DROPPED:
            return ""
        if name == "footnote":
            note = self.child()
            note.walk(_nodes_of(_args(node)[-1]) if _args(node) else [])
            self.notes += note.finish()
            return ""
        if name == "includegraphics":
            self.images += 1
            return ""
        if name in {"\\", "newline", "par"}:
            return " "
        if name == "and":
            return ", "
        if name in _SYMBOLS:
            return _SYMBOLS[name]
        if name == "verb" and _args(node):
            return getattr(_args(node)[0], "chars", "")
        if name in _TEXT_WRAPPERS and _args(node):
            return self.text(_nodes_of(_args(node)[-1]))
        return self.text_converter.nodelist_to_text([node])

    # Blocks -----------------------------------------------------------------------------------

    def child(self) -> _LatexWalker:
        walker = _LatexWalker.__new__(_LatexWalker)
        walker.__dict__ |= self.__dict__ | {"blocks": [], "notes": [], "inline": [], "images": 0}
        return walker

    def flush(self) -> None:
        self.blocks += paragraph_blocks(collapse("".join(self.inline)))
        self.inline = []
        self.blocks += [("image",)] * self.images
        self.images = 0

    def finish(self) -> list[Block]:
        self.flush()
        return self.blocks + self.notes

    def walk(self, nodes: list[Any]) -> None:
        from pylatexenc import latexwalker as lw

        skip_def = 0
        for node in nodes:
            if skip_def:
                skip_def -= 1
                continue
            if isinstance(node, lw.LatexCharsNode) and _BLANK_LINE.search(node.chars):
                parts = _BLANK_LINE.split(node.chars)
                self.inline.append(parts[0])
                for part in parts[1:]:
                    self.flush()
                    self.inline.append(part)
            elif isinstance(node, lw.LatexMacroNode) and node.macroname == "def":
                skip_def = 2
            elif isinstance(node, lw.LatexMacroNode) and self.block_macro(node):
                continue
            elif isinstance(node, lw.LatexEnvironmentNode):
                self.flush()
                self.environment(node)
            elif isinstance(node, lw.LatexMathNode) and node.displaytype == "display":
                self.flush()
                self.math("".join(n.latex_verbatim() for n in node.nodelist), node.nodelist)
            elif isinstance(node, lw.LatexGroupNode) and self.has_blocks(node.nodelist):
                self.walk(node.nodelist)
            else:
                self.inline.append(self.inline_node(node))

    def has_blocks(self, nodes: list[Any]) -> bool:
        from pylatexenc import latexwalker as lw

        return any(
            isinstance(node, lw.LatexEnvironmentNode)
            or (isinstance(node, lw.LatexMacroNode) and node.macroname in {*_SECTIONS, "caption", "par"})
            for node in nodes
        )

    def block_macro(self, node: Any) -> bool:
        """Handle a macro that starts or ends a block; False for inline macros."""
        name = node.macroname
        if name in _SECTIONS:
            self.flush()
            heading = self.text(_nodes_of(_args(node)[-1])) if _args(node) else ""
            level = _SECTIONS[name] - self.level_base + 1 + (1 if self.title.get("shown") else 0)
            if collapse(heading):
                self.blocks.append(("heading", max(1, min(level, 6)), collapse(heading)))
            return True
        if name == "par":
            self.flush()
            return True
        if name == "maketitle":
            self.flush()
            self.make_title()
            return True
        if name == "caption":
            self.flush()
            self.blocks += paragraph_blocks(collapse(self.text(_nodes_of(_args(node)[-1])) if _args(node) else ""))
            return True
        return False

    def make_title(self) -> None:
        if self.title.get("title"):
            self.blocks.append(("heading", 1, self.title["title"]))
            self.title["shown"] = "1"
        for key in ("author", "date"):
            if self.title.get(key):
                self.blocks.append(("para", self.title[key]))

    def environment(self, node: Any) -> None:
        name = node.environmentname
        if name in _LISTS:
            self.list(node)
        elif name in _TABLES:
            self.table(node)
        elif name in _MATH:
            body = self.raw_body(node)
            body = re.sub(r"\\label\{[^}]*\}|\\nonumber\b|\\notag\b", "", body).strip()
            if name in _ALIGNED:
                body = f"\\begin{{aligned}}{body}\\end{{aligned}}"
            elif name.startswith("gather"):
                body = f"\\begin{{gathered}}{body}\\end{{gathered}}"
            self.math(body, node.nodelist)
        elif name in _CODE:
            if name != "comment":
                text = self.raw_body(node).strip("\n")
                if text.strip():
                    self.blocks.append(("code", text))
        elif name == "abstract":
            self.blocks.append(("para", "Abstract"))
            self.walk(node.nodelist)
            self.flush()
        else:
            self.walk(node.nodelist)
            self.flush()

    def raw_body(self, node: Any) -> str:
        r"""The environment's source between `\begin{..}` (and its arguments) and `\end{..}`."""
        raw = self.source[node.pos : node.pos + node.len]
        name = re.escape(node.environmentname)
        raw = re.sub(rf"^\\begin\s*\{{{name}\}}(\s*\[[^\]\n]*\])?(\s*\{{[^}}\n]*\}})?", "", raw)
        return re.sub(rf"\\end\s*\{{{name}\}}$", "", raw)

    def math(self, latex: str, nodes: list[Any]) -> None:
        latex = collapse(latex)
        if latex:
            self.blocks.append(("math", latex, self.plain(nodes) or latex))

    def list(self, node: Any) -> None:
        from pylatexenc import latexwalker as lw

        name = node.environmentname
        ordered = name in {"enumerate", "compactenum", "thebibliography"}
        if name == "thebibliography":
            self.blocks.append(("heading", 2 - self.level_base + 1 + bool(self.title.get("shown")), "References"))
        items: list[tuple[Any, list[Any]]] = []
        for child in node.nodelist:
            if isinstance(child, lw.LatexMacroNode) and child.macroname in {"item", "bibitem"}:
                items.append((child, []))
            elif items:
                items[-1][1].append(child)
        depth, enum_depth = self.depth, self.enum_depth
        self.depth += 1
        self.enum_depth += ordered
        for number, (item, content) in enumerate(items, 1):
            begin = len(self.blocks)
            self.walk(content)
            self.flush()
            term = collapse(self.text(_nodes_of(_args(item)[0]))) if _args(item) and item.macroname == "item" else ""
            label = _ENUM_LABELS[min(enum_depth, 3)](number) if ordered else None
            if term and name == "description":
                head = self.blocks[begin] if len(self.blocks) > begin else None
                merged = ("para", f"{term} {head[1]}") if head is not None and head[0] == "para" else None
                self.blocks[begin : begin + (merged is not None)] = [merged or ("para", term)]
            elif term:
                label = term
            fold_item(self.blocks, begin, depth, ordered, label=label, number=number if ordered else None)
        self.depth, self.enum_depth = depth, enum_depth

    def table(self, node: Any) -> None:
        from pylatexenc import latexwalker as lw

        rows: list[list[tuple[str, int, int]]] = []
        row: list[tuple[str, int, int]] = []
        cell: list[Any] = []

        def end_cell() -> None:
            span = next(
                (
                    int(self.plain(_nodes_of(_args(n)[0])) or 1)
                    for n in cell
                    if getattr(n, "macroname", "") == "multicolumn" and _args(n)
                ),
                1,
            )
            row.append((collapse(self.text(cell)), 1, span))
            cell.clear()

        for child in node.nodelist:
            if isinstance(child, lw.LatexSpecialsNode) and child.specials_chars == "&":
                end_cell()
            elif isinstance(child, lw.LatexMacroNode) and child.macroname in {"\\", "tabularnewline"}:
                end_cell()
                rows.append(row)
                row = []
            elif isinstance(child, lw.LatexMacroNode) and child.macroname == "caption":
                self.block_macro(child)
            else:
                cell.append(child)
        if collapse(self.text(cell)) or row:
            end_cell()
            rows.append(row)
        rows = [r for r in rows if any(text for text, _, _ in r)]
        grid = span_grid(rows)
        self.images = 0
        if grid:
            self.blocks.append(("table", grid))


def _title_parts(walker: _LatexWalker, nodes: list[Any]) -> None:
    from pylatexenc import latexwalker as lw

    for node in nodes:
        if isinstance(node, lw.LatexMacroNode) and node.macroname in {"title", "author", "date"} and _args(node):
            value = walker.text(_nodes_of(_args(node)[-1]))
            walker.title[node.macroname] = re.sub(r"\s+,", ",", collapse(value))


def _section_names(nodes: list[Any]) -> set[str]:
    from pylatexenc import latexwalker as lw

    names: set[str] = set()
    for node in nodes:
        if isinstance(node, lw.LatexMacroNode) and node.macroname in _SECTIONS:
            names.add(node.macroname)
        elif isinstance(node, (lw.LatexEnvironmentNode, lw.LatexGroupNode)):
            names |= _section_names(node.nodelist)
    return names


def latex_blocks(source: str | Path | IO[bytes]) -> list[Block]:
    r"""Blocks of a LaTeX document's `document` environment (the whole file when it has none).

    `\maketitle` shows the title as a level-1 heading and the author and date as paragraphs; sections
    nest below it from the outermost sectioning command used. Lists (enumerate labels follow LaTeX's
    defaults per level), tabular-family tables (rules dropped, `\multicolumn` spans), display math
    environments (the LaTeX kept, align-family bodies wrapped in `aligned`), verbatim-family code,
    captions, `\includegraphics` images, inline math and footnotes (after the body) are kept;
    preamble, comments, labels, references and citations are excluded.
    """
    from pylatexenc.latexwalker import LatexEnvironmentNode, LatexWalker

    text = decode_text(read_bytes(source))
    nodes = LatexWalker(text, latex_context=_context(), tolerant_parsing=True).get_latex_nodes()[0]
    document = next(
        (node for node in nodes if isinstance(node, LatexEnvironmentNode) and node.environmentname == "document"),
        None,
    )
    walker = _LatexWalker(text)
    _title_parts(walker, nodes)
    body = list(document.nodelist) if document is not None else nodes
    if document is not None:
        _title_parts(walker, body)
    used = _section_names(body)
    walker.level_base = min((_SECTIONS[name] for name in used), default=1)
    walker.walk(body)
    walker.title.pop("shown", None)
    return walker.finish()
