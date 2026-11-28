import datetime as dt
import importlib.util
import io
import json
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

# ~keep: This script intentionally uses unittest so it can run without pytest.
# ruff: noqa: D101, D102, PT009

sys.path.insert(0, str(Path(__file__).resolve().parent))
import office_gt as gt
import office_gt_blocks as blocks_mod
import office_gt_docx as docx_mod
import office_gt_markup as markup
import office_gt_odf as odf_mod
import office_gt_ooxml as ooxml


def _has(module: str) -> bool:
    return importlib.util.find_spec(module) is not None


class RenderTests(unittest.TestCase):
    def test_should_escape_markup_and_nest_lists_under_their_parent_content_column(self):
        blocks = [
            ("heading", 1, "A # b"),
            ("para", "- not a list"),
            ("para", "1. not ordered"),
            ("item", 0, False, "x"),
            ("item", 1, True, "y"),
            ("item", 1, True, "z"),
            ("item", 0, False, "w"),
            ("table", [["a|b", "c"], ["1"]]),
            ("image",),
            ("code", "x = `1`"),
        ]

        self.assertEqual(
            blocks_mod.render_markdown(blocks),
            "# A \\# b\n\n\\- not a list\n\n1\\. not ordered\n\n- x\n  1. y\n  2. z\n- w\n\n"
            "| a\\|b | c |\n| --- | --- |\n| 1 |  |\n\n![](image)\n\n```\nx = `1`\n```\n",
        )
        self.assertEqual(
            blocks_mod.render_text(blocks),
            "A # b\n- not a list\n1. not ordered\nx\n1. y\n2. z\nw\na|b c\n1\nx = `1`\n",
        )

    def test_should_render_labels_nested_blocks_and_math(self):
        x2 = blocks_mod.inline_math("x^{2}", "x 2")
        blocks = [
            ("item", 0, True, "Intro", "(c)", 3),
            ("sub", 0, ("table", [["a", x2]])),
            ("item", 0, True, "Next", "(d)", 4),
            *blocks_mod.paragraph_blocks(f"  {blocks_mod.inline_math('a|b', 'a b')} "),
            ("para", f"Area {x2} m"),
        ]

        self.assertEqual(
            blocks_mod.render_markdown(blocks),
            "3. Intro\n\n   | a | $x^{2}$ |\n   | --- | --- |\n\n4. Next\n\n$$a|b$$\n\nArea $x^{2}$ m\n",
        )
        self.assertEqual(blocks_mod.render_text(blocks), "(c) Intro\na x 2\n(d) Next\na b\nArea x 2 m\n")
        self.assertEqual(
            blocks_mod.render_markdown([("table", [[blocks_mod.inline_math("|x|", "x")]])]),
            "| $\\vert x\\vert$ |\n| --- |\n",
        )

    def test_should_render_nothing_for_no_blocks(self):
        self.assertEqual(blocks_mod.render_markdown([]), "")
        self.assertEqual(blocks_mod.render_text([]), "")


class HtmlTests(unittest.TestCase):
    def test_should_walk_the_dom_with_implied_end_tags_and_skip_head_script_and_hidden(self):
        html = (
            "<html><head><title>Ignored title</title><style>p{}</style></head><body>\n"
            "<h1>Main &amp; more</h1>\n"
            "<p>First paragraph<p>Second <b>bold</b> text\n"
            "<ul><li>One<li>Two<ul><li>Nested</li></ul></li></ul>\n"
            "<ol><li>Alpha</li></ol>\n"
            '<table><caption>Totals</caption><tr><th colspan="2">Head</th></tr><tr><td>a</td><td>b</td></tr></table>\n'
            "<div hidden>secret</div><script>var x = 1;</script>\n"
            "<pre>line 1\n  line 2</pre>\n"
            '<img src="x.png" alt="ignored alt">\n'
            "</body></html>"
        )

        blocks = markup.html_blocks(html)

        self.assertEqual(
            blocks_mod.render_markdown(blocks),
            "# Main \\& more\n\nFirst paragraph\n\nSecond bold text\n\n- One\n- Two\n  - Nested\n1. Alpha\n\n"
            "Totals\n\n| Head |  |\n| --- | --- |\n| a | b |\n\n```\nline 1\n  line 2\n```\n\n![](image)\n",
        )
        self.assertEqual(
            blocks_mod.render_text(blocks),
            "Main & more\nFirst paragraph\nSecond bold text\nOne\nTwo\nNested\n1. Alpha\nTotals\nHead\na b\n"
            "line 1\n  line 2\n",
        )

    def test_should_decode_by_declared_charset(self):
        raw = '<meta charset="iso-8859-1"><p>caf\xe9</p>'.encode("latin-1")

        self.assertEqual(markup.decode_html(raw), '<meta charset="iso-8859-1"><p>café</p>')


class EpubTests(unittest.TestCase):
    def test_should_follow_the_spine_not_the_manifest_order(self):
        buffer = io.BytesIO()
        with zipfile.ZipFile(buffer, "w") as archive:
            archive.writestr("mimetype", "application/epub+zip")
            archive.writestr(
                "META-INF/container.xml",
                '<?xml version="1.0"?><container version="1.0" '
                'xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles>'
                '<rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>'
                "</rootfiles></container>",
            )
            archive.writestr(
                "OEBPS/content.opf",
                '<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0"><manifest>'
                '<item id="c2" href="text/ch%202.xhtml" media-type="application/xhtml+xml"/>'
                '<item id="c1" href="text/ch1.xhtml" media-type="application/xhtml+xml"/>'
                '<item id="css" href="style.css" media-type="text/css"/>'
                '</manifest><spine><itemref idref="c1"/><itemref idref="css"/><itemref idref="c2"/></spine></package>',
            )
            archive.writestr(
                "OEBPS/text/ch1.xhtml",
                '<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml">'
                "<head><title>T</title></head><body><h1>Chapter One</h1><p>It begins.</p></body></html>",
            )
            archive.writestr("OEBPS/text/ch 2.xhtml", "<html><body><h2>Chapter Two</h2><p>It ends.</p></body></html>")
        buffer.seek(0)

        blocks = markup.epub_blocks(buffer)

        self.assertEqual(
            blocks_mod.render_markdown(blocks), "# Chapter One\n\nIt begins.\n\n## Chapter Two\n\nIt ends.\n"
        )


@unittest.skipUnless(_has("docx"), "python-docx is not installed (uv group bench-gt)")
class DocxTests(unittest.TestCase):
    def test_should_keep_body_structure_and_drop_headers_footers_and_hidden_text(self):
        from docx import Document

        document = Document()
        document.sections[0].header.paragraphs[0].text = "Running header"
        document.sections[0].footer.paragraphs[0].text = "Page footer"
        document.add_heading("Report", 0)
        document.add_heading("Scope", 1)
        document.add_paragraph("Body text with a | pipe.")
        document.add_paragraph("First point", style="List Bullet")
        document.add_paragraph("Second point", style="List Bullet")
        document.add_paragraph("Step one", style="List Number")
        paragraph = document.add_paragraph("Visible")
        paragraph.add_run(" secret").font.hidden = True
        table = document.add_table(rows=3, cols=2)
        for (row, col), text in {(0, 0): "Name", (0, 1): "Qty", (1, 0): "Apple", (1, 1): "3"}.items():
            table.cell(row, col).text = text
        table.cell(2, 0).merge(table.cell(2, 1)).text = "Total 3"
        buffer = io.BytesIO()
        document.save(buffer)
        buffer.seek(0)

        blocks = docx_mod.docx_blocks(buffer)

        self.assertEqual(
            blocks_mod.render_markdown(blocks),
            "# Report\n\n# Scope\n\nBody text with a \\| pipe.\n\n- First point\n- Second point\n1. Step one\n\n"
            "Visible\n\n| Name | Qty |\n| --- | --- |\n| Apple | 3 |\n| Total 3 |  |\n",
        )
        self.assertEqual(
            blocks_mod.render_text(blocks),
            "Report\nScope\nBody text with a | pipe.\nFirst point\nSecond point\n1. Step one\nVisible\n"
            "Name Qty\nApple 3\nTotal 3\n",
        )


@unittest.skipUnless(_has("pptx"), "python-pptx is not installed (uv group bench-gt)")
class PptxTests(unittest.TestCase):
    def test_should_order_shapes_and_inherit_master_bullets_without_notes(self):
        from pptx import Presentation
        from pptx.util import Inches

        presentation = Presentation()
        first = presentation.slides.add_slide(presentation.slide_layouts[0])
        first.shapes.title.text = "Quarterly Review"
        first.placeholders[1].text = "Prepared by Finance"
        second = presentation.slides.add_slide(presentation.slide_layouts[1])
        table = second.shapes.add_table(2, 2, Inches(5), Inches(6.5), Inches(3), Inches(0.8)).table
        for (row, col), text in {(0, 0): "Metric", (0, 1): "Value", (1, 0): "Revenue", (1, 1): "10"}.items():
            table.cell(row, col).text = text
        second.shapes.add_textbox(Inches(1), Inches(6), Inches(4), Inches(0.4)).text_frame.text = "Footnote box"
        second.shapes.title.text = "Agenda"
        body = second.placeholders[1].text_frame
        body.text = "Revenue"
        nested = body.add_paragraph()
        nested.text = "By region"
        nested.level = 1
        second.notes_slide.notes_text_frame.text = "Speaker notes stay out"
        buffer = io.BytesIO()
        presentation.save(buffer)
        buffer.seek(0)

        blocks = ooxml.pptx_blocks(buffer)

        self.assertEqual(
            blocks_mod.render_markdown(blocks),
            "## Quarterly Review\n\nPrepared by Finance\n\n## Agenda\n\n- Revenue\n  - By region\n\n"
            "Footnote box\n\n| Metric | Value |\n| --- | --- |\n| Revenue | 10 |\n",
        )
        self.assertEqual(
            blocks_mod.render_text(blocks),
            "Quarterly Review\nPrepared by Finance\nAgenda\nRevenue\nBy region\nFootnote box\nMetric Value\nRevenue 10\n",
        )


@unittest.skipUnless(_has("openpyxl"), "openpyxl is not installed (uv group bench-gt)")
class XlsxTests(unittest.TestCase):
    def test_should_render_visible_sheets_as_trimmed_tables_of_displayed_values(self):
        from openpyxl import Workbook

        workbook = Workbook()
        budget = workbook.active
        budget.title = "Budget"
        budget["B2"], budget["C2"], budget["D2"] = "Item", "Cost", "Share"
        budget["B3"], budget["C3"], budget["D3"] = "Rent", 1200.0, 0.25
        budget["D3"].number_format = "0%"
        budget["C4"].number_format = "yyyy-mm-dd"
        budget["B4"], budget["C4"] = "Day", dt.datetime(2026, 1, 5)  # noqa: DTZ001
        scratch = workbook.create_sheet("Scratch")
        scratch["A1"] = "hidden value"
        scratch.sheet_state = "hidden"
        workbook.create_sheet("Notes")["A1"] = "Done"
        buffer = io.BytesIO()
        workbook.save(buffer)
        buffer.seek(0)

        blocks = ooxml.xlsx_blocks(buffer)

        self.assertEqual(
            blocks_mod.render_markdown(blocks),
            "## Budget\n\n| Item | Cost | Share |\n| --- | --- | --- |\n| Rent | 1200 | 25% |\n"
            "| Day | 2026-01-05 |  |\n\n## Notes\n\n| Done |\n| --- |\n",
        )
        self.assertEqual(
            blocks_mod.render_text(blocks), "Budget\nItem Cost Share\nRent 1200 25%\nDay 2026-01-05\nNotes\nDone\n"
        )


@unittest.skipUnless(_has("odf"), "odfpy is not installed (uv group bench-gt)")
class OdtTests(unittest.TestCase):
    def test_should_read_headings_numbered_lists_and_tables(self):
        from odf.opendocument import OpenDocumentText
        from odf.table import Table, TableCell, TableColumn, TableRow
        from odf.text import H, List, ListItem, ListLevelStyleNumber, ListStyle, P

        document = OpenDocumentText()
        numbered = ListStyle(name="Numbered")
        numbered.addElement(ListLevelStyleNumber(level=1, numformat="1"))
        document.automaticstyles.addElement(numbered)
        document.text.addElement(H(outlinelevel=1, text="Overview"))
        document.text.addElement(P(text="Intro paragraph."))
        steps = List(stylename="Numbered")
        for text in ("Plan", "Build"):
            item = ListItem()
            item.addElement(P(text=text))
            steps.addElement(item)
        document.text.addElement(steps)
        table = Table(name="T1")
        table.addElement(TableColumn(numbercolumnsrepeated=2))
        for values in (("A", "B"), ("1", "2")):
            row = TableRow()
            for value in values:
                cell = TableCell()
                cell.addElement(P(text=value))
                row.addElement(cell)
            table.addElement(row)
        document.text.addElement(table)
        buffer = io.BytesIO()
        document.save(buffer)
        buffer.seek(0)

        blocks = odf_mod.odf_blocks(buffer)

        self.assertEqual(
            blocks_mod.render_markdown(blocks),
            "# Overview\n\nIntro paragraph.\n\n1. Plan\n2. Build\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n",
        )


class FixtureTests(unittest.TestCase):
    def test_should_edit_only_the_ground_truth_source_and_keep_formatting(self):
        text = (
            '{\n\t"metadata": {"source": "pandoc-generated"},\n'
            '\t"ground_truth": {\n\t\t"text_file": "a.txt",\n\t\t"source": "pandoc"\n\t}\n}\n'
        )

        self.assertEqual(
            gt.update_fixture_text(text, "python-docx", "a.md"),
            '{\n\t"metadata": {"source": "pandoc-generated"},\n'
            '\t"ground_truth": {\n\t\t"markdown_file": "a.md",\n\t\t"text_file": "a.txt",\n'
            '\t\t"source": "python-docx"\n\t}\n}\n',
        )

    def test_should_diff_without_writing_then_rewrite_into_the_given_corpus(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fixture = root / "repo" / "fixtures" / "html" / "page.json"
            fixture.parent.mkdir(parents=True)
            original = json.dumps(
                {
                    "document": "../../test_documents/html/page.html",
                    "file_type": "html",
                    "expected_frameworks": ["xberg", "pandoc"],
                    "metadata": {"source": "pandoc-generated"},
                    "ground_truth": {
                        "text_file": "../../test_documents/ground_truth/html/page.txt",
                        "source": "pandoc",
                    },
                },
                indent="\t",
            )
            fixture.write_text(original, encoding="utf-8")
            corpus = root / "corpus"
            (corpus / "html").mkdir(parents=True)
            (corpus / "html" / "page.html").write_text("<h1>Title</h1><p>Body text.</p>", encoding="utf-8")
            old_txt = corpus / "ground_truth" / "html" / "page.txt"
            old_txt.parent.mkdir(parents=True)
            old_txt.write_text("Title\nBody text old.\n", encoding="utf-8")
            options = gt._Options(diff=True, test_documents=corpus, replace_sources={"pandoc"}, add_markdown=True)

            status, detail = gt.process_fixture(fixture, options)

            self.assertEqual(status, "diff")
            self.assertIn("pandoc -> html_parser", detail)
            self.assertIn("txt F1 0.857 tokens 4->3", detail)
            self.assertEqual(old_txt.read_text("utf-8"), "Title\nBody text old.\n")
            self.assertFalse(old_txt.with_suffix(".md").exists())
            self.assertEqual(fixture.read_text("utf-8"), original)

            options.diff = False
            status, _ = gt.process_fixture(fixture, options)

            self.assertEqual(status, "rewrite")
            self.assertEqual(old_txt.read_text("utf-8"), "Title\nBody text.\n")
            self.assertEqual(old_txt.with_suffix(".md").read_text("utf-8"), "# Title\n\nBody text.\n")
            updated = json.loads(fixture.read_text("utf-8"))
            self.assertEqual(updated["ground_truth"]["source"], "html_parser")
            self.assertEqual(updated["ground_truth"]["markdown_file"], "../../test_documents/ground_truth/html/page.md")
            self.assertEqual(updated["metadata"]["source"], "pandoc-generated")

    def test_should_skip_a_source_that_is_not_a_benchmarked_framework(self):
        with tempfile.TemporaryDirectory() as directory:
            fixture = Path(directory) / "f.json"
            fixture.write_text(
                json.dumps({"document": "x.html", "file_type": "html", "ground_truth": {"source": "manual"}}),
                encoding="utf-8",
            )
            options = gt._Options(diff=True, test_documents=None, replace_sources={"pandoc"}, add_markdown=False)

            self.assertEqual(gt.process_fixture(fixture, options)[0], "skip")

    def test_should_tokenize_like_the_harness(self):
        self.assertEqual(gt.tokenize("| Apple | $1.00 | [link](http://x) |"), ["apple", "1.00", "link"])
        self.assertEqual(gt.token_f1(["a", "b"], ["a", "c"]), 0.5)


if __name__ == "__main__":
    unittest.main()
