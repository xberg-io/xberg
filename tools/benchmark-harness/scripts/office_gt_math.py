"""Office Math (OMML) and MathML to LaTeX for office_gt.

OMML follows ECMA-376 Part 1, section 22.1 (Math): `m:oMath`/`m:oMathPara`, `m:r`/`m:t` runs,
`m:f` fractions, `m:sSup`/`m:sSub`/`m:sSubSup`/`m:sPre` scripts, `m:rad` radicals, `m:nary`
n-ary operators, `m:d` delimiters, `m:m` matrices, `m:eqArr` equation arrays, `m:acc` accents,
`m:bar`, `m:groupChr`, `m:limLow`/`m:limUpp`, `m:func`/`m:fName`, `m:box`/`m:borderBox`/`m:phant`.
MathML follows the presentation elements of MathML 3 (W3C), which ODF formula objects and
EPUB/HTML embed. Each converter returns (latex, plain): the LaTeX the markdown ground truth writes
between `$`, and the visible characters, space-separated, that the plaintext keeps.
"""

from __future__ import annotations

# The symbol tables map Unicode math characters, which look like Latin ones by design. ~keep
# ruff: noqa: RUF001
from dataclasses import dataclass, field
from typing import Any

_GREEK = {
    "α": "alpha", "β": "beta", "γ": "gamma", "δ": "delta", "ε": "varepsilon", "ϵ": "epsilon", "ζ": "zeta",
    "η": "eta", "θ": "theta", "ϑ": "vartheta", "ι": "iota", "κ": "kappa", "λ": "lambda", "μ": "mu", "ν": "nu",
    "ξ": "xi", "π": "pi", "ϖ": "varpi", "ρ": "rho", "ϱ": "varrho", "σ": "sigma", "ς": "varsigma", "τ": "tau",
    "υ": "upsilon", "φ": "varphi", "ϕ": "phi", "χ": "chi", "ψ": "psi", "ω": "omega", "Γ": "Gamma",
    "Δ": "Delta", "Θ": "Theta", "Λ": "Lambda", "Ξ": "Xi", "Π": "Pi", "Σ": "Sigma", "Υ": "Upsilon",
    "Φ": "Phi", "Ψ": "Psi", "Ω": "Omega",
}  # fmt: skip
_SYMBOLS = {
    "±": "pm", "∓": "mp", "×": "times", "÷": "div", "⋅": "cdot", "·": "cdot", "∗": "ast", "∘": "circ",
    "•": "bullet", "≤": "leq", "≥": "geq", "≠": "neq", "≈": "approx", "≡": "equiv", "∼": "sim", "≃": "simeq",
    "≅": "cong", "∝": "propto", "≪": "ll", "≫": "gg", "∈": "in", "∉": "notin", "∋": "ni", "⊂": "subset",
    "⊃": "supset", "⊆": "subseteq", "⊇": "supseteq", "∪": "cup", "∩": "cap", "∧": "wedge", "∨": "vee",
    "¬": "neg", "∀": "forall", "∃": "exists", "∄": "nexists", "∅": "emptyset", "∞": "infty", "∂": "partial",
    "∇": "nabla", "→": "rightarrow", "←": "leftarrow", "↔": "leftrightarrow", "⇒": "Rightarrow",
    "⇐": "Leftarrow", "⇔": "Leftrightarrow", "↦": "mapsto", "↑": "uparrow", "↓": "downarrow", "…": "ldots",
    "⋯": "cdots", "⋮": "vdots", "⋱": "ddots", "ℏ": "hbar", "ℓ": "ell", "∑": "sum", "∏": "prod", "∐": "coprod",
    "∫": "int", "∬": "iint", "∭": "iiint", "∮": "oint", "√": "surd", "⊥": "perp", "∥": "parallel",
    "∠": "angle", "△": "triangle", "⊕": "oplus", "⊗": "otimes", "∖": "setminus", "⟨": "langle",
    "⟩": "rangle", "⌊": "lfloor", "⌋": "rfloor", "⌈": "lceil", "⌉": "rceil", "∣": "mid", "‖": "Vert",
    "⋃": "bigcup", "⋂": "bigcap", "⋁": "bigvee", "⋀": "bigwedge",
}  # fmt: skip
_LITERAL = {"−": "-", "′": "'", "″": "''", "°": "^{\\circ}", "ℝ": "\\mathbb{R}", "ℕ": "\\mathbb{N}"}
_LITERAL |= {"ℤ": "\\mathbb{Z}", "ℚ": "\\mathbb{Q}", "ℂ": "\\mathbb{C}", "⁡": "", "⁢": "", "⁣": ""}
_ESCAPED = {"{": "\\{", "}": "\\}", "%": "\\%", "#": "\\#", "&": "\\&", "_": "\\_", "$": "\\$"}
_ESCAPED |= {"\\": "\\backslash ", "^": "\\hat{}", "~": "\\sim "}
FUNCTIONS = {
    "sin", "cos", "tan", "cot", "sec", "csc", "arcsin", "arccos", "arctan", "sinh", "cosh", "tanh", "coth",
    "log", "ln", "lg", "exp", "lim", "limsup", "liminf", "max", "min", "sup", "inf", "det", "gcd", "deg",
    "arg", "dim", "ker", "hom", "Pr",
}  # fmt: skip
_LIMIT_FUNCTIONS = {"lim", "limsup", "liminf", "max", "min", "sup", "inf"}
_DELIMITERS = {"(": "(", ")": ")", "[": "[", "]": "]", "{": "\\{", "}": "\\}", "|": "\\vert", "‖": "\\Vert"}
_DELIMITERS |= {"⟨": "\\langle", "⟩": "\\rangle", "〈": "\\langle", "〉": "\\rangle", "⌊": "\\lfloor"}
_DELIMITERS |= {"⌋": "\\rfloor", "⌈": "\\lceil", "⌉": "\\rceil", "": "."}
_ACCENTS = {
    "̂": "hat", "^": "hat", "ˆ": "hat", "̃": "tilde", "~": "tilde", "˜": "tilde", "̄": "bar",
    "¯": "bar", "̅": "overline", "‾": "overline", "̇": "dot", "˙": "dot", "̈": "ddot",
    "¨": "ddot", "⃗": "vec", "→": "vec", "́": "acute", "´": "acute", "̀": "grave",
    "`": "grave", "̆": "breve", "˘": "breve", "̌": "check", "ˇ": "check", "⃖": "overleftarrow",
    "⃡": "overleftrightarrow",
}  # fmt: skip
_BINOMIAL = "\\genfrac{}{}{0pt}{}"
_BIG_OPERATORS = {"∑", "∏", "∐", "∫", "∬", "∭", "∮", "⋃", "⋂", "⋁", "⋀"}


def tex_text(text: str) -> str:
    """LaTeX for math-mode text: symbols become commands, specials are escaped."""
    out = []
    for char in text:
        if char in _GREEK:
            out.append(f"\\{_GREEK[char]} ")
        elif char in _SYMBOLS:
            out.append(f"\\{_SYMBOLS[char]} ")
        elif char in _LITERAL:
            out.append(_LITERAL[char])
        elif char in _ESCAPED:
            out.append(_ESCAPED[char])
        else:
            out.append(char)
    return "".join(out)


_TEXT_ESCAPED = {"\\": "\\textbackslash{}", "{": "\\{", "}": "\\}", "$": "\\$", "%": "\\%", "#": "\\#"}
_TEXT_ESCAPED |= {"&": "\\&", "_": "\\_", "^": "\\textasciicircum{}", "~": "\\textasciitilde{}"}


def text_mode(text: str) -> str:
    """Wrap text in a LaTeX text command with text-mode escapes, so no character ends the math span."""
    return "\\text{" + "".join(_TEXT_ESCAPED.get(char, char) for char in text) + "}"


def group(latex: str) -> str:
    """`latex` as a script or command argument: bare when it is one character or command."""
    stripped = latex.strip()
    if len(stripped) == 1 or (stripped.startswith("\\") and stripped[1:].isalpha()):
        return stripped
    return "{" + stripped + "}"


def delimiter(char: str) -> str:
    return _DELIMITERS.get(char, tex_text(char).strip() or ".")


def tidy(latex: str) -> str:
    """Collapse whitespace and drop the space before a closing brace or after an opening one."""
    latex = " ".join(latex.split())
    return latex.replace("{ ", "{").replace(" }", "}")


@dataclass
class _Result:
    leaves: list[str] = field(default_factory=list)

    def plain(self) -> str:
        return " ".join(" ".join(self.leaves).split())


# ---------------------------------------------------------------------------------------------
# OMML (ECMA-376 Part 1, 22.1)
# ---------------------------------------------------------------------------------------------

_M = "{http://schemas.openxmlformats.org/officeDocument/2006/math}"
_W = "{http://schemas.openxmlformats.org/wordprocessingml/2006/main}"


def _local(element: Any) -> str:
    tag = element.tag if isinstance(element.tag, str) else ""
    return tag.rsplit("}", 1)[-1]


def _prop(element: Any, pr: str, name: str) -> str | None:
    """The `m:val` of `<pr>/<name>` under `element`, "" when present without a value, None when absent."""
    holder = element.find(f"{_M}{pr}")
    found = holder.find(f"{_M}{name}") if holder is not None else None
    if found is None:
        return None
    return found.get(f"{_M}val", "")


def _on(value: str | None) -> bool:
    return value is not None and value not in {"0", "false", "off"}


def _is_binomial(delimiter_element: Any) -> bool:
    """A parenthesised bar-less fraction and nothing else: how Word builds a binomial coefficient."""
    items = delimiter_element.findall(f"{_M}e")
    content = [child for child in items[0] if not _local(child).endswith("Pr")] if len(items) == 1 else []
    return len(content) == 1 and _local(content[0]) == "f" and _prop(content[0], "fPr", "type") == "noBar"


class _Omml:
    def __init__(self) -> None:
        self.result = _Result()
        self.in_function_name = False

    def child(self, element: Any, name: str) -> str:
        found = element.find(f"{_M}{name}")
        return "" if found is None else self.convert(found)

    def children(self, element: Any) -> str:
        return "".join(self.convert(child) for child in element)

    def run(self, run: Any) -> str:
        text = "".join(t.text or "" for t in run.iter() if t.tag in {f"{_M}t", f"{_W}t"})
        if not text:
            return ""
        self.result.leaves.append(text)
        style = _prop(run, "rPr", "sty")
        stripped = text.strip()
        if _on(_prop(run, "rPr", "nor")):
            return text_mode(text)
        if stripped in FUNCTIONS and (style == "p" or self.in_function_name):
            return f"\\{stripped} "
        script = _prop(run, "rPr", "scr")
        wrapper = {"double-struck": "mathbb", "script": "mathcal", "fraktur": "mathfrak"}.get(script or "")
        if wrapper:
            return f"\\{wrapper}{{{tex_text(text)}}}"
        if style == "b":
            return f"\\mathbf{{{tex_text(text)}}}"
        if (style == "p" or self.in_function_name) and len(stripped) > 1 and stripped.isalpha():
            return f"\\mathrm{{{stripped}}}"
        return tex_text(text)

    def fraction(self, element: Any) -> str:
        kind = _prop(element, "fPr", "type") or "bar"
        num, den = self.child(element, "num"), self.child(element, "den")
        if kind == "lin":
            return f"{group(num)}/{group(den)}"
        if kind == "skw":
            return f"^{{{num}}}/_{{{den}}}"
        if kind == "noBar":
            return f"\\genfrac{{}}{{}}{{0pt}}{{}}{{{num}}}{{{den}}}"
        return f"\\frac{{{num}}}{{{den}}}"

    def radical(self, element: Any) -> str:
        degree = "" if _on(_prop(element, "radPr", "degHide")) else self.child(element, "deg")
        body = self.child(element, "e")
        return f"\\sqrt[{degree}]{{{body}}}" if degree.strip() else f"\\sqrt{{{body}}}"

    def nary(self, element: Any) -> str:
        char = _prop(element, "naryPr", "chr")
        char = "∫" if char is None else char
        operator = f"\\{_SYMBOLS[char]}" if char in _SYMBOLS else tex_text(char)
        sub = "" if _on(_prop(element, "naryPr", "subHide")) else self.child(element, "sub")
        sup = "" if _on(_prop(element, "naryPr", "supHide")) else self.child(element, "sup")
        out = operator
        if sub.strip():
            out += f"_{{{sub}}}"
        if sup.strip():
            out += f"^{{{sup}}}"
        return f"{out} {self.child(element, 'e')}"

    def delimiters(self, element: Any) -> str:
        begin = _prop(element, "dPr", "begChr")
        end = _prop(element, "dPr", "endChr")
        separator = _prop(element, "dPr", "sepChr")
        separator = "|" if separator is None else separator
        parts = [self.convert(e) for e in element.findall(f"{_M}e")]
        sep = " \\middle\\vert " if separator == "|" else f" {tex_text(separator)} "
        opening = delimiter("(" if begin is None else begin)
        closing = delimiter(")" if end is None else end)
        if begin is None and end is None and _is_binomial(element):
            return "\\binom" + parts[0][len(_BINOMIAL) :]
        return f"\\left{opening} {sep.join(parts)} \\right{closing}"

    def matrix(self, element: Any) -> str:
        rows = [" & ".join(self.convert(e) for e in row.findall(f"{_M}e")) for row in element.findall(f"{_M}mr")]
        return "\\begin{matrix} " + " \\\\ ".join(rows) + " \\end{matrix}"

    def accent(self, element: Any) -> str:
        char = _prop(element, "accPr", "chr")
        command = _ACCENTS.get("̂" if char is None else char, "hat")
        return f"\\{command}{{{self.child(element, 'e')}}}"

    def group_character(self, element: Any) -> str:
        char = _prop(element, "groupChrPr", "chr") or "⏟"
        top = (_prop(element, "groupChrPr", "pos") or "bot") == "top"
        body = self.child(element, "e")
        if char in {"⏟", "︸"}:
            return f"\\underbrace{{{body}}}"
        if char in {"⏞", "︷"}:
            return f"\\overbrace{{{body}}}"
        return f"\\{'overset' if top else 'underset'}{{{tex_text(char).strip()}}}{{{body}}}"

    def limit(self, element: Any, lower: bool) -> str:
        body, limit = self.child(element, "e"), self.child(element, "lim")
        name = body.strip().lstrip("\\").strip()
        if lower and name in _LIMIT_FUNCTIONS:
            return f"\\{name}_{{{limit}}} "
        return f"\\{'underset' if lower else 'overset'}{{{limit}}}{{{body}}}"

    def function(self, element: Any) -> str:
        self.in_function_name = True
        name = self.child(element, "fName")
        self.in_function_name = False
        return f"{name} {self.child(element, 'e')}"

    def convert(self, element: Any) -> str:
        """LaTeX for one OMML element."""
        name = _local(element)
        if name in {"t", "del"} or name.endswith("Pr"):
            return ""
        scripts = {
            "sSup": lambda e: f"{group(self.child(e, 'e'))}^{{{self.child(e, 'sup')}}}",
            "sSub": lambda e: f"{group(self.child(e, 'e'))}_{{{self.child(e, 'sub')}}}",
            "sSubSup": lambda e: f"{group(self.child(e, 'e'))}_{{{self.child(e, 'sub')}}}^{{{self.child(e, 'sup')}}}",
            "sPre": lambda e: f"{{}}_{{{self.child(e, 'sub')}}}^{{{self.child(e, 'sup')}}}{group(self.child(e, 'e'))}",
            "rad": self.radical,
            "bar": lambda e: (
                f"\\{'overline' if _prop(e, 'barPr', 'pos') == 'top' else 'underline'}{{{self.child(e, 'e')}}}"
            ),
            "borderBox": lambda e: f"\\boxed{{{self.child(e, 'e')}}}",
            "phant": lambda e: "" if _prop(e, "phantPr", "show") in {"0", "false", "off"} else self.child(e, "e"),
            "eqArr": lambda e: (
                "\\begin{aligned} " + " \\\\ ".join(self.convert(x) for x in e.findall(f"{_M}e")) + " \\end{aligned}"
            ),
            "limLow": lambda e: self.limit(e, lower=True),
            "limUpp": lambda e: self.limit(e, lower=False),
        }
        handlers = {
            "r": self.run,
            "f": self.fraction,
            "nary": self.nary,
            "d": self.delimiters,
            "m": self.matrix,
            "acc": self.accent,
            "groupChr": self.group_character,
            "func": self.function,
            **scripts,
        }
        handler = handlers.get(name)
        return handler(element) if handler else self.children(element)


def omml_to_latex(element: Any) -> tuple[str, str]:
    """(LaTeX, plaintext) for an `m:oMath` element."""
    converter = _Omml()
    latex = converter.convert(element)
    return tidy(latex), converter.result.plain()


# ---------------------------------------------------------------------------------------------
# MathML (presentation markup)
# ---------------------------------------------------------------------------------------------


@dataclass
class MathNode:
    """A namespace-free MathML element: the shape html.parser nodes already have."""

    tag: str
    attrs: dict[str, str]
    children: list = field(default_factory=list)


def from_etree(element: Any) -> MathNode:
    """A MathNode tree from an ElementTree element, dropping namespaces and keeping text and tails."""
    node = MathNode(element.tag.rsplit("}", 1)[-1], {k.rsplit("}", 1)[-1]: v for k, v in element.attrib.items()})
    if element.text:
        node.children.append(element.text)
    for child in element:
        node.children.append(from_etree(child))
        if child.tail:
            node.children.append(child.tail)
    return node


def _tag(node: Any) -> str:
    return node.tag.rsplit(":", 1)[-1].lower()


def _elements(node: Any) -> list:
    return [child for child in node.children if not isinstance(child, str)]


def _text(node: Any) -> str:
    return "".join(child if isinstance(child, str) else _text(child) for child in node.children).strip()


class _MathML:
    def __init__(self) -> None:
        self.result = _Result()

    def args(self, node: Any, count: int) -> list[str]:
        items = [self.convert(child) for child in _elements(node)]
        return (items + [""] * count)[:count]

    def row(self, node: Any) -> str:
        return " ".join(self.convert(child) for child in _elements(node))

    def token(self, node: Any) -> str:
        text = _text(node)
        if not text:
            return ""
        self.result.leaves.append(text)
        tag = _tag(node)
        if tag in {"mtext", "ms"}:
            return text_mode(text)
        if text in FUNCTIONS:
            return f"\\{text} "
        if tag == "mi" and len(text) > 1 and text.isalpha():
            return f"\\mathrm{{{text}}}"
        if tag == "mi" and node.attrs.get("mathvariant") == "normal" and text.isalpha():
            return f"\\mathrm{{{text}}}"
        return tex_text(text)

    def under_over(self, node: Any) -> str:
        tag = _tag(node)
        parts = _elements(node)
        base_node = parts[0] if parts else None
        base = self.convert(base_node) if base_node is not None else ""
        under = self.convert(parts[1]) if tag in {"munder", "munderover"} and len(parts) > 1 else ""
        over_node = (
            parts[2]
            if tag == "munderover" and len(parts) > 2
            else parts[1]
            if tag == "mover" and len(parts) > 1
            else None
        )
        over_text = _text(over_node) if over_node is not None else ""
        if tag == "mover" and over_text in _ACCENTS and _text(base_node or MathNode("", {})) not in _BIG_OPERATORS:
            return f"\\{_ACCENTS[over_text]}{{{base}}}"
        over = self.convert(over_node) if over_node is not None else ""
        big = base_node is not None and _text(base_node) in _BIG_OPERATORS | FUNCTIONS
        if big:
            return base + (f"_{{{under}}}" if under else "") + (f"^{{{over}}}" if over else "")
        if tag == "mover" and over_text in _ACCENTS:
            return f"\\{_ACCENTS[over_text]}{{{base}}}"
        if tag == "munder" and over_text == "" and len(parts) > 1 and _text(parts[1]) in {"_", "‾", "¯"}:
            return f"\\underline{{{base}}}"
        out = base
        if over:
            out = f"\\overset{{{over}}}{{{out}}}"
        if under:
            out = f"\\underset{{{under}}}{{{out}}}"
        return out

    def fenced(self, node: Any) -> str:
        opening = node.attrs.get("open", "(")
        closing = node.attrs.get("close", ")")
        separators = node.attrs.get("separators", ",").replace(" ", "") or ""
        items = [self.convert(child) for child in _elements(node)]
        out = items[:1]
        for index, item in enumerate(items[1:]):
            sep = separators[min(index, len(separators) - 1)] if separators else ""
            out += [tex_text(sep), item]
        return f"\\left{delimiter(opening)} {' '.join(out)} \\right{delimiter(closing)}"

    def table(self, node: Any) -> str:
        rows = []
        for row in _elements(node):
            cells = _elements(row)[1:] if _tag(row) == "mlabeledtr" else _elements(row)
            rows.append(" & ".join(self.row(cell) for cell in cells))
        return "\\begin{matrix} " + " \\\\ ".join(rows) + " \\end{matrix}"

    def scripts(self, node: Any) -> str:
        tag = _tag(node)
        if tag == "msup":
            base, sup = self.args(node, 2)
            return f"{group(base)}^{{{sup}}}"
        if tag == "msub":
            base, sub = self.args(node, 2)
            return f"{group(base)}_{{{sub}}}"
        if tag == "msubsup":
            base, sub, sup = self.args(node, 3)
            return f"{group(base)}_{{{sub}}}^{{{sup}}}"
        parts = _elements(node)
        base = self.convert(parts[0]) if parts else ""
        post, pre, target = [], [], None
        target = post
        for child in parts[1:]:
            if _tag(child) == "mprescripts":
                target = pre
                continue
            target.append("" if _tag(child) == "none" else self.convert(child))
        out = "".join(f"{{}}_{{{s}}}^{{{p}}}" for s, p in zip(pre[::2], pre[1::2], strict=False)) + group(base)
        return out + "".join(f"_{{{s}}}^{{{p}}}" for s, p in zip(post[::2], post[1::2], strict=False))

    def fraction(self, node: Any) -> str:
        num, den = self.args(node, 2)
        if node.attrs.get("bevelled") == "true":
            return f"{group(num)}/{group(den)}"
        if node.attrs.get("linethickness", "").strip() in {"0", "0pt", "0px", "0em"}:
            return f"\\genfrac{{}}{{}}{{0pt}}{{}}{{{num}}}{{{den}}}"
        return f"\\frac{{{num}}}{{{den}}}"

    def convert(self, node: Any) -> str:
        """LaTeX for one MathML element."""
        if isinstance(node, str):
            return ""
        tag = _tag(node)
        if tag in {"mi", "mn", "mo", "mtext", "ms"}:
            return self.token(node)
        if tag in {"annotation", "annotation-xml", "mphantom", "none", "mprescripts"}:
            return ""
        if tag == "semantics":
            parts = _elements(node)
            return self.convert(parts[0]) if parts else ""
        if tag == "mspace":
            return "\\ "
        if tag == "mfrac":
            return self.fraction(node)
        if tag == "msqrt":
            return f"\\sqrt{{{self.row(node)}}}"
        if tag == "mroot":
            base, index = self.args(node, 2)
            return f"\\sqrt[{index}]{{{base}}}"
        if tag in {"msup", "msub", "msubsup", "mmultiscripts"}:
            return self.scripts(node)
        if tag in {"mover", "munder", "munderover"}:
            return self.under_over(node)
        if tag == "mfenced":
            return self.fenced(node)
        if tag == "mtable":
            return self.table(node)
        if tag == "menclose" and "box" in node.attrs.get("notation", ""):
            return f"\\boxed{{{self.row(node)}}}"
        return self.row(node)


def mathml_to_latex(node: Any) -> tuple[str, str]:
    """(LaTeX, plaintext) for a MathML `math` element (a MathNode or an html.parser node)."""
    converter = _MathML()
    latex = converter.convert(node)
    return tidy(latex), converter.result.plain()


def mathml_is_block(node: Any) -> bool:
    """Whether a MathML `math` element asks for display layout."""
    return node.attrs.get("display") == "block" or node.attrs.get("mode") == "display"
