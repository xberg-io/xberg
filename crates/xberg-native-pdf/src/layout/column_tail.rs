//! A line set below a column set, and the line grouping the column passes share.
//!
//! Both column orderings (the dense two-column repair in `xberg` and the column-aware XY-cut)
//! must agree on one question: is a line the tail of the page, set apart below every column and
//! read after all of them, or is it the last line of its own column? [`closes_column_set`] is the
//! one place that answers it.

use super::TextSpan;

/// Two spans on the same visual line never differ in `y` by more than sub-point float noise from
/// the PDF coordinate transform; two distinct lines are always at least a line-height apart
/// (about 14pt for 11pt text, and body text is never set with negative leading). 0.5pt sits
/// comfortably inside the first gap and nowhere near the second.
pub const LINE_Y_TOLERANCE_PTS: f32 = 0.5;

/// How far, in ems of the tail line's own type size, the step down to the tail line must exceed
/// the largest step between the lines inside its column. A column's paragraph gaps and its
/// line-to-line noise stay under it, so only a line set clearly apart from the column text leaves
/// the column. A real page sets a 28.9pt step below a column whose largest step is 26.3pt, with
/// the tail in 8pt type under 11pt body text: 0.25 em of 8pt is 2.0pt, and the same em measured in
/// the larger type would be 2.75pt and keep the line in its column.
pub const COLUMN_SET_TAIL_EXTRA_STEP_EM: f32 = 0.25;

/// Vertical ordering anchor of a raw rotated run in page space: the baseline its painted box
/// was rotated about, using the painted box middle rather than the flattened run origin.
///
/// A top-down page read of a form's margin label must align the label with the row it sits on,
/// not with the run origin one line above. Upright spans keep their stored baseline.
pub fn page_vertical_anchor(span: &TextSpan) -> f32 {
    if span.wmode != 0 {
        return span.reading_order_y();
    }
    if span.rotation_degrees == 0.0 {
        return span.bbox.y;
    }
    let painted = span.page_bbox();
    let font = if span.font_size.is_finite() && span.font_size > 0.0 && painted.height.is_finite() {
        span.font_size
    } else {
        painted.height
    };
    painted.y + (painted.height - font).max(0.0) * 0.5
}

/// Horizontal extents of the upright inked spans lying wholly on each side of `split_x`, as
/// `Some(((left_min, left_max), (right_min, right_max)))` when both sides carry such a span.
///
/// A span that crosses or touches `split_x` from one side (a full-width title, heading, running
/// header or footer) is not column content: it is skipped so it cannot widen either column's
/// extent across the gutter. Both the overlap test that holds rotated runs out of the columns and
/// the gutter test that places them around the columns read these same extents.
pub fn upright_column_extents(spans: &[TextSpan], split_x: f32) -> Option<((f32, f32), (f32, f32))> {
    let mut left = (f32::INFINITY, f32::NEG_INFINITY);
    let mut right = (f32::INFINITY, f32::NEG_INFINITY);
    let (mut left_ink, mut right_ink) = (0usize, 0usize);
    for span in spans {
        if span.rotation_degrees.abs() > f32::EPSILON || span.text.trim().is_empty() {
            continue;
        }
        let bbox = span.bbox;
        let (lo, hi) = (bbox.left(), bbox.right());
        if hi <= split_x {
            left.0 = left.0.min(lo);
            left.1 = left.1.max(hi);
            left_ink += 1;
        } else if lo >= split_x {
            right.0 = right.0.min(lo);
            right.1 = right.1.max(hi);
            right_ink += 1;
        }
    }
    (left_ink > 0 && right_ink > 0).then_some((left, right))
}

/// Whether a visual row is written vertically only: at least one vertical-writing item and no
/// horizontal item carrying visible text. Such a row reads right-to-left.
pub fn row_reads_right_to_left<T>(
    items: &[T],
    is_vertical: impl Fn(&T) -> bool,
    has_horizontal_text: impl Fn(&T) -> bool,
) -> bool {
    items.iter().any(|item| is_vertical(item))
        && !items.iter().any(|item| !is_vertical(item) && has_horizontal_text(item))
}

/// Sort one visual row in reading order.
///
/// A row written vertically only reads right-to-left (larger x first); a row with any horizontal
/// content reads left-to-right. Baseline `y` descending, then `compare_tie`, break equal-x ties.
/// Deciding the direction from the whole row keeps the order a total order even when a row mixes
/// horizontal and vertical-writing items; a pairwise comparator cannot (both-vertical wants
/// descending x while vertical-horizontal wants ascending, which cycles).
pub fn sort_row_by_reading_order<T>(
    items: &mut [T],
    get_y: impl Fn(&T) -> f32,
    get_x: impl Fn(&T) -> f32,
    is_vertical: impl Fn(&T) -> bool,
    has_horizontal_text: impl Fn(&T) -> bool,
    compare_tie: impl Fn(&T, &T) -> std::cmp::Ordering,
) {
    if row_reads_right_to_left(items, &is_vertical, &has_horizontal_text) {
        items.sort_by(|a, b| {
            crate::utils::safe_float_cmp(get_x(b), get_x(a))
                .then_with(|| crate::utils::safe_float_cmp(get_y(b), get_y(a)))
                .then_with(|| compare_tie(a, b))
        });
    } else {
        items.sort_by(|a, b| {
            crate::utils::safe_float_cmp(get_x(a), get_x(b))
                .then_with(|| crate::utils::safe_float_cmp(get_y(b), get_y(a)))
                .then_with(|| compare_tie(a, b))
        });
    }
}

/// [`sort_row_by_reading_order`] with no extra tie-break.
pub fn sort_row_reading_order<T>(
    items: &mut [T],
    get_y: impl Fn(&T) -> f32,
    get_x: impl Fn(&T) -> f32,
    is_vertical: impl Fn(&T) -> bool,
    has_horizontal_text: impl Fn(&T) -> bool,
) {
    sort_row_by_reading_order(items, get_y, get_x, is_vertical, has_horizontal_text, |_, _| {
        std::cmp::Ordering::Equal
    });
}

fn reading_order_band(y: f32) -> Option<i32> {
    y.is_finite()
        .then(|| (y / crate::utils::ROW_BAND_TOLERANCE_PT).round() as i32)
}

/// Sort `items` top-to-bottom by row band (`ROW_BAND_TOLERANCE_PT`) and then within each band by
/// [`sort_row_by_reading_order`]. Direction is decided from all members of a band, so the result
/// is a total order even when horizontal and vertical-writing items share a row.
pub fn sort_by_reading_order<T>(
    items: &mut [T],
    get_y: impl Fn(&T) -> f32,
    get_x: impl Fn(&T) -> f32,
    is_vertical: impl Fn(&T) -> bool,
    has_horizontal_text: impl Fn(&T) -> bool,
) {
    sort_by_reading_order_tied(items, get_y, get_x, is_vertical, has_horizontal_text, |_, _| {
        std::cmp::Ordering::Equal
    });
}

/// [`sort_by_reading_order`] with a final tie-break for items sharing a band, x, and baseline.
pub fn sort_by_reading_order_tied<T>(
    items: &mut [T],
    get_y: impl Fn(&T) -> f32,
    get_x: impl Fn(&T) -> f32,
    is_vertical: impl Fn(&T) -> bool,
    has_horizontal_text: impl Fn(&T) -> bool,
    compare_tie: impl Fn(&T, &T) -> std::cmp::Ordering,
) {
    items.sort_by(
        |a, b| match (reading_order_band(get_y(a)), reading_order_band(get_y(b))) {
            (Some(a), Some(b)) => b.cmp(&a),
            _ => crate::utils::safe_float_cmp(get_y(b), get_y(a))
                .then_with(|| crate::utils::safe_float_cmp(get_x(a), get_x(b))),
        },
    );
    let mut start = 0;
    while start < items.len() {
        let Some(band) = reading_order_band(get_y(&items[start])) else {
            start += 1;
            continue;
        };
        let mut end = start + 1;
        while end < items.len() && reading_order_band(get_y(&items[end])) == Some(band) {
            end += 1;
        }
        sort_row_by_reading_order(
            &mut items[start..end],
            &get_y,
            &get_x,
            &is_vertical,
            &has_horizontal_text,
            &compare_tie,
        );
        start = end;
    }
}

/// Sort `items` top-to-bottom by exact `y`, then within equal-y rows by
/// [`sort_row_by_reading_order`]. Unlike [`sort_by_reading_order`] this does not band `y`, so
/// callers that group nearby baselines themselves keep their exact-y primary order.
pub fn sort_by_exact_y_reading_order<T>(
    items: &mut [T],
    get_y: impl Fn(&T) -> f32,
    get_x: impl Fn(&T) -> f32,
    is_vertical: impl Fn(&T) -> bool,
    has_horizontal_text: impl Fn(&T) -> bool,
) {
    sort_by_exact_y_reading_order_tied(items, get_y, get_x, is_vertical, has_horizontal_text, |_, _| {
        std::cmp::Ordering::Equal
    });
}

/// [`sort_by_exact_y_reading_order`] with a final tie-break for items sharing `y` and `x`.
pub fn sort_by_exact_y_reading_order_tied<T>(
    items: &mut [T],
    get_y: impl Fn(&T) -> f32,
    get_x: impl Fn(&T) -> f32,
    is_vertical: impl Fn(&T) -> bool,
    has_horizontal_text: impl Fn(&T) -> bool,
    compare_tie: impl Fn(&T, &T) -> std::cmp::Ordering,
) {
    items.sort_by(|a, b| crate::utils::safe_float_cmp(get_y(b), get_y(a)));
    let mut start = 0;
    while start < items.len() {
        let y0 = get_y(&items[start]);
        let mut end = start + 1;
        while end < items.len() && crate::utils::safe_float_cmp(get_y(&items[end]), y0) == std::cmp::Ordering::Equal {
            end += 1;
        }
        sort_row_by_reading_order(
            &mut items[start..end],
            &get_y,
            &get_x,
            &is_vertical,
            &has_horizontal_text,
            &compare_tie,
        );
        start = end;
    }
}

/// Sort `items` by a descending integer row key (a rounded baseline, for example), then within
/// equal keys by [`sort_row_by_reading_order`].
pub fn sort_by_row_key_reading_order<T>(
    items: &mut [T],
    get_key: impl Fn(&T) -> i32,
    get_y: impl Fn(&T) -> f32,
    get_x: impl Fn(&T) -> f32,
    is_vertical: impl Fn(&T) -> bool,
    has_horizontal_text: impl Fn(&T) -> bool,
) {
    items.sort_by(|a, b| get_key(b).cmp(&get_key(a)));
    let mut start = 0;
    while start < items.len() {
        let key = get_key(&items[start]);
        let mut end = start + 1;
        while end < items.len() && get_key(&items[end]) == key {
            end += 1;
        }
        sort_row_reading_order(
            &mut items[start..end],
            &get_y,
            &get_x,
            &is_vertical,
            &has_horizontal_text,
        );
        start = end;
    }
}

fn span_reading_order_parts(span: &TextSpan) -> (bool, bool) {
    (span.wmode != 0, !span.text.trim().is_empty())
}

/// Sort every span index top-to-bottom, then in row reading order.
pub fn spans_sorted_top_to_bottom(spans: &[TextSpan]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..spans.len()).collect();
    order.sort_by(|&a, &b| spans[b].reading_order_y().total_cmp(&spans[a].reading_order_y()));
    let mut start = 0;
    while start < order.len() {
        let y0 = spans[order[start]].reading_order_y();
        let mut end = start + 1;
        while end < order.len() && spans[order[end]].reading_order_y().total_cmp(&y0) == std::cmp::Ordering::Equal {
            end += 1;
        }
        sort_row_reading_order(
            &mut order[start..end],
            |&index| spans[index].reading_order_y(),
            |&index| spans[index].bbox.x,
            |&index| span_reading_order_parts(&spans[index]).0,
            |&index| span_reading_order_parts(&spans[index]).1,
        );
        start = end;
    }
    order
}

/// Bucket a top-to-bottom-sorted span order into visual lines.
///
/// A line is anchored on its topmost span; a new line starts once `y` drifts more than
/// [`LINE_Y_TOLERANCE_PTS`] from that anchor, so gradual drift across many spans can never chain
/// unrelated lines together. Each line is then re-sorted left-to-right on its own (a handful of
/// spans at most) so that two spans on the same line with slightly different `y` cannot leave the
/// line out of x-order.
pub fn group_into_lines(spans: &[TextSpan], order: &[usize]) -> Vec<Vec<usize>> {
    let mut lines: Vec<Vec<usize>> = Vec::new();
    let mut anchor_y = f32::NAN;
    for &index in order {
        let y = spans[index].reading_order_y();
        if lines.is_empty() || (anchor_y - y).abs() > LINE_Y_TOLERANCE_PTS {
            anchor_y = y;
            lines.push(Vec::new());
        }
        lines.last_mut().expect("just pushed above").push(index);
    }
    for line in &mut lines {
        sort_row_reading_order(
            line,
            |&index| spans[index].reading_order_y(),
            |&index| spans[index].bbox.x,
            |&index| span_reading_order_parts(&spans[index]).0,
            |&index| span_reading_order_parts(&spans[index]).1,
        );
    }
    lines
}

/// The largest type size on `line`, falling back to a span's height where a span has no size.
pub fn line_type_size(spans: &[TextSpan], line: &[usize]) -> f32 {
    line.iter()
        .map(|&index| {
            let span = &spans[index];
            if span.font_size.is_finite() && span.font_size > 0.0 {
                span.font_size
            } else {
                span.bbox.height
            }
        })
        .filter(|size| size.is_finite())
        .fold(0.0_f32, f32::max)
}

/// What [`closes_column_set`] needs to know about one inked line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColumnLine {
    /// Baseline `y` of the line, in points (larger is higher on the page).
    pub y: f32,
    /// Type size of the line, in points.
    pub size: f32,
    /// The line has inked text left of the gutter.
    pub left_ink: bool,
    /// The line has inked text right of the gutter.
    pub right_ink: bool,
}

/// The facts of `line` for [`closes_column_set`], or `None` when the line has no inked span.
/// A span belongs to the left column when its painted left edge is left of `split_x`.
pub fn column_line_of(spans: &[TextSpan], line: &[usize], split_x: f32) -> Option<ColumnLine> {
    let first = *line.first()?;
    let (mut left_ink, mut right_ink) = (false, false);
    for &index in line {
        let span = &spans[index];
        if span.text.trim().is_empty() {
            continue;
        }
        if span.page_bbox().x < split_x {
            left_ink = true;
        } else {
            right_ink = true;
        }
    }
    (left_ink || right_ink).then(|| ColumnLine {
        y: spans[first].reading_order_y(),
        size: line_type_size(spans, line),
        left_ink,
        right_ink,
    })
}

/// Whether `tail`, a line with no column text after it, is set below the whole column set and is
/// read after every column, not as the last line of its own.
///
/// `above` holds the inked lines of the band above `tail`, top to bottom. `tail` closes the set
/// when all of these hold:
///
/// - All its ink lies in one column, and every line above it is higher on the page.
/// - The other column has text above it.
/// - The step down from the last line above it in its own column exceeds that column's largest
///   step by [`COLUMN_SET_TAIL_EXTRA_STEP_EM`] of the tail's type size. A longer column keeps its
///   last lines, which follow at the column's own steps.
/// - The column has two lines to measure a step of its own with, counted from where the other
///   column starts: a title above both columns is not one of its steps.
pub fn closes_column_set(above: &[ColumnLine], tail: &ColumnLine) -> bool {
    let left = match (tail.left_ink, tail.right_ink) {
        (true, false) => true,
        (false, true) => false,
        _ => return false,
    };
    // A line whose position is NaN, or that is not higher than the tail, keeps the tail in its own
    // column: a position that cannot be ordered gives no evidence that the column set ended.
    if above
        .iter()
        .any(|line| line.y.partial_cmp(&tail.y) != Some(std::cmp::Ordering::Greater))
    {
        return false;
    }
    let other_ink = |line: &&ColumnLine| if left { line.right_ink } else { line.left_ink };
    let Some(other_top) = above.iter().filter(other_ink).map(|line| line.y).reduce(f32::max) else {
        return false;
    };
    let column: Vec<&ColumnLine> = above
        .iter()
        .filter(|line| if left { line.left_ink } else { line.right_ink })
        .filter(|line| line.y <= other_top + line.size)
        .collect();
    let [.., last] = column.as_slice() else {
        return false;
    };
    if column.len() < 2 {
        return false;
    }
    let largest_step = column
        .windows(2)
        .map(|pair| pair[0].y - pair[1].y)
        .fold(f32::NEG_INFINITY, f32::max);
    let step = last.y - tail.y;
    tail.size > 0.0 && step.is_finite() && step > largest_step + COLUMN_SET_TAIL_EXTRA_STEP_EM * tail.size
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(y: f32, size: f32, left: bool, right: bool) -> ColumnLine {
        ColumnLine {
            y,
            size,
            left_ink: left,
            right_ink: right,
        }
    }

    /// Two columns of 11pt text: rows at a 14pt step with one paragraph gap of 24pt.
    fn columns() -> Vec<ColumnLine> {
        [700.0, 686.0, 672.0, 658.0, 634.0, 620.0, 606.0, 592.0]
            .into_iter()
            .flat_map(|y| [line(y, 11.0, true, false), line(y, 11.0, false, true)])
            .collect()
    }

    #[test]
    fn a_line_set_well_below_the_columns_closes_the_set() {
        assert!(closes_column_set(&columns(), &line(592.0 - 36.0, 11.0, true, false)));
        assert!(closes_column_set(&columns(), &line(592.0 - 36.0, 11.0, false, true)));
    }

    #[test]
    fn a_step_inside_the_margin_of_the_columns_largest_step_stays_in_its_column() {
        // 24pt is the largest step; 0.25 em of 11pt is 2.75pt.
        assert!(!closes_column_set(&columns(), &line(592.0 - 24.0, 11.0, true, false)));
        assert!(!closes_column_set(&columns(), &line(592.0 - 26.2, 11.0, true, false)));
        assert!(closes_column_set(&columns(), &line(592.0 - 28.4, 11.0, true, false)));
    }

    #[test]
    fn the_margin_is_measured_in_the_type_of_the_tail_line() {
        // A column of 11pt text whose largest step is 26.3pt, and a tail line in 8pt type that
        // steps 28.9pt: 0.25 em of 8pt is 2.0pt, so the line leaves the column. In 11pt type the
        // same step is inside 2.75pt and stays.
        let mut page: Vec<ColumnLine> = Vec::new();
        for y in [700.0_f32, 686.0, 672.0, 645.7, 631.7, 617.7] {
            page.push(line(y, 11.0, true, false));
            page.push(line(y, 11.0, false, true));
        }
        assert!(closes_column_set(&page, &line(617.7 - 28.9, 8.0, true, false)));
        assert!(!closes_column_set(&page, &line(617.7 - 28.9, 11.0, true, false)));
    }

    #[test]
    fn a_position_that_is_not_a_number_never_closes_the_set() {
        let mut page = columns();
        page.push(line(f32::NAN, 11.0, true, true));
        assert!(!closes_column_set(&page, &line(592.0 - 36.0, 11.0, true, false)));
        assert!(!closes_column_set(&columns(), &line(f32::NAN, 11.0, true, false)));
    }

    #[test]
    fn a_line_with_ink_in_both_columns_is_not_a_tail() {
        assert!(!closes_column_set(&columns(), &line(556.0, 11.0, true, true)));
    }

    #[test]
    fn a_line_beside_other_text_is_not_a_tail() {
        let mut page = columns();
        page.push(line(556.0, 11.0, false, true));
        assert!(!closes_column_set(&page, &line(556.0, 11.0, true, false)));
        assert!(!closes_column_set(&page, &line(600.0, 11.0, true, false)));
    }

    #[test]
    fn a_page_with_one_column_has_no_tail() {
        let page: Vec<ColumnLine> = columns().into_iter().filter(|line| line.left_ink).collect();
        assert!(!closes_column_set(&page, &line(556.0, 11.0, true, false)));
    }

    #[derive(Clone, Copy, Debug)]
    struct RowItem {
        x: f32,
        y: f32,
        vertical: bool,
        text: &'static str,
    }

    #[test]
    fn a_vertical_only_row_reads_right_to_left() {
        let mut row = [
            RowItem {
                x: 100.0,
                y: 700.0,
                vertical: true,
                text: "left",
            },
            RowItem {
                x: 300.0,
                y: 700.0,
                vertical: true,
                text: "right",
            },
        ];
        sort_row_reading_order(
            &mut row,
            |item| item.y,
            |item| item.x,
            |item| item.vertical,
            |item| !item.text.trim().is_empty(),
        );
        assert_eq!(row.map(|item| item.text), ["right", "left"]);
    }

    #[test]
    fn a_mixed_horizontal_vertical_row_orders_left_to_right_without_cycling() {
        // The removed pairwise comparator cycled on these three: V(200) < V(100) from the
        // vertical tie-break, V(100) < H(150) and H(150) < V(200) from the horizontal rule. ~keep
        let mut row = [
            RowItem {
                x: 200.0,
                y: 700.0,
                vertical: true,
                text: "V2",
            },
            RowItem {
                x: 100.0,
                y: 700.0,
                vertical: true,
                text: "V1",
            },
            RowItem {
                x: 150.0,
                y: 700.0,
                vertical: false,
                text: "H",
            },
        ];
        sort_by_reading_order(
            &mut row,
            |item| item.y,
            |item| item.x,
            |item| item.vertical,
            |item| !item.text.trim().is_empty(),
        );
        assert_eq!(row.map(|item| item.text), ["V1", "H", "V2"]);
    }

    #[test]
    fn a_title_above_both_columns_is_not_a_step_of_the_column() {
        let mut page = vec![line(760.0, 11.0, true, false)];
        page.extend(columns());
        assert!(closes_column_set(&page, &line(592.0 - 36.0, 11.0, true, false)));
        // With the title as the column's only other line the column has one line to measure from.
        let two = vec![
            line(760.0, 11.0, true, false),
            line(700.0, 11.0, false, true),
            line(686.0, 11.0, false, true),
        ];
        assert!(!closes_column_set(&two, &line(600.0, 11.0, true, false)));
    }

    #[test]
    fn a_step_that_is_not_a_number_never_closes_the_set() {
        assert!(!closes_column_set(&columns(), &line(f32::NAN, 11.0, true, false)));
        assert!(!closes_column_set(&columns(), &line(556.0, 0.0, true, false)));
    }
}
