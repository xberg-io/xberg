//! Indexes over one page's spans, so that owner collection reads only the spans near each script
//! instead of the whole page.

use std::collections::HashMap;

use xberg_native_pdf::layout::TextSpan;

use super::{baseline, literal_prime::unique_sequences};

#[cfg(test)]
thread_local! {
    /// Spans and index nodes read on this thread, for the operation-count test.
    pub(super) static COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn count_comparison() {
    #[cfg(test)]
    COMPARISONS.set(COMPARISONS.get() + 1);
}

/// The horizontal extent and baseline range of the spans under one tree node.
#[derive(Debug, Clone, Copy)]
struct Bounds {
    left: f32,
    right: f32,
    low: f32,
    high: f32,
}

impl Bounds {
    const EMPTY: Self = Self {
        left: f32::INFINITY,
        right: f32::NEG_INFINITY,
        low: f32::INFINITY,
        high: f32::NEG_INFINITY,
    };

    fn union(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            right: self.right.max(other.right),
            low: self.low.min(other.low),
            high: self.high.max(other.high),
        }
    }
}

pub(super) struct SpanIndex<'a> {
    pub(super) spans: &'a [TextSpan],
    /// Span indices by baseline and font size bits, left to right.
    rows: HashMap<(u32, u32), Vec<usize>>,
    sequences: HashMap<usize, Option<usize>>,
    /// Spans with a usable box and baseline, by baseline then left edge: the leaves of `tree`.
    boxed: Vec<usize>,
    /// An implicit binary tree of `Bounds` over `boxed`, rooted at 1.
    tree: Vec<Bounds>,
}

impl<'a> SpanIndex<'a> {
    pub(super) fn new(spans: &'a [TextSpan]) -> Self {
        let by_left = |&left: &usize, &right: &usize| spans[left].bbox.x.total_cmp(&spans[right].bbox.x);
        let mut rows: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
        for (index, span) in spans.iter().enumerate().filter(|(_, span)| !span.bbox.x.is_nan()) {
            let key = (baseline(span).to_bits(), span.font_size.to_bits());
            rows.entry(key).or_default().push(index);
        }
        for row in rows.values_mut() {
            row.sort_by(by_left);
        }
        let mut boxed: Vec<usize> = (0..spans.len())
            .filter(|&index| {
                super::super::has_valid_span_geometry(&spans[index]) && baseline(&spans[index]).is_finite()
            })
            .collect();
        boxed.sort_by(|left, right| {
            baseline(&spans[*left])
                .total_cmp(&baseline(&spans[*right]))
                .then_with(|| by_left(left, right))
        });
        let leaves = boxed.len().next_power_of_two();
        let mut tree = vec![Bounds::EMPTY; 2 * leaves];
        for (leaf, &index) in boxed.iter().enumerate() {
            let span = &spans[index];
            tree[leaves + leaf] = Bounds {
                left: span.bbox.x,
                right: span.bbox.right(),
                low: baseline(span),
                high: baseline(span),
            };
        }
        for node in (1..leaves).rev() {
            tree[node] = tree[2 * node].union(tree[2 * node + 1]);
        }
        Self {
            spans,
            rows,
            sequences: unique_sequences(spans),
            boxed,
            tree,
        }
    }

    /// The spans on the baseline and at the font size of `first` that start no further left,
    /// left to right.
    pub(super) fn row_from(&self, first: usize) -> impl Iterator<Item = usize> + '_ {
        let span = &self.spans[first];
        let key = (baseline(span).to_bits(), span.font_size.to_bits());
        let row = self.rows.get(&key).map_or(&[][..], Vec::as_slice);
        let start = row.partition_point(|&index| self.spans[index].bbox.x < span.bbox.x);
        row[start..].iter().map(|&index| {
            count_comparison();
            index
        })
    }

    /// The only span with this source sequence.
    pub(super) fn unique_span(&self, sequence: usize) -> Option<&'a TextSpan> {
        let index = self.sequences.get(&sequence).copied().flatten()?;
        Some(&self.spans[index])
    }

    /// Whether `matches` accepts a span that reaches `left..=right` and stands on a baseline
    /// `window` admits. `window` takes the lowest and highest baseline of a group of spans and
    /// says whether any baseline between them can match; `matches` decides each span.
    pub(super) fn any_within(
        &self,
        (left, right): (f32, f32),
        window: impl Fn(f32, f32) -> bool,
        matches: impl Fn(usize, &TextSpan) -> bool,
    ) -> bool {
        let leaves = self.tree.len() / 2;
        let mut pending = vec![1];
        while let Some(node) = pending.pop() {
            count_comparison();
            let bounds = self.tree[node];
            if bounds.low > bounds.high
                || bounds.left > right
                || bounds.right < left
                || !window(bounds.low, bounds.high)
            {
                continue;
            }
            if node < leaves {
                pending.extend([2 * node, 2 * node + 1]);
            } else {
                let index = self.boxed[node - leaves];
                if matches(index, &self.spans[index]) {
                    return true;
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ScriptGeometry, SegmentData, collect_owners};
    use super::*;

    fn span(text: &str, x: f32, y: f32, width: f32, size: f32) -> TextSpan {
        TextSpan {
            text: text.to_owned(),
            bbox: xberg_native_pdf::geometry::Rect::new(x, y, width, size),
            font_size: size,
            ..TextSpan::default()
        }
    }

    #[test]
    fn owner_collection_reads_a_bounded_number_of_spans_per_script() {
        const PAIRS: usize = 50_000;
        let spans: Vec<TextSpan> = (0..PAIRS)
            .flat_map(|pair| {
                let x = pair as f32 * 30.0;
                [span("x", x, 700.0, 6.0, 12.0), span("2", x + 6.0, 705.0, 4.0, 8.0)]
            })
            .collect();
        let projected: Vec<SegmentData> = spans
            .iter()
            .cloned()
            .map(|span| super::super::super::project_final_span(span, &HashMap::new(), ScriptGeometry::Preserve))
            .collect();
        COMPARISONS.set(0);

        let owners = collect_owners(&spans, &projected);

        assert_eq!(owners.len(), PAIRS);
        assert!(COMPARISONS.get() <= PAIRS * 200, "{}", COMPARISONS.get());
    }
}
