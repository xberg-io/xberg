//! The page allowance of automatic VLM escalation for one document.

/// Pages of one document that automatic VLM escalation may send to the VLM provider
/// (`OcrConfig::vlm_escalation_max_pages`).
///
/// The extractor of a document installs one budget in `ExtractionConfig::vlm_escalation_budget`,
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
    limit: usize,
    admitted: parking_lot::Mutex<std::collections::HashSet<usize>>,
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
impl VlmEscalationBudget {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            admitted: parking_lot::Mutex::new(std::collections::HashSet::new()),
        }
    }

    /// Whether zero-based document `page` may be escalated, taking a slot for it when one is free.
    #[cfg(any(test, all(feature = "liter-llm", feature = "layout-detection")))]
    pub(crate) fn try_admit(&self, page: usize) -> bool {
        self.try_admit_all(page..page + 1)
    }

    /// Whether every page of `pages` may be escalated. A slot is taken for each page not yet
    /// admitted when they all fit in the limit; otherwise no slot is taken.
    pub(crate) fn try_admit_all(&self, pages: std::ops::Range<usize>) -> bool {
        let mut admitted = self.admitted.lock();
        let new_pages = pages.clone().filter(|page| !admitted.contains(page)).count();
        if admitted.len().saturating_add(new_pages) > self.limit {
            return false;
        }
        admitted.extend(pages);
        true
    }

    pub(crate) fn limit(&self) -> usize {
        self.limit
    }

    #[cfg(test)]
    pub(crate) fn admitted_pages(&self) -> usize {
        self.admitted.lock().len()
    }
}
