//! Conversion of the formatting spans and hyperlinks of a document into the annotations of
//! its paragraphs.

use super::{RtfFormattingData, RtfFormattingSpan};
use crate::types::TextAnnotation;
use crate::types::document_structure::AnnotationKind;

#[cfg(test)]
thread_local! {
    /// Ranges examined by [`RangeIndex::overlapping`] on this thread.
    pub(crate) static RANGE_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Byte ranges ordered by start, so that a paragraph only examines the ranges near it.
struct RangeIndex {
    /// `(start, end, position in the source list)`, ordered by start.
    ranges: Vec<(usize, usize, usize)>,
    /// `reach[i]` is the largest end among `ranges[..=i]`.
    reach: Vec<usize>,
}

impl RangeIndex {
    fn new(source: impl Iterator<Item = (usize, usize)>) -> Self {
        let mut ranges: Vec<(usize, usize, usize)> = source
            .enumerate()
            .map(|(position, (start, end))| (start, end, position))
            .collect();
        ranges.sort_by_key(|&(start, _, _)| start);
        let reach = ranges
            .iter()
            .scan(0, |reach, &(_, end, _)| {
                *reach = end.max(*reach);
                Some(*reach)
            })
            .collect();
        Self { ranges, reach }
    }

    /// Source positions of the ranges overlapping `start..end`, in source order.
    fn overlapping(&self, start: usize, end: usize) -> Vec<usize> {
        let first = self.reach.partition_point(|&reach| reach <= start);
        let mut positions = Vec::new();
        for &(range_start, range_end, position) in &self.ranges[first..] {
            #[cfg(test)]
            RANGE_VISITS.with(|visits| visits.set(visits.get() + 1));
            if range_start >= end {
                break;
            }
            if range_end > start {
                positions.push(position);
            }
        }
        positions.sort_unstable();
        positions
    }
}

/// The formatting of a document, indexed for per-paragraph lookup.
pub(crate) struct AnnotationIndex<'a> {
    formatting: &'a RtfFormattingData,
    spans: RangeIndex,
    links: RangeIndex,
}

impl<'a> AnnotationIndex<'a> {
    pub(crate) fn new(formatting: &'a RtfFormattingData) -> Self {
        Self {
            formatting,
            spans: RangeIndex::new(formatting.spans.iter().map(|span| (span.start, span.end))),
            links: RangeIndex::new(formatting.hyperlinks.iter().map(|&(start, end, _)| (start, end))),
        }
    }

    /// Paragraph-relative annotations for the text at `para_start..para_end`. ~keep
    pub(crate) fn annotations(&self, para_start: usize, para_end: usize) -> Vec<TextAnnotation> {
        let mut annotations = Vec::new();
        for position in self.spans.overlapping(para_start, para_end) {
            let span = &self.formatting.spans[position];
            let start = span.start.max(para_start) - para_start;
            let end = span.end.min(para_end) - para_start;
            if start < end {
                append_span_annotations(
                    &mut annotations,
                    span,
                    start as u32,
                    end as u32,
                    &self.formatting.color_table,
                );
            }
        }
        for position in self.links.overlapping(para_start, para_end) {
            let (link_start, link_end, url) = &self.formatting.hyperlinks[position];
            let start = (link_start.max(&para_start) - para_start) as u32;
            let end = (link_end.min(&para_end) - para_start) as u32;
            if start < end {
                annotations.push(TextAnnotation {
                    start,
                    end,
                    kind: AnnotationKind::Link {
                        url: url.clone(),
                        title: None,
                    },
                });
            }
        }
        annotations
    }
}

fn append_span_annotations(
    annotations: &mut Vec<TextAnnotation>,
    span: &RtfFormattingSpan,
    start: u32,
    end: u32,
    color_table: &[String],
) {
    let attributes = [
        (span.bold, AnnotationKind::Bold),
        (span.italic, AnnotationKind::Italic),
        (span.underline, AnnotationKind::Underline),
        (span.strikethrough, AnnotationKind::Strikethrough),
    ];
    for (active, kind) in attributes {
        if active {
            annotations.push(TextAnnotation { start, end, kind });
        }
    }
    if span.color_index > 0
        && let Some(color) = color_table.get(span.color_index as usize)
        && !color.is_empty()
        && color != "#000000"
    {
        annotations.push(TextAnnotation {
            start,
            end,
            kind: AnnotationKind::Color { value: color.clone() },
        });
    }
}
