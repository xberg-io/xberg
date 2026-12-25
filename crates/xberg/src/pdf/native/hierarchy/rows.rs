//! The row walk shared by the passes that reorder bands of spans.

use xberg_native_pdf::layout::TextSpan;

use super::super::span_geometry::is_unrotated;
use super::super::text::span_has_ink;

/// Baseline difference, as a fraction of the glyph height, within which consecutive spans share a row.
pub(super) const SAME_ROW_FRACTION: f32 = 0.2;

/// A run of consecutive spans on one baseline.
pub(super) struct Row {
    pub(super) start: usize,
    pub(super) end: usize,
}

/// Split `spans` into runs of consecutive ink spans on one baseline; a whitespace span joins
/// the row it follows.
pub(super) fn sequence_rows(spans: &[TextSpan]) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    let mut row_anchor: Option<usize> = None;
    for (index, span) in spans.iter().enumerate() {
        if !span_has_ink(span)
            && let Some(row) = rows.last_mut()
        {
            row.end = index + 1;
            continue;
        }
        let joins = row_anchor.is_some_and(|anchor| {
            let anchor = &spans[anchor];
            (span.bbox.y - anchor.bbox.y).abs() <= SAME_ROW_FRACTION * anchor.bbox.height.min(span.bbox.height)
        });
        if joins && let Some(row) = rows.last_mut() {
            row.end = index + 1;
            continue;
        }
        rows.push(Row {
            start: index,
            end: index + 1,
        });
        row_anchor = span_has_ink(span).then_some(index);
    }
    rows
}

/// True for an unrotated span with a finite box of positive height.
pub(super) fn is_upright(span: &TextSpan) -> bool {
    is_unrotated(span)
        && span.bbox.x.is_finite()
        && span.bbox.y.is_finite()
        && span.bbox.width.is_finite()
        && span.bbox.height.is_finite()
        && span.bbox.height > 0.0
}

/// The median of `values` (the upper one of an even count), or `None` when there are none.
pub(super) fn median(values: &[f32]) -> Option<f32> {
    let mut sorted = values.to_vec();
    sorted.sort_by(f32::total_cmp);
    sorted.get(sorted.len() / 2).copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::native::hierarchy::test_spans::span;

    fn bounds(spans: &[TextSpan]) -> Vec<(usize, usize)> {
        sequence_rows(spans).iter().map(|row| (row.start, row.end)).collect()
    }

    #[test]
    fn a_row_is_measured_from_its_first_ink_span_and_the_smaller_glyph_height() {
        let spans = [
            span("anchor", 0.0, 500.0, 10.0, 10.0),
            span("within", 20.0, 501.5, 10.0, 10.0),
            span("beyond the anchor", 40.0, 503.0, 10.0, 10.0),
            span("small mark", 60.0, 501.5, 10.0, 5.0),
        ];

        assert_eq!(bounds(&spans), [(0, 2), (2, 3), (3, 4)]);
    }

    #[test]
    fn a_blank_joins_the_row_it_follows_and_a_leading_blank_takes_no_ink() {
        let spans = [
            span(" ", 0.0, 500.0, 10.0, 10.0),
            span("first", 20.0, 500.0, 10.0, 10.0),
            span(" ", 40.0, 300.0, 10.0, 10.0),
            span("second", 60.0, 500.0, 10.0, 10.0),
        ];

        assert_eq!(bounds(&spans), [(0, 1), (1, 4)]);
        assert!(sequence_rows(&[]).is_empty());
    }

    #[test]
    fn upright_spans_are_unrotated_with_a_positive_height() {
        let upright = span("a", 0.0, 0.0, 10.0, 10.0);
        let mut rotated = upright.clone();
        rotated.rotation_degrees = 90.0;

        assert!(is_upright(&upright));
        assert!(!is_upright(&rotated));
        assert!(!is_upright(&span("flat", 0.0, 0.0, 10.0, 0.0)));
        assert!(!is_upright(&span("nowhere", f32::NAN, 0.0, 10.0, 10.0)));
    }

    #[test]
    fn median_takes_the_upper_middle_value() {
        assert_eq!(median(&[]), None);
        assert_eq!(median(&[3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&[1.0, 4.0, 2.0, 3.0]), Some(3.0));
    }
}
