use super::*;

/// The `/Encoding` array of a Type 1 program that names a glyph for each listed code.
pub(super) fn type1_program(glyphs: &[(u8, &str)]) -> String {
    let entries: String = glyphs
        .iter()
        .map(|(code, name)| format!("dup {code} /{name} put\n"))
        .collect();
    format!(
        "%!PS-AdobeFont-1.0: Foo 1.0\n/Encoding 256 array\n\
         0 1 255 {{1 index exch /.notdef put}} for\n{entries}readonly def\n"
    )
}

/// Object 3 of a one-font document: a font dictionary of `subtype` whose descriptor embeds
/// `stream` under `font_file_key`.
fn embedded_font(subtype: &str, encoding: &str, font_file_key: &str, stream: &str) -> FontInfo {
    let font = format!("<< /Type /Font /Subtype /{subtype} /BaseFont /Foo {encoding} /FontDescriptor 4 0 R >>");
    let descriptor = format!("<< /Type /FontDescriptor /FontName /Foo /Flags 32 /{font_file_key} 5 0 R >>");
    let pdf = pdf_from_object_bodies(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [] /Count 0 >>",
        &font,
        &descriptor,
        stream,
    ]);
    let doc = crate::document::PdfDocument::from_bytes(pdf).expect("synthetic PDF must parse");
    let font_obj = doc.load_object(crate::object::ObjectRef::new(3, 0)).unwrap();
    FontInfo::from_dict(&font_obj, &doc).expect("FontInfo::from_dict")
}

fn type1_font_with_program(encoding: &str, program: &str) -> FontInfo {
    let stream = format!("<< /Length {} >>\nstream\n{program}\nendstream", program.len() + 1);
    embedded_font("Type1", encoding, "FontFile", &stream)
}

/// ISO 32000-1 §9.6.6.1, Table 114: an explicit `/BaseEncoding` (or a bare encoding name) is the
/// base encoding; the font program's built-in encoding is the base only when none is named.
/// The program below disagrees with WinAnsiEncoding on code 0x41 (`B` for `A`), agrees on the
/// letters after it, and defines code 0x81, which WinAnsiEncoding leaves undefined.
fn type1_font(encoding: &str) -> FontInfo {
    let program = type1_program(&[(65, "B"), (66, "B"), (67, "C"), (68, "D"), (129, "Z")]);
    type1_font_with_program(encoding, &program)
}

/// A bare CFF (Type 1C) program with a format 0 Encoding table that gives each listed code
/// the glyph with the listed standard string id.
pub(super) fn cff_program(glyphs: &[(u8, u16)]) -> Vec<u8> {
    cff_program_with_name(glyphs, None)
}

/// A custom string, when present, has string ID 391.
pub(super) fn cff_program_with_name(glyphs: &[(u8, u16)], name: Option<&str>) -> Vec<u8> {
    const HEADER_AND_NAME: &[u8] = &[1, 0, 4, 1, 0, 1, 1, 1, 4, b'F', b'o', b'o'];
    const TOP_DICT_INDEX_LEN: usize = 5 + 18;
    let mut string_and_subr_indexes = Vec::new();
    if let Some(name) = name {
        assert!(name.len() < 255);
        string_and_subr_indexes.extend([0, 1, 1, 1, (name.len() + 1) as u8]);
        string_and_subr_indexes.extend(name.as_bytes());
    } else {
        string_and_subr_indexes.extend([0, 0]);
    }
    string_and_subr_indexes.extend([0, 0]);

    let mut encoding = vec![0, glyphs.len() as u8];
    encoding.extend(glyphs.iter().map(|(code, _)| *code));
    let mut charset = vec![0];
    charset.extend(glyphs.iter().flat_map(|(_, sid)| sid.to_be_bytes()));
    let glyph_count = glyphs.len() + 1;
    let mut char_strings = vec![0, glyph_count as u8, 1];
    char_strings.extend((1..=glyph_count + 1).map(|offset| offset as u8));
    char_strings.extend(std::iter::repeat_n(14, glyph_count));

    let encoding_at = HEADER_AND_NAME.len() + TOP_DICT_INDEX_LEN + string_and_subr_indexes.len();
    let charset_at = encoding_at + encoding.len();
    let char_strings_at = charset_at + charset.len();
    let mut cff = HEADER_AND_NAME.to_vec();
    cff.extend([0, 1, 1, 1, 19]);
    for (offset, operator) in [(charset_at, 15), (encoding_at, 16), (char_strings_at, 17)] {
        cff.push(29);
        cff.extend((offset as u32).to_be_bytes());
        cff.push(operator);
    }
    cff.extend(string_and_subr_indexes);
    cff.extend(encoding);
    cff.extend(charset);
    cff.extend(char_strings);
    cff
}

/// The CFF counterpart of [`type1_font`]: `B B C D Z` on codes 65 to 68 and 129.
fn cff_font(subtype: &str, encoding: &str) -> FontInfo {
    let cff = cff_program(&[(65, 35), (66, 35), (67, 36), (68, 37), (129, 59)]);
    let hex: String = cff.iter().map(|byte| format!("{byte:02X}")).collect();
    let stream = format!(
        "<< /Subtype /Type1C /Filter /ASCIIHexDecode /Length {} >>\nstream\n{hex}>\nendstream",
        hex.len() + 1
    );
    embedded_font(subtype, encoding, "FontFile3", &stream)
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
    let program = type1_program(&[(65, "A"), (96, "quoteleft")]);
    let font = type1_font_with_program("/Encoding /StandardEncoding", &program);
    assert_eq!(font.char_to_unicode(96), Some("\u{2018}".to_string()));
    assert_eq!(font.char_to_unicode(39), Some("\u{2019}".to_string()));
    assert_eq!(font.char_to_unicode(65), Some("A".to_string()));
}

/// The program agrees with WinAnsiEncoding on most codes, so it is merged and not discarded as a
/// cipher; code 0x81 shows that the merge ran.
#[test]
fn named_encoding_overrides_the_built_in_above_ascii() {
    let program = type1_program(&[
        (65, "A"),
        (66, "B"),
        (67, "C"),
        (68, "D"),
        (69, "E"),
        (129, "Z"),
        (160, "X"),
        (173, "Y"),
        (202, "W"),
    ]);
    let font = type1_font_with_program("/Encoding /WinAnsiEncoding", &program);
    assert_eq!(font.char_to_unicode(0x81), Some("Z".to_string()));
    assert_eq!(font.char_to_unicode(0xA0), Some("\u{00A0}".to_string()));
    assert_eq!(font.char_to_unicode(0xAD), Some("\u{00AD}".to_string()));
    assert_eq!(font.char_to_unicode(0xCA), Some("\u{00CA}".to_string()));
}

/// A `/TrueType` font dictionary with a `/FontFile3` program is one whose CFF built-in encoding
/// is read and merged; code 0x81 shows that it was.
#[test]
fn named_encoding_overrides_a_cff_built_in_where_it_defines_the_code() {
    let font = cff_font("TrueType", "/Encoding /WinAnsiEncoding");
    assert_eq!(font.char_to_unicode(0x41), Some("A".to_string()));
    assert_eq!(font.char_to_unicode(0x81), Some("Z".to_string()));
    let font = cff_font("TrueType", "");
    assert_eq!(font.char_to_unicode(0x41), Some("B".to_string()));
}

#[test]
fn a_type1_font_with_a_cff_program_reads_the_named_encoding() {
    let font = cff_font("Type1", "/Encoding /WinAnsiEncoding");
    assert_eq!(font.char_to_unicode(0x41), Some("A".to_string()));
}

/// A ligature glyph on a code the named encoding defines is dropped with its expansion; on a code
/// it leaves undefined, the expansion is recorded.
#[test]
fn ligature_in_the_built_in_is_ignored_on_a_code_the_named_encoding_defines() {
    let program = type1_program(&[(65, "fi"), (66, "B"), (67, "C"), (68, "D"), (129, "fl")]);
    let font = type1_font_with_program("/Encoding /WinAnsiEncoding", &program);
    assert_eq!(font.char_to_unicode(0x41), Some("A".to_string()));
    assert_eq!(font.multi_char_map.get(&0x41), None);
    assert_eq!(font.char_to_unicode(0x81), Some("fl".to_string()));
    assert_eq!(font.multi_char_map.get(&0x81), Some(&"fl".to_string()));
}

/// Poppler, MuPDF and PDFium read the same two characters from each of these four dictionaries.
#[test]
fn unembedded_standard_encoding_font_extracts_quoteleft_and_emdash() {
    for encoding in [
        "/Encoding /StandardEncoding",
        "/Encoding << /BaseEncoding /StandardEncoding >>",
        "/Encoding << /Type /Encoding >>",
        "",
    ] {
        let content = "BT /F1 24 Tf 72 700 Td (\\140 \\320) Tj ET";
        let stream = format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len() + 1);
        let font = format!("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica {encoding} >>");
        let pdf = pdf_from_object_bodies(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R \
             /Resources << /Font << /F1 4 0 R >> >> >>",
            &font,
            &stream,
        ]);
        let doc = crate::document::PdfDocument::from_bytes(pdf).expect("synthetic PDF must parse");
        let text = doc.extract_text(0).expect("page text");
        assert_eq!(text.trim(), "\u{2018} \u{2014}", "{encoding:?}");
    }
}
