//! Counters of how page interpretations were served while the page passes run, summarised in
//! one debug event when the passes end.

use super::LOG_TARGET;
use std::sync::atomic::{AtomicU64, Ordering};

/// What happened to one read of a page's content while the page passes run.
#[derive(Clone, Copy)]
pub(super) enum PagePassEvent {
    /// The page's content stream was interpreted.
    Interpretation,
    /// A read was served from the page-pass cache.
    Hit,
    /// An interpretation the page-pass cache refused for lack of budget.
    BudgetMiss,
    /// A cached entry existed but did not serve the read (no CMSY witnesses).
    VariantMiss,
    /// A read that never consults the page-pass cache (layer, ink or non-painting filters).
    UncachedRead,
    /// A read served from the recent-pages cache.
    RecentHit,
    /// A read replaced by a stored digest of the page.
    DigestReplay,
}

#[derive(Default)]
pub(super) struct PagePassStats {
    interpretations: AtomicU64,
    hits: AtomicU64,
    budget_misses: AtomicU64,
    variant_misses: AtomicU64,
    uncached_reads: AtomicU64,
    recent_hits: AtomicU64,
    digest_replays: AtomicU64,
}

/// A copy of the counters at one moment.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PagePassStatsSnapshot {
    pub interpretations: u64,
    pub hits: u64,
    pub budget_misses: u64,
    pub variant_misses: u64,
    pub uncached_reads: u64,
    pub recent_hits: u64,
    pub digest_replays: u64,
}

impl PagePassStats {
    pub(super) fn note(&self, event: PagePassEvent) {
        let counter = match event {
            PagePassEvent::Interpretation => &self.interpretations,
            PagePassEvent::Hit => &self.hits,
            PagePassEvent::BudgetMiss => &self.budget_misses,
            PagePassEvent::VariantMiss => &self.variant_misses,
            PagePassEvent::UncachedRead => &self.uncached_reads,
            PagePassEvent::RecentHit => &self.recent_hits,
            PagePassEvent::DigestReplay => &self.digest_replays,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn snapshot(&self) -> PagePassStatsSnapshot {
        PagePassStatsSnapshot {
            interpretations: self.interpretations.load(Ordering::Relaxed),
            hits: self.hits.load(Ordering::Relaxed),
            budget_misses: self.budget_misses.load(Ordering::Relaxed),
            variant_misses: self.variant_misses.load(Ordering::Relaxed),
            uncached_reads: self.uncached_reads.load(Ordering::Relaxed),
            recent_hits: self.recent_hits.load(Ordering::Relaxed),
            digest_replays: self.digest_replays.load(Ordering::Relaxed),
        }
    }

    pub(super) fn log_summary(
        &self,
        pages: Option<usize>,
        recent_entries: usize,
        recent_bytes: usize,
        digest_bytes: usize,
    ) {
        let stats = self.snapshot();
        tracing::debug!(
            target: LOG_TARGET,
            pages,
            interpretations = stats.interpretations,
            hits = stats.hits,
            budget_misses = stats.budget_misses,
            variant_misses = stats.variant_misses,
            uncached_reads = stats.uncached_reads,
            recent_hits = stats.recent_hits,
            digest_replays = stats.digest_replays,
            recent_entries,
            recent_bytes,
            digest_bytes,
            "page passes finished"
        );
    }
}
