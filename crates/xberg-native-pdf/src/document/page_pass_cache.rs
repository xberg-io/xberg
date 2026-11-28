//! The caches that live between `begin_page_passes` and `release_page_caches`.

use super::PdfDocument;
use super::extract_api::{InterpretedPage, RawSpanKey};
use super::page_pass_stats::{PagePassEvent, PagePassStats, PagePassStatsSnapshot};
use crate::cache::{AdmissionBudgetCache, MutexExt as _};
use std::sync::Arc;

/// Everything kept for the page passes of one extraction. Dropped as a whole by
/// `release_page_caches`; [`Self::clear`] empties every part when what a page decodes to changes.
pub(super) struct PagePassCaches {
    main: AdmissionBudgetCache<RawSpanKey, Arc<InterpretedPage>>,
    stats: Arc<PagePassStats>,
}

impl PagePassCaches {
    pub(super) fn new(main_budget_bytes: usize) -> Self {
        Self {
            main: AdmissionBudgetCache::new(main_budget_bytes),
            stats: Arc::new(PagePassStats::default()),
        }
    }

    pub(super) fn clear(&mut self) {
        self.main.clear();
    }

    pub(super) fn stats(&self) -> &Arc<PagePassStats> {
        &self.stats
    }
}

impl std::ops::Deref for PagePassCaches {
    type Target = AdmissionBudgetCache<RawSpanKey, Arc<InterpretedPage>>;

    fn deref(&self) -> &Self::Target {
        &self.main
    }
}

impl std::ops::DerefMut for PagePassCaches {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.main
    }
}

impl PdfDocument {
    /// Count `event` while the page passes run; a read outside them is not counted.
    pub(super) fn note_page_pass(&self, event: PagePassEvent) {
        let stats = self
            .raw_page_spans_cache
            .lock_or_recover()
            .as_ref()
            .map(|caches| Arc::clone(caches.stats()));
        if let Some(stats) = stats {
            stats.note(event);
        }
    }

    /// How the reads of the running page passes were served so far; all zero outside them.
    #[doc(hidden)]
    pub fn page_pass_stats(&self) -> PagePassStatsSnapshot {
        self.raw_page_spans_cache
            .lock_or_recover()
            .as_ref()
            .map(|caches| caches.stats().snapshot())
            .unwrap_or_default()
    }
}
