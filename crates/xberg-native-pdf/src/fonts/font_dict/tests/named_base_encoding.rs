use super::*;

/// ISO 32000-1 §9.6.6.1, Table 114: an explicit `/BaseEncoding` (or a bare encoding name) is the
/// base encoding; the font program's built-in encoding is the base only when none is named.
/// The program below disagrees with WinAnsiEncoding on code 0x41 (`B` for `A`), agrees on the
/// letters after it, and defines code 0x81, which WinAnsiEncoding leaves undefined.
fn type1_font(encoding: &str) -> FontInfo {
    let program = "%!PS-AdobeFont-1.0: Foo 1.0\n/Encoding 256 array\n\
        0 1 255 {1 index exch /.notdef put} for\n\
        dup 65 /B put\ndup 66 /B put\ndup 67 /C put\ndup 68 /D put\ndup 129 /Z put\nreadonly def\n";
    let stream = format!("<< /Length {} >>\nstream\n{program}\nendstream", program.len() + 1);
    let font = format!("<< /Type /Font /Subtype /Type1 /BaseFont /Foo {encoding} /FontDescriptor 4 0 R >>");
    let pdf = pdf_from_object_bodies(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [] /Count 0 >>",
        &font,
        "<< /Type /FontDescriptor /FontName /Foo /Flags 32 /FontFile 5 0 R >>",
        &stream,
    ]);
    let doc = crate::document::PdfDocument::from_bytes(pdf).expect("synthetic PDF must parse");
    let font_obj = doc.load_object(crate::object::ObjectRef::new(3, 0)).unwrap();
    FontInfo::from_dict(&font_obj, &doc).expect("FontInfo::from_dict")
}

#[test]
fn named_encoding_overrides_the_built_in_where_it_defines_the_code() {
    let font = type1_font("/Encoding /WinAnsiEncoding");
    assert_eq!(font.char_to_unicode(0x41), Some("A".to_string()));
    assert_eq!(font.char_to_unicode(0x42), Some("B".to_string()));
}

#[test]
fn named_encoding_falls_back_to_the_built_in_where_it_leaves_the_code_undefined() {
    let font = type1_font("/Encoding /WinAnsiEncoding");
    assert_eq!(font.char_to_unicode(0x81), Some("Z".to_string()));
}

#[test]
fn explicit_base_encoding_dictionary_overrides_the_built_in() {
    let font = type1_font("/Encoding << /BaseEncoding /WinAnsiEncoding >>");
    assert_eq!(font.char_to_unicode(0x41), Some("A".to_string()));
}

#[test]
fn differences_override_both_the_named_base_and_the_built_in() {
    let font = type1_font("/Encoding << /BaseEncoding /WinAnsiEncoding /Differences [65 /Q 129 /R] >>");
    assert_eq!(font.char_to_unicode(0x41), Some("Q".to_string()));
    assert_eq!(font.char_to_unicode(0x81), Some("R".to_string()));
    assert_eq!(font.char_to_unicode(0x42), Some("B".to_string()));
}

#[test]
fn built_in_encoding_is_the_base_when_no_base_encoding_is_named() {
    let font = type1_font("/Encoding << /Differences [67 /Q] >>");
    assert_eq!(font.char_to_unicode(0x41), Some("B".to_string()));
    assert_eq!(font.char_to_unicode(0x43), Some("Q".to_string()));
    let font = type1_font("");
    assert_eq!(font.char_to_unicode(0x41), Some("B".to_string()));
}

#[test]
fn standard_encoding_lookup_matches_the_adobe_glyph_name_table_for_every_code() {
    use crate::fonts::cff_encoding::mac_encoding_tables::standard_encoding_byte_to_name;
    let mut mismatches = Vec::new();
    for code in 0u8..=255 {
        let expected = standard_encoding_byte_to_name(code)
            .and_then(glyph_name_to_unicode)
            .map(|ch| ch.to_string());
        let actual = standard_encoding_lookup("StandardEncoding", code);
        if actual != expected {
            mismatches.push((code, actual, expected));
        }
    }
    assert!(mismatches.is_empty(), "code, lookup, glyph-name table: {mismatches:?}");
}

#[test]
fn named_standard_encoding_reads_quote_codes_as_curly_quotes_over_a_built_in_quoteleft() {
    let program = "%!PS-AdobeFont-1.0: Foo 1.0\n/Encoding 256 array\n\
        0 1 255 {1 index exch /.notdef put} for\n\
        dup 65 /A put\ndup 96 /quoteleft put\nreadonly def\n";
    let stream = format!("<< /Length {} >>\nstream\n{program}\nendstream", program.len() + 1);
    let pdf = pdf_from_object_bodies(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [] /Count 0 >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Foo /Encoding /StandardEncoding /FontDescriptor 4 0 R >>",
        "<< /Type /FontDescriptor /FontName /Foo /Flags 32 /FontFile 5 0 R >>",
        &stream,
    ]);
    let doc = crate::document::PdfDocument::from_bytes(pdf).expect("synthetic PDF must parse");
    let font_obj = doc.load_object(crate::object::ObjectRef::new(3, 0)).unwrap();
    let font = FontInfo::from_dict(&font_obj, &doc).expect("FontInfo::from_dict");
    assert_eq!(font.char_to_unicode(96), Some("\u{2018}".to_string()));
    assert_eq!(font.char_to_unicode(39), Some("\u{2019}".to_string()));
    assert_eq!(font.char_to_unicode(65), Some("A".to_string()));
}
