import datetime as dt
import importlib.util
import io
import sys
import unittest
import zipfile
from pathlib import Path
from xml.etree import ElementTree as ET

# ~keep: This script intentionally uses unittest so it can run without pytest.
# ruff: noqa: D101, D102, PT009, PT027, DTZ001

sys.path.insert(0, str(Path(__file__).resolve().parent))
import office_gt_blocks as blocks_mod
import office_gt_markup as markup
import office_gt_math as math_mod
import office_gt_numfmt as numfmt

_W_NS = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
_M_NS = "http://schemas.openxmlformats.org/officeDocument/2006/math"
_V_NS = "urn:schemas-microsoft-com:vml"


def _has(module: str) -> bool:
    return importlib.util.find_spec(module) is not None


def _render(blocks: list) -> tuple[str, str]:
    return blocks_mod.render_markdown(blocks), blocks_mod.render_text(blocks)


class NumberFormatTests(unittest.TestCase):
    def test_should_render_values_as_excel_displays_them(self):
        cases = [
            (1, r"\1\.0#", "1.01"),
            (10, r"\1\.0#", "1.10"),
            (13156456, "General", "13156456"),
            (0.1 + 0.2, "General", "0.3"),
            (1 / 3, "General", "0.333333333"),
            (123456789012, "General", "1.23457E+11"),
            (1234.5, "#,##0.00", "1,234.50"),
            (-1234.5, "$#,##0.00;($#,##0.00)", "($1,234.50)"),
            (-5, "0", "-5"),
            (0, '0.00;-0.00;"zero"', "zero"),
            (0.125, "0.0%", "12.5%"),
            (13156456, "0.00E+00", "1.32E+07"),
            (12345678, '#,##0,,"M"', "12M"),
            (2.25, "# ?/4", "2 1/4"),
            (0.5, "# ?/?", "1/2"),
            (7, "000", "007"),
            (0.5, "#.##", ".5"),
            (100, '[>=100]"big";"small"', "big"),
            (1234.5, "[$€-407] #,##0.00", "€ 1,234.50"),
            ("abc", '0;0;0;"Text: "@', "Text: abc"),
            (5, "@", "5"),
            (dt.datetime(2026, 1, 5, 14, 3, 7), "yyyy-mm-dd h:mm AM/PM", "2026-01-05 2:03 PM"),
            (dt.datetime(2026, 1, 5), "d-mmm-yy", "5-Jan-26"),
            (dt.datetime(2026, 1, 5), "dddd, mmmm d", "Monday, January 5"),
            (dt.time(1, 2, 3, 450000), "mm:ss.0", "02:03.5"),
            (1.5, "[h]:mm", "36:00"),
            (45000, "mm-dd-yy", "03-15-23"),
            (True, "General", "TRUE"),
            (1.15, "0%", "115%"),
            (0.083333333, "[h]:mm:ss", "2:00:00"),
            (12, "00,000", "00,012"),
            (5.25, ".00", "5.25"),
            (dt.time(0, 0, 5, 996000), "ss.00", "06.00"),
            (1, "yyyy-mm-dd", "1900-01-01"),
            (61, "yyyy-mm-dd", "1900-03-01"),
            (0.75, "hh:mm", "18:00"),
            (1.5, "yyyy-mm-dd hh:mm", "1900-01-01 12:00"),
            (59.75, "yyyy-mm-dd hh:mm", "1900-02-28 18:00"),
            (3e6, "yyyy-mm-dd", "3000000"),
            (0.5, "0 ?/?", "0 1/2"),
            (1e30, "0", "1" + "0" * 30),
        ]
        for value, code, expected in cases:
            with self.subTest(value=value, code=code):
                self.assertEqual(numfmt.format_value(value, code), expected)

    def test_should_render_builtin_short_date_in_en_us(self):
        self.assertEqual(numfmt.format_value(dt.datetime(2026, 1, 5), "mm-dd-yy", builtin_id=14), "1/5/2026")


class MathTests(unittest.TestCase):
    def test_should_convert_omml_constructs_to_latex(self):
        xml = (
            f'<m:oMath xmlns:m="{_M_NS}">'
            "<m:f><m:num><m:r><m:t>a</m:t></m:r></m:num><m:den><m:r><m:t>b</m:t></m:r></m:den></m:f>"
            "<m:r><m:t>+</m:t></m:r>"
            '<m:nary><m:naryPr><m:chr m:val="∑"/></m:naryPr><m:sub><m:r><m:t>i=1</m:t></m:r></m:sub>'
            "<m:sup><m:r><m:t>n</m:t></m:r></m:sup><m:e><m:sSub><m:e><m:r><m:t>x</m:t></m:r></m:e>"
            "<m:sub><m:r><m:t>i</m:t></m:r></m:sub></m:sSub></m:e></m:nary>"
            "<m:rad><m:deg><m:r><m:t>3</m:t></m:r></m:deg><m:e><m:r><m:t>y</m:t></m:r></m:e></m:rad>"
            '<m:d><m:dPr><m:begChr m:val="["/><m:endChr m:val="]"/></m:dPr><m:e><m:m>'
            "<m:mr><m:e><m:r><m:t>1</m:t></m:r></m:e><m:e><m:r><m:t>0</m:t></m:r></m:e></m:mr>"
            "</m:m></m:e></m:d>"
            '<m:acc><m:accPr><m:chr m:val="⃗"/></m:accPr><m:e><m:r><m:t>v</m:t></m:r></m:e></m:acc>'
            "<m:func><m:fName><m:r><m:t>sin</m:t></m:r></m:fName><m:e><m:r><m:t>θ</m:t></m:r></m:e></m:func>"
            "<m:func><m:fName><m:limLow><m:e><m:r><m:t>lim</m:t></m:r></m:e>"
            "<m:lim><m:r><m:t>n→∞</m:t></m:r></m:lim></m:limLow></m:fName><m:e><m:r><m:t>z</m:t></m:r></m:e></m:func>"
            '<m:d><m:e><m:f><m:fPr><m:type m:val="noBar"/></m:fPr><m:num><m:r><m:t>n</m:t></m:r></m:num>'
            "<m:den><m:r><m:t>k</m:t></m:r></m:den></m:f></m:e></m:d>"
            "</m:oMath>"
        )

        latex, plain = math_mod.omml_to_latex(ET.fromstring(xml))

        self.assertEqual(
            latex,
            "\\frac{a}{b}+\\sum_{i=1}^{n} x_{i}\\sqrt[3]{y}\\left[ \\begin{matrix} 1 & 0 \\end{matrix} \\right]"
            "\\vec{v}\\sin \\theta \\lim_{n\\rightarrow \\infty} z\\binom{n}{k}",
        )
        self.assertEqual(plain, "a b + i=1 n x i 3 y 1 0 v sin θ lim n→∞ z n k")

    def test_should_convert_mathml_constructs_to_latex(self):
        xml = (
            '<math xmlns="http://www.w3.org/1998/Math/MathML"><semantics><mrow>'
            "<msubsup><mo>∫</mo><mn>0</mn><mn>1</mn></msubsup><mfenced><mi>x</mi><mi>y</mi></mfenced>"
            "<mover><mi>a</mi><mo>^</mo></mover><mtable><mtr><mtd><mn>1</mn></mtd></mtr></mtable>"
            "<mi>sin</mi><mtext>if</mtext><mroot><mi>z</mi><mn>3</mn></mroot>"
            '</mrow><annotation encoding="StarMath 5.0">ignored</annotation></semantics></math>'
        )

        latex, plain = math_mod.mathml_to_latex(math_mod.from_etree(ET.fromstring(xml)))

        self.assertEqual(
            latex,
            "\\int_{0}^{1} \\left( x , y \\right) \\hat{a} \\begin{matrix} 1 \\end{matrix} \\sin \\text{if} \\sqrt[3]{z}",
        )
        self.assertEqual(plain, "∫ 0 1 x y a 1 sin if z 3")


class EdgeTests(unittest.TestCase):
    def test_should_keep_math_that_opens_a_paragraph_or_item_as_math(self):
        x2 = blocks_mod.inline_math("x^{2}", "x 2")

        self.assertEqual(
            blocks_mod.render_markdown([("para", f"{x2} is positive"), ("item", 0, False, f"{x2} too")]),
            "$x^{2}$ is positive\n\n- $x^{2}$ too\n",
        )

    def test_should_escape_text_mode_specials_inside_math_text(self):
        xml = '<math xmlns="http://www.w3.org/1998/Math/MathML"><mtext>cost $5 &amp; 10%</mtext></math>'

        latex, _ = math_mod.mathml_to_latex(math_mod.from_etree(ET.fromstring(xml)))

        self.assertEqual(latex, "\\text{cost \\$5 \\& 10\\%}")

    def test_should_number_an_html_item_whose_content_is_not_a_paragraph(self):
        html = "<ol><li><table><tr><td>x</td></tr></table></li><li>b</li></ol>"

        self.assertEqual(blocks_mod.render_markdown(markup.html_blocks(html)), "1.\n\n   | x |\n   | --- |\n\n2. b\n")

    @unittest.skipUnless(_has("docx"), "python-docx is not installed (uv group bench-gt)")
    def test_should_restart_a_level_only_after_its_lvl_restart_level(self):
        import office_gt_docx as docx_mod
        from docx.oxml.parser import parse_xml

        numbering = parse_xml(
            f'<w:numbering xmlns:w="{_W_NS}"><w:abstractNum w:abstractNumId="1">'
            '<w:lvl w:ilvl="0"><w:start w:val="1"/><w:lvlText w:val="%1."/></w:lvl>'
            '<w:lvl w:ilvl="1"><w:start w:val="1"/><w:lvlText w:val="%2."/></w:lvl>'
            '<w:lvl w:ilvl="2"><w:start w:val="1"/><w:lvlRestart w:val="1"/><w:lvlText w:val="%3."/></w:lvl>'
            '</w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="1"/></w:num></w:numbering>'
        )
        counter = docx_mod._Numbering(numbering, lambda _style: None)

        labels = [counter.next("1", level)[0] for level in (0, 1, 2, 1, 2, 0, 2)]

        self.assertEqual(labels, ["1.", "1.", "1.", "2.", "2.", "2.", "1."])

    @unittest.skipUnless(_has("docx"), "python-docx is not installed (uv group bench-gt)")
    def test_should_keep_a_counter_for_each_numbering_instance(self):
        import office_gt_docx as docx_mod
        from docx.oxml.parser import parse_xml

        numbering = parse_xml(
            f'<w:numbering xmlns:w="{_W_NS}"><w:abstractNum w:abstractNumId="1">'
            '<w:lvl w:ilvl="0"><w:start w:val="1"/><w:lvlText w:val="%1."/></w:lvl>'
            '</w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="1"/></w:num>'
            '<w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num></w:numbering>'
        )
        counter = docx_mod._Numbering(numbering, lambda _style: None)

        labels = [counter.next(num_id, 0)[0] for num_id in ("1", "2", "1", "2", "1")]

        self.assertEqual(labels, ["1.", "1.", "2.", "2.", "3."])


class HtmlTests(unittest.TestCase):
    def test_should_keep_the_main_region_numbering_nested_blocks_and_math(self):
        html = (
            "<html><body><nav>Site menu</nav><main><h1>Title</h1>"
            '<ol start="3" type="a"><li>Gamma<table><tr><td>x</td><td>y</td></tr></table></li>'
            '<li value="7">Seven</li></ol>'
            "<p>Inline <math><msqrt><mi>x</mi></msqrt></math> root</p>"
            '<math display="block"><mfrac><mn>1</mn><mn>2</mn></mfrac></math>'
            "</main><footer>Footer</footer></body></html>"
        )

        self.assertEqual(
            _render(markup.html_blocks(html)),
            (
                (
                    "# Title\n\n3. Gamma\n\n   | x | y |\n   | --- | --- |\n\n7. Seven\n\n"
                    "Inline $\\sqrt{x}$ root\n\n$$\\frac{1}{2}$$\n"
                ),
                "Title\nc. Gamma\nx y\ng. Seven\nInline x root\n1 2\n",
            ),
        )

    def test_should_skip_non_linear_spine_items(self):
        buffer = io.BytesIO()
        with zipfile.ZipFile(buffer, "w") as archive:
            archive.writestr(
                "META-INF/container.xml",
                '<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles>'
                '<rootfile full-path="content.opf"/></rootfiles></container>',
            )
            archive.writestr(
                "content.opf",
                '<package xmlns="http://www.idpf.org/2007/opf"><manifest>'
                '<item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>'
                '<item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/>'
                '</manifest><spine><itemref idref="nav" linear="no"/><itemref idref="c1"/></spine></package>',
            )
            archive.writestr("nav.xhtml", "<html><body><ol><li>Contents</li></ol></body></html>")
            archive.writestr("c1.xhtml", "<html><body><p>Chapter text.</p></body></html>")
        buffer.seek(0)

        self.assertEqual(blocks_mod.render_markdown(markup.epub_blocks(buffer)), "Chapter text.\n")


@unittest.skipUnless(_has("docx"), "python-docx is not installed (uv group bench-gt)")
class DocxTests(unittest.TestCase):
    def _number(self, paragraph, num_id: int, ilvl: int) -> None:
        num_pr = paragraph._p.get_or_add_pPr().get_or_add_numPr()
        num_pr.get_or_add_ilvl().val = ilvl
        num_pr.get_or_add_numId().val = num_id

    def _build(self) -> io.BytesIO:
        from docx import Document
        from docx.enum.style import WD_STYLE_TYPE
        from docx.opc.constants import CONTENT_TYPE, RELATIONSHIP_TYPE
        from docx.opc.packuri import PackURI
        from docx.opc.part import Part
        from docx.oxml.parser import parse_xml

        document = Document()
        numbering = document.part.numbering_part.element
        numbering.insert(
            0,
            parse_xml(
                f'<w:abstractNum xmlns:w="{_W_NS}" w:abstractNumId="90">'
                '<w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl>'
                '<w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="%2)"/></w:lvl>'
                "</w:abstractNum>"
            ),
        )
        numbering.insert(
            0,
            parse_xml(
                f'<w:abstractNum xmlns:w="{_W_NS}" w:abstractNumId="91">'
                '<w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl>'
                "</w:abstractNum>"
            ),
        )
        numbering.append(parse_xml(f'<w:num xmlns:w="{_W_NS}" w:numId="90"><w:abstractNumId w:val="90"/></w:num>'))
        numbering.append(
            parse_xml(
                f'<w:num xmlns:w="{_W_NS}" w:numId="91"><w:abstractNumId w:val="90"/>'
                '<w:lvlOverride w:ilvl="0"><w:startOverride w:val="5"/></w:lvlOverride></w:num>'
            )
        )
        numbering.append(parse_xml(f'<w:num xmlns:w="{_W_NS}" w:numId="92"><w:abstractNumId w:val="91"/></w:num>'))
        self._number(document.add_heading("Scope", 1), 92, 0)
        for text, num_id, ilvl in (("Alpha", 90, 0), ("Beta", 90, 1), ("Gamma", 90, 1)):
            self._number(document.add_paragraph(text), num_id, ilvl)
        document.add_paragraph("Interruption")
        for text, num_id in (("Delta", 90), ("Epsilon", 91), ("Zeta", 91)):
            self._number(document.add_paragraph(text), num_id, 0)
        secret = document.styles.add_style("Secret", WD_STYLE_TYPE.CHARACTER)
        secret.font.hidden = True
        document.add_paragraph("Visible").add_run(" secret").style = secret
        area = document.add_paragraph("Area ")
        area._p.append(
            parse_xml(
                f'<m:oMath xmlns:m="{_M_NS}"><m:sSup><m:e><m:r><m:t>x</m:t></m:r></m:e>'
                "<m:sup><m:r><m:t>2</m:t></m:r></m:sup></m:sSup></m:oMath>"
            )
        )
        area.add_run(" here")
        document.add_paragraph()._p.append(
            parse_xml(
                f'<m:oMathPara xmlns:m="{_M_NS}"><m:oMath><m:f><m:num><m:r><m:t>a</m:t></m:r></m:num>'
                "<m:den><m:r><m:t>b</m:t></m:r></m:den></m:f></m:oMath></m:oMathPara>"
            )
        )
        inner = "<w:p><w:r><w:t>Inner box</w:t></w:r></w:p>"
        box = "<w:pict><v:shape><v:textbox><w:txbxContent>{}</w:txbxContent></v:textbox></v:shape></w:pict>"
        outer = f"<w:p><w:r><w:t>Outer box</w:t></w:r><w:r>{box.format(inner)}</w:r></w:p>"
        document.add_paragraph("Anchor")._p.append(
            parse_xml(f'<w:r xmlns:w="{_W_NS}" xmlns:v="{_V_NS}">{box.format(outer)}</w:r>')
        )
        notes = (
            f'<w:footnotes xmlns:w="{_W_NS}"><w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/>'
            '</w:r></w:p></w:footnote><w:footnote w:id="1"><w:p><w:r><w:t>Note text</w:t></w:r></w:p></w:footnote>'
            "</w:footnotes>"
        ).encode()
        part = Part(PackURI("/word/footnotes.xml"), CONTENT_TYPE.WML_FOOTNOTES, notes, document.part.package)
        document.part.relate_to(part, RELATIONSHIP_TYPE.FOOTNOTES)
        buffer = io.BytesIO()
        document.save(buffer)
        buffer.seek(0)
        return buffer

    def test_should_number_lists_and_headings_and_read_math_hidden_text_boxes_and_notes(self):
        import office_gt_docx as docx_mod

        self.assertEqual(
            _render(docx_mod.docx_blocks(self._build())),
            (
                (
                    "# 1. Scope\n\n1. Alpha\n   1. Beta\n   2. Gamma\n\nInterruption\n\n2. Delta\n5. Epsilon\n6. Zeta\n\n"
                    "Visible\n\nArea $x^{2}$ here\n\n$$\\frac{a}{b}$$\n\nAnchor\n\nOuter box\n\nInner box\n\nNote text\n"
                ),
                (
                    "1. Scope\n1. Alpha\na) Beta\nb) Gamma\nInterruption\n2. Delta\n5. Epsilon\n6. Zeta\nVisible\n"
                    "Area x 2 here\na b\nAnchor\nOuter box\nInner box\nNote text\n"
                ),
            ),
        )


@unittest.skipUnless(_has("pptx"), "python-pptx is not installed (uv group bench-gt)")
class PptxTests(unittest.TestCase):
    def test_should_number_auto_bullets_and_read_chart_text(self):
        import office_gt_ooxml as ooxml
        from pptx import Presentation
        from pptx.chart.data import CategoryChartData
        from pptx.enum.chart import XL_CHART_TYPE
        from pptx.oxml import parse_xml
        from pptx.util import Inches

        presentation = Presentation()
        slide = presentation.slides.add_slide(presentation.slide_layouts[1])
        slide.shapes.title.text = "Plan"
        body = slide.placeholders[1].text_frame
        a = "http://schemas.openxmlformats.org/drawingml/2006/main"
        for index, (text, bullet) in enumerate(
            [
                ("First", '<a:buAutoNum type="alphaLcParenR" startAt="3"/>'),
                ("Second", '<a:buAutoNum type="alphaLcParenR" startAt="3"/>'),
                ("Break", "<a:buNone/>"),
                ("Third", '<a:buAutoNum type="alphaLcParenR" startAt="3"/>'),
            ]
        ):
            paragraph = body.paragraphs[0] if index == 0 else body.add_paragraph()
            paragraph.text = text
            paragraph._p.get_or_add_pPr().append(parse_xml(bullet.replace("/>", f' xmlns:a="{a}"/>')))
        data = CategoryChartData()
        data.categories = ["Q1", "Q2"]
        data.add_series("Revenue", (1, 2))
        chart = slide.shapes.add_chart(
            XL_CHART_TYPE.COLUMN_CLUSTERED, Inches(1), Inches(5), Inches(4), Inches(2), data
        ).chart
        chart.has_title = True
        chart.chart_title.text_frame.text = "Sales"
        buffer = io.BytesIO()
        presentation.save(buffer)
        buffer.seek(0)

        self.assertEqual(
            _render(ooxml.pptx_blocks(buffer)),
            (
                "## Plan\n\n3. First\n4. Second\n\nBreak\n\n3. Third\n\nSales\n\nQ1 Q2\n\nRevenue\n",
                "Plan\nc) First\nd) Second\nBreak\nc) Third\nSales\nQ1 Q2\nRevenue\n",
            ),
        )

    def test_should_nest_smartart_nodes_by_parent_connections(self):
        import office_gt_ooxml as ooxml

        data_model = (
            '<dgm:dataModel xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram" '
            'xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><dgm:ptLst>'
            '<dgm:pt modelId="0" type="doc"/>'
            '<dgm:pt modelId="2"><dgm:t><a:p><a:r><a:t>Child</a:t></a:r></a:p></dgm:t></dgm:pt>'
            '<dgm:pt modelId="1"><dgm:t><a:p><a:r><a:t>Root</a:t></a:r></a:p></dgm:t></dgm:pt>'
            '<dgm:pt modelId="3" type="parTrans"/></dgm:ptLst><dgm:cxnLst>'
            '<dgm:cxn modelId="c2" srcId="1" destId="2" srcOrd="0"/>'
            '<dgm:cxn modelId="c1" srcId="0" destId="1" srcOrd="0"/>'
            '<dgm:cxn modelId="c3" type="presOf" srcId="1" destId="3"/></dgm:cxnLst></dgm:dataModel>'
        ).encode("ascii")

        self.assertEqual(ooxml.smartart_blocks(data_model), [("item", 0, False, "Root"), ("item", 1, False, "Child")])


@unittest.skipUnless(_has("openpyxl"), "openpyxl is not installed (uv group bench-gt)")
class XlsxTests(unittest.TestCase):
    def test_should_apply_cell_number_formats(self):
        import office_gt_ooxml as ooxml
        from openpyxl import Workbook

        workbook = Workbook()
        sheet = workbook.active
        sheet.title = "Money"
        sheet.append(["Item", "Amount", "When"])
        sheet.append(["Total", 1234567.891, dt.datetime(2026, 1, 5)])
        sheet.append(["Refund", -42, 0.125])
        sheet["B2"].number_format = "#,##0.00"
        sheet["C2"].number_format = "d mmm yyyy"
        sheet["B3"].number_format = '"$"#,##0;("$"#,##0)'
        sheet["C3"].number_format = "0.0%"
        buffer = io.BytesIO()
        workbook.save(buffer)
        buffer.seek(0)

        self.assertEqual(
            blocks_mod.render_markdown(ooxml.xlsx_blocks(buffer)),
            "## Money\n\n| Item | Amount | When |\n| --- | --- | --- |\n| Total | 1,234,567.89 | 5 Jan 2026 |\n"
            "| Refund | (\\$42) | 12.5% |\n",
        )

    def test_should_add_chart_titles_after_the_sheet_table(self):
        import office_gt_ooxml as ooxml
        from openpyxl import Workbook
        from openpyxl.chart import BarChart, Reference

        workbook = Workbook()
        sheet = workbook.active
        sheet.title = "Ducks"
        sheet.append(["Year", "Count"])
        sheet.append([2024, 5])
        chart = BarChart()
        chart.title = "Ducks per year"
        chart.x_axis.title = "Year"
        chart.y_axis.title = "Count"
        chart.add_data(Reference(sheet, min_col=2, min_row=1, max_row=2), titles_from_data=True)
        sheet.add_chart(chart, "D2")
        buffer = io.BytesIO()
        workbook.save(buffer)
        buffer.seek(0)

        self.assertEqual(
            blocks_mod.render_text(ooxml.xlsx_blocks(buffer)),
            "Ducks\nYear Count\n2024 5\nDucks per year\nYear\nCount\n",
        )


@unittest.skipUnless(_has("odf"), "odfpy is not installed (uv group bench-gt)")
class OdtTests(unittest.TestCase):
    def test_should_number_lists_and_headings_and_read_formulas_and_notes(self):
        import office_gt_odf as odf_mod
        from odf.draw import Frame, Object
        from odf.opendocument import OpenDocumentText
        from odf.text import (
            H,
            List,
            ListItem,
            ListLevelStyleNumber,
            ListStyle,
            Note,
            NoteBody,
            NoteCitation,
            OutlineLevelStyle,
            OutlineStyle,
            P,
        )

        document = OpenDocumentText()
        outline = OutlineStyle(name="Outline")
        outline.addElement(OutlineLevelStyle(level=1, numformat="1", numsuffix="."))
        document.styles.addElement(outline)
        lettered = ListStyle(name="Lettered")
        lettered.addElement(ListLevelStyleNumber(level=1, numformat="a", numprefix="(", numsuffix=")", startvalue=3))
        document.automaticstyles.addElement(lettered)
        document.text.addElement(H(outlinelevel=1, text="Intro"))
        first = List(stylename="Lettered")
        for text in ("Plan", "Build"):
            item = ListItem()
            item.addElement(P(text=text))
            first.addElement(item)
        document.text.addElement(first)
        document.text.addElement(P(text="Pause"))
        resumed = List(stylename="Lettered", continuenumbering="true")
        item = ListItem()
        item.addElement(P(text="Ship"))
        resumed.addElement(item)
        document.text.addElement(resumed)
        body = P(text="Body")
        note = Note(id="ftn1", noteclass="footnote")
        note.addElement(NoteCitation(text="1"))
        note_body = NoteBody()
        note_body.addElement(P(text="Note body"))
        note.addElement(note_body)
        body.addElement(note)
        document.text.addElement(body)
        formula = P()
        frame = Frame(anchortype="as-char", width="2cm", height="1cm")
        frame.addElement(Object(href="./Object 1"))
        formula.addElement(frame)
        document.text.addElement(formula)
        buffer = io.BytesIO()
        document.save(buffer)
        with zipfile.ZipFile(buffer, "a") as archive:
            archive.writestr(
                "Object 1/content.xml",
                '<math xmlns="http://www.w3.org/1998/Math/MathML"><semantics><mrow><mi>E</mi><mo>=</mo><mi>m</mi>'
                '<msup><mi>c</mi><mn>2</mn></msup></mrow><annotation encoding="StarMath 5.0">E = m c^2</annotation>'
                "</semantics></math>",
            )
        buffer.seek(0)

        self.assertEqual(
            _render(odf_mod.odf_blocks(buffer)),
            (
                "# 1. Intro\n\n3. Plan\n4. Build\n\nPause\n\n5. Ship\n\nBody\n\n$$E = m c^{2}$$\n\nNote body\n",
                "1. Intro\n(c) Plan\n(d) Build\nPause\n(e) Ship\nBody\nE = m c 2\nNote body\n",
            ),
        )


@unittest.skipUnless(_has("odf"), "odfpy is not installed (uv group bench-gt)")
class OdtListTests(unittest.TestCase):
    def test_should_nest_text_after_a_sublist_under_its_item(self):
        import office_gt_odf as odf_mod
        from odf.opendocument import OpenDocumentText
        from odf.text import List, ListItem, ListLevelStyleNumber, ListStyle, P

        document = OpenDocumentText()
        numbered = ListStyle(name="Numbered")
        numbered.addElement(ListLevelStyleNumber(level=1, numformat="1", numsuffix=".", startvalue=0))
        document.automaticstyles.addElement(numbered)
        outer = List(stylename="Numbered")
        item = ListItem()
        item.addElement(P(text="A"))
        inner = List()
        child = ListItem()
        child.addElement(P(text="A1"))
        inner.addElement(child)
        item.addElement(inner)
        item.addElement(P(text="B"))
        outer.addElement(item)
        second = ListItem()
        second.addElement(P(text="C"))
        outer.addElement(second)
        document.text.addElement(outer)
        buffer = io.BytesIO()
        document.save(buffer)
        buffer.seek(0)

        self.assertEqual(blocks_mod.render_text(odf_mod.odf_blocks(buffer)), "0. A\n0. A1\nB\n1. C\n")

    def test_should_resume_the_list_that_continue_list_names(self):
        import office_gt_odf as odf_mod
        from odf.opendocument import OpenDocumentText
        from odf.text import List, ListItem, ListLevelStyleNumber, ListStyle, P

        document = OpenDocumentText()
        numbered = ListStyle(name="Numbered")
        numbered.addElement(ListLevelStyleNumber(level=1, numformat="1", numsuffix=".", startvalue=1))
        document.automaticstyles.addElement(numbered)

        def add_list(list_id: str, texts: tuple[str, ...], **attributes: str) -> None:
            entries = List(stylename="Numbered", id=list_id, **attributes)
            for text in texts:
                item = ListItem()
                item.addElement(P(text=text))
                entries.addElement(item)
            document.text.addElement(entries)

        add_list("A", ("One", "Two", "Three", "Four", "Five"))
        add_list("B", ("Other",))
        add_list("C", ("Six",), continuelist="A")
        buffer = io.BytesIO()
        document.save(buffer)
        buffer.seek(0)

        self.assertEqual(
            blocks_mod.render_text(odf_mod.odf_blocks(buffer)),
            "1. One\n2. Two\n3. Three\n4. Four\n5. Five\n1. Other\n6. Six\n",
        )


@unittest.skipUnless(_has("odf"), "odfpy is not installed (uv group bench-gt)")
class OdsTests(unittest.TestCase):
    def test_should_keep_repeated_cells_and_rows_at_their_positions(self):
        import office_gt_odf as odf_mod
        from odf.opendocument import OpenDocumentSpreadsheet
        from odf.table import Table, TableCell, TableRow
        from odf.text import P

        def cell(text: str = "", repeated: int = 1) -> object:
            result = TableCell(numbercolumnsrepeated=repeated, valuetype="string")
            if text:
                result.addElement(P(text=text))
            return result

        document = OpenDocumentSpreadsheet()
        sheet = Table(name="Sheet1")
        header = TableRow()
        for text in ("a", "b", "c"):
            header.addElement(cell(text))
        sheet.addElement(header)
        spaced = TableRow()
        spaced.addElement(cell("A"))
        spaced.addElement(cell(repeated=1025))
        spaced.addElement(cell("B"))
        sheet.addElement(spaced)
        repeated = TableRow(numberrowsrepeated=2)
        repeated.addElement(cell("R"))
        sheet.addElement(repeated)
        document.spreadsheet.addElement(sheet)
        buffer = io.BytesIO()
        document.save(buffer)
        buffer.seek(0)

        heading, table = odf_mod.odf_blocks(buffer)
        self.assertEqual(heading[0], "heading")
        self.assertEqual(table[0], "table")
        self.assertEqual(table[1][0][:3], ["a", "b", "c"])
        self.assertEqual(table[1][1][:2], ["A", ""])
        self.assertEqual(table[1][1][-1], "B")
        self.assertEqual(len(table[1][1]), 1027)
        self.assertEqual(table[1][2:], [["R"] + [""] * 1026] * 2)

    def test_should_report_a_table_that_repeats_past_the_render_limit(self):
        import office_gt_odf as odf_mod
        from odf.opendocument import OpenDocumentSpreadsheet
        from odf.table import Table, TableCell, TableRow
        from odf.text import P

        document = OpenDocumentSpreadsheet()
        sheet = Table(name="Sheet1")
        row = TableRow(numberrowsrepeated=odf_mod._MAX_TABLE_ROWS + 1)
        cell = TableCell(valuetype="string")
        cell.addElement(P(text="R"))
        row.addElement(cell)
        sheet.addElement(row)
        document.spreadsheet.addElement(sheet)
        buffer = io.BytesIO()
        document.save(buffer)
        buffer.seek(0)

        with self.assertRaisesRegex(ValueError, "repeats past"):
            odf_mod.odf_blocks(buffer)


if __name__ == "__main__":
    unittest.main()
