//! Pins the 8-char cap of a glyph's decode, the unmapped Type 3 placeholder, the lost-glyph
//! fallbacks and the no-font byte decode of the native text pass (#4181), each through a
//! synthetic PDF so a change to one clause moves a value asserted here.

#[path = "common/fallback_pin_pdf.rs"]
mod fallback_pin_pdf;

use fallback_pin_pdf::fallback_pin_pdf;
use xberg_native_pdf::document::PdfDocument;

const CONTENT: &str = "\
BT /F1 12 Tf 72 680 Td (x\\002y) Tj ET\n\
BT /F1 12 Tf 72 660 Td (x\\001y) Tj ET\n\
BT /F2 12 Tf 72 640 Td (AB) Tj ET\n\
BT /F2 12 Tf 72 620 Td [(A) -100 (B)] TJ ET\n\
BT /F3 12 Tf 72 600 Td <FFFE0041D800> Tj ET\n\
BT /F4 12 Tf 72 560 Td (ABz\\260\\243) Tj ET\n\
BT /Fx 12 Tf 72 580 Td (A\\200\\377z) Tj ET\n";

fn chars_at_line(line_y: f32) -> String {
    let document = PdfDocument::from_bytes(fallback_pin_pdf(CONTENT)).expect("open fixture");
    let chars = document.extract_chars(0).expect("extract_chars");
    chars
        .iter()
        .filter(|c| (c.origin_y - line_y).abs() < 0.5)
        .map(|c| c.char)
        .collect()
}

#[test]
fn glyph_of_nine_chars_keeps_only_its_first_char() {
    assert_eq!(chars_at_line(680.0), "xay");
}

#[test]
fn glyph_of_eight_chars_keeps_every_char() {
    assert_eq!(chars_at_line(660.0), "xabcdefghy");
}

#[test]
fn unmapped_type3_glyphs_show_a_placeholder_per_glyph() {
    assert_eq!(chars_at_line(640.0), "??");
    assert_eq!(chars_at_line(620.0), "??");
}

#[test]
fn unmapped_type3_text_is_a_placeholder_for_tj_and_tj_arrays() {
    let document = PdfDocument::from_bytes(fallback_pin_pdf(CONTENT)).expect("open fixture");
    let text = document.extract_text(0).expect("extract_text");
    assert_eq!(
        text,
        "xabcdefghiy\nxabcdefghy\n??\n??\n\u{FFFD}A\u{FFFD}\nA\u{80}\u{FF}z\nABz\u{B0}\u{A3}"
    );
    let spans: Vec<String> = document
        .extract_spans(0)
        .expect("extract_spans")
        .into_iter()
        .map(|span| span.text)
        .collect();
    assert_eq!(spans[2], "??");
    assert_eq!(spans[3], "??");
}

#[test]
fn a_type0_font_shows_the_replacement_char_for_a_noncharacter_and_a_surrogate_code() {
    assert_eq!(chars_at_line(600.0), "\u{FFFD}A\u{FFFD}");
}

#[test]
fn bytes_of_a_missing_font_decode_ascii_and_show_a_question_mark_above_it() {
    assert_eq!(chars_at_line(580.0), "A??z");
}

#[test]
fn codes_a_font_does_not_map_decode_through_the_shared_fallback() {
    assert_eq!(chars_at_line(560.0), "ABz\u{B0}\u{A3}");
}
