import importlib.util
import io
import json
import struct
import sys
import tempfile
import unittest
from pathlib import Path

# ~keep: This script intentionally uses unittest so it can run without pytest.
# ruff: noqa: D101, D102, PT009

sys.path.insert(0, str(Path(__file__).resolve().parent))
import office_gt_text_common as common
import office_gt_text_rtf as rtf
import office_gt_text_xml as xml
from office_gt_blocks import render_markdown, render_text


def _has(module: str) -> bool:
    return importlib.util.find_spec(module) is not None


class _RenderCase(unittest.TestCase):
    def assert_renders(self, blocks: list, markdown: str, text: str) -> None:
        self.assertEqual(render_markdown(blocks), markdown)
        self.assertEqual(render_text(blocks), text)


class CommonTests(unittest.TestCase):
    def test_should_fold_item_content_into_text_and_nested_blocks(self):
        blocks = [("para", "intro"), ("para", "more"), ("item", 1, False, "inner"), ("code", "x")]

        common.fold_item(blocks, 0, 0, True, label="a.", number=1)

        self.assertEqual(
            blocks,
            [
                ("item", 0, True, "intro", "a.", 1),
                ("sub", 0, ("para", "more")),
                ("item", 1, False, "inner"),
                ("sub", 0, ("code", "x")),
            ],
        )

    def test_should_parse_fragments_with_html_and_dtd_entities(self):
        root = common.parse_xml(io.BytesIO(b'<!DOCTYPE a [<!ENTITY p "Prod">]><a>&p;&nbsp;&copy;</a><b/>'))

        self.assertEqual([common.local(child.tag) for child in root], ["a", "b"])
        self.assertEqual(root[0].text, "Prod\u00a0\u00a9")

    def test_should_place_spanned_cells_on_a_grid(self):
        grid = common.span_grid([[("a", 2, 1), ("b", 1, 2)], [("c", 1, 1), ("d", 1, 1)]])

        self.assertEqual(grid, [["a", "b", ""], ["", "c", "d"]])


class RtfTests(_RenderCase):
    def test_should_read_headings_lists_tables_fields_images_and_footnotes(self):
        source = (
            rb"{\rtf1\ansi\ansicpg1252{\fonttbl{\f0 Arial;}}{\stylesheet{\s1 heading 1;}}{\info{\title Hidden}}"
            rb"{\header Page header\par}\pard\s1 Title\par\pard Caf\'e9 \u8212? x {\*\bkmkstart b}"
            rb"{\field{\*\fldinst HYPERLINK \"http://a\"}{\fldrslt link}}\chftn{\footnote Note text.}{\v hidden}\par"
            rb"\pard{\listtext 1.\tab}One\par\pard\ilvl1{\listtext\'95\tab}Dot\par"
            rb"\trowd\cellx100\cellx200\pard\intbl A\cell B\cell\row\trowd\pard\intbl C\cell D\cell\row"
            rb"\pard{\pict\pngblip 89504e47}\par}"
        )

        self.assert_renders(
            rtf.rtf_blocks(io.BytesIO(source)),
            "# Title\n\nCaf\u00e9 \u2014 x link\n\n1. One\n   - Dot\n\n| A | B |\n| --- | --- |\n| C | D |\n\n"
            "![](image)\n\nNote text.\n",
            "Title\nCaf\u00e9 \u2014 x link\n1. One\nDot\nA B\nC D\nNote text.\n",
        )

    def test_should_read_outline_levels_hanging_indent_markers_and_unicode_skips(self):
        source = (
            rb"{\rtf1\ansi{\pard\outlinelevel1 Sub\par}{\pard\fi-360\li360 \bullet\tab Point\par}"
            rb"{\pard\fi-360\li720 2.\tab Second\par}{\pard\caps up {\uc2\u228\'e4\'e4x}\par}"
            b"{\\pard line\\\nnext\\par}}"
        )

        self.assert_renders(
            rtf.rtf_blocks(io.BytesIO(source)),
            "## Sub\n\n- Point\n  2. Second\n\nUP \u00c4X\n\nline\n\nnext\n",
            "Sub\nPoint\n2. Second\nUP \u00c4X\nline\nnext\n",
        )


class XmlTests(_RenderCase):
    def test_should_read_opml_outline_as_nested_items_with_notes(self):
        source = (
            b'<?xml version="1.0"?><opml version="2.0"><head><title>Feeds</title></head><body>'
            b'<outline text="News"><outline text="&lt;b&gt;Tech&lt;/b&gt;" _note="Daily.&#10;&#10;Free."/></outline>'
            b'<outline text="Blogs"/></body></opml>'
        )

        self.assert_renders(
            xml.opml_blocks(io.BytesIO(source)),
            "# Feeds\n\n- News\n  - Tech\n\n    Daily.\n\n    Free.\n\n- Blogs\n",
            "Feeds\nNews\nTech\nDaily.\nFree.\nBlogs\n",
        )

    def test_should_read_docbook_sections_lists_tables_xrefs_and_footnotes(self):
        source = b"""<!DOCTYPE article [<!ENTITY product "Widget">]>
<article xmlns="http://docbook.org/ns/docbook"><info><title>Guide</title></info>
<section xml:id="s1"><title>Setup</title>
<para>Install &product;&nbsp;now<footnote><para>Needs root.</para></footnote>, see <xref linkend="s2"/>.</para>
<orderedlist numeration="loweralpha"><listitem><para>First</para>
<itemizedlist><listitem><para>Inner</para></listitem></itemizedlist></listitem>
<listitem><para>Second</para></listitem></orderedlist>
<programlisting>make
make install</programlisting>
<informaltable><tgroup cols="3"><colspec colname="a"/><colspec colname="b"/><colspec colname="c"/>
<thead><row><entry namest="a" nameend="b">Wide</entry><entry>C</entry></row></thead>
<tbody><row><entry>1</entry><entry>2</entry><entry>3</entry></row></tbody></tgroup></informaltable>
<mediaobject><imageobject><imagedata fileref="a.png"/></imageobject></mediaobject></section>
<section xml:id="s2"><title>Usage</title><indexterm><primary>x</primary></indexterm><para>Run it.</para></section>
</article>"""

        self.assert_renders(
            xml.docbook_blocks(io.BytesIO(source)),
            "# Guide\n\n## Setup\n\nInstall Widget now, see Usage.\n\n1. First\n   - Inner\n2. Second\n\n"
            "```\nmake\nmake install\n```\n\n| Wide |  | C |\n| --- | --- | --- |\n| 1 | 2 | 3 |\n\n![](image)\n\n"
            "## Usage\n\nRun it.\n\nNeeds root.\n",
            "Guide\nSetup\nInstall Widget now, see Usage.\na. First\nInner\nb. Second\nmake\nmake install\nWide C\n"
            "1 2 3\nUsage\nRun it.\nNeeds root.\n",
        )

    def test_should_place_cals_entries_at_the_column_they_name(self):
        source = b"""<article xmlns="http://docbook.org/ns/docbook"><informaltable><tgroup cols="3">
<colspec colname="a"/><colspec colname="b"/><colspec colname="c"/>
<spanspec spanname="bc" namest="b" nameend="c"/>
<thead><row><entry>a</entry><entry>b</entry><entry>c</entry></row></thead>
<tbody><row><entry colname="c">9</entry></row>
<row><entry>1</entry><entry spanname="bc">wide</entry></row></tbody></tgroup></informaltable></article>"""

        self.assert_renders(
            xml.docbook_blocks(io.BytesIO(source)),
            "| a | b | c |\n| --- | --- | --- |\n|  |  | 9 |\n| 1 | wide |  |\n",
            "a b c\n9\n1 wide\n",
        )

    def test_should_read_jats_front_body_back_and_formulas(self):
        source = b"""<article xmlns:mml="http://www.w3.org/1998/Math/MathML"><front>
<journal-meta><journal-title>J</journal-title></journal-meta><article-meta>
<title-group><article-title>Caffeine</article-title></title-group>
<contrib-group><contrib><name><surname>Smith</surname></name></contrib></contrib-group>
<abstract><p>Short abstract.</p></abstract></article-meta></front>
<body><sec><label>1</label><title>Intro</title>
<p>Text <inline-formula><tex-math>x^2</tex-math></inline-formula> here<fn><p>A note.</p></fn>.</p>
<list list-type="order"><list-item><p>One</p></list-item><list-item><p>Two</p></list-item></list>
<disp-formula><mml:math><mml:mi>E</mml:mi><mml:mo>=</mml:mo><mml:mi>m</mml:mi></mml:math></disp-formula>
<sec><title>Data</title><table-wrap><label>Table 1</label><caption><title>Results</title></caption>
<table><thead><tr><th>A</th><th>B</th></tr></thead><tbody><tr><td colspan="2">wide</td></tr></tbody></table>
</table-wrap></sec></sec></body>
<back><ref-list><title>References</title><ref><element-citation><person-group><name><surname>Doe</surname>
<given-names>J</given-names></name></person-group><year>2001</year></element-citation></ref></ref-list></back>
</article>"""

        self.assert_renders(
            xml.jats_blocks(io.BytesIO(source)),
            "# Caffeine\n\n## Abstract\n\nShort abstract.\n\n## 1 Intro\n\nText $x^2$ here.\n\n1. One\n2. Two\n\n"
            "$$E = m$$\n\n### Data\n\nTable 1 Results\n\n| A | B |\n| --- | --- |\n| wide |  |\n\n## References\n\n"
            "1. Doe J 2001\n\nA note.\n",
            "Caffeine\nAbstract\nShort abstract.\n1 Intro\nText x^2 here.\n1. One\n2. Two\nE = m\nData\nTable 1 Results\n"
            "A B\nwide\nReferences\n1. Doe J 2001\nA note.\n",
        )

    def test_should_read_fictionbook_body_and_notes_and_skip_description_and_binaries(self):
        source = b"""<?xml version="1.0" encoding="UTF-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0" xmlns:l="http://www.w3.org/1999/xlink">
<description><title-info><book-title>Tale</book-title><annotation><p>Excluded.</p></annotation></title-info>
</description><body><title><p>Tale</p></title><section><title><p>Chapter</p></title><epigraph><p>Quote</p></epigraph>
<p>Hello<a l:href="#n1" type="note">[1]</a>.</p><poem><stanza><v>Line one</v><v>Line two</v></stanza></poem>
<table><tr><th>K</th><th>V</th></tr><tr><td>a</td><td>b</td></tr></table><image l:href="#i"/>
<section><title><p>Part</p></title><p>Deep.</p></section></section></body>
<body name="notes"><section id="n1"><title><p>1</p></title><p>Footnote.</p></section></body>
<binary id="i">AAAA</binary></FictionBook>"""

        self.assert_renders(
            xml.fb2_blocks(io.BytesIO(source)),
            "# Tale\n\n## Chapter\n\nQuote\n\nHello\\[1\\].\n\nLine one\n\nLine two\n\n| K | V |\n| --- | --- |\n"
            "| a | b |\n\n![](image)\n\n### Part\n\nDeep.\n\n1\n\nFootnote.\n",
            "Tale\nChapter\nQuote\nHello[1].\nLine one\nLine two\nK V\na b\nPart\nDeep.\n1\nFootnote.\n",
        )


@unittest.skipUnless(_has("docutils"), "docutils is not installed (uv group bench-gt)")
class RstTests(_RenderCase):
    def test_should_walk_the_doctree_with_title_docinfo_lists_tables_math_and_footnotes(self):
        import office_gt_text_rst as rst

        source = b"""=====
Title
=====

:Author: Ann

Intro with ``code`` and :math:`x^2`\\ [#]_.

Section
=======

3. three
4. four

   * nested

term
   Definition.

.. note:: Careful.

.. code-block:: python

   print(1)

+---+---+
| a | b |
+===+===+
| 1 | 2 |
+---+---+

.. math::

   E = mc^2

.. [#] The note.

.. toctree::

   other
"""

        self.assert_renders(
            rst.rst_blocks(io.BytesIO(source)),
            "# Title\n\nAuthor: Ann\n\nIntro with code and $x^2$.\n\n## Section\n\n3. three\n4. four\n   - nested\n"
            "- term\n\n  Definition.\n\nNote\n\nCareful.\n\n```\nprint(1)\n```\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n\n"
            "$$E = mc^2$$\n\n1 The note.\n",
            "Title\nAuthor: Ann\nIntro with code and x^2 .\nSection\n3. three\n4. four\nnested\nterm\nDefinition.\n"
            "Note\nCareful.\nprint(1)\na b\n1 2\nE = mc^2\n1 The note.\n",
        )


class OrgTests(_RenderCase):
    def test_should_parse_headlines_lists_tables_blocks_and_drop_drawers_and_keywords(self):
        import office_gt_text_org as org

        source = b"""#+TITLE: Notes
#+AUTHOR: Ann
* TODO Tasks :work:
:PROPERTIES:
:ID: 1
:END:
Some /emphasis/ and a [[http://x][link]] with =code=.
- one
  continued
  - nested
1. first
2) second
| a | b |
|---+---|
| 1 | 2 |
#+CAPTION: Cap
#+BEGIN_SRC python
  x = 1
#+END_SRC
** Done [fn:1]
# a comment
[fn:1] Footnote text.
"""

        self.assert_renders(
            org.org_blocks(io.BytesIO(source)),
            "# Notes\n\n## Tasks\n\nSome emphasis and a link with code.\n\n- one continued\n  - nested\n1. first\n"
            "2. second\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n\nCap\n\n```\nx = 1\n```\n\n### Done\n\nFootnote text.\n",
            "Notes\nTasks\nSome emphasis and a link with code.\none continued\nnested\n1. first\n2) second\na b\n1 2\n"
            "Cap\nx = 1\nDone\nFootnote text.\n",
        )


@unittest.skipUnless(_has("pylatexenc"), "pylatexenc is not installed (uv group bench-gt)")
class LatexTests(_RenderCase):
    def test_should_walk_the_document_environment_into_blocks(self):
        import office_gt_text_latex as latex

        source = rb"""\documentclass{article}
\usepackage{amsmath}
\title{Paper}\author{Ann \and Bob}\date{}
\begin{document}
\maketitle
\section{Intro}\label{s}
Text with $x^2$ and \textbf{bold}\footnote{A note.} \cite{k}.

\subsection*{Lists}
\begin{enumerate}
\item One
\begin{enumerate}\item Inner\end{enumerate}
\item[x.] Two
\end{enumerate}
\begin{description}\item[Term] Meaning\end{description}
\begin{tabular}{|l|c|}\hline
A & B \\ \hline
\multicolumn{2}{c}{Wide} \\
\end{tabular}
\begin{align}
a &= b \label{e}\\
c &= d
\end{align}
\begin{verbatim}
raw {code}
\end{verbatim}
\begin{figure}\includegraphics{f.png}\caption{Fig}\end{figure}
\end{document}
"""

        self.assert_renders(
            latex.latex_blocks(io.BytesIO(source)),
            "# Paper\n\nAnn, Bob\n\n## Intro\n\nText with $x^2$ and bold .\n\n### Lists\n\n1. One\n   1. Inner\n2. Two\n"
            "- Term Meaning\n\n| A | B |\n| --- | --- |\n| Wide |  |\n\n"
            "$$\\begin{aligned}a &= b \\\\ c &= d\\end{aligned}$$\n\n```\nraw {code}\n```\n\n![](image)\n\nFig\n\n"
            "A note.\n",
            "Paper\nAnn, Bob\nIntro\nText with x^2 and bold .\nLists\n1. One\n(a) Inner\nx. Two\nTerm Meaning\nA B\n"
            "Wide\na = b c = d\nraw {code}\nFig\nA note.\n",
        )


def _word97_streams(
    paragraphs: list[tuple[str, int, bytes]],
    compressed: bool = True,
    extra: list[tuple[int | None, bytes]] | None = None,
) -> tuple[bytes, bytes]:
    """A minimal WordDocument and table stream: one text piece and one PAPX page.

    Each paragraph is (text with its end mark, istd, grpprl). `extra` appends more table-stream regions in
    order: a FibRgFcLcb97 index and its bytes, or None for bytes no FIB entry points at.
    """
    text_fc, page_number = 0x600, 4
    text = "".join(chunk for chunk, _, _ in paragraphs)
    data = text.encode("cp1252") if compressed else text.encode("utf-16-le")
    cps = len(data) // (1 if compressed else 2)
    word = bytearray(0xA00)
    struct.pack_into("<HH", word, 0, 0xA5EC, 0xC1)
    struct.pack_into("<H", word, 0x20, 14)
    struct.pack_into("<H", word, 0x3E, 22)
    struct.pack_into("<II", word, 0x40 + 12, cps, 0)
    struct.pack_into("<H", word, 0x98, 93)
    word[text_fc : text_fc + len(data)] = data
    page = bytearray(512)
    fc, papx_offset = text_fc, 0x100
    for index, (chunk, istd, grpprl) in enumerate(paragraphs):
        struct.pack_into("<I", page, 4 * index, fc)
        fc += len(chunk) if compressed else len(chunk.encode("utf-16-le"))
        papx = struct.pack("<H", istd) + grpprl
        papx += b"\0" * (1 - len(papx) % 2)
        page[4 * (len(paragraphs) + 1) + 13 * index] = papx_offset // 2
        page[papx_offset : papx_offset + 1 + len(papx)] = bytes([(len(papx) + 1) // 2]) + papx
        papx_offset += 2 + len(papx) + len(papx) % 2
    struct.pack_into("<I", page, 4 * len(paragraphs), fc)
    page[511] = len(paragraphs)
    word[page_number * 512 : page_number * 512 + 512] = page
    stshi = struct.pack("<H", 2) + b"\0" * 16
    stsh = struct.pack("<H", len(stshi)) + stshi + struct.pack("<HH", 2, 0) + struct.pack("<HH", 2, 1)
    fc_pcd = (text_fc * 2) | 0x40000000 if compressed else text_fc
    plc_pcd = struct.pack("<II", 0, cps) + struct.pack("<HIH", 0, fc_pcd, 0)
    clx = b"\x02" + struct.pack("<I", len(plc_pcd)) + plc_pcd
    bte = struct.pack("<III", text_fc, fc, page_number)
    table = b""
    for index, blob in [(1, stsh), (33, clx), (13, bte), *(extra or [])]:
        if index is not None:
            struct.pack_into("<II", word, 0x9A + 8 * index, len(table), len(blob))
        table += blob
    return bytes(word), table


class DocTests(_RenderCase):
    def test_should_read_piece_table_text_with_heading_styles_fields_and_table_rows(self):
        import office_gt_text_doc as doc

        in_table = struct.pack("<HB", 0x2416, 1)
        word, table = _word97_streams(
            [
                ("Title\r", 1, b""),
                ("Body \x13 HYPERLINK x \x14link\x15\x01\r", 0, b""),
                ("A\x07", 0, in_table),
                ("B\x07", 0, in_table),
                ("\x07", 0, in_table + struct.pack("<HB", 0x2417, 1)),
                ("After\r", 0, b""),
            ]
        )

        self.assert_renders(
            doc.stream_blocks(word, table),
            "# Title\n\nBody link\n\n![](image)\n\n| A | B |\n| --- | --- |\n\nAfter\n",
            "Title\nBody link\nA B\nAfter\n",
        )

    def test_should_read_paragraph_marks_by_their_utf16_code_unit_position(self):
        import office_gt_text_doc as doc

        emoji = "\U0001f600" * 8
        word, table = _word97_streams([(f"{emoji}\r", 1, b""), ("Plain\r", 0, b"")], compressed=False)

        self.assert_renders(doc.stream_blocks(word, table), f"# {emoji}\n\nPlain\n", f"{emoji}\nPlain\n")

    def test_should_apply_a_list_level_start_override_from_the_lfo_data(self):
        import office_gt_text_doc as doc

        def lvl(start: int, template: str) -> bytes:
            lvlf = bytearray(28)
            struct.pack_into("<i", lvlf, 0, start)
            return bytes(lvlf) + struct.pack("<H", len(template)) + template.encode("utf-16-le")

        lstf = struct.pack("<i", 100) + b"\0" * 24
        plf_lst = struct.pack("<H", 1) + lstf
        levels = lvl(1, "\0.") * 9
        lfo = struct.pack("<i", 100) + b"\0" * 8 + bytes([1, 0, 0, 0])
        # LFOLVL for ilvl 0 with fStartAt set and iStartAt 5, after the LFOData cp.
        plf_lfo = struct.pack("<I", 1) + lfo + struct.pack("<IiI", 0xFFFFFFFF, 5, 0x10)
        grpprl = struct.pack("<HH", 0x460B, 1) + struct.pack("<HB", 0x260A, 0)
        word, table = _word97_streams([("Item\r", 0, grpprl)], extra=[(73, plf_lst), (None, levels), (74, plf_lfo)])

        self.assert_renders(doc.stream_blocks(word, table), "5. Item\n", "5. Item\n")


class DelimitedTests(_RenderCase):
    def test_should_sniff_the_delimiter_and_drop_blank_rows(self):
        import office_gt_text as text

        self.assert_renders(
            text.csv_blocks(io.BytesIO(b"name;age\nAnn;30\n\nBob;\n")),
            "| name | age |\n| --- | --- |\n| Ann | 30 |\n| Bob |  |\n",
            "name age\nAnn 30\nBob\n",
        )
        self.assert_renders(
            text.tsv_blocks(io.BytesIO(b"a\tb\n1\t2\n")), "| a | b |\n| --- | --- |\n| 1 | 2 |\n", "a b\n1 2\n"
        )

    def test_should_decode_shift_jis_when_the_bytes_are_not_utf8(self):
        import office_gt_text as text

        blocks = text.csv_blocks(io.BytesIO("名前,年齢\n佐藤,30\n".encode("cp932")))

        self.assertEqual(blocks, [("table", [["名前", "年齢"], ["佐藤", "30"]])])


@unittest.skipUnless(_has("xlrd"), "xlrd is not installed (uv group bench-gt)")
class XlsTests(unittest.TestCase):
    def test_should_display_general_numbers_percentages_dates_booleans_and_errors(self):
        import office_gt_text as text
        import xlrd

        cases = [
            ((3.0, xlrd.XL_CELL_NUMBER, "General"), "3"),
            ((2.5, xlrd.XL_CELL_NUMBER, "General"), "2.5"),
            ((0.25, xlrd.XL_CELL_NUMBER, "0%"), "25%"),
            ((45000.0, xlrd.XL_CELL_DATE, "yyyy-mm-dd"), "2023-03-15"),
            ((45000.5, xlrd.XL_CELL_DATE, "yyyy-mm-dd hh:mm"), "2023-03-15 12:00"),
            ((1, xlrd.XL_CELL_BOOLEAN, "General"), "TRUE"),
            ((7, xlrd.XL_CELL_ERROR, "General"), "#DIV/0!"),
            (("  a  b ", xlrd.XL_CELL_TEXT, "@"), "a b"),
            (("", xlrd.XL_CELL_BLANK, "General"), ""),
        ]
        for (value, cell_type, fmt), expected in cases:
            with self.subTest(value=value, fmt=fmt):
                self.assertEqual(text.display_value(value, cell_type, fmt, 0), expected)


@unittest.skipUnless(_has("markdown_it") and _has("mdit_py_plugins"), "markdown-it-py is not installed")
class MarkdownTests(_RenderCase):
    def test_should_read_commonmark_with_tables_math_and_html_and_skip_front_matter(self):
        import office_gt_text as text

        source = b"""---
title: Front
---
# Head

Para with `code`, $x$ and ![alt](a.png).

3. three
4. four

   more

   - nested

| a | b |
|---|---|
| 1 | 2 |

```py
x = 1
```

$$
E = mc^2
$$

<div>html <b>block</b></div>

> quoted
"""

        self.assert_renders(
            text.markdown_blocks(io.BytesIO(source)),
            "# Head\n\nPara with code, $x$ and .\n\n![](image)\n\n3. three\n4. four\n\n   more\n\n   - nested\n\n"
            "| a | b |\n| --- | --- |\n| 1 | 2 |\n\n```\nx = 1\n```\n\n$$E = mc^2$$\n\nhtml block\n\nquoted\n",
            "Head\nPara with code, x and .\n3. three\n4. four\nmore\nnested\na b\n1 2\nx = 1\nE = mc^2\nhtml block\n"
            "quoted\n",
        )

    def test_should_render_notebook_cells_and_the_output_jupyter_displays(self):
        import office_gt_text as text

        notebook = {
            "cells": [
                {"cell_type": "markdown", "source": ["# Title\n", "Text"]},
                {
                    "cell_type": "code",
                    "source": "print(1)",
                    "outputs": [
                        {"output_type": "stream", "name": "stdout", "text": ["1\n"]},
                        {
                            "output_type": "execute_result",
                            "data": {"text/plain": ["'x'"], "text/html": ["<p>Rich</p>"]},
                        },
                        {"output_type": "display_data", "data": {"image/png": "AAAA", "text/plain": ["<Figure>"]}},
                        {
                            "output_type": "display_data",
                            "data": {"text/html": ["\\[E = mc^2\\]"], "text/plain": ["E = mc^2"]},
                        },
                        {"output_type": "display_data", "data": {"text/html": ""}},
                        {"output_type": "error", "traceback": ["\x1b[31mValueError\x1b[0m: bad"]},
                    ],
                },
                {"cell_type": "raw", "source": "raw text"},
            ]
        }

        self.assert_renders(
            text.ipynb_blocks(io.BytesIO(json.dumps(notebook).encode())),
            "# Title\n\nText\n\n```\nprint(1)\n```\n\n```\n1\n```\n\nRich\n\n![](image)\n\n$$E = mc^2$$\n\n"
            "```\nValueError: bad\n```\n",
            "Title\nText\nprint(1)\n1\nRich\nE = mc^2\nValueError: bad\n",
        )


class DispatchTests(unittest.TestCase):
    def test_should_map_every_text_format_to_a_source_name_and_reader(self):
        import office_gt_text as text

        self.assertEqual(
            {kind: source for kind, (source, _) in text.EXTRACTORS.items()},
            {
                "csv": "csv_module",
                "tsv": "csv_module",
                "xls": "xlrd",
                "ipynb": "nbformat_json",
                "md": "markdown_it",
                "markdown": "markdown_it",
                "rtf": "rtf_tokenizer",
                "rst": "docutils",
                "opml": "opml_xml",
                "docbook": "docbook_xml",
                "dbk": "docbook_xml",
                "jats": "jats_xml",
                "fb2": "fb2_xml",
                "org": "org_parser",
                "latex": "pylatexenc",
                "tex": "pylatexenc",
                "doc": "olefile_piece_table",
            },
        )

    def test_should_convert_text_formats_through_office_gt(self):
        import office_gt as gt

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "data.csv"
            path.write_bytes(b"a,b\n1,2\n")

            self.assertEqual(gt.convert(path), ("| a | b |\n| --- | --- |\n| 1 | 2 |\n", "a b\n1 2\n", "csv_module"))


if __name__ == "__main__":
    unittest.main()
