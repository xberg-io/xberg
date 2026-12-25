//! The span budget of the dense two-column reorder.

use super::{MAX_DENSE_COLUMN_SPANS, dense_two_column_order};
use xberg_native_pdf::geometry::Rect;
use xberg_native_pdf::layout::TextSpan;

fn line(text: &str, x: f32, row: usize) -> TextSpan {
    TextSpan {
        text: text.to_owned(),
        bbox: Rect::new(x, 700.0 - row as f32 * 14.0, 220.0, 10.0),
        font_size: 10.0,
        ..TextSpan::default()
    }
}

/// Two columns of prose, `count` spans alternating left and right.
fn two_columns(count: usize) -> Vec<TextSpan> {
    (0..count)
        .map(|index| {
            let x = if index.is_multiple_of(2) { 60.0 } else { 320.0 };
            line("the committee reviewed the annual report and approved", x, index / 2)
        })
        .collect()
}

#[test]
fn a_two_column_page_is_reordered_only_within_the_span_budget() {
    let at_limit = dense_two_column_order(&two_columns(MAX_DENSE_COLUMN_SPANS), 612.0);
    let over_limit = dense_two_column_order(&two_columns(MAX_DENSE_COLUMN_SPANS + 1), 612.0);

    let left_then_right: Vec<usize> = (0..MAX_DENSE_COLUMN_SPANS)
        .step_by(2)
        .chain((1..MAX_DENSE_COLUMN_SPANS).step_by(2))
        .collect();
    assert_eq!(at_limit, Some(left_then_right));
    assert_eq!(over_limit, None);
}
