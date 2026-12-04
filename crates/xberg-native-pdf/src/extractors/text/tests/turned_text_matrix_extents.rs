//! The extractor measures a glyph or span in its own reading frame, from the text rendering matrix
//! `Tm × CTM` (ISO 32000-1 §9.4.4). A text matrix turned 270 degrees with scales 10 and 12 reports
//! a size across the baseline of 12 on each route that writes one. ~keep

use super::super::*;
use super::extraction_and_rotation::create_test_font;

const TURNED_270: &str = "0 -10 12 0 300 400 Tm";

fn extractor_with_font(extract_spans: bool) -> TextExtractor<'static> {
    let mut extractor = TextExtractor::new();
    extractor.add_font("F1".to_string(), create_test_font());
    extractor.extract_spans = extract_spans;
    extractor
}

#[test]
fn space_span_after_a_turned_run_is_as_high_as_the_run() {
    let mut extractor = extractor_with_font(true);
    extractor
        .run_content_stream(format!("BT /F1 1 Tf {TURNED_270}").as_bytes())
        .unwrap();
    extractor.insert_space_as_span(true).unwrap();
    let space = extractor.spans.last().expect("space span");
    assert_eq!(space.text, " ");
    assert!(
        (space.font_size - 12.0).abs() < 0.01,
        "space span size {}",
        space.font_size
    );
}

#[test]
fn glyphs_of_a_turned_text_matrix_are_as_high_as_the_matrix_scale() {
    let mut extractor = extractor_with_font(false);
    extractor
        .run_content_stream(format!("BT /F1 1 Tf {TURNED_270} (ab) Tj ET").as_bytes())
        .unwrap();
    assert!(!extractor.chars.is_empty(), "no glyphs were drawn");
    for glyph in &extractor.chars {
        assert!(
            (glyph.font_size - 12.0).abs() < 0.01,
            "glyph {:?} size {}",
            glyph.char,
            glyph.font_size
        );
    }
}

#[test]
fn word_gap_in_a_turned_text_matrix_is_as_high_as_the_matrix_scale() {
    let mut extractor = extractor_with_font(false);
    extractor
        .run_content_stream(format!("BT /F1 1 Tf {TURNED_270} [(ab) -800 (cd)] TJ ET").as_bytes())
        .unwrap();
    let gap = extractor
        .chars
        .iter()
        .find(|glyph| glyph.char == ' ')
        .expect("a word gap space");
    assert!((gap.font_size - 12.0).abs() < 0.01, "gap size {}", gap.font_size);
}
