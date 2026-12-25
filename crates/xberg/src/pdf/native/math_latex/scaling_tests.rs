//! The page passes of the math rewrite stay near linear on pages with very many glyphs.

use super::index::steps_of;
use super::{
    Class, Delimiters, MAX_MATH_CANDIDATES, Piece, connected_components, rewrite_math_spans_with, text_scripts,
};
use xberg_native_pdf::geometry::Rect;
use xberg_native_pdf::layout::TextSpan;

fn span(text: &str, font: &str, size: f32, x: f32, baseline: f32) -> TextSpan {
    TextSpan {
        text: text.to_string(),
        bbox: Rect::new(x, baseline, size * 0.5, size),
        font_name: font.into(),
        font_size: size,
        ..TextSpan::default()
    }
}

/// `count` spans on one line: an `x` and its exponent `2`, each pair `pitch` points from the next.
fn scripted_row(count: usize, pitch: f32) -> Vec<TextSpan> {
    (0..count / 2)
        .flat_map(|pair| {
            let x = pair as f32 * pitch;
            [
                span("x", "CMMI10", 10.0, x, 700.0),
                span("2", "CMR7", 7.0, x + 5.0, 704.0),
            ]
        })
        .collect()
}

/// The sizes of the linked groups of `spans` and the steps it took to link them.
fn linked_group_sizes(spans: &[TextSpan]) -> (Vec<usize>, usize) {
    let pieces: Vec<Piece<'_>> = spans
        .iter()
        .enumerate()
        .filter_map(|(index, source)| Piece::new(index, source, source.bbox.y))
        .collect();
    let (prose, candidates): (Vec<&Piece<'_>>, Vec<&Piece<'_>>) =
        pieces.iter().partition(|piece| piece.class == Class::Prose);
    let (groups, steps) = steps_of(|| connected_components(&candidates, &prose));
    (groups.iter().map(Vec::len).collect(), steps)
}

#[test]
fn linking_separate_formulas_on_one_row_takes_near_linear_steps() {
    let (_, small) = linked_group_sizes(&scripted_row(5_000, 40.0));
    let (groups, large) = linked_group_sizes(&scripted_row(50_000, 40.0));

    assert_eq!(groups, vec![2; 25_000]);
    assert!(large <= small * 20, "{small} steps for 5,000 spans, {large} for 50,000");
}

/// Pairs close enough to chain into one row, which is read once however many scripts hang on it.
#[test]
fn linking_one_long_scripted_row_takes_near_linear_steps() {
    let (_, small) = linked_group_sizes(&scripted_row(5_000, 9.0));
    let (groups, large) = linked_group_sizes(&scripted_row(50_000, 9.0));

    assert_eq!(groups, Vec::<usize>::new(), "one component too long to be a formula");
    assert!(large <= small * 20, "{small} steps for 5,000 spans, {large} for 50,000");
}

/// The prose taken into the math of `spans` and the steps it took to find it.
fn taken_text_scripts(spans: &[TextSpan]) -> (Vec<usize>, usize) {
    let pieces: Vec<Piece<'_>> = spans
        .iter()
        .enumerate()
        .filter_map(|(index, source)| Piece::new(index, source, source.bbox.y))
        .collect();
    steps_of(|| text_scripts(&pieces))
}

#[test]
fn script_chains_of_one_long_row_take_near_linear_steps() {
    let (taken, steps) = taken_text_scripts(&scripted_row(20_000, 6.9));
    assert_eq!((taken, steps), (Vec::new(), 0), "no prose, so no chain is built");

    let with_prose = |count: usize| {
        let mut spans = scripted_row(count, 6.9);
        let x = (count / 2 - 1) as f32 * 6.9;
        spans.push(span("des", "Times-Roman", 7.0, x + 8.6, 704.0));
        spans
    };
    let (_, small) = taken_text_scripts(&with_prose(2_000));
    let (taken, large) = taken_text_scripts(&with_prose(20_000));

    assert_eq!(taken, vec![20_000]);
    assert!(large <= small * 20, "{small} steps for 2,000 spans, {large} for 20,000");
}

/// [`scripted_row`] under one very large glyph and `large` more, each far from the row and from
/// each other.
fn scripted_row_with_large_glyphs(count: usize, large: usize) -> Vec<TextSpan> {
    let mut spans = scripted_row(count, 40.0);
    spans.push(span("x", "CMMI10", 100_000.0, 10_000_000.0, 900.0));
    spans.extend((0..large).map(|at| span("x", "CMMI10", 100_000.0, 20_000_000.0 + at as f32 * 1_000_000.0, 800.0)));
    spans
}

#[test]
fn linking_beside_very_large_glyphs_takes_near_linear_steps() {
    for share in [0, 10] {
        let large_glyphs = |count: usize| count.checked_div(share).unwrap_or(0);
        let small_page = scripted_row_with_large_glyphs(5_000, large_glyphs(5_000));
        let large_page = scripted_row_with_large_glyphs(50_000, large_glyphs(50_000));

        let (_, small) = linked_group_sizes(&small_page);
        let (groups, large) = linked_group_sizes(&large_page);

        assert_eq!(groups.iter().filter(|&&size| size == 2).count(), 25_000);
        assert!(large <= small * 20, "{small} steps for 5,000 spans, {large} for 50,000");
    }
}

/// `count` formulas `x^2`, each followed by the prose of its line.
fn formulas_in_prose(count: usize) -> Vec<TextSpan> {
    (0..count)
        .flat_map(|formula| {
            let x = (formula % 100) as f32 * 100.0;
            let baseline = 700.0 - (formula / 100) as f32 * 30.0;
            [
                span("x", "CMMI10", 10.0, x, baseline),
                span("2", "CMR7", 7.0, x + 5.0, baseline + 4.0),
                TextSpan {
                    bbox: Rect::new(x + 12.6, baseline, 40.0, 10.0),
                    ..span("stands for", "CMR10", 10.0, x, baseline)
                },
            ]
        })
        .collect()
}

#[test]
fn rewriting_a_page_of_many_spans_takes_near_linear_steps() {
    let small_page = formulas_in_prose(666);
    let large_page = formulas_in_prose(6_666);

    let (_, small) = steps_of(|| rewrite_math_spans_with(&small_page, Delimiters::Dollars));
    let (rewritten, large) = steps_of(|| rewrite_math_spans_with(&large_page, Delimiters::Dollars));

    let rewritten = rewritten.expect("the formulas are rewritten");
    assert_eq!(rewritten.iter().filter(|span| span.text == "$x^{2}$").count(), 6_666);
    assert_eq!(rewritten.len(), 2 * 6_666);
    assert!(large <= small * 20, "{small} steps for 1,998 spans, {large} for 19,998");
}

#[test]
fn a_page_over_the_math_candidate_limit_keeps_its_spans() {
    let mut spans = scripted_row(MAX_MATH_CANDIDATES, 40.0);
    assert!(rewrite_math_spans_with(&spans, Delimiters::Dollars).is_some());

    spans.push(span("x", "CMMI10", 10.0, 0.0, 100.0));

    assert!(rewrite_math_spans_with(&spans, Delimiters::Dollars).is_none());
}
