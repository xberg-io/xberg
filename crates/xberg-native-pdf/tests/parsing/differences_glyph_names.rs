//! A simple font's own `/Differences` array says what its codes mean (ISO 32000-1 §9.6.6.1).

use crate::common;

use xberg_native_pdf::PdfDocument;

/// One page showing `shown` (a hex string operand) in a font with the given `/BaseFont`,
/// descriptor flags and `/Differences` array.
fn extract(base_font: &str, flags: u32, differences: &str, shown: &str) -> String {
    extract_font("Type1", "", base_font, flags, differences, shown)
}

/// [`extract`] with the font's `/Subtype` and further `/Encoding` dictionary entries.
fn extract_font(
    subtype: &str,
    encoding_entries: &str,
    base_font: &str,
    flags: u32,
    differences: &str,
    shown: &str,
) -> String {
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
                "<< /Type /Font /Subtype /{subtype} /BaseFont /{base_font} /FirstChar 0 /LastChar 255 \
                 /Widths [{widths}] /FontDescriptor 6 0 R /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << >> \
                 /Encoding << /Type /Encoding {encoding_entries} /Differences {differences} >> >>"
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

#[test]
fn decimal_glyph_names_never_replace_a_letter_of_the_base_encoding() {
    assert_eq!(
        extract_font(
            "Type1",
            "/BaseEncoding /WinAnsiEncoding",
            "Plain",
            32,
            "[70 /72 75 /36]",
            "464B"
        ),
        "FK"
    );
}

#[test]
fn a_decimal_name_does_not_replace_a_compound_name_at_the_same_code() {
    let win_ansi = "/BaseEncoding /WinAnsiEncoding";
    assert_eq!(
        extract_font("Type1", win_ansi, "Plain", 32, "[65 /f_f 65 /72]", "41"),
        "ff"
    );
}

#[test]
fn digits_inside_a_compound_glyph_name_are_not_character_codes() {
    assert_eq!(
        extract_font(
            "Type1",
            "/BaseEncoding /WinAnsiEncoding",
            "Plain",
            32,
            "[71 /G_65 /cid_123]",
            "4748"
        ),
        "GH"
    );
}

#[test]
fn a_type3_font_does_not_read_decimal_glyph_names_as_character_codes() {
    let text = extract_font("Type3", "", "Drawn", 32, "[1 /72 /105]", "0102");
    assert!(!text.contains('H') && !text.contains('i'), "{text:?}");
}

#[test]
fn a_decimal_name_does_not_override_the_symbol_table() {
    // The base encoding gives code 97 an `a`, the same character `/97` spells.
    for subtype in ["Type1", "Type3"] {
        assert_eq!(
            extract_font(subtype, "/BaseEncoding /WinAnsiEncoding", "Symbol", 4, "[97 /97]", "61"),
            "\u{03B1}",
            "{subtype}"
        );
    }
}
