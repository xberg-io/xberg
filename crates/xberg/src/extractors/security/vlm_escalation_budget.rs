//! The page allowance of automatic VLM escalation for one document.

/// Pages of one document that automatic VLM escalation may send to the VLM provider
/// (`OcrConfig::vlm_escalation_max_pages`).
///
/// The extractor of a document installs one budget in `ExtractionRuntime::vlm_escalation_budget`,
/// and every OCR pass, retry and layout-region read of that document draws from it through the
/// config it inherits. A page takes a slot the first time it is admitted and keeps it, so a page
/// read again by a later pass, a retry or another region counts once. Slots go to whichever pages
/// are admitted first, so under concurrent page evaluation the admitted set depends on scheduling,
/// while its size never exceeds the limit.
///
/// Internal state, not configuration: never serialized and not part of the bindings.
#[doc(hidden)]
#[cfg_attr(alef, alef(skip))]
#[cfg_attr(
    not(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))),
    allow(dead_code)
)]
#[derive(Debug)]
pub struct VlmEscalationBudget {
    shared: std::sync::Arc<SharedAllowance>,
    first_page: usize,
}

/// The limit and the admitted pages that every view of one document's budget shares.
///
/// A multi-frame image reads frame `k` through a view whose page 0 is frame `k`, so the frames of one image
/// take slots from one allowance, as the pages of a PDF do.
#[cfg_attr(
    not(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))),
    allow(dead_code)
)]
#[derive(Debug)]
struct SharedAllowance {
    limit: usize,
    admitted: parking_lot::Mutex<std::collections::HashSet<usize>>,
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
impl VlmEscalationBudget {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            shared: std::sync::Arc::new(SharedAllowance {
                limit,
                admitted: parking_lot::Mutex::new(std::collections::HashSet::new()),
            }),
            first_page: 0,
        }
    }

    /// A view of this budget whose zero-based page 0 is document page `first_page` more than this view's page 0.
    /// The view shares the admitted pages with this budget, so a frame read through it takes the document's slots.
    #[cfg(any(test, feature = "ocr"))]
    pub(crate) fn starting_at(&self, first_page: usize) -> Self {
        Self {
            shared: std::sync::Arc::clone(&self.shared),
            first_page: self.first_page.saturating_add(first_page),
        }
    }

    /// The document pages of the view-relative `pages`.
    pub(crate) fn document_pages(&self, pages: std::ops::Range<usize>) -> std::ops::Range<usize> {
        pages.start.saturating_add(self.first_page)..pages.end.saturating_add(self.first_page)
    }

    /// Whether zero-based document `page` may be escalated, taking a slot for it when one is free.
    #[cfg(any(test, all(feature = "liter-llm", feature = "layout-detection")))]
    pub(crate) fn try_admit(&self, page: usize) -> bool {
        self.try_admit_all(page..page + 1)
    }

    /// Whether every page of `pages` may be escalated. A slot is taken for each page not yet
    /// admitted when they all fit in the limit; otherwise no slot is taken.
    pub(crate) fn try_admit_all(&self, pages: std::ops::Range<usize>) -> bool {
        let mut admitted = self.shared.admitted.lock();
        let new_pages = pages.clone().filter(|page| !admitted.contains(page)).count();
        if admitted.len().saturating_add(new_pages) > self.shared.limit {
            return false;
        }
        admitted.extend(pages);
        true
    }

    pub(crate) fn limit(&self) -> usize {
        self.shared.limit
    }

    #[cfg(test)]
    pub(crate) fn admitted_pages(&self) -> usize {
        self.shared.admitted.lock().len()
    }
}
