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
    extractor.insert_space_as_span(true, 0.25).unwrap();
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

#[test]
fn run_continued_by_a_turned_tm_is_as_wide_as_its_glyphs() {
    // Two Courier glyphs at 10 pt, each 6 pt wide, the second drawn by a new `Tm` at the pen the
    // first left on a baseline turned -30 degrees. The run's width is the move along that baseline
    // plus the second glyph: 12 pt, not the move along page x. ~keep
    let mut font = create_test_font();
    font.base_font = "Courier".to_string();
    let mut extractor = TextExtractor::new();
    extractor.add_font("F1".to_string(), font);
    extractor.extract_spans = true;
    let (sin, cos) = (-30.0f32).to_radians().sin_cos();
    let (x, y) = (200.0 + 6.0 * cos, 400.0 + 6.0 * sin);
    let stream = format!(
        "BT /F1 10 Tf {cos} {sin} {} {cos} 200 400 Tm (T) Tj {cos} {sin} {} {cos} {x} {y} Tm (O) Tj ET",
        -sin, -sin
    );
    extractor.run_content_stream(stream.as_bytes()).unwrap();
    let run = extractor
        .spans
        .iter()
        .find(|span| span.text == "TO")
        .expect("one run TO");
    assert!((run.bbox.width - 12.0).abs() < 0.01, "run width {}", run.bbox.width);
}

/// A text matrix that turns the baseline by `(a, b)`, starting at `(e, f)`.
fn writing_axis(a: f32, b: f32, e: f32, f: f32) -> Matrix {
    Matrix {
        a,
        b,
        c: -b,
        d: a,
        e,
        f,
    }
}

#[test]
fn pen_move_of_a_turned_matrix_is_measured_along_its_writing_axis() {
    // The axis is (0.8, 0.6), a unit vector. The move (5, 10) holds 10 along it and 5 across it,
    // so the pen advanced 10, whether the matrix scales the text or not. ~keep
    let start = writing_axis(0.8, 0.6, 100.0, 200.0);
    let along = TextExtractor::text_space_advance(start, 0, 105.0, 210.0);
    assert!((along - 10.0).abs() < 1e-4, "advance {along}");
    let scaled = writing_axis(1.6, 1.2, 100.0, 200.0);
    let along = TextExtractor::text_space_advance(scaled, 0, 105.0, 210.0);
    assert!((along - 5.0).abs() < 1e-4, "advance {along}");
}

#[test]
fn pen_move_against_a_half_turned_matrix_is_positive() {
    // The matrix turns the baseline 180 degrees with scale 2: a move of 10 points to the left is
    // an advance of 5 along the baseline. ~keep
    let start = writing_axis(-2.0, 0.0, 100.0, 200.0);
    let along = TextExtractor::text_space_advance(start, 0, 90.0, 200.0);
    assert!((along - 5.0).abs() < 1e-4, "advance {along}");
}

#[test]
fn pen_move_of_an_upright_matrix_divides_by_its_scale_exactly() {
    for (scale, dx) in [(0.1f32, 0.3f32), (0.75, 12.34), (1.7, 0.9), (0.3, 7.77), (11.0, 1.1)] {
        let start = writing_axis(scale, 0.0, 0.0, 0.0);
        let along = TextExtractor::text_space_advance(start, 0, dx, 0.0);
        assert_eq!(along, dx / scale, "scale {scale}");
    }
}

#[test]
fn pen_move_in_vertical_writing_or_with_no_writing_axis_is_the_raw_move() {
    // WMode 1 keeps the raw move whatever the matrix scale; a matrix whose writing axis has no
    // length cannot divide, so it keeps the raw move as well. ~keep
    let vertical = writing_axis(0.5, 0.0, 10.0, 20.0);
    assert_eq!(TextExtractor::text_space_advance(vertical, 1, 14.0, 20.0), 4.0);
    let no_axis = writing_axis(0.0, 0.0, 10.0, 20.0);
    assert_eq!(TextExtractor::text_space_advance(no_axis, 0, 14.0, 23.0), 4.0);
}

#[test]
fn flipped_text_matrix_under_swapped_ctm_runs_the_label_up_the_page() {
    // xberg-io/xberg#4859: `q 0 1 1 0 300 60 cm` turns the page, then a flipped `Tm` mirrors the
    // glyphs back, so the text rendering matrix is the clean 90° turn `[0 1 -1 0 300 60]`. Composing
    // the CTM first instead gives -90° and puts the label below its origin in the bottom margin band. ~keep
    let stream = "q 0 1 1 0 300 60 cm BT /F1 10 Tf 1 0 0 -1 0 0 Tm (SIDE LABEL 1) Tj ET Q";
    let mut extractor = extractor_with_font(true);
    extractor.run_content_stream(stream.as_bytes()).unwrap();
    let span = extractor
        .spans
        .iter()
        .find(|span| span.text == "SIDE LABEL 1")
        .expect("the turned label span");
    assert_eq!(span.rotation_degrees, 90.0);
    assert!(!span.mirrored, "the two mirrors cancel: {span:?}");
    let page_box = span.page_bbox();
    assert!((page_box.y - 60.0).abs() < 0.01, "label starts at y 60: {page_box:?}");
    assert!(page_box.height > 50.0, "label rises up the page: {page_box:?}");
}

#[test]
fn space_span_after_a_split_turned_and_flipped_matrix_keeps_the_rendered_frame() {
    // The text rendering matrix `Tm × CTM` is +90° here; composing the CTM first gives -90°. ~keep
    let mut extractor = extractor_with_font(true);
    extractor
        .run_content_stream(b"q 0 1 1 0 300 60 cm BT /F1 10 Tf 1 0 0 -1 0 0 Tm")
        .unwrap();
    extractor.insert_space_as_span(true, 0.0).unwrap();
    let space = extractor.spans.last().expect("space span");
    assert_eq!(space.text, " ");
    assert_eq!(space.rotation_degrees, 90.0);
    assert!(!space.mirrored, "the two mirrors cancel: {space:?}");
    let page_box = space.page_bbox();
    assert!((page_box.y - 60.0).abs() < 0.01, "space starts at y 60: {page_box:?}");
}

#[test]
fn space_span_after_a_turned_tm_under_swapped_ctm_keeps_its_mirror_and_rotation() {
    // `Tm × CTM` is `[1 0 0 -1]`: an unrotated mirrored frame. Composing the CTM first gives a 180°
    // frame, so the rotation pins the order while the determinant stays negative either way. ~keep
    let mut extractor = extractor_with_font(true);
    extractor
        .run_content_stream(b"q 0 1 1 0 300 60 cm BT /F1 10 Tf 0 1 -1 0 0 0 Tm")
        .unwrap();
    extractor.insert_space_as_span(true, 0.0).unwrap();
    let space = extractor.spans.last().expect("space span");
    assert_eq!(space.rotation_degrees, 0.0);
    assert!(
        space.mirrored,
        "the swap and quarter turn leave a negative determinant: {space:?}"
    );
}

#[test]
fn glyphs_under_a_split_turned_and_flipped_matrix_carry_the_rendered_matrix() {
    let mut extractor = extractor_with_font(false);
    extractor
        .run_content_stream(b"q 0 1 1 0 300 60 cm BT /F1 10 Tf 1 0 0 -1 0 0 Tm (A) Tj ET Q")
        .unwrap();
    let glyph = extractor.chars.iter().find(|glyph| glyph.char == 'A').expect("glyph A");
    assert!(
        (glyph.rotation_degrees - 90.0).abs() < 1e-4,
        "glyph rotation {}",
        glyph.rotation_degrees
    );
    let matrix = glyph.matrix.expect("composed glyph matrix");
    assert!(matrix[0].abs() < 1e-4 && (matrix[1] - 1.0).abs() < 1e-4, "{matrix:?}");
    assert!((matrix[2] + 1.0).abs() < 1e-4 && matrix[3].abs() < 1e-4, "{matrix:?}");
    assert!(
        (matrix[4] - 300.0).abs() < 1e-3 && (matrix[5] - 60.0).abs() < 1e-3,
        "{matrix:?}"
    );
}

#[test]
fn word_gap_space_under_a_split_turned_and_flipped_matrix_carries_the_rendered_frame() {
    let mut extractor = extractor_with_font(false);
    extractor
        .run_content_stream(b"q 0 1 1 0 300 60 cm BT /F1 10 Tf 1 0 0 -1 0 0 Tm [(ab) -800 (cd)] TJ ET Q")
        .unwrap();
    let gap = extractor
        .chars
        .iter()
        .find(|glyph| glyph.char == ' ')
        .expect("a word gap space");
    assert!(
        (gap.rotation_degrees - 90.0).abs() < 1e-4,
        "gap rotation {}",
        gap.rotation_degrees
    );
    let matrix = gap.matrix.expect("composed gap matrix");
    assert!(matrix[0].abs() < 1e-4 && (matrix[1] - 1.0).abs() < 1e-4, "{matrix:?}");
    assert!((matrix[2] + 1.0).abs() < 1e-4 && matrix[3].abs() < 1e-4, "{matrix:?}");
}

/// A matrix that gives the glyphs no extent leaves the centre of their box at the pen.
#[test]
fn the_centre_of_a_glyph_box_without_extent_is_the_pen() {
    let flat = Matrix {
        a: 0.0,
        b: 0.0,
        c: 0.0,
        d: 0.0,
        e: 100.0,
        f: 50.0,
    };
    let pen = Point { x: 100.0, y: 50.0 };
    for wmode in [0, 1] {
        let centre = xobjects::glyph_box_centre(pen, &flat, 18.0, 10.0, wmode);
        assert_eq!((centre.x, centre.y), (100.0, 50.0), "writing mode {wmode}");
    }
}
