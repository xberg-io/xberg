//! The gutter recovery on a page that holds a sheared span.
//!
//! The fixture is two columns of prose whose rows leave a shared gap of 10pt, narrower than the
//! 12.24pt minimum gutter, and a split given inside the right column that every row crosses. The
//! slide can settle on the gap only from a start inside it, so only the recovery, which starts the
//! slide across the whole reach, finds it.

use super::{
    FULL_WIDTH_FURNITURE_FRACTION, MAX_GUTTER_CROSSING_LINES, MIN_DENSE_COLUMN_GUTTER_FRACTION,
    MIN_DENSE_COLUMN_GUTTER_PTS, group_into_lines, recover_split_crossed_by_many_lines, spans_sorted_top_to_bottom,
};
use xberg_native_pdf::geometry::Rect;
use xberg_native_pdf::layout::TextSpan;

const PAGE_WIDTH: f32 = 612.0;
/// A split inside the right column, 120pt right of the gutter and within the redirect reach.
const SPLIT_IN_A_COLUMN: f32 = 420.0;
const ROWS: usize = 12;

fn text_span(text: &str, x: f32, y: f32, width: f32) -> TextSpan {
    TextSpan {
        text: text.to_string(),
        bbox: Rect {
            x,
            y,
            width,
            height: 10.0,
        },
        font_size: 10.0,
        ..TextSpan::default()
    }
}

fn row_y(row: usize) -> f32 {
    700.0 - row as f32 * 14.0
}

/// Rows whose left text ends at 285 or 295 and whose right text starts at 305 or 313, so each row
/// holds a gap of at least 18pt and the rows share the stretch 295 to 305.
fn two_columns_with_a_narrow_shared_gap(
    left_text: &str,
    left_x: f32,
    left_width: impl Fn(usize) -> f32,
) -> Vec<TextSpan> {
    let mut spans = Vec::new();
    for row in 0..ROWS {
        let right_start = if row % 2 == 0 { 305.0 } else { 313.0 };
        spans.push(text_span(left_text, left_x, row_y(row), left_width(row)));
        spans.push(text_span(
            "approved the budget for the coming fiscal year after a long review of the annual report",
            right_start,
            row_y(row),
            550.0 - right_start,
        ));
    }
    spans
}

fn prose_columns() -> Vec<TextSpan> {
    two_columns_with_a_narrow_shared_gap(
        "The committee reviewed the annual report and the audit findings of the year",
        60.0,
        |row| if row % 2 == 0 { 225.0 } else { 235.0 },
    )
}

fn mark_one_span_sheared(spans: &mut [TextSpan]) {
    spans[0].sheared = true;
}

fn recovered(spans: &[TextSpan], split_x: f32) -> f32 {
    let order = spans_sorted_top_to_bottom(spans);
    let lines = group_into_lines(spans, &order);
    let furniture_width = PAGE_WIDTH * FULL_WIDTH_FURNITURE_FRACTION;
    let min_gutter = (PAGE_WIDTH * MIN_DENSE_COLUMN_GUTTER_FRACTION).max(MIN_DENSE_COLUMN_GUTTER_PTS);
    recover_split_crossed_by_many_lines(spans, &lines, furniture_width, min_gutter, PAGE_WIDTH, split_x)
}

#[test]
fn a_split_inside_a_column_moves_to_the_shared_gap_on_a_page_with_a_sheared_span() {
    let mut spans = prose_columns();
    mark_one_span_sheared(&mut spans);
    let split = recovered(&spans, SPLIT_IN_A_COLUMN);
    assert!(
        (295.0..=305.0).contains(&split),
        "the split stays at {split}, not in the shared gap"
    );
}

#[test]
fn a_page_with_no_sheared_span_keeps_its_split() {
    let spans = prose_columns();
    assert!(spans.iter().all(|span| !span.sheared));
    assert_eq!(recovered(&spans, SPLIT_IN_A_COLUMN), SPLIT_IN_A_COLUMN);
}

#[test]
fn a_split_that_few_lines_cross_is_not_recovered() {
    let mut spans = prose_columns();
    mark_one_span_sheared(&mut spans);
    // Right of the right column's text, no row crosses it: nothing to recover.
    assert_eq!(recovered(&spans, 560.0), 560.0);
}

#[test]
fn a_gap_that_more_than_the_crossing_limit_of_lines_cross_is_not_taken() {
    let mut spans = prose_columns();
    mark_one_span_sheared(&mut spans);
    for extra in 0..=MAX_GUTTER_CROSSING_LINES {
        // A line set across the shared gap, narrower than the furniture width.
        spans.push(text_span(
            "a heading set across the gutter of the page",
            200.0,
            row_y(ROWS + extra),
            200.0,
        ));
    }
    assert_eq!(recovered(&spans, SPLIT_IN_A_COLUMN), SPLIT_IN_A_COLUMN);
}

#[test]
fn the_crossing_limit_admits_the_gap_when_exactly_that_many_lines_cross_it() {
    let mut spans = prose_columns();
    mark_one_span_sheared(&mut spans);
    for extra in 0..MAX_GUTTER_CROSSING_LINES {
        spans.push(text_span(
            "a heading set across the gutter of the page",
            200.0,
            row_y(ROWS + extra),
            200.0,
        ));
    }
    let split = recovered(&spans, SPLIT_IN_A_COLUMN);
    assert!(
        (295.0..=305.0).contains(&split),
        "the split stays at {split}, not in the shared gap"
    );
}

#[test]
fn a_gap_with_a_column_of_numbers_on_one_side_is_not_taken() {
    // The left side is a column of short figures set against the gutter that pairs row for row with the
    // prose on the right: the stretch beside the figures crosses no line and still does not separate
    // two columns.
    let mut spans = two_columns_with_a_narrow_shared_gap("12.5", 262.0, |_| 22.0);
    mark_one_span_sheared(&mut spans);
    assert_eq!(recovered(&spans, SPLIT_IN_A_COLUMN), SPLIT_IN_A_COLUMN);
}
