//! A simple font's own `/Differences` array says what its codes mean (ISO 32000-1 §9.6.6.1).

mod common;

use xberg_native_pdf::PdfDocument;

/// One page showing `shown` (a hex string operand) in a font with the given `/BaseFont`,
/// descriptor flags and `/Differences` array.
fn extract(base_font: &str, flags: u32, differences: &str, shown: &str) -> String {
    let content = format!("BT /F1 12 Tf 20 100 Td <{shown}> Tj ET");
    let widths = vec!["600"; 256].join(" ");
    let pdf = common::build_pdf_from_objects(&[
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> >>"
                .to_string(),
        ),
        (
            4,
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        ),
        (
            5,
            format!(
                "<< /Type /Font /Subtype /Type1 /BaseFont /{base_font} /FirstChar 0 /LastChar 255 \
                 /Widths [{widths}] /FontDescriptor 6 0 R \
                 /Encoding << /Type /Encoding /Differences {differences} >> >>"
            ),
        ),
        (
            6,
            format!("<< /Type /FontDescriptor /FontName /{base_font} /Flags {flags} >>"),
        ),
    ]);
    let doc = PdfDocument::from_bytes(pdf).expect("open");
    doc.extract_text(0).expect("extract").trim().to_string()
}

#[test]
fn differences_override_the_symbol_table_only_for_the_codes_they_name() {
    // Codes 97 and 98 are named by the file; 99 is not and keeps Symbol's chi.
    assert_eq!(
        extract("Geosymbol", 4, "[97 /square /triangle]", "616263"),
        "\u{25A1}\u{25B3}\u{03C7}"
    );
}

#[test]
fn decimal_glyph_names_are_read_as_character_codes_after_every_standard_name() {
    assert_eq!(extract("Numbered", 32, "[1 /72 /105 /one]", "010203"), "Hi1");
}
