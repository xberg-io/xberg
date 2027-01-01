//! Find the lines that are set across the whole text width, so that their parts do not count as columns.

use xberg_native_pdf::geometry::Rect;
use xberg_native_pdf::layout::TextSpan;

use super::{COLUMN_BRIDGE_FRACTION, MIN_COLUMN_GUTTER_PTS, ProseLine, content_bounds, group_spans_into_lines};
use super::{is_unrotated, is_usable_span};

/// Space between two pieces of one line, in the line's print size. A wider opening can be a column gutter.
const MAX_LINE_PIECE_GAP_EM: f32 = 0.5;
/// How far the center of a raised or lowered mark may lie outside the box of the text beside it.
const MAX_MARK_OFFSET_EM: f32 = 0.2;

/// Drop the prose lines that are only the left or the right part of a full-width line.
///
/// Inline formulas cut a line into many short spans, so a single-column page shows prose on both sides
/// of its midpoint. The spans that cross the midpoint are then a small share of all spans, because each
/// formula adds a dozen. A line that runs unbroken over more than `COLUMN_BRIDGE_FRACTION` of the text
/// width is wider than a column, so no part of it shows that a column stands there (#5818). ~keep
pub(super) fn drop_support_from_full_width_lines(
    usable: &[&TextSpan],
    left: &mut Vec<ProseLine>,
    right: &mut Vec<ProseLine>,
) {
    let areas = full_width_areas(usable);
    let stands_alone = |line: &ProseLine| {
        !areas.iter().any(|area| {
            (area.y..area.y + area.height).contains(&line.y) && line.left < area.right() && line.right > area.left()
        })
    };
    left.retain(stands_alone);
    right.retain(stands_alone);
}

/// The areas of the lines of two or more pieces that run unbroken over more than a column's width.
///
/// Each line is searched from the span that crosses the middle of the text. Two columns with a narrow
/// gutter have no such span, so their lines are not taken for one line. ~keep
fn full_width_areas(spans: &[&TextSpan]) -> Vec<Rect> {
    let mut usable: Vec<&TextSpan> = spans
        .iter()
        .copied()
        .filter(|span| is_usable_span(span) && is_unrotated(span) && span.wmode == 0)
        .collect();
    let Some((left, right)) = content_bounds(&usable) else {
        return Vec::new();
    };
    let (middle, min_width) = ((left + right) * 0.5, (right - left) * COLUMN_BRIDGE_FRACTION);
    usable.sort_by(|first, second| center_y(first).total_cmp(&center_y(second)));
    let crossing: Vec<&TextSpan> = usable
        .iter()
        .copied()
        .filter(|span| span.bbox.x < middle && span.bbox.right() > middle)
        .collect();
    group_spans_into_lines(&crossing)
        .iter()
        .filter_map(|line| line.iter().max_by(|a, b| a.font_size.total_cmp(&b.font_size)))
        .filter_map(|seed| unbroken_run(&usable, seed))
        .filter(|area| area.width > min_width)
        .collect()
}

fn center_y(span: &TextSpan) -> f32 {
    span.bbox.y + span.bbox.height * 0.5
}

/// The area of the unbroken run of text that holds `seed`, if it has two or more pieces. `by_center` holds
/// the page's spans in the order of their vertical centers. Raised and lowered marks fill the space between
/// the pieces that stand on the line.
fn unbroken_run(by_center: &[&TextSpan], seed: &TextSpan) -> Option<Rect> {
    let reach = seed.font_size * MAX_MARK_OFFSET_EM;
    let (low, high) = (seed.bbox.y - reach, seed.bbox.y + seed.bbox.height + reach);
    let start = by_center.partition_point(|span| center_y(span) < low);
    let end = by_center.partition_point(|span| center_y(span) <= high);
    let mut pieces = by_center[start..end].to_vec();
    pieces.sort_by(|first, second| first.bbox.x.total_cmp(&second.bbox.x));

    let max_gap = (seed.font_size * MAX_LINE_PIECE_GAP_EM).min(MIN_COLUMN_GUTTER_PTS);
    let mut run: Option<(Rect, usize)> = None;
    for piece in pieces {
        run = match run {
            Some((area, count)) if piece.bbox.x - area.right() < max_gap => Some((area.union(&piece.bbox), count + 1)),
            Some((area, count)) if area.right() >= seed.bbox.right() => {
                return (count > 1).then_some(area);
            }
            _ => Some((piece.bbox, 1)),
        };
    }
    run.filter(|(_, count)| *count > 1).map(|(area, _)| area)
}

#[cfg(test)]
mod tests {
    use xberg_native_pdf::document::ReadingOrder;
    use xberg_native_pdf::layout::TextSpan;

    use super::super::select_reading_order;
    use super::super::test_spans::span;

    const SIZE: f32 = 12.0;

    /// A 468pt line of prose around a formula of twelve spans, one of which crosses the page's midpoint.
    fn formula_line(y: f32) -> Vec<TextSpan> {
        let mut spans = vec![span("Consequently, if the matrices", 72.0, y, 170.0, SIZE)];
        spans.extend((0..12).map(|index| span("x", 245.0 + index as f32 * 9.0, y, 8.0, SIZE)));
        spans.push(span("are available, then the product", 356.0, y, 184.0, SIZE));
        spans
    }

    fn formula_lines(count: usize) -> Vec<TextSpan> {
        (0..count)
            .flat_map(|index| formula_line(700.0 - index as f32 * 14.0))
            .collect()
    }

    fn column_lines(left_end: f32, right_start: f32) -> Vec<TextSpan> {
        (0..8)
            .flat_map(|index| {
                let y = 600.0 - index as f32 * 14.0;
                [
                    span("The left column line carries prose", 72.0, y, left_end - 72.0, SIZE),
                    span(
                        "The right column line carries prose",
                        right_start,
                        y,
                        540.0 - right_start,
                        SIZE,
                    ),
                ]
            })
            .collect()
    }

    #[test]
    fn full_width_lines_cut_by_formulas_are_not_two_columns() {
        let order = select_reading_order(&formula_lines(8), 612.0, 792.0);
        assert_eq!(order, ReadingOrder::TopToBottom);
    }

    #[test]
    fn columns_below_full_width_formula_lines_stay_columns() {
        let mut spans = formula_lines(4);
        spans.extend(column_lines(296.0, 316.0));
        assert_eq!(select_reading_order(&spans, 612.0, 792.0), ReadingOrder::ColumnAware);
    }

    #[test]
    fn columns_with_a_gutter_as_narrow_as_a_word_space_stay_columns() {
        let mut spans = formula_lines(1);
        spans.extend(column_lines(304.0, 308.0));
        assert_eq!(select_reading_order(&spans, 612.0, 792.0), ReadingOrder::ColumnAware);
    }
}
