//! The allowance of optional OCR reads for each page of one document.
//!
//! A page is read once, and may then be read again by retries: source strips, row rereads, region
//! probes, turned and re-segmented reads, and reads of its embedded images. Each retry family caps
//! itself, so only a shared count bounds their sum. The allowance is per page rather than per
//! document, so what is read does not depend on the order in which concurrent pages finish. A page's
//! first read is never counted.

// Readers are OCR-gated, so a build without OCR installs and reads nothing. ~keep
#![cfg_attr(
    not(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline")),
    allow(dead_code)
)]

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use crate::types::ProcessingWarning;

/// Optional backend reads allowed per page: up to 16 source strips and their 4 rereads, the region
/// probes, and the single retries of a read.
pub(crate) const OPTIONAL_READS_PER_PAGE: u32 = 48;

/// The counts that every view of one document's budget shares.
#[derive(Debug)]
struct PageReads {
    per_page: u32,
    used: parking_lot::Mutex<HashMap<usize, u32>>,
    refused: parking_lot::Mutex<BTreeSet<usize>>,
}

/// The optional-read budget of one document.
///
/// A multi-frame image reads frame `k` through a view whose page 0 is frame `k`.
#[derive(Debug, Clone)]
pub(crate) struct OcrCallBudget {
    reads: Arc<PageReads>,
    first_page: usize,
}

impl OcrCallBudget {
    pub(crate) fn new(per_page: u32) -> Self {
        Self {
            reads: Arc::new(PageReads {
                per_page,
                used: parking_lot::Mutex::new(HashMap::new()),
                refused: parking_lot::Mutex::new(BTreeSet::new()),
            }),
            first_page: 0,
        }
    }

    /// A view of this budget whose page 0 is page `first_page` of this view.
    // Only the frame-by-frame TIFF read, which needs `ocr`, takes a view. ~keep
    #[cfg_attr(not(feature = "ocr"), allow(dead_code))]
    pub(crate) fn starting_at(&self, first_page: usize) -> Self {
        Self {
            reads: Arc::clone(&self.reads),
            first_page: self.first_page.saturating_add(first_page),
        }
    }

    /// The allowance of the zero-based `page` of this view.
    pub(crate) fn for_page(&self, page: usize) -> OcrCallAllowance {
        OcrCallAllowance {
            reads: Arc::clone(&self.reads),
            page: self.first_page.saturating_add(page),
        }
    }

    /// The warning of the retries this document went without, if any were refused.
    pub(crate) fn warning(&self) -> Option<ProcessingWarning> {
        let pages = self.reads.refused.lock().len();
        (pages > 0).then(|| {
            crate::core::diagnostics::warning(
                "ocr",
                format!(
                    "Optional OCR retries were skipped on {pages} page(s): the limit of {} optional reads per page \
                     was reached.",
                    self.reads.per_page
                ),
            )
        })
    }
}

/// The optional reads left for one page.
#[derive(Debug, Clone)]
pub(crate) struct OcrCallAllowance {
    reads: Arc<PageReads>,
    page: usize,
}

impl OcrCallAllowance {
    /// Take one optional read, or record that the page was refused one.
    pub(crate) fn admit(&self) -> bool {
        let mut used = self.reads.used.lock();
        let count = used.entry(self.page).or_insert(0);
        if *count < self.reads.per_page {
            *count += 1;
            return true;
        }
        self.reads.refused.lock().insert(self.page);
        false
    }
}

/// A limit that replaces the default one for documents read with the named OCR backend.
#[cfg(test)]
pub(crate) static TEST_OPTIONAL_READS: std::sync::Mutex<Option<(&str, u32)>> = std::sync::Mutex::new(None);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_call_budget_counts_each_page_on_its_own() {
        let budget = OcrCallBudget::new(2);
        let first = budget.for_page(0);
        let second_handle = budget.for_page(0);

        assert!(first.admit());
        assert!(second_handle.admit());
        assert!(budget.warning().is_none());
        assert!(!first.admit());
        assert!(!second_handle.admit());
        assert!(budget.for_page(1).admit());

        let warning = budget.warning().expect("a refused page is reported");
        assert_eq!(warning.source, "ocr");
        assert_eq!(
            warning.message,
            "Optional OCR retries were skipped on 1 page(s): the limit of 2 optional reads per page was reached."
        );
    }

    #[test]
    fn ocr_call_budget_views_count_the_document_page() {
        let budget = OcrCallBudget::new(1);
        let frame = budget.starting_at(3);

        assert!(frame.for_page(0).admit());

        assert!(!budget.for_page(3).admit());
        assert!(budget.for_page(0).admit());
    }
}
