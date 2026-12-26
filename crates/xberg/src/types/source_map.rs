//! Where the elements of a document are in its plain-text `content`, and its pages and elements
//! in the formatted rendering.

use std::hash::{Hash, Hasher};

use super::document_structure::NodeIndex;

/// The bytes one body element writes in the plain rendering, without the whitespace around them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SourceSpan {
    pub(crate) start: usize,
    pub(crate) end: usize,
    /// Index of the element in the extractor's element list.
    pub(crate) element: u32,
    pub(crate) page: Option<u32>,
    pub(crate) heading_level: Option<u8>,
    /// Index in `DocumentStructure::nodes`, when the structure was derived.
    pub(crate) node_index: Option<u32>,
}

/// The element byte ranges of one rendering. It holds no text, so reading it can never bring back
/// text that a later step removed from `content`.
#[derive(Debug, Clone)]
pub(crate) struct SourceMap {
    fingerprint: u64,
    /// The end of the body. Note definitions and annotations follow it and have no span.
    pub(crate) body_end: usize,
    /// In text order, without overlaps.
    pub(crate) spans: Vec<SourceSpan>,
    /// The fingerprint of the formatted rendering and the byte range of each of its pages, as
    /// its renderer recorded them.
    formatted_pages: Option<(u64, Vec<crate::types::PageBoundary>)>,
    /// The fingerprint of the formatted rendering and the byte range of each of its elements.
    formatted_elements: Option<(u64, Vec<SourceSpan>)>,
}

impl SourceMap {
    pub(crate) fn new(content: &str, body_end: usize, spans: Vec<SourceSpan>) -> Self {
        Self {
            fingerprint: fingerprint(content),
            body_end,
            spans,
            formatted_pages: None,
            formatted_elements: None,
        }
    }

    /// Whether the offsets are valid in `content`: only in the exact text they were recorded in.
    pub(crate) fn matches(&self, content: &str) -> bool {
        self.fingerprint == fingerprint(content)
    }

    pub(crate) fn set_formatted_pages(&mut self, formatted: &str, boundaries: Vec<crate::types::PageBoundary>) {
        self.formatted_pages = Some((fingerprint(formatted), boundaries));
    }

    /// The pages of `formatted`, when it is the exact rendering they were recorded in.
    pub(crate) fn formatted_page_boundaries(&self, formatted: &str) -> Option<&[crate::types::PageBoundary]> {
        let (recorded, boundaries) = self.formatted_pages.as_ref()?;
        (*recorded == fingerprint(formatted)).then_some(boundaries.as_slice())
    }

    /// Record the element ranges of `formatted`, in text order. Only `start`, `end` and
    /// `element` are read; the rest comes from the plain span of the element. Nothing is
    /// recorded when an element with a plain range has none here, since a neighbour's range
    /// would then hold its text.
    pub(crate) fn set_formatted_elements(&mut self, formatted: &str, ranges: &[(u32, usize, usize)]) {
        let by_element: ahash::AHashMap<u32, &SourceSpan> =
            self.spans.iter().map(|span| (span.element, span)).collect();
        let spans: Vec<SourceSpan> = ranges
            .iter()
            .filter_map(|&(element, start, end)| {
                by_element
                    .get(&element)
                    .map(|&&plain| SourceSpan { start, end, ..plain })
            })
            .collect();
        if spans.len() == self.spans.len() {
            self.formatted_elements = Some((fingerprint(formatted), spans));
        }
    }

    /// The element ranges of `formatted`, when it is the exact rendering they were recorded in.
    pub(crate) fn formatted_element_spans(&self, formatted: &str) -> Option<&[SourceSpan]> {
        let (recorded, spans) = self.formatted_elements.as_ref()?;
        (*recorded == fingerprint(formatted)).then_some(spans.as_slice())
    }

    pub(crate) fn set_node_indices(&mut self, element_nodes: &[Option<NodeIndex>]) {
        let formatted = self.formatted_elements.iter_mut().flat_map(|(_, spans)| spans);
        for span in self.spans.iter_mut().chain(formatted) {
            span.node_index = element_nodes
                .get(span.element as usize)
                .copied()
                .flatten()
                .map(|node| node.0);
        }
    }

    /// The byte range of each page, the last one reaching the end of the text so it holds the
    /// definitions after the body. `None` when a span has no page or the pages overlap.
    pub(crate) fn page_boundaries(&self, content_len: usize) -> Option<Vec<crate::types::PageBoundary>> {
        let mut pages = std::collections::BTreeMap::<u32, (usize, usize)>::new();
        for span in &self.spans {
            let range = pages.entry(span.page?).or_insert((span.start, span.end));
            range.0 = range.0.min(span.start);
            range.1 = range.1.max(span.end);
        }
        let mut boundaries: Vec<_> = pages
            .into_iter()
            .map(|(page_number, (byte_start, byte_end))| crate::types::PageBoundary {
                page_number,
                byte_start,
                byte_end,
            })
            .collect();
        if boundaries.windows(2).any(|pair| pair[0].byte_end > pair[1].byte_start) {
            return None;
        }
        boundaries.last_mut()?.byte_end = content_len;
        Some(boundaries)
    }
}

fn fingerprint(content: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    content.hash(&mut hasher);
    hasher.finish()
}
