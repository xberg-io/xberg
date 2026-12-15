//! The gutter recovery on a page that holds a sheared span.
//!
//! The base fixture is two columns of prose whose rows leave a shared gap of 10pt, narrower than the
//! 12.24pt minimum gutter, and a split given inside the right column that every row crosses. The
//! slide can settle on the gap only from a start inside it, so only the recovery, which starts the
//! slide across the whole reach, finds it. Each test below holds one input that a single clause of the
//! recovery decides: the clause is named in the test.

use super::{
    FULL_WIDTH_FURNITURE_FRACTION, MAX_GUTTER_CROSSING_LINES, MIN_DENSE_COLUMN_GUTTER_FRACTION,
    MIN_DENSE_COLUMN_GUTTER_PTS, MIN_DENSE_COLUMN_SPLIT_LINES, group_into_lines, recover_split_crossed_by_many_lines,
    spans_sorted_top_to_bottom,
};
use xberg_native_pdf::geometry::Rect;
use xberg_native_pdf::layout::TextSpan;

const PAGE_WIDTH: f32 = 612.0;
/// A split inside the right column, 120pt right of the gutter and within the redirect reach.
const SPLIT_IN_A_COLUMN: f32 = 420.0;
const ROWS: usize = 12;
const PROSE: &str = "the committee reviewed the annual report and approved the budget for the coming fiscal year \
                     after a long review of the audit findings ";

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

/// Running text for a span `width` points wide, at about three points a letter.
fn prose(width: f32) -> String {
    PROSE
        .chars()
        .cycle()
        .take((width / 3.0) as usize)
        .collect::<String>()
        .trim()
        .to_string()
}

fn row_y(row: usize) -> f32 {
    700.0 - row as f32 * 14.0
}

fn even(row: usize) -> bool {
    row.is_multiple_of(2)
}

/// Two columns of prose, one row per `ROWS`: the left text runs from 60 to `left_end(row)` and the right text from
/// `right_start(row)` to `right_end(row)`.
fn two_columns(
    left_text: Option<&str>,
    left_end: impl Fn(usize) -> f32,
    right_start: impl Fn(usize) -> f32,
    right_end: impl Fn(usize) -> f32,
) -> Vec<TextSpan> {
    let mut spans = Vec::new();
    for row in 0..ROWS {
        let width = left_end(row) - 60.0;
        let left = left_text.map_or_else(|| prose(width), str::to_string);
        spans.push(text_span(&left, 60.0, row_y(row), width));
        let (start, end) = (right_start(row), right_end(row));
        spans.push(text_span(&prose(end - start), start, row_y(row), end - start));
    }
    spans
}

/// Rows whose left text ends at 285 or 295 and whose right text starts at 305 or 313, so each row
/// holds a gap of at least 18pt and the rows share the stretch 295 to 305.
fn prose_columns() -> Vec<TextSpan> {
    two_columns(
        None,
        |row| if even(row) { 285.0 } else { 295.0 },
        |row| if even(row) { 305.0 } else { 313.0 },
        |_| 550.0,
    )
}

/// The same columns with the rows 1.8pt apart in where they end: the shared gap is 287.1 to 306.3, and a start
/// reaches it only from the 1.8pt before 287.1 or the 1.8pt after 306.3.
fn prose_columns_with_a_narrow_window() -> Vec<TextSpan> {
    two_columns(
        None,
        |row| if even(row) { 285.3 } else { 287.1 },
        |row| if even(row) { 306.3 } else { 308.1 },
        |_| 550.0,
    )
}

/// Three columns, 60 to 200, 210 to 390 and 400 to 550, with a shared gap of 10pt between each pair (200 to 210
/// and 390 to 400).
fn three_columns() -> Vec<TextSpan> {
    let mut spans = Vec::new();
    for row in 0..ROWS {
        let y = row_y(row);
        let (a_end, b_start, b_end, c_start) = if even(row) {
            (190.0, 210.0, 380.0, 400.0)
        } else {
            (200.0, 218.0, 390.0, 408.0)
        };
        spans.push(text_span(&prose(a_end - 60.0), 60.0, y, a_end - 60.0));
        spans.push(text_span(&prose(b_end - b_start), b_start, y, b_end - b_start));
        spans.push(text_span(&prose(550.0 - c_start), c_start, y, 550.0 - c_start));
    }
    spans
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
fn a_split_that_no_line_crosses_is_not_recovered() {
    let mut spans = prose_columns();
    mark_one_span_sheared(&mut spans);
    // Right of the right column's text, no row crosses it: nothing to recover.
    assert_eq!(recovered(&spans, 560.0), 560.0);
}

#[test]
fn a_split_that_fewer_lines_cross_than_a_column_needs_is_kept() {
    // Only the first rows run on past 420: the split is crossed by one line fewer than the dense column bar, and
    // the shared gap that no line crosses is there to be taken.
    let crossing = MIN_DENSE_COLUMN_SPLIT_LINES - 1;
    let mut spans = two_columns(
        None,
        |row| if even(row) { 285.0 } else { 295.0 },
        |row| if even(row) { 305.0 } else { 313.0 },
        |row| if row < crossing { 550.0 } else { 400.0 },
    );
    mark_one_span_sheared(&mut spans);
    assert_eq!(recovered(&spans, SPLIT_IN_A_COLUMN), SPLIT_IN_A_COLUMN);
    // One more line over the bar and the same page recovers.
    let mut spans = two_columns(
        None,
        |row| if even(row) { 285.0 } else { 295.0 },
        |row| if even(row) { 305.0 } else { 313.0 },
        |row| if row <= crossing { 550.0 } else { 400.0 },
    );
    mark_one_span_sheared(&mut spans);
    let split = recovered(&spans, SPLIT_IN_A_COLUMN);
    assert!(
        (295.0..=305.0).contains(&split),
        "the split stays at {split}, not in the shared gap"
    );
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
    // The left side is a column of short figures that ends 13 to 21pt left of the prose and pairs row
    // for row with it. The stretch between them is within the reach of the split and no line crosses it,
    // so only the check that both sides read as columns refuses it. ~keep
    let mut spans = Vec::new();
    for row in 0..ROWS {
        let start = if even(row) { 305.0 } else { 313.0 };
        spans.push(text_span("12.5", 270.0, row_y(row), 22.0));
        spans.push(text_span(&prose(550.0 - start), start, row_y(row), 550.0 - start));
    }
    mark_one_span_sheared(&mut spans);
    assert_eq!(recovered(&spans, SPLIT_IN_A_COLUMN), SPLIT_IN_A_COLUMN);
}

#[test]
fn a_gap_left_of_the_split_beyond_the_redirect_reach_is_not_taken() {
    // The gap is 165pt from a split at 135, and the reach is a quarter of the page, 153pt. A start at 286 or 288
    // is inside the reach and slides to the gap, which is not. ~keep
    let mut spans = prose_columns();
    mark_one_span_sheared(&mut spans);
    assert_eq!(recovered(&spans, 135.0), 135.0);
}

#[test]
fn a_gap_right_of_the_split_is_found() {
    // The gap is 140pt right of a split at 160, inside the reach, and every start that slides to it lies right
    // of the split.
    let mut spans = prose_columns();
    mark_one_span_sheared(&mut spans);
    let split = recovered(&spans, 160.0);
    assert!(
        (295.0..=305.0).contains(&split),
        "the split stays at {split}, not in the shared gap"
    );
}

#[test]
fn of_two_gaps_with_the_same_crossing_the_nearer_is_taken() {
    let mut spans = three_columns();
    mark_one_span_sheared(&mut spans);
    let left_nearer = recovered(&spans, 290.0);
    assert!(
        (200.0..=210.0).contains(&left_nearer),
        "from 290 the split went to {left_nearer}"
    );
    let right_nearer = recovered(&spans, 310.0);
    assert!(
        (390.0..=400.0).contains(&right_nearer),
        "from 310 the split went to {right_nearer}"
    );
}

#[test]
fn a_gap_that_only_a_narrow_window_of_starts_reaches_is_found() {
    // A start finds the gap only from 285.3 to 287.1 or from 306.3 to 308.1. The starts of the scan lie a
    // step apart from 153pt left of the split, so from 240. A start every 2pt lands in each window, at 286
    // and at 308. A step of 3, 5, 12 or 40pt lands in neither.
    let mut spans = prose_columns_with_a_narrow_window();
    mark_one_span_sheared(&mut spans);
    let split = recovered(&spans, 393.0);
    assert!(
        (287.1..=306.3).contains(&split),
        "the split stays at {split}, not in the shared gap"
    );
}
