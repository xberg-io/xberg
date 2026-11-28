//! The caches that live between `begin_page_passes` and `release_page_caches`.

use super::PdfDocument;
use super::extract_api::{InterpretedPage, RawSpanKey};
use super::page_artifact_digest::{PAGE_ARTIFACT_DIGEST_MAX_BYTES, PageArtifactDigest};
use super::page_pass_stats::{PagePassEvent, PagePassStats, PagePassStatsSnapshot};
use crate::cache::{AdmissionBudgetCache, MutexExt as _, RecentBudgetCache};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Everything kept for the page passes of one extraction. Dropped as a whole by
/// `release_page_caches`; [`Self::clear`] empties every part when what a page decodes to changes.
pub(super) struct PagePassCaches {
    main: AdmissionBudgetCache<RawSpanKey, Arc<InterpretedPage>>,
    /// The latest interpretations `main` refused, so the reads that follow a page's first one
    /// find it while the passes move on to the next pages.
    recent: RecentBudgetCache<RawSpanKey, Arc<InterpretedPage>>,
    /// What the running-artifact sweep needs of each page the main cache does not hold.
    digests: HashMap<usize, Arc<PageArtifactDigest>>,
    digest_bytes: usize,
    digests_enabled: bool,
    /// Whether the running-artifact sweep is declared to run after the reads still to come. A
    /// digest is built only then: without a later sweep nothing replays it.
    sweep_expected: bool,
    stats: Arc<PagePassStats>,
    /// Replaced by every clear. A read stores what it interpreted only under the generation it
    /// started in: one that started before a clear read under the settings the clear retired.
    generation: u64,
}

/// Source of [`PagePassCaches`] generations: each set of caches and each clear of one takes a value
/// no other has had, so a read never matches caches it did not start under.
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(0);

fn next_generation() -> u64 {
    NEXT_GENERATION.fetch_add(1, Ordering::Relaxed)
}

/// Where a read of a page was found.
pub(super) enum PageLookup {
    Main(Arc<InterpretedPage>),
    Recent(Arc<InterpretedPage>),
    /// An entry exists but does not serve the read.
    Variant,
    Absent,
}

/// Entries the recent cache holds per worker thread, plus a few for the threads' in-flight pages
/// and the page just before them. A worker reads one page's several passes before the next.
const RECENT_ENTRIES_PER_THREAD: usize = 2;
const RECENT_ENTRIES_SPARE: usize = 2;

impl PagePassCaches {
    /// Caches with a main budget of `main_budget_bytes`, and a recent cache of at most
    /// `recent_bytes` whose entry count follows the machine's parallelism. `begin_page_passes`
    /// gives both the same budget, so the page-pass cache never exceeds twice that budget plus
    /// the 1 MiB of digests.
    pub(super) fn new(main_budget_bytes: usize, recent_bytes: usize) -> Self {
        let threads = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
        Self {
            main: AdmissionBudgetCache::new(main_budget_bytes),
            recent: RecentBudgetCache::new(RECENT_ENTRIES_PER_THREAD * threads + RECENT_ENTRIES_SPARE, recent_bytes),
            digests: HashMap::new(),
            digest_bytes: 0,
            digests_enabled: true,
            sweep_expected: false,
            stats: Arc::new(PagePassStats::default()),
            generation: next_generation(),
        }
    }

    /// Keep no page digests, so the running-artifact sweep reads every page it needs.
    #[cfg(test)]
    pub(super) fn without_digests(mut self) -> Self {
        self.digests_enabled = false;
        self
    }

    /// Replace the recent cache with one of `entries` entries and `bytes` bytes.
    #[cfg(test)]
    pub(super) fn with_recent_capacity(mut self, entries: usize, bytes: usize) -> Self {
        self.recent = RecentBudgetCache::new(entries, bytes);
        self
    }

    /// Hold no recent entries, so every read the main budget refuses interprets the page again.
    #[cfg(test)]
    pub(super) fn without_recent(self) -> Self {
        self.with_recent_capacity(0, 0)
    }

    pub(super) fn clear(&mut self) {
        self.main.clear();
        self.recent.clear();
        self.digests.clear();
        self.digest_bytes = 0;
        self.generation = next_generation();
    }

    /// The generation a read that starts now interprets under.
    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether a read that started under `generation` may still store what it interpreted: it
    /// started under these caches and no clear ran since.
    fn is_current(&self, generation: Option<u64>) -> bool {
        generation == Some(self.generation)
    }

    /// Store `page` in the main cache as [`AdmissionBudgetCache::insert`] does, unless the read
    /// that interpreted it started under another generation.
    pub(super) fn insert_main(
        &mut self,
        generation: Option<u64>,
        key: RawSpanKey,
        page: Arc<InterpretedPage>,
        bytes: usize,
    ) -> bool {
        self.is_current(generation) && self.main.insert(key, page, bytes)
    }

    /// Keep digests of the pages read from now on, for a sweep that runs after those reads.
    pub(super) fn expect_sweep(&mut self) {
        self.sweep_expected = true;
    }

    /// The sweep started: the pages it reads itself would leave digests nothing replays.
    pub(super) fn sweep_started(&mut self) {
        self.sweep_expected = false;
    }

    /// Whether a flattened interpretation of `page_index` read under `key` should leave a digest:
    /// a sweep is expected, none exists, there is room, and the main cache will not serve the
    /// page's later reads.
    pub(super) fn wants_digest(&self, page_index: usize, key: &RawSpanKey) -> bool {
        self.digests_enabled
            && self.sweep_expected
            && self.digest_bytes < PAGE_ARTIFACT_DIGEST_MAX_BYTES
            && !self.digests.contains_key(&page_index)
            && self.main.get(key).is_none()
    }

    pub(super) fn insert_digest(
        &mut self,
        generation: Option<u64>,
        page_index: usize,
        digest: Arc<PageArtifactDigest>,
        bytes: usize,
    ) {
        if self.is_current(generation)
            && self.digest_bytes + bytes <= PAGE_ARTIFACT_DIGEST_MAX_BYTES
            && !self.digests.contains_key(&page_index)
        {
            self.digest_bytes += bytes;
            self.digests.insert(page_index, digest);
        }
    }

    pub(super) fn digest(&self, page_index: usize) -> Option<Arc<PageArtifactDigest>> {
        self.digests.get(&page_index).cloned()
    }

    /// The entry a read with or without CMSY capture is served from: the main cache first, then
    /// the recent one.
    pub(super) fn lookup(&self, key: &RawSpanKey, capture_cmsy: bool) -> PageLookup {
        let main = self.main.get(key);
        if let Some(page) = main.filter(|page| page.serves(capture_cmsy)) {
            return PageLookup::Main(Arc::clone(page));
        }
        let recent = self.recent.get(key);
        if let Some(page) = recent.filter(|page| page.serves(capture_cmsy)) {
            PageLookup::Recent(Arc::clone(page))
        } else if main.is_some() || recent.is_some() {
            PageLookup::Variant
        } else {
            PageLookup::Absent
        }
    }

    pub(super) fn stats(&self) -> &Arc<PagePassStats> {
        &self.stats
    }

    /// Log how the reads of the passes were served and what the recent pages and digests held.
    pub(super) fn log_summary(&self, pages: Option<usize>) {
        self.stats
            .log_summary(pages, self.recent.len(), self.recent.used_bytes(), self.digest_bytes);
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
    /// Count `event` while the page passes run; a read outside them is not counted. Reads that
    /// already hold the stats count them directly.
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

impl InterpretedPage {
    /// This interpretation's spans and effects without the geometry pairing, for a cache entry:
    /// exact-capacity copies of the spans and witnesses, as the main cache stores.
    fn cache_copy(&self) -> Self {
        Self {
            spans: Arc::new(Vec::clone(&self.spans)),
            mc_actualtext: self.mc_actualtext.clone(),
            cmsy: self.cmsy.as_deref().map(|witnesses| Arc::new(witnesses.clone())),
            warnings: Arc::clone(&self.warnings),
            recovered: self.recovered,
            script_baselines: self.script_baselines.clone(),
            preserved: None,
        }
    }
}

impl PdfDocument {
    /// Keep `page`, which the main cache refused, among the recent entries when it fits their
    /// byte limit and the read that interpreted it started under `generation`. The first size
    /// check runs without walking the spans.
    pub(super) fn retain_recent(&self, key: RawSpanKey, page: &InterpretedPage, generation: Option<u64>) {
        let max_bytes = self
            .raw_page_spans_cache
            .lock_or_recover()
            .as_ref()
            .map_or(0, |caches| caches.recent.max_entry_bytes());
        if page.minimum_bytes() > max_bytes {
            return;
        }
        let bytes = page.estimated_bytes();
        if bytes > max_bytes {
            return;
        }
        let copy = Arc::new(page.cache_copy());
        if let Some(caches) = self.raw_page_spans_cache.lock_or_recover().as_mut()
            && caches.is_current(generation)
        {
            caches.recent.insert(key, copy, bytes);
        }
    }
}

#[cfg(test)]
impl PagePassCaches {
    /// Store `page` among the recent entries as an interpretation the main cache refused.
    pub(super) fn insert_recent(&mut self, key: RawSpanKey, page: InterpretedPage) {
        let bytes = page.estimated_bytes();
        self.recent.insert(key, Arc::new(page), bytes);
    }
}
