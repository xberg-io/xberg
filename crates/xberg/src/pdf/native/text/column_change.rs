//! The paragraph decision where plain PDF text moves from one column to the next.

use crate::pdf::native::span_geometry::{upright_advance_extent, upright_cross_extent};
use crate::pdf::structure::text_ends_sentence;
use xberg_native_pdf::layout::column_tail::line_type_size;
use xberg_native_pdf::layout::{FontWeight, TextSpan};

/// A line is set larger than the body text of its page when its type size exceeds the body size
/// by more than this factor. Body text varies by far less than a tenth between its own lines, and
/// the smallest heading steps seen on real pages are near a fifth. ~keep
const LARGER_TYPE_FACTOR: f32 = 1.1;

/// The type of one line, or the median type of a page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LineType {
    pub(crate) size: f32,
    pub(crate) weight: FontWeight,
}

impl LineType {
    /// The median size and the median weight of the spans of a page: the type of its body text.
    pub(crate) fn body_of(spans: &[TextSpan]) -> Self {
        let mut sizes: Vec<f32> = (0..spans.len()).map(|index| line_type_size(spans, &[index])).collect();
        sizes.sort_by(f32::total_cmp);
        let mut weights: Vec<FontWeight> = spans.iter().map(|span| span.font_weight).collect();
        weights.sort();
        Self {
            size: sizes.get(sizes.len() / 2).copied().unwrap_or(0.0),
            weight: weights.get(weights.len() / 2).copied().unwrap_or_default(),
        }
    }

    /// The line is set larger or bolder than `body`, the way a heading is.
    fn stands_out_from(self, body: Self) -> bool {
        self.size > body.size * LARGER_TYPE_FACTOR || self.weight > body.weight
    }
}

/// Whether a sentence runs across a change of column: the line before the change ends no sentence
/// and the line after it is not set as a heading. Reads text and type only, so the structured
/// output and the plain output can ask the same question.
pub(crate) fn column_change_continues(previous_text: &str, next: LineType, body: LineType) -> bool {
    !text_ends_sentence(previous_text) && !next.stands_out_from(body)
}

/// Whether `span` follows `previous` into another column: it starts above the previous baseline
/// and shares no stretch of the advance axis with it. Both spans are read in their shared upright
/// frame, so a rotated pair compares the same way as an upright one.
pub(crate) fn is_column_change(previous: &TextSpan, span: &TextSpan) -> bool {
    let (previous_start, previous_end) = upright_advance_extent(previous);
    let (span_start, span_end) = upright_advance_extent(span);
    let baseline = |s: &TextSpan| {
        if s.wmode != 0 {
            s.reading_order_y()
        } else {
            upright_cross_extent(s).0
        }
    };
    let (previous_baseline, span_baseline) = (baseline(previous), baseline(span));
    span_baseline > previous_baseline && (span_start >= previous_end || span_end <= previous_start)
}

/// Whether the break between `previous` and `span` is a line break inside a paragraph instead of a
/// paragraph break: `span` opens the next column and the sentence of `previous` runs on.
pub(crate) fn continues_into_next_column(previous: &TextSpan, span: &TextSpan, body: LineType) -> bool {
    let next = LineType {
        size: line_type_size(std::slice::from_ref(span), &[0]),
        weight: span.font_weight,
    };
    is_column_change(previous, span) && column_change_continues(&previous.text, next, body)
}

#[cfg(test)]
#[path = "column_change_tests.rs"]
mod tests;
