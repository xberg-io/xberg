//! One page's glyphs, spans and vertical rules, indexed for the ruled-table row repairs. ~keep

use std::sync::Arc;

use xberg_native_pdf::elements::PathContent;
use xberg_native_pdf::layout::{TextChar, TextSpan};

use super::DECIMAL_ROW_TOLERANCE;
use super::pass_bounds::WorkBudget;

/// Most glyphs, spans and rules the row repairs of one page may visit; a row past it keeps its
/// detected cells. ~keep
const MAX_REPAIR_WORK: usize = 4_000_000;

struct Divider {
    x: f32,
    bottom: f32,
    top: f32,
}

pub(super) struct RepairIndex<'a> {
    pub(super) paths: &'a [PathContent],
    chars: Arc<Vec<TextChar>>,
    chars_by_y: Vec<usize>,
    spans: &'a [TextSpan],
    spans_by_y: Vec<usize>,
    dividers: Vec<Divider>,
    pub(super) budget: WorkBudget,
}

fn order_by_y<T>(items: &[T], y: impl Fn(&T) -> f32) -> Vec<usize> {
    let mut order: Vec<usize> = (0..items.len()).filter(|&index| !y(&items[index]).is_nan()).collect();
    order.sort_by(|&left, &right| y(&items[left]).total_cmp(&y(&items[right])));
    order
}

impl<'a> RepairIndex<'a> {
    pub(super) fn new(chars: Arc<Vec<TextChar>>, spans: &'a [TextSpan], paths: &'a [PathContent]) -> Self {
        let chars_by_y = order_by_y(&chars, |glyph| glyph.origin_y);
        let spans_by_y = order_by_y(spans, |span| span.bbox.y);
        let mut dividers: Vec<Divider> = paths
            .iter()
            .filter(|path| path.stroke_color.is_some() && path.is_vertical_line(DECIMAL_ROW_TOLERANCE))
            .map(|path| {
                let line = path.rendered_bbox();
                Divider {
                    x: line.center().x,
                    bottom: line.y,
                    top: line.y + line.height,
                }
            })
            .filter(|divider| !divider.x.is_nan())
            .collect();
        dividers.sort_by(|left, right| left.x.total_cmp(&right.x));
        Self {
            paths,
            chars,
            chars_by_y,
            spans,
            spans_by_y,
            dividers,
            budget: WorkBudget::new(MAX_REPAIR_WORK),
        }
    }

    /// The glyphs whose origin lies in `low..=high`, or `None` past the work budget.
    pub(super) fn glyphs_between(&self, low: f32, high: f32) -> Option<Vec<&TextChar>> {
        let start = self
            .chars_by_y
            .partition_point(|&index| self.chars[index].origin_y < low);
        let end = self
            .chars_by_y
            .partition_point(|&index| self.chars[index].origin_y <= high);
        let window = self.chars_by_y.get(start..end).unwrap_or_default();
        self.budget.charge(window.len() + 1)?;
        Some(window.iter().map(|&index| &self.chars[index]).collect())
    }

    /// The spans whose box starts in `low..=high`, in page order, or `None` past the work budget.
    pub(super) fn spans_between(&self, low: f32, high: f32) -> Option<Vec<&'a TextSpan>> {
        let start = self.spans_by_y.partition_point(|&index| self.spans[index].bbox.y < low);
        let end = self
            .spans_by_y
            .partition_point(|&index| self.spans[index].bbox.y <= high);
        let mut window = self.spans_by_y.get(start..end).unwrap_or_default().to_vec();
        self.budget.charge(window.len() + 1)?;
        window.sort_unstable();
        let spans = self.spans;
        Some(window.into_iter().map(|index| &spans[index]).collect())
    }

    /// Whether a stroked vertical rule at `x` crosses `baseline`; `false` past the work budget.
    pub(super) fn has_divider(&self, x: f32, baseline: f32) -> bool {
        let start = self
            .dividers
            .partition_point(|divider| divider.x < x - 2.0 * DECIMAL_ROW_TOLERANCE);
        self.dividers[start..]
            .iter()
            .take_while(|divider| divider.x <= x + 2.0 * DECIMAL_ROW_TOLERANCE && self.budget.charge(1).is_some())
            .any(|divider| {
                (divider.x - x).abs() <= DECIMAL_ROW_TOLERANCE && divider.bottom < baseline && baseline < divider.top
            })
    }
}

#[cfg(test)]
#[path = "repair_index_tests.rs"]
mod tests;
