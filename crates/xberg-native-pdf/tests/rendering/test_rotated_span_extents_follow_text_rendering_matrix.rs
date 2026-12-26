//! A rotated span is measured in its own reading frame, from the text rendering matrix.
//!
//! ISO 32000-1 §9.4.4 composes `Tm × CTM`. The advance along the baseline scales by the length of
//! the image of the x unit vector, and the size across it by the area scale divided by that length.
//! A text matrix turned 90 or 270 degrees that scales its two axes differently exposed the old
//! order: the advance took the scale of the other axis, so a word measured too long (or too short)
//! and the next word started inside it.

use crate::common;
use common::build_minimal_pdf_raw;

use xberg_native_pdf::document::PdfDocument;

const EPS: f32 = 0.01;
const WORD: &str = "alpha";
/// Advance of `WORD` in text space units at font size 1: (556 + 556 + 222 + 556 + 556) / 1000.
const WORD_ADVANCE: f32 = 2.446;

fn pdf(content: &str) -> Vec<u8> {
    build_minimal_pdf_raw(content.as_bytes(), b"/Type /Page /Parent 2 0 R /MediaBox [0 0 612 792]")
}

/// The one span of a fixture: its along-baseline width, its across-baseline height and its font size.
fn only_span(content: &str) -> (f32, f32, f32) {
    let doc = PdfDocument::from_bytes(pdf(content)).expect("parse fixture");
    let spans = doc.extract_spans(0).expect("extract spans");
    assert_eq!(spans.len(), 1, "fixture should hold one span: {spans:?}");
    (spans[0].bbox.width, spans[0].bbox.height, spans[0].font_size)
}

/// Draws `WORD` with the text matrix `tm` at font size 1, so the matrix carries every scale.
fn word_with_matrix(tm: &str) -> String {
    format!("BT /F1 1 Tf {tm} 300 400 Tm ({WORD}) Tj ET")
}

/// Asserts that `tm` measures like `reference` along the baseline, and `across` high.
fn assert_measures(tm: &str, reference: &str, across: f32) {
    let (ref_width, _, ref_size) = only_span(&word_with_matrix(reference));
    let (width, height, font_size) = only_span(&word_with_matrix(tm));
    assert!(
        (width - ref_width).abs() < EPS,
        "{tm}: advance {width} differs from {ref_width} of the same word at the same advance scale"
    );
    assert!(ref_size > 0.0, "reference span has no size");
    assert!(
        (font_size - across).abs() < EPS,
        "{tm}: font size {font_size}, expected {across}"
    );
    assert!(
        (height - across).abs() < EPS,
        "{tm}: height {height}, expected {across}"
    );
}

#[test]
fn text_matrix_turned_270_with_unequal_scales_keeps_advance_and_size() {
    assert_measures("0 -10 12 0", "0 -10 10 0", 12.0);
}

#[test]
fn text_matrix_turned_90_with_unequal_scales_keeps_advance_and_size() {
    assert_measures("0 10 -12 0", "0 10 -10 0", 12.0);
}

#[test]
fn text_matrix_turned_180_with_unequal_scales_keeps_advance_and_size() {
    assert_measures("-10 0 0 -12", "-10 0 0 -10", 12.0);
}

#[test]
fn upright_text_matrix_with_unequal_scales_keeps_advance_and_size() {
    assert_measures("10 0 0 12", "10 0 0 10", 12.0);
}

#[test]
fn shear_does_not_inflate_the_size_across() {
    // Area scale 120 over advance scale 10 is 12. The length of the image of the y unit vector is 12.17.
    assert_measures("0 -10 12 2", "0 -10 10 2", 12.0);
}

#[test]
fn horizontal_shear_keeps_the_extents_of_an_unturned_baseline() {
    // No turn, so the baseline stays horizontal. The advance is the length of the image of the x unit
    // vector, 10, and a horizontal shear does not widen it (the column norm hypot(10, 3) = 10.4403 did).
    // The size across is the area scale 120 over that advance, 12.
    assert_measures("10 0 3 12", "10 0 0 12", 12.0);
}

#[test]
fn turn_in_the_ctm_measures_like_the_same_turn_in_the_text_matrix() {
    let in_ctm = "q 0 -1 1 0 0 700 cm BT /F1 1 Tf 10 0 0 12 300 400 Tm (alpha) Tj ET Q";
    let (width, height, font_size) = only_span(in_ctm);
    let (ref_width, ref_height, ref_size) = only_span(&word_with_matrix("0 -10 12 0"));
    assert!(
        (width - ref_width).abs() < EPS,
        "advance {width} differs from {ref_width}"
    );
    assert!(
        (height - ref_height).abs() < EPS,
        "height {height} differs from {ref_height}"
    );
    assert!(
        (font_size - ref_size).abs() < EPS,
        "font size {font_size} differs from {ref_size}"
    );
}

#[test]
fn quarter_turns_in_the_ctm_and_the_text_matrix_that_cancel_measure_in_the_reading_frame() {
    // The CTM turns 90 degrees and the text matrix turns 270 degrees with scales 10 and 12. The net
    // baseline is horizontal, and the rendering matrix is diag(10, 12): advance 10, size across 12.
    let cancelling = "q 0 1 -1 0 700 0 cm BT /F1 1 Tf 0 -10 12 0 300 400 Tm (alpha) Tj ET Q";
    let (width, height, font_size) = only_span(cancelling);
    let (ref_width, _, _) = only_span(&word_with_matrix("10 0 0 10"));
    assert!(
        (width - ref_width).abs() < EPS,
        "advance {width} differs from {ref_width} of the same word at the same advance scale"
    );
    assert!((height - 12.0).abs() < EPS, "height {height}, expected 12");
    assert!((font_size - 12.0).abs() < EPS, "font size {font_size}, expected 12");
}

#[test]
fn quarter_turn_in_the_ctm_with_a_sheared_text_matrix_measures_in_the_reading_frame() {
    // The text matrix keeps the baseline horizontal and only the CTM turns it. The rendering matrix is
    // `0 -10 12 -3`: advance 10 and size across 120 / 10 = 12. The column norms of the other order
    // would give 12.4 and 10.4.
    let in_ctm = "q 0 -1 1 0 0 700 cm BT /F1 1 Tf 10 0 3 12 300 400 Tm (alpha) Tj ET Q";
    let (width, height, font_size) = only_span(in_ctm);
    let (ref_width, _, _) = only_span(&word_with_matrix("0 -10 12 -3"));
    assert!(
        (width - ref_width).abs() < EPS,
        "advance {width} differs from {ref_width} of the same turn in the text matrix"
    );
    assert!((height - 12.0).abs() < EPS, "height {height}, expected 12");
    assert!((font_size - 12.0).abs() < EPS, "font size {font_size}, expected 12");
}

/// Draws `count` copies of `WORD`, each with its own text matrix, along the writing direction
/// `(dx, dy)`. The pitch is hard-coded from the font: the advance of `WORD` at font size 1 is
/// `WORD_ADVANCE` (Helvetica widths 556, 556, 222, 556, 556 in thousandths), times the advance scale
/// of the matrix, plus a gap of 0.3 times that scale. The pitch does not depend on any measured width,
/// so a build that measures the word too long puts the next word inside the span it measured.
fn column_of_words(tm_linear: &str, advance_scale: f32, (dx, dy): (f32, f32), count: usize) -> Vec<u8> {
    let pitch = (WORD_ADVANCE + 0.3) * advance_scale;
    let mut content = String::from("BT /F1 1 Tf\n");
    for i in 0..count {
        let step = pitch * i as f32;
        content.push_str(&format!(
            "{tm_linear} {:.3} {:.3} Tm ({WORD}) Tj\n",
            300.0 + dx * step,
            400.0 + dy * step
        ));
    }
    content.push_str("ET");
    pdf(&content)
}

fn assert_every_word_apart(pdf: Vec<u8>, count: usize) {
    let doc = PdfDocument::from_bytes(pdf).expect("parse fixture");
    let words: Vec<String> = doc
        .extract_words(0)
        .expect("extract words")
        .into_iter()
        .map(|w| w.text)
        .collect();
    assert_eq!(words, vec![WORD.to_string(); count], "words ran together or were lost");
    let text = doc.extract_text(0).expect("extract text");
    let tokens: Vec<&str> = text.split_whitespace().collect();
    assert_eq!(
        tokens,
        vec![WORD; count],
        "text ran words together or lost them: {text:?}"
    );
    // The words sit in a vertical column at a pitch that holds a gap. The width of a span is its
    // extent along the baseline, in the reading frame, so it must not exceed the distance to the next
    // word: a span measured too long reaches into its neighbour.
    let mut spans = doc.extract_spans(0).expect("extract spans");
    assert_eq!(spans.len(), count, "one span per word: {spans:?}");
    spans.sort_by(|a, b| a.bbox.y.total_cmp(&b.bbox.y));
    for pair in spans.windows(2) {
        let pitch = (pair[1].bbox.y - pair[0].bbox.y).abs();
        assert!(
            pair[0].bbox.width <= pitch + EPS,
            "span of width {} reaches into the next word {pitch} away: it is measured too long",
            pair[0].bbox.width
        );
    }
}

#[test]
fn words_placed_one_by_one_on_a_270_text_matrix_stay_apart() {
    assert_every_word_apart(column_of_words("0 -10 12 0", 10.0, (0.0, -1.0), 6), 6);
}

#[test]
fn words_placed_one_by_one_on_a_90_text_matrix_stay_apart() {
    assert_every_word_apart(column_of_words("0 10 -12 0", 10.0, (0.0, 1.0), 6), 6);
}

/// Per-character widths of the one word drawn with `tm`: `(advance_width, bbox width, rendered_advance)`.
fn char_widths(tm: &str) -> Vec<(f32, f32, f32)> {
    char_widths_of(&word_with_matrix(tm))
}

/// Per-character widths of the one word that `content` draws.
fn char_widths_of(content: &str) -> Vec<(f32, f32, f32)> {
    let doc = PdfDocument::from_bytes(pdf(content)).expect("parse fixture");
    let chars = doc.extract_chars(0).expect("extract chars");
    assert_eq!(chars.len(), WORD.len(), "one char per letter: {chars:?}");
    let mut widths: Vec<_> = chars
        .iter()
        .map(|c| (c.advance_width, c.bbox.width, c.rendered_advance))
        .collect();
    // Text that runs upward lists its characters in the other order: compare by width, not position.
    widths.sort_by(|a, b| a.0.total_cmp(&b.0));
    widths
}

/// A turned text matrix gives each character the width of the same word at the same advance scale.
fn assert_char_widths_follow_the_advance(tm: &str, reference: &str) {
    assert_char_widths_equal(tm, &char_widths(tm), &char_widths(reference));
}

fn assert_char_widths_equal(tm: &str, turned: &[(f32, f32, f32)], expected: &[(f32, f32, f32)]) {
    assert_eq!(turned.len(), expected.len(), "{tm}: character count");
    for ((advance, bbox, rendered), (ref_advance, ref_bbox, ref_rendered)) in turned.iter().zip(expected) {
        assert!(*ref_advance > 1.0, "reference char has no width: {ref_advance}");
        assert!(
            (advance - ref_advance).abs() < EPS,
            "{tm}: advance_width {advance}, expected {ref_advance}"
        );
        assert!(
            (bbox - ref_bbox).abs() < EPS,
            "{tm}: bbox width {bbox}, expected {ref_bbox}"
        );
        assert!(
            (rendered - ref_rendered).abs() < EPS,
            "{tm}: rendered_advance {rendered}, expected {ref_rendered}"
        );
    }
}

#[test]
fn characters_on_a_270_text_matrix_keep_their_width() {
    assert_char_widths_follow_the_advance("0 -10 12 0", "10 0 0 12");
}

#[test]
fn characters_on_a_90_text_matrix_keep_their_width() {
    assert_char_widths_follow_the_advance("0 10 -12 0", "10 0 0 12");
}

#[test]
fn characters_of_a_turned_text_matrix_under_an_unequal_ctm_scale_by_the_rendering_matrix() {
    // `Tm × CTM` takes the x unit vector of `0 10 -10 0` to (0, 10), and the CTM `1 0 0 2` doubles it:
    // each character advances 20 times its width. The other order, `CTM × Tm`, gives 10.
    let tm = "0 10 -10 0 under 1 0 0 2";
    let turned = char_widths_of("q 1 0 0 2 0 0 cm BT /F1 1 Tf 0 10 -10 0 300 200 Tm (alpha) Tj ET Q");
    assert_char_widths_equal(tm, &turned, &char_widths("20 0 0 10"));
}

#[test]
fn characters_on_a_sheared_upright_baseline_scale_by_the_length_of_the_x_image() {
    // The baseline stays horizontal, so each character advances by |a| = 10: the shear `c` does not widen it.
    // Helvetica widths in text space at font size 1: "alpha" is 556, 222, 556, 556, 556 sorted as below.
    let scale = 10.0_f32;
    let mut expected = [0.556_f32, 0.222, 0.556, 0.556, 0.556].map(|w| w * scale);
    expected.sort_by(f32::total_cmp);
    let widths = char_widths("10 0 3 12");
    assert_eq!(widths.len(), expected.len());
    for ((advance, bbox, rendered), want) in widths.iter().zip(expected) {
        assert!((advance - want).abs() < EPS, "advance_width {advance}, expected {want}");
        assert!((bbox - want).abs() < EPS, "bbox width {bbox}, expected {want}");
        assert!(
            (rendered - want).abs() < EPS,
            "rendered_advance {rendered}, expected {want}"
        );
    }
}
