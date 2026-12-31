use super::super::PdfDocument;
use super::pdf_fixtures::build_catalog_test_pdf;

// Match TeX's separate zero-advance stroke and relation text shows across a font switch. ~keep
fn tex_negation_page(program: &str, operand: &str, offset: u8, explicit_unicode: bool, array: bool) -> PdfDocument {
    let show = |code| {
        if array {
            format!("[({code})] TJ")
        } else {
            format!("({code}) Tj")
        }
    };
    let content = format!(
        "BT /Body 10 Tf 20 100 Td (i) Tj /Stroke 10 Tf 12 0 Td {} \
         /Body 10 Tf {offset} 0 Td {} 12 0 Td (j) Tj ET",
        show("6"),
        show(operand),
    );
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
        /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
        /CMapName /Test-Stroke def /CMapType 2 def\n\
        1 begincodespacerange <00> <FF> endcodespacerange\n\
        1 beginbfchar <36> <0058> endbfchar\n\
        endcmap CMapName currentdict /CMap defineresource pop end end\n";
    let unicode_ref = if explicit_unicode { "/ToUnicode 9 0 R" } else { "" };
    let font = format!(
        "<< /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+CMSY10 \
         /FirstChar 54 /LastChar 54 /Widths [0] /FontDescriptor 7 0 R {unicode_ref} >>"
    );
    let stream =
        |body: &str, entries: &str| format!("<< /Length {} {entries} >>\nstream\n{body}\nendstream", body.len());
    let pdf = build_catalog_test_pdf(
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &[
            (
                3,
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R \
                   /Resources << /Font << /Body 5 0 R /Stroke 6 0 R >> >> >>",
            ),
            (4, stream(&content, "").as_bytes()),
            (
                5,
                b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
            ),
            (6, font.as_bytes()),
            (
                7,
                b"<< /Type /FontDescriptor /FontName /ABCDEF+CMSY10 /Flags 4 \
                   /FontBBox [0 -250 900 750] /Ascent 750 /Descent -250 /FontFile 8 0 R >>",
            ),
            (
                8,
                stream(program, &format!("/Length1 {} /Length2 0 /Length3 0", program.len())).as_bytes(),
            ),
            (9, stream(cmap, "").as_bytes()),
        ],
    );
    PdfDocument::from_bytes(pdf).expect("synthetic TeX operator page")
}

fn type1_stroke_program(glyph: &str) -> String {
    format!(
        "%!PS-AdobeFont-1.0: CMSY10 1.0\n/Encoding 256 array\n\
         0 1 255 {{1 index exch /.notdef put}} for\ndup 54 /{glyph} put\nreadonly def\n"
    )
}

#[test]
fn tex_negation_overlay_composes_the_equals_drawn_at_the_same_origin() {
    for array in [false, true] {
        let document = tex_negation_page(&type1_stroke_program("negationslash"), "=", 0, false, array);
        let text = document
            .extract_text(0)
            .expect("native text from the TeX operator page");
        let formula: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        assert_eq!(formula, "i≠j", "array={array}");
    }
}

#[test]
fn tex_negation_overlay_requires_the_known_stroke_and_a_coincident_equals() {
    for array in [false, true] {
        for (glyph, operand, offset) in [
            ("negationslash", "=", 12),
            ("negationslash", "+", 0),
            ("zzUnknown", "=", 0),
        ] {
            let document = tex_negation_page(&type1_stroke_program(glyph), operand, offset, false, array);
            let text = document
                .extract_text(0)
                .expect("native text from the TeX operator page");
            let relation: String = text.chars().filter(|&c| matches!(c, '=' | '+' | '≠')).collect();
            assert_eq!(
                relation, operand,
                "stroke {glyph}, origin offset {offset}, array={array}, output {text:?}"
            );
        }
    }
}

#[test]
fn tex_negation_overlay_honors_an_explicit_unicode_mapping_for_the_stroke() {
    for array in [false, true] {
        let document = tex_negation_page(&type1_stroke_program("negationslash"), "=", 0, true, array);
        let text = document
            .extract_text(0)
            .expect("native text from the TeX operator page");
        assert_eq!(text.matches('X').count(), 1, "explicit Unicode must survive: {text:?}");
        assert_eq!(
            text.matches('=').count(),
            1,
            "the ordinary equals must survive: {text:?}"
        );
        assert!(!text.contains('≠'), "the explicit glyph is not an overlay: {text:?}");
    }
}

#[test]
fn tex_negation_overlay_ignores_an_encoding_declared_only_in_a_comment() {
    let program = type1_stroke_program("zzUnknown").replacen(
        '\n',
        "\n% /Encoding 256 array dup 54 /negationslash put readonly def\n",
        1,
    );
    for array in [false, true] {
        let document = tex_negation_page(&program, "=", 0, false, array);
        let text = document
            .extract_text(0)
            .expect("native text from the TeX operator page");
        let formula: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        assert_eq!(formula, "i=j", "array={array}");
    }
}
