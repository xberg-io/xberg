//! The gutter recovery on a page that holds a sheared span.
//!
//! The base fixture is two columns of prose whose rows leave a shared gap of 10pt, narrower than the
//! 12.24pt minimum gutter, and a split given inside the right column that every row crosses. The
//! slide can settle on the gap only from a start inside it, so only the recovery, which starts the
//! slide across the whole reach, finds it. Each test below holds one input that a single clause of the
//! recovery decides: the clause is named in the test.

use super::{
    FULL_WIDTH_FURNITURE_FRACTION, MAX_RECOVERY_STARTS, MAX_REDIRECT_DISTANCE_FRACTION,
    MIN_DENSE_COLUMN_GUTTER_FRACTION, MIN_DENSE_COLUMN_GUTTER_PTS, MIN_DENSE_COLUMN_SPLIT_LINES,
    RECOVERY_START_STEP_PTS, group_into_lines, recover_split_crossed_by_many_lines, spans_sorted_top_to_bottom,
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

/// The same columns with the rows a little apart in where they end: the left text of the rows ends at `left_ends.0`
/// or `left_ends.1` and the right text starts at `right_starts.0` or `right_starts.1`. A start reaches the shared
/// gap only from inside one of those two windows.
fn prose_columns_with_a_narrow_window(left_ends: (f32, f32), right_starts: (f32, f32)) -> Vec<TextSpan> {
    two_columns(
        None,
        |row| if even(row) { left_ends.0 } else { left_ends.1 },
        |row| if even(row) { right_starts.0 } else { right_starts.1 },
        |_| 550.0,
    )
}

/// Three columns with a heading, narrower than the furniture width, over the left gap and none over the right gap.
fn three_columns_with_a_heading_over_the_left_gap() -> Vec<TextSpan> {
    let mut spans = three_columns();
    spans.push(text_span(
        "a heading set over the left gutter",
        150.0,
        row_y(ROWS),
        110.0,
    ));
    spans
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
    recovered_on_a_page_of_width(spans, PAGE_WIDTH, split_x)
}

/// The recovery with `page_width` as the width that sets the reach; the furniture width and the minimum gutter
/// stay those of `PAGE_WIDTH`, so the lines and gaps of the fixture read the same.
fn recovered_on_a_page_of_width(spans: &[TextSpan], page_width: f32, split_x: f32) -> f32 {
    let order = spans_sorted_top_to_bottom(spans);
    let lines = group_into_lines(spans, &order);
    let furniture_width = PAGE_WIDTH * FULL_WIDTH_FURNITURE_FRACTION;
    let min_gutter = (PAGE_WIDTH * MIN_DENSE_COLUMN_GUTTER_FRACTION).max(MIN_DENSE_COLUMN_GUTTER_PTS);
    recover_split_crossed_by_many_lines(spans, &lines, furniture_width, min_gutter, page_width, split_x)
}

/// The width of a page whose reach, either side of the split, needs `starts` starting points.
fn page_width_for_starts(starts: u32) -> f32 {
    (starts - 1) as f32 * RECOVERY_START_STEP_PTS / (2.0 * MAX_REDIRECT_DISTANCE_FRACTION)
}

/// A coordinate at which an f32 holds only every fourth point, so adding the 2pt step to a start does not move it.
const FAR: f32 = 33_554_432.0;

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
fn a_gap_that_two_lines_cross_is_not_taken() {
    let mut spans = prose_columns();
    mark_one_span_sheared(&mut spans);
    for extra in 0..2 {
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
fn a_gap_that_one_line_crosses_is_taken() {
    let mut spans = prose_columns();
    mark_one_span_sheared(&mut spans);
    for extra in 0..1 {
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
fn a_nearer_gap_that_fails_the_column_test_does_not_hide_a_farther_one_that_passes() {
    // A column of short figures ends at 292 and pairs row for row with the prose to its right, so the gap
    // after it, 20pt from the split at 312 and crossed by no line, fails the test that both sides read as
    // columns. The prose is two columns, 305 to 430 and 440 to 550, and the gap between them, 128pt from the
    // split and crossed by no line, passes. The nearer gap must not win the ranking and hide the farther. ~keep
    let mut spans = Vec::new();
    for row in 0..ROWS {
        let (start, end) = if even(row) { (305.0, 420.0) } else { (313.0, 430.0) };
        let next = if even(row) { 440.0 } else { 450.0 };
        spans.push(text_span("12.5", 270.0, row_y(row), 22.0));
        spans.push(text_span(&prose(end - start), start, row_y(row), end - start));
        spans.push(text_span(&prose(550.0 - next), next, row_y(row), 550.0 - next));
    }
    mark_one_span_sheared(&mut spans);
    let split = recovered(&spans, 312.0);
    assert!(
        (430.0..=440.0).contains(&split),
        "from 312 the split went to {split}, not to the gap that passes both tests"
    );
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
    // A start finds the gap only from 285.3 to 287.1 or from 301.3 to 302.9. The starts of the scan lie a
    // step apart from 153pt left of the split, so from 240. A start every 2pt lands in each window, at 286
    // and at 302. A step of 3, 4, 5, 8, 12 or 40pt lands in neither. ~keep
    let mut spans = prose_columns_with_a_narrow_window((285.3, 287.1), (301.3, 302.9));
    mark_one_span_sheared(&mut spans);
    let split = recovered(&spans, 393.0);
    assert!(
        (287.1..=301.3).contains(&split),
        "the split stays at {split}, not in the shared gap"
    );
}

#[test]
fn a_gap_that_lies_between_two_starts_is_not_found() {
    // The windows, 286.2 to 287.8 and 306.2 to 307.8, hold no point of the 2pt grid from 240: the scan has
    // that resolution, and a start every 1pt would land in each window, at 287 and at 307. ~keep
    let mut spans = prose_columns_with_a_narrow_window((286.2, 287.8), (306.2, 307.8));
    mark_one_span_sheared(&mut spans);
    assert_eq!(recovered(&spans, 393.0), 393.0);
}

#[test]
fn of_two_gaps_the_same_distance_away_the_left_is_taken() {
    // The shared gaps of the three columns, 200 to 210 and 390 to 400, are centred at 205 and 395: 95pt from
    // a split at 300 on each side, with no line across either. The scan meets the left one first and keeps it. ~keep
    let mut spans = three_columns();
    mark_one_span_sheared(&mut spans);
    let split = recovered(&spans, 300.0);
    assert!((200.0..=210.0).contains(&split), "from 300 the split went to {split}");
}

#[test]
fn a_gap_that_fewer_lines_cross_is_taken_over_a_nearer_one() {
    // A heading crosses the left gap, 85pt from a split at 290; no line crosses the right gap, 105pt away. ~keep
    let mut spans = three_columns_with_a_heading_over_the_left_gap();
    mark_one_span_sheared(&mut spans);
    let split = recovered(&spans, 290.0);
    assert!(
        (390.0..=400.0).contains(&split),
        "from 290 the split went to {split}, not to the gap that no line crosses"
    );
}

#[test]
fn full_width_lines_across_the_gap_are_not_counted_as_crossing_it() {
    // Two lines as wide as the page text, over the furniture width, run through the gap. They are headers or
    // footers, not text of a column, so they do not keep the shared gap from being taken. ~keep
    let mut spans = prose_columns();
    mark_one_span_sheared(&mut spans);
    for extra in 0..2 {
        spans.push(text_span(
            "a running line set across the whole width of the page",
            60.0,
            row_y(ROWS + extra),
            490.0,
        ));
    }
    assert!(spans[spans.len() - 1].bbox.width >= PAGE_WIDTH * FULL_WIDTH_FURNITURE_FRACTION);
    let split = recovered(&spans, SPLIT_IN_A_COLUMN);
    assert!(
        (295.0..=305.0).contains(&split),
        "the split stays at {split}, not in the shared gap"
    );
}

#[test]
fn the_start_budget_covers_the_widest_page_the_pdf_format_allows() {
    assert!(
        page_width_for_starts(MAX_RECOVERY_STARTS) >= 14_400.0,
        "{MAX_RECOVERY_STARTS} starts cover a page {} wide",
        page_width_for_starts(MAX_RECOVERY_STARTS)
    );
}

#[test]
fn the_start_budget_is_the_one_the_changelog_states() {
    // The changelog says the scan tries at most 4,096 points and that a page 16,384 pt wide or wider keeps its
    // split. Change this test with that entry. ~keep
    assert_eq!(MAX_RECOVERY_STARTS, 4_096);
    assert_eq!(page_width_for_starts(MAX_RECOVERY_STARTS + 1), 16_384.0);
}

#[test]
fn a_page_whose_reach_needs_more_starts_than_the_budget_keeps_its_split() {
    // With as many starts as the budget allows the scan runs and finds the shared gap. One start more and the
    // page keeps its split. ~keep
    let mut spans = prose_columns();
    mark_one_span_sheared(&mut spans);
    let width = page_width_for_starts(MAX_RECOVERY_STARTS);
    let at_budget = recovered_on_a_page_of_width(&spans, width, SPLIT_IN_A_COLUMN);
    assert!(
        (295.0..=305.0).contains(&at_budget),
        "on a page {width} wide the split stays at {at_budget}, not in the shared gap"
    );
    let width = page_width_for_starts(MAX_RECOVERY_STARTS + 1);
    assert_eq!(
        recovered_on_a_page_of_width(&spans, width, SPLIT_IN_A_COLUMN),
        SPLIT_IN_A_COLUMN
    );
}

#[test]
fn a_page_where_the_step_does_not_move_a_start_keeps_its_split() {
    // The same columns, moved right by `FAR`. The starts there round to every fourth point and repeat. ~keep
    assert_eq!(FAR + RECOVERY_START_STEP_PTS, FAR);
    let mut spans = prose_columns();
    for span in &mut spans {
        span.bbox.x += FAR;
    }
    mark_one_span_sheared(&mut spans);
    let split = FAR + SPLIT_IN_A_COLUMN;
    assert_eq!(recovered(&spans, split), split);
    // The first start of this split lies in the shared gap, so a scan that stopped at the stall and took what it
    // had found would move to `FAR + 300`. The stall keeps the split itself. ~keep
    let split = FAR + 444.0;
    assert_eq!(recovered(&spans, split), split);
}

#[test]
fn a_split_or_a_page_width_that_is_not_finite_keeps_the_split() {
    let mut spans = prose_columns();
    mark_one_span_sheared(&mut spans);
    for width in [f32::INFINITY, f32::NAN] {
        let split = recovered_on_a_page_of_width(&spans, width, SPLIT_IN_A_COLUMN);
        assert_eq!(split, SPLIT_IN_A_COLUMN, "on a page {width} wide");
    }
    for split in [f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(recovered(&spans, split), split);
    }
    assert!(recovered(&spans, f32::NAN).is_nan());
}
