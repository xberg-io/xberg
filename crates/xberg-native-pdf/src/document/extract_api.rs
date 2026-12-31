//! Public per-page extraction surfaces for spans, chars, words, and lines.
//!
//! Split out of the parent's single 18,544-line `impl PdfDocument`, which made
//! `document.rs` 1.2 MiB and tripped the 500 KiB file-safety limit. A child module's
//! `impl` is the same inherent impl and sees the parent's private items unchanged. ~keep

use super::page_pass_cache::PageLookup;
use super::page_pass_stats::PagePassEvent;
use super::*;
use crate::content::walk::{ContentVisitor, ContentWalk, UnmatchedRestore};

const MAX_PAGE_CONTENT_BYTES: usize = crate::limits::DEFAULT_MAX_BYTES;
const MAX_PAGE_CONTENT_ITEMS: usize = 100_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum ScriptGeometry {
    Flatten,
    Preserve,
}

/// The text one page read keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextVisibility {
    /// All text, render modes 3 and 7 included. White text on no painted content follows
    /// [`PdfDocument::set_keep_white_text`].
    All,
    /// The text of [`Self::All`] less the text in render modes 3 and 7.
    Painting,
    /// The text in render modes 3 and 7 dropped and white text kept wherever it sits: the OCR
    /// bridge drops non-painting text itself and reads the rest as painted. ~keep
    PaintingAndWhite,
}

/// Most estimated bytes the page-pass cache holds, however large the document.
const PAGE_PASS_CACHE_MAX_BYTES: usize = 8 * 1024 * 1024;

/// Estimated cache bytes allowed per byte of the source file.
///
/// A span costs about 300 bytes with its strings and glyph widths and comes from
/// a show operator of a few dozen decoded content bytes; Flate-compressed content
/// is a fraction of that, and fonts take much of a small text PDF's file. 32 per
/// source byte keeps both script-geometry variants of every page of a typical
/// text PDF (a 6-page 41 KB file gets 1.3 MB) while a file's cache never
/// outgrows a small multiple of the file itself. ~keep
const PAGE_PASS_CACHE_BYTES_PER_SOURCE_BYTE: usize = 32;

/// Every input of an unfiltered default-config interpretation besides the page
/// itself, whose content and resources never change.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct RawSpanKey {
    pub(super) page_index: usize,
    pub(super) script_geometry: ScriptGeometry,
}

/// One interpretation of a page's content stream: the page, the extraction options, and how the
/// read is reported (`caller` names it in the trace span).
struct PageInterpretation {
    page_index: usize,
    config: crate::extractors::TextExtractionConfig,
    excluded_layers: crate::optional_content::ExcludedLayers,
    excluded_inks: HashSet<String>,
    script_geometry: ScriptGeometry,
    visibility: TextVisibility,
    capture_cmsy: bool,
    pair_geometries: bool,
    caller: &'static str,
}

/// What one content interpretation produced, including its effects on the
/// document, so a cached copy can reproduce them exactly. The page-pass cache,
/// the paired preserved entry and a [`RawPageSpans`] share the parts they only read.
pub(super) struct InterpretedPage {
    pub(super) spans: Arc<Vec<crate::layout::TextSpan>>,
    /// MCIDs whose in-stream `/ActualText` applied, or `None` when the page was
    /// skipped before the extractor ran and the per-page entry was left alone.
    pub(super) mc_actualtext: Option<Arc<HashSet<u32>>>,
    /// CMSY glyph witnesses, present when the extractor ran with capture on:
    /// on request, and for every preserved-geometry read while the page passes
    /// run. Capture only reads the span after it is built and touches no
    /// document state an uncaptured read would not, so the spans and the
    /// document effects are the same either way.
    pub(super) cmsy: Option<Arc<Vec<crate::layout::TextSpan>>>,
    /// Sorted starts of noncontiguous source folds, available for bounded flattened reads.
    pub(super) unordered_fold_sequences: Option<Vec<usize>>,
    /// Structured warnings the interpretation pushed into the document's sink.
    pub(super) warnings: Arc<Vec<crate::extractors::warnings::Warning>>,
    /// Recoveries the interpretation charged to the document.
    pub(super) recovered: crate::extractors::recovery_tally::RecoverySnapshot,
    /// `(origin x, font size, snapped baseline, raw baseline)` of each script span the read snapped onto its base.
    pub(super) script_baselines: Vec<(f32, f32, f32, f32)>,
    /// The preserved-geometry spans of a flattened read that finished both geometries from one
    /// content run; never kept in the cache.
    pub(super) preserved: Option<Vec<crate::layout::TextSpan>>,
}

impl InterpretedPage {
    fn skipped() -> Self {
        Self {
            spans: Arc::default(),
            mc_actualtext: None,
            cmsy: None,
            unordered_fold_sequences: None,
            warnings: Arc::default(),
            recovered: Default::default(),
            script_baselines: Vec::new(),
            preserved: None,
        }
    }

    /// Whether this result answers a request with or without CMSY capture.
    pub(super) fn serves(&self, capture_cmsy: bool) -> bool {
        !capture_cmsy || self.mc_actualtext.is_none() || self.cmsy.is_some()
    }

    /// A lower bound of [`Self::estimated_bytes`] read without walking the spans.
    pub(super) fn minimum_bytes(&self) -> usize {
        size_of::<Self>()
            + self.shared_block_bytes()
            + self.spans.len() * size_of::<crate::layout::TextSpan>()
            + self.source_order_bytes()
    }

    /// Every shared part is charged in full to each entry that holds it, so an entry
    /// sharing parts with another is overcounted, never undercounted.
    pub(super) fn estimated_bytes(&self) -> usize {
        size_of::<Self>()
            + self.shared_block_bytes()
            + estimated_span_bytes(&self.spans)
            + self.cmsy.as_deref().map_or(0, estimated_span_bytes)
            + self.source_order_bytes()
            + self
                .mc_actualtext
                .as_ref()
                .map_or(0, |set| set.capacity() * size_of::<u32>())
            + self.warnings.capacity() * size_of::<crate::extractors::warnings::Warning>()
            + self.script_baselines.capacity() * size_of::<(f32, f32, f32, f32)>()
            + self
                .warnings
                .iter()
                .map(|warning| warning.message.capacity())
                .sum::<usize>()
    }

    fn source_order_bytes(&self) -> usize {
        self.unordered_fold_sequences
            .as_ref()
            .map_or(0, |sequences| sequences.capacity() * size_of::<usize>())
    }

    /// The heap blocks of the shared parts: their reference counts and the collections themselves.
    fn shared_block_bytes(&self) -> usize {
        const fn arc_block<T>() -> usize {
            2 * size_of::<usize>() + size_of::<T>()
        }
        arc_block::<Vec<crate::layout::TextSpan>>() * (1 + usize::from(self.cmsy.is_some()))
            + self.mc_actualtext.as_ref().map_or(0, |_| arc_block::<HashSet<u32>>())
            + arc_block::<Vec<crate::extractors::warnings::Warning>>()
    }
}

/// One page's raw flattened-geometry spans read once for several orderings, with what the read
/// did to the document so each ordering after the first repeats it as another read would.
///
/// From [`PdfDocument::raw_page_spans_with_layers`]; ordered by [`PdfDocument::order_raw_page_spans`].
#[doc(hidden)]
pub struct RawPageSpans {
    page: usize,
    read: Arc<InterpretedPage>,
    /// Whether layers or inks were excluded: such a read bypasses the page-pass cache and
    /// records no script baselines.
    filtered: bool,
    /// Set by the first ordering; every later one replays the read's document effects.
    ordered: AtomicBool,
    /// Address of the document that read the page; ordering through another document would
    /// replay this read's effects into the wrong one.
    document: usize,
}

impl RawPageSpans {
    /// Zero-based index of the page read.
    pub fn page(&self) -> usize {
        self.page
    }

    /// The raw spans in content-stream order, before off-page spans are dropped.
    pub fn spans(&self) -> &[crate::layout::TextSpan] {
        &self.read.spans
    }
}

/// Estimated heap and inline bytes of a span vector, for byte-budgeted caches. A span's font name
/// is shared with every other span in that font, so it is not charged per span.
pub(super) fn estimated_span_bytes(spans: &Vec<crate::layout::TextSpan>) -> usize {
    spans.capacity() * size_of::<crate::layout::TextSpan>()
        + spans
            .iter()
            .map(|span| {
                span.text.capacity() + (span.char_widths.capacity() + span.char_x_offsets.capacity()) * size_of::<f32>()
            })
            .sum::<usize>()
}

/// The page-pass cache bytes a paired preserved entry of `page_index` may bring the cache to:
/// that page's pro-rata share of `budget`.
fn paired_preserved_share(budget: usize, page_index: usize, paired_pages: usize) -> usize {
    let share = budget as u128 * (page_index as u128 + 1) / paired_pages as u128;
    usize::try_from(share).unwrap_or(usize::MAX)
}

#[cfg(test)]
thread_local! {
    static PAGE_SPAN_INTERPRETATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PAIRED_FINISHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static AFTER_PAGE_PASS_INTERPRETATION: std::cell::Cell<Option<fn(&PdfDocument)>> =
        const { std::cell::Cell::new(None) };
    static AFTER_PAGE_CONTENT_DECODE: std::cell::Cell<Option<fn(&PdfDocument)>> =
        const { std::cell::Cell::new(None) };
}

/// Run `hook` on the document once the next cache-backed read on this thread has interpreted its
/// page and before it stores anything, as another thread acting during that read would.
#[cfg(test)]
pub(super) fn after_next_page_pass_interpretation(hook: fn(&PdfDocument)) {
    AFTER_PAGE_PASS_INTERPRETATION.with(|cell| cell.set(Some(hook)));
}

/// Run `hook` on the document once the next page-content read on this thread has decoded its
/// streams and before it stores them, as another thread authenticating during that read would.
#[cfg(test)]
pub(super) fn after_next_page_content_decode(hook: fn(&PdfDocument)) {
    AFTER_PAGE_CONTENT_DECODE.with(|cell| cell.set(Some(hook)));
}

/// Content interpretations for spans run on this thread so far.
#[cfg(test)]
pub(super) fn page_span_interpretations() -> usize {
    PAGE_SPAN_INTERPRETATIONS.with(std::cell::Cell::get)
}

/// Content interpretations on this thread so far that also finished the preserved geometry.
#[cfg(test)]
pub(super) fn paired_finishes() -> usize {
    PAIRED_FINISHES.with(std::cell::Cell::get)
}

/// Internal bridge: reorders `spans` with `order` as if each raised mark sat on the baseline of the
/// span it follows.
///
/// Preserved script geometry keeps a mark off its base line, so a row sort or column cut on it
/// lifts the mark out of its sentence. A mark that arrived ahead of the span it annotates is also
/// moved directly behind that span, because a single-column page keeps stream order and the row
/// sort would not correct it. `order` must only permute `spans`. Only `bbox.y` of a snapped mark
/// changes while it runs, and the raw value is put back afterwards, matched on the span's text, x,
/// snapped y, size and `sequence`, so `sequence` itself stays the content-stream order that the
/// ordering passes read.
#[doc(hidden)]
pub fn order_on_script_base_lines(
    spans: &mut Vec<crate::layout::TextSpan>,
    order: impl FnOnce(&mut Vec<crate::layout::TextSpan>),
) {
    use crate::extractors::text::{OrderingSpan, ordering_script_bases};
    use std::collections::{HashMap, HashSet};

    // A span's text completes its key; it is compared in place so that a lookup copies none. ~keep
    type Key = (u32, u32, usize, u32);
    fn key(span: &crate::layout::TextSpan) -> Key {
        (
            span.bbox.x.to_bits(),
            span.bbox.y.to_bits(),
            span.sequence,
            span.font_size.to_bits(),
        )
    }

    let snapshot: Vec<OrderingSpan<'_>> = spans
        .iter()
        .map(|span| {
            (
                span.text.as_str(),
                span.bbox.x,
                span.bbox.y,
                span.bbox.width,
                span.font_size,
            )
        })
        .collect();
    let snapped = ordering_script_bases(&snapshot);
    let mut raw_by_key: HashMap<Key, Vec<(String, Vec<f32>)>> = HashMap::new();
    for (span, base) in spans.iter_mut().zip(&snapped) {
        if let Some((base_y, _)) = base {
            let raw_y = span.bbox.y;
            span.bbox.y = *base_y;
            let same_key = raw_by_key.entry(key(span)).or_default();
            match same_key.iter().position(|(text, _)| *text == span.text) {
                Some(index) => same_key[index].1.push(raw_y),
                None => same_key.push((span.text.clone(), vec![raw_y])),
            }
        }
    }
    // Input order can arrive from a raw-baseline sort with a raised mark ahead of the span it
    // annotates. The ordering passes read the stream order, and a single-column page is not
    // re-sorted by them, so put a mark that precedes its base back behind it. ~keep
    let mut marks_by_base: HashMap<usize, Vec<usize>> = HashMap::new();
    for (mark, base) in snapped.iter().enumerate() {
        if let Some((_, base_index)) = base {
            marks_by_base.entry(*base_index).or_default().push(mark);
        }
    }
    // A cluster the stream split is rebuilt whole: its members that already follow the base are
    // part of the same run, and leaving them where they are puts a trailing glyph of the run on
    // the wrong side of one that arrived ahead of the base (`/t`, base, `1`). A member of a moved
    // mark travels with it, so a nested mark that follows its parent looks ahead of its own base
    // index yet still belongs to the cluster the parent is pulled into. ~keep
    let mut moved = HashSet::new();
    let mut rebuilt: HashMap<usize, Vec<usize>> = HashMap::new();
    for (&base, marks) in &marks_by_base {
        if marks.iter().all(|&mark| mark > base) {
            continue;
        }
        let mut members = Vec::new();
        let mut visited = HashSet::new();
        let mut pending = marks.clone();
        while let Some(mark) = pending.pop() {
            if visited.insert(mark) {
                members.push(mark);
                pending.extend(marks_by_base.get(&mark).into_iter().flatten().copied());
            }
        }
        members.sort_by(|&left, &right| spans[left].bbox.x.total_cmp(&spans[right].bbox.x));
        moved.extend(members.iter().copied());
        rebuilt.insert(base, members);
    }
    // A nested base inside a rebuilt cluster is already in its ancestor's member list.
    rebuilt.retain(|base, _| !moved.contains(base));
    if !moved.is_empty() {
        let mut ordered = Vec::with_capacity(spans.len());
        let mut pending: Vec<usize> = Vec::new();
        for index in 0..spans.len() {
            if moved.contains(&index) {
                continue;
            }
            pending.push(index);
            while let Some(index) = pending.pop() {
                ordered.push(spans[index].clone());
                if let Some(marks) = rebuilt.get(&index) {
                    pending.extend(marks.iter().rev());
                }
            }
        }
        *spans = ordered;
    }
    order(spans);
    if raw_by_key.is_empty() {
        return;
    }
    for span in spans.iter_mut() {
        if let Some(raw_y) = raw_by_key
            .get_mut(&key(span))
            .and_then(|same_key| same_key.iter_mut().find(|(text, _)| *text == span.text))
            .and_then(|(_, raws)| (!raws.is_empty()).then(|| raws.remove(0)))
        {
            span.bbox.y = raw_y;
        }
    }
}

/// Decompressed content streams per page, with the generation a read decoded under.
///
/// A read stores what it decoded only under the generation it started in: one that started before
/// `authenticate` cleared the cache may have decoded a pre-authentication stream. A single-stream
/// encrypted read fails as a whole, but `combine_content_array` skips a `/Contents` element it
/// cannot decode and returns the rest, so a read that straddles the clear would otherwise cache a
/// page missing its encrypted elements, and every later read of the page would serve it.
pub(crate) struct PageContentCache {
    entries: BoundedEntryCache<usize, Arc<Vec<u8>>>,
    generation: u64,
    unreadable: std::collections::BTreeSet<usize>,
}

/// Source of [`PageContentCache`] generations: every clear takes a value no other has had, so a
/// read never stores bytes decoded under the state the clear retired.
static NEXT_PAGE_CONTENT_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn next_page_content_generation() -> u64 {
    NEXT_PAGE_CONTENT_GENERATION.fetch_add(1, Ordering::Relaxed)
}

impl PageContentCache {
    /// Bounded by `max_bytes` of decompressed content as well as `max_entries`, so a document of
    /// large pages cannot hold the whole file decompressed.
    pub(crate) fn with_byte_budget(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: BoundedEntryCache::with_byte_budget(max_entries, max_bytes, |data: &Arc<Vec<u8>>| data.capacity()),
            generation: next_page_content_generation(),
            unreadable: Default::default(),
        }
    }

    /// The cached content of `page_index`, promoted to most recently used.
    fn get(&mut self, page_index: &usize) -> Option<&Arc<Vec<u8>>> {
        self.entries.get(page_index)
    }

    /// The generation a read that starts now decodes under.
    fn generation(&self) -> u64 {
        self.generation
    }

    /// Store `content` unless a clear ran since `generation`; taken under the same lock the clear
    /// takes, so the check and the insert cannot straddle it.
    fn insert_if_current(&mut self, page_index: usize, content: Arc<Vec<u8>>, generation: u64) {
        if generation == self.generation {
            self.entries.insert(page_index, content);
        }
    }

    /// Record a warning only for reads belonging to this cache generation.
    pub(super) fn note_unreadable(&mut self, page_index: usize, generation: u64) {
        if generation == self.generation {
            self.unreadable.insert(page_index);
        }
    }

    pub(super) fn unreadable_pages(&self) -> Vec<usize> {
        self.unreadable.iter().copied().collect()
    }

    /// Drop content and its warnings together, retiring outstanding reads.
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.unreadable.clear();
        self.generation = next_page_content_generation();
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

/// The `Do` operators of one content stream, read for the ink names of the Forms they paint.
struct FormInks<'a> {
    doc: &'a PdfDocument,
    parent_resources: &'a Object,
    xobjects: &'a std::collections::HashMap<String, Object>,
    out: &'a mut Vec<String>,
    visited: &'a mut std::collections::HashSet<crate::object::ObjectRef>,
    depth: u32,
    result: Result<()>,
}

impl FormInks<'_> {
    fn form(&mut self, name: &str) -> Result<()> {
        let doc = self.doc;
        let Some(xobj_entry) = self.xobjects.get(name) else {
            return Ok(());
        };
        let xobj_ref = xobj_entry.as_reference();
        // Cycle through indirect refs: silent skip. ~keep
        if let Some(r) = xobj_ref
            && !self.visited.insert(r)
        {
            return Ok(());
        }
        let Ok(xobj) = doc.resolve_borrowed(xobj_entry) else {
            return Ok(());
        };
        let (form_dict, form_stream) = match &*xobj {
            Object::Stream { dict, .. } => {
                if dict.get("Subtype").and_then(Object::as_name) != Some("Form") {
                    return Ok(());
                }
                let data = match xobj_ref {
                    Some(r) => doc.decode_stream_with_encryption(&xobj, r)?,
                    None => doc.decode_stream(&xobj)?,
                };
                (dict.clone(), data)
            }
            _ => return Ok(()),
        };

        // §8.10.1: form may override resources or inherit the parent's. ~keep
        let form_resources = match form_dict.get("Resources") {
            Some(res) => doc.resolve_borrowed(res)?,
            None => crate::document::ResolvedObject::Direct(self.parent_resources),
        };
        doc.collect_inks_from_resources(&form_resources, self.out)?;

        // Recurse into the form's own content stream looking for nested
        // `Do`. Malformed streams are tolerated — we want graceful
        // degradation in a discovery API, not a hard error. ~keep
        let Ok(form_ops) = crate::content::parser::parse_content_stream_for(&form_stream, doc.limits()) else {
            return Ok(());
        };
        doc.walk_form_xobject_tree_for_inks(&form_ops, &form_resources, self.out, self.visited, self.depth + 1)
    }
}

impl<'op> ContentVisitor<&'op crate::content::operators::Operator> for FormInks<'_> {
    type State = ();
    const UNMATCHED_RESTORE: UnmatchedRestore = UnmatchedRestore::Ignore;

    fn operator(&mut self, _state: &mut (), _depth: usize, operator: &'op crate::content::operators::Operator) -> bool {
        if let crate::content::operators::Operator::Do { name } = operator {
            self.result = self.form(name);
        }
        self.result.is_ok()
    }
}

impl PdfDocument {
    /// Internal helper: extract raw (unsorted) text spans from a page.
    ///
    /// This is the common extraction logic shared by `extract_spans`
    /// `extract_spans_with_reading_order`. Spans are returned without any
    /// sorting or erase-region filtering applied.
    pub(super) fn extract_spans_raw(&self, page_index: usize) -> Result<Vec<crate::layout::TextSpan>> {
        self.cached_page_spans(page_index, ScriptGeometry::Flatten, None)
    }

    /// [`Self::extract_spans_raw`], with the MC-scope /ActualText set the read
    /// recorded for the page (`None` when it left the entry alone), so a cache
    /// of results derived from these spans can replay it.
    pub(super) fn extract_spans_raw_with_mc_actualtext(
        &self,
        page_index: usize,
    ) -> Result<(Vec<crate::layout::TextSpan>, Option<HashSet<u32>>)> {
        self.cached_page_spans_with_mc_actualtext(page_index, ScriptGeometry::Flatten, None)
    }

    /// Keep each page's unfiltered span interpretations until
    /// [`Self::release_page_caches`], so the per-page passes of one extraction
    /// interpret a page once per script geometry instead of once per read.
    ///
    /// The cache holds at most an estimated `min(8 MiB, 32 x source bytes)`, and the
    /// recent-pages cache for pages past it holds at most the same again; a page past the main
    /// budget is interpreted on every read the recent cache does not serve.
    #[doc(hidden)]
    pub fn begin_page_passes(&self) {
        let budget = PAGE_PASS_CACHE_MAX_BYTES.min(
            self.source_bytes
                .len()
                .saturating_mul(PAGE_PASS_CACHE_BYTES_PER_SOURCE_BYTE),
        );
        tracing::debug!(target: LOG_TARGET, budget_bytes = budget, "page pass cache started");
        *self.raw_page_spans_cache.lock_or_recover() =
            Some(super::page_pass_cache::PagePassCaches::new(budget, budget));
        *self.painted_regions_cache.lock_or_recover() = Some(super::BoundedEntryCache::new(
            super::painted::PAINTED_REGIONS_CACHE_PAGES,
        ));
    }

    /// Announce that the running page passes will also read preserved script
    /// geometry, so each page's first flattened read finishes and caches both
    /// geometries from one content run instead of the preserved read running the
    /// page's content again. Lasts until [`Self::release_page_caches`].
    #[doc(hidden)]
    pub fn expect_preserved_script_geometry(&self) {
        self.paired_geometry_pages
            .store(self.page_count().unwrap_or(0), Ordering::Relaxed);
    }

    /// End the per-page passes: drop the page-pass cache and stop filling it,
    /// and empty the per-page span, character, content and script-baseline
    /// caches, so a document held past its extraction (OCR, rendering) keeps
    /// none of them alive. A later read records its page's baselines again.
    #[doc(hidden)]
    pub fn release_page_caches(&self) {
        let released = self.raw_page_spans_cache.lock_or_recover().take();
        if let Some(caches) = released {
            tracing::debug!(
                target: LOG_TARGET,
                entries = caches.len(),
                used_bytes = caches.used_bytes(),
                budget_bytes = caches.budget_bytes(),
                "page pass cache released"
            );
            caches.log_summary(self.page_count().ok());
        }
        self.paired_geometry_pages.store(0, Ordering::Relaxed);
        self.script_baselines.lock_or_recover().clear();
        *self.painted_regions_cache.lock_or_recover() = None;
        self.page_spans_cache.lock_or_recover().clear();
        self.page_chars_cache.lock_or_recover().clear();
        self.page_content_cache.lock_or_recover().clear();
    }

    /// Drop the decoded Form XObject streams that text interpretation shares between
    /// placements, once the passes that interpret page text are done.
    ///
    /// A later read decodes a Form again to the same bytes, so no result changes. Table ruling
    /// decodes the Forms it walks on its own and reads none of these, yet they stayed alive
    /// through it, where extraction's heap peaks.
    #[doc(hidden)]
    pub fn release_form_stream_cache(&self) {
        let mut streams = self.xobject_stream_cache.lock_or_recover();
        streams.clear();
        self.xobject_stream_cache_bytes.store(0, Ordering::Relaxed);
    }

    /// Drop completed per-page span results so the next read interprets the
    /// page content again, for tests of the caches below the page level.
    #[cfg(test)]
    pub(super) fn clear_completed_span_caches(&self) {
        self.page_spans_cache.lock_or_recover().clear();
        if let Some(cache) = self.raw_page_spans_cache.lock_or_recover().as_mut() {
            cache.clear();
        }
    }

    /// Unfiltered, default-config raw spans, served from `raw_page_spans_cache`
    /// after the first interpretation of the same page and options while the
    /// page passes run.
    ///
    /// A hit reproduces the interpretation's document effects: it rewrites the
    /// page's `mc_actualtext_mcids` entry, which a differently-filtered call may
    /// have replaced since, fills `cmsy` the same way, pushes the structured
    /// warnings the interpretation pushed (the sink collapses repeats as it did
    /// for them) and charges its recoveries again.
    fn cached_page_spans(
        &self,
        page_index: usize,
        script_geometry: ScriptGeometry,
        cmsy: Option<&mut Vec<crate::layout::TextSpan>>,
    ) -> Result<Vec<crate::layout::TextSpan>> {
        let page = self.cached_page_read(page_index, script_geometry, cmsy)?;
        Ok(match Arc::try_unwrap(page) {
            Ok(page) => Arc::unwrap_or_clone(page.spans),
            Err(page) => Vec::clone(&page.spans),
        })
    }

    fn cached_page_spans_with_mc_actualtext(
        &self,
        page_index: usize,
        script_geometry: ScriptGeometry,
        cmsy: Option<&mut Vec<crate::layout::TextSpan>>,
    ) -> Result<(Vec<crate::layout::TextSpan>, Option<HashSet<u32>>)> {
        let page = self.cached_page_read(page_index, script_geometry, cmsy)?;
        Ok(match Arc::try_unwrap(page) {
            Ok(page) => (
                Arc::unwrap_or_clone(page.spans),
                page.mc_actualtext.map(Arc::unwrap_or_clone),
            ),
            Err(page) => (Vec::clone(&page.spans), page.mc_actualtext.as_deref().cloned()),
        })
    }

    /// The read behind [`Self::cached_page_spans`], shared with the page-pass cache when it holds
    /// the page, so a caller that only reads the spans copies none of them.
    fn cached_page_read(
        &self,
        page_index: usize,
        script_geometry: ScriptGeometry,
        cmsy: Option<&mut Vec<crate::layout::TextSpan>>,
    ) -> Result<Arc<InterpretedPage>> {
        let key = RawSpanKey {
            page_index,
            script_geometry,
        };
        let capture_cmsy = cmsy.is_some();
        let (passes_running, lookup, stats, generation) = {
            let cache = self.raw_page_spans_cache.lock_or_recover();
            (
                cache.is_some(),
                cache.as_ref().map(|cache| cache.lookup(&key, capture_cmsy)),
                cache.as_ref().map(|cache| std::sync::Arc::clone(cache.stats())),
                cache.as_ref().map(super::page_pass_cache::PagePassCaches::generation),
            )
        };
        let note = |event: PagePassEvent| {
            if let Some(stats) = &stats {
                stats.note(event);
            }
        };
        let served = match lookup {
            Some(PageLookup::Main(page)) => Some((page, PagePassEvent::Hit, "hit")),
            Some(PageLookup::Recent(page)) => Some((page, PagePassEvent::RecentHit, "recent_hit")),
            Some(PageLookup::Variant) => {
                note(PagePassEvent::VariantMiss);
                None
            }
            Some(PageLookup::Absent) | None => None,
        };
        if let Some((page, event, outcome)) = served {
            note(event);
            tracing::trace!(
                target: LOG_TARGET,
                page_index,
                geometry = ?script_geometry,
                outcome,
                spans = page.spans.len(),
                "page pass read"
            );
            self.replay_read_effects(page_index, Some(script_geometry), &page);
            if let (Some(output), Some(witnesses)) = (cmsy, &page.cmsy) {
                output.clone_from(witnesses);
            }
            return Ok(page);
        }
        // A flattened read while preserved reads are expected finishes the preserved spans from
        // the same content run and caches them, unless that page is already cached. ~keep
        let paired_pages = self.paired_geometry_pages.load(Ordering::Relaxed);
        let expects_preserved = passes_running
            && script_geometry == ScriptGeometry::Flatten
            && paired_pages > 0
            && !self
                .raw_page_spans_cache
                .lock_or_recover()
                .as_ref()
                .is_some_and(|cache| {
                    cache
                        .get(&RawSpanKey {
                            page_index,
                            script_geometry: ScriptGeometry::Preserve,
                        })
                        .is_some()
                });
        let pair_geometries = expects_preserved && self.paired_preserved_entry_may_fit(page_index, paired_pages);
        // The markdown hierarchy asks for witnesses on preserved-geometry pages
        // a plain read already cached; capturing on the first read lets the
        // cached entry answer both instead of interpreting the page again. ~keep
        let capture =
            capture_cmsy || expects_preserved || (passes_running && script_geometry == ScriptGeometry::Preserve);
        let ((page, warnings), recovered) =
            crate::extractors::recovery_tally::capture_recoveries(self.recovery_counts(), || {
                crate::extractors::warnings::capture_pushes(&self.warning_sink, || {
                    self.interpret_page_spans(PageInterpretation {
                        page_index,
                        config: crate::extractors::TextExtractionConfig::default(),
                        excluded_layers: crate::optional_content::ExcludedLayers::new(),
                        excluded_inks: HashSet::new(),
                        script_geometry,
                        visibility: TextVisibility::All,
                        capture_cmsy: capture,
                        pair_geometries,
                        caller: "page_pass",
                    })
                })
            });
        let mut page = page?;
        #[cfg(test)]
        if let Some(hook) = AFTER_PAGE_PASS_INTERPRETATION.with(std::cell::Cell::take) {
            hook(self);
        }
        page.warnings = Arc::new(warnings);
        page.recovered = recovered;
        self.record_mc_actualtext(page_index, page.mc_actualtext.as_deref().cloned());
        self.record_script_baselines(page_index, script_geometry, &page.script_baselines);
        if let (Some(output), Some(witnesses)) = (cmsy, &page.cmsy) {
            output.clone_from(witnesses);
        }
        let preserved = page.preserved.take();
        let page = Arc::new(page);
        // The flattened entry is admitted first: the later passes read it more often. ~keep
        let admitted = self.retain_interpretation(key, &page, generation);
        tracing::trace!(
            target: LOG_TARGET,
            page_index,
            geometry = ?script_geometry,
            outcome = "interpreted",
            passes_running,
            paired = pair_geometries,
            spans = page.spans.len(),
            admitted = admitted.is_some(),
            estimated_bytes = admitted.unwrap_or_else(|| page.estimated_bytes()),
            "page pass read"
        );
        if let Some(preserved) = preserved {
            // The preserved read shares the content run, so it has the same document effects;
            // only the flattened read records script baselines. ~keep
            let preserved = InterpretedPage {
                spans: Arc::new(preserved),
                mc_actualtext: page.mc_actualtext.clone(),
                cmsy: page.cmsy.clone(),
                unordered_fold_sequences: None,
                warnings: page.warnings.clone(),
                recovered: page.recovered,
                script_baselines: Vec::new(),
                preserved: None,
            };
            let preserved_key = RawSpanKey {
                page_index,
                script_geometry: ScriptGeometry::Preserve,
            };
            // Paced to this page's share of the budget, so the flattened entries of the pages
            // still to come, which more passes read, keep the room they had without pairing. ~keep
            let paced = self.raw_page_spans_cache.lock_or_recover().as_ref().map_or(0, |cache| {
                paired_preserved_share(cache.budget_bytes(), page_index, paired_pages)
            });
            let preserved_bytes = self.admitted_bytes(&preserved_key, &preserved, paced);
            let spans = preserved.spans.len();
            // Walking the spans of a refused entry costs more than the read's own event, so it is
            // measured only when that event is recorded. `enabled!` takes no fields, so a layer
            // that filters on them can still drop the event after the walk. ~keep
            let estimated_bytes = match preserved_bytes {
                Some(bytes) => bytes,
                None if tracing::enabled!(target: LOG_TARGET, tracing::Level::TRACE) => preserved.estimated_bytes(),
                None => 0,
            };
            let admitted = match preserved_bytes {
                Some(bytes) => self
                    .raw_page_spans_cache
                    .lock_or_recover()
                    .as_mut()
                    .is_some_and(|cache| {
                        cache.insert_main(generation, preserved_key, std::sync::Arc::new(preserved), bytes)
                    }),
                None => false,
            };
            tracing::trace!(
                target: LOG_TARGET,
                page_index,
                geometry = ?ScriptGeometry::Preserve,
                outcome = "paired",
                spans,
                admitted,
                estimated_bytes,
                "page pass read"
            );
        }
        Ok(page)
    }

    /// Repeat the document effects `page`'s interpretation had, as a cache hit does: push its
    /// warnings (the sink collapses repeats as it did for them), charge its recoveries, and record
    /// its MC-scope /ActualText entry and, for `Some` geometry, its script baselines.
    fn replay_read_effects(&self, page_index: usize, script_geometry: Option<ScriptGeometry>, page: &InterpretedPage) {
        self.warning_sink.extend(page.warnings.iter().cloned());
        self.recovery_counts().charge(&page.recovered);
        self.record_mc_actualtext(page_index, page.mc_actualtext.as_deref().cloned());
        if let Some(script_geometry) = script_geometry {
            self.record_script_baselines(page_index, script_geometry, &page.script_baselines);
        }
    }

    /// Whether a paired read of `page_index` could still cache its preserved entry. Pairing
    /// finishes the preserved spans before the flattened entry is admitted, so this is a bound:
    /// after that admission the cache holds at least what it holds now less the page's own
    /// flattened entry, which the admission may replace, and a preserved entry adds at least
    /// [`InterpretedPage`] itself. A cache already past the page's paced share refuses the entry,
    /// and finishing it would only throw it away.
    fn paired_preserved_entry_may_fit(&self, page_index: usize, paired_pages: usize) -> bool {
        let guard = self.raw_page_spans_cache.lock_or_recover();
        let Some(cache) = guard.as_ref() else {
            return false;
        };
        let flattened = RawSpanKey {
            page_index,
            script_geometry: ScriptGeometry::Flatten,
        };
        let limit = paired_preserved_share(cache.budget_bytes(), page_index, paired_pages).min(cache.budget_bytes());
        cache
            .used_bytes_with(&flattened, 0)
            .saturating_add(size_of::<InterpretedPage>())
            <= limit
    }

    /// Share `page` with the page-pass cache when the passes run and its budget
    /// admits it, returning the estimated bytes it was stored with, or `None` when it was not
    /// stored. Nothing is stored for a read that started under another cache `generation`. The
    /// first admission check runs without walking the spans.
    fn retain_interpretation(&self, key: RawSpanKey, page: &InterpretedPage, generation: Option<u64>) -> Option<usize> {
        let Some(bytes) = self.admitted_bytes(&key, page, usize::MAX) else {
            self.note_page_pass(PagePassEvent::BudgetMiss);
            self.retain_recent(key, page, generation);
            return None;
        };
        // ~keep A fresh read's vectors and strings keep their growth slack; the caller consumes that
        // read, and the cache holds an exact-capacity copy instead, as many bytes fewer as the slack.
        let copy = InterpretedPage {
            spans: Arc::new(Vec::clone(&page.spans)),
            mc_actualtext: page.mc_actualtext.clone(),
            cmsy: page.cmsy.as_deref().map(|witnesses| Arc::new(witnesses.clone())),
            unordered_fold_sequences: page.unordered_fold_sequences.clone(),
            warnings: Arc::clone(&page.warnings),
            recovered: page.recovered,
            script_baselines: page.script_baselines.clone(),
            preserved: None,
        };
        let stored = self
            .raw_page_spans_cache
            .lock_or_recover()
            .as_mut()
            .is_some_and(|cache| cache.insert_main(generation, key, Arc::new(copy), bytes));
        stored.then_some(bytes)
    }

    /// The estimated bytes of `page` when the page-pass cache admits it under
    /// `key` with at most `limit` bytes in use afterwards, else `None`. The
    /// first check runs without walking the spans.
    fn admitted_bytes(&self, key: &RawSpanKey, page: &InterpretedPage, limit: usize) -> Option<usize> {
        let admits = |bytes: usize| {
            self.raw_page_spans_cache
                .lock_or_recover()
                .as_ref()
                .is_some_and(|cache| cache.admits(key, bytes) && cache.used_bytes_with(key, bytes) <= limit)
        };
        if !admits(page.minimum_bytes()) {
            return None;
        }
        let bytes = page.estimated_bytes();
        admits(bytes).then_some(bytes)
    }

    /// Internal helper: extract raw text spans using a specific extraction config.
    ///
    /// This allows callers to provide a [`TextExtractionConfig`] (optionally
    /// configured with an [`ExtractionProfile`]) to control TJ offset thresholds
    /// and word boundary detection during span extraction.
    fn extract_spans_raw_with_extraction_config(
        &self,
        page_index: usize,
        config: crate::extractors::TextExtractionConfig,
    ) -> Result<Vec<crate::layout::TextSpan>> {
        self.extract_spans_impl(
            page_index,
            config,
            crate::optional_content::ExcludedLayers::new(),
            HashSet::new(),
            ScriptGeometry::Flatten,
            TextVisibility::All,
        )
    }

    pub(super) fn extract_spans_raw_filtered(
        &self,
        page_index: usize,
        excluded_layers: HashSet<String>,
        excluded_inks: HashSet<String>,
    ) -> Result<Vec<crate::layout::TextSpan>> {
        self.extract_spans_impl(
            page_index,
            crate::extractors::TextExtractionConfig::default(),
            crate::optional_content::ExcludedLayers::from_names(excluded_layers),
            excluded_inks,
            ScriptGeometry::Flatten,
            TextVisibility::All,
        )
    }

    fn extract_spans_impl(
        &self,
        page_index: usize,
        config: crate::extractors::TextExtractionConfig,
        excluded_layers: crate::optional_content::ExcludedLayers,
        excluded_inks: HashSet<String>,
        script_geometry: ScriptGeometry,
        visibility: TextVisibility,
    ) -> Result<Vec<crate::layout::TextSpan>> {
        self.note_page_pass(PagePassEvent::UncachedRead);
        let page = self.interpret_page_spans(PageInterpretation {
            page_index,
            config,
            excluded_layers,
            excluded_inks,
            script_geometry,
            visibility,
            capture_cmsy: false,
            pair_geometries: false,
            caller: "uncached",
        })?;
        self.record_mc_actualtext(page_index, page.mc_actualtext.map(Arc::unwrap_or_clone));
        Ok(Arc::unwrap_or_clone(page.spans))
    }

    /// Store the MCIDs whose in-stream /ActualText applied during a page's
    /// extraction, so the struct-tree-scope applier honours MC-scope-wins
    /// precedence (§14.9.4). `None` leaves the page's entry alone.
    ///
    /// The per-page entry is REPLACED, not extended: every extraction is a
    /// self-contained per-page extraction and its own MC-scope detections must
    /// be authoritative. Accumulating would make stale results from an earlier
    /// filter-set leak into a later, differently-filtered call. ~keep
    pub(super) fn record_mc_actualtext(&self, page_index: usize, mc_set: Option<HashSet<u32>>) {
        let Some(mc_set) = mc_set else {
            return;
        };
        let mut guard = self.mc_actualtext_mcids.lock_or_recover();
        if mc_set.is_empty() {
            guard.remove(&page_index);
        } else {
            guard.insert(page_index, mc_set);
        }
    }

    /// Keep the raw script baselines of a page's last flattened-geometry read, replacing any
    /// earlier entry.
    fn record_script_baselines(
        &self,
        page_index: usize,
        script_geometry: ScriptGeometry,
        baselines: &[(f32, f32, f32, f32)],
    ) {
        if script_geometry != ScriptGeometry::Flatten {
            return;
        }
        let mut guard = self.script_baselines.lock_or_recover();
        if baselines.is_empty() {
            guard.remove(&page_index);
        } else {
            guard.insert(page_index, baselines.to_vec());
        }
    }

    /// `(origin x, font size, snapped baseline, raw baseline)` of each script span the page's last
    /// flattened-geometry read snapped onto its base's baseline: the script geometry that
    /// [`ScriptGeometry::Flatten`] spans no longer carry. Empty until such a read ran.
    #[doc(hidden)]
    pub fn flattened_script_baselines(&self, page_index: usize) -> Vec<(f32, f32, f32, f32)> {
        self.script_baselines
            .lock_or_recover()
            .get(&page_index)
            .cloned()
            .unwrap_or_default()
    }

    /// Interpret a page's content stream into raw spans. Uncached; the document
    /// effect it produces is returned in [`InterpretedPage`] for the caller to
    /// record. With `pair_geometries`, a [`ScriptGeometry::Flatten`] read also
    /// returns the page's preserved-geometry spans from the same content run.
    fn interpret_page_spans(&self, request: PageInterpretation) -> Result<InterpretedPage> {
        let PageInterpretation {
            page_index,
            config,
            excluded_layers,
            excluded_inks,
            script_geometry,
            visibility,
            capture_cmsy,
            pair_geometries,
            caller,
        } = request;
        #[cfg(test)]
        PAGE_SPAN_INTERPRETATIONS.with(|count| count.set(count.get() + 1));
        self.note_page_pass(PagePassEvent::Interpretation);
        let span = tracing::trace_span!(
            target: LOG_TARGET,
            "xberg_native_pdf::interpret_page",
            page_index,
            caller,
            geometry = ?script_geometry,
            filtered = !excluded_layers.is_empty() || !excluded_inks.is_empty(),
            paired = pair_geometries,
            visibility = ?visibility,
            spans = tracing::field::Empty,
        );
        let _entered = span.enter();
        if self.is_encrypted_unreadable() {
            crate::diagnostics::diag_warn!(target: LOG_TARGET, "PDF is encrypted and could not be decrypted; returning no spans");
            return Ok(InterpretedPage::skipped());
        }
        use crate::extractors::TextExtractor;

        let page = self.get_page_shared(page_index)?;
        let page_dict = page.as_dict().ok_or_else(|| Error::ParseError {
            offset: 0,
            reason: "Page is not a dictionary".to_string(),
        })?;

        if self.page_cannot_have_text(page_dict) {
            // A whole page discarded with no log line is why GH#1754 needed a downstream
            // consumer to find it. Both this guard and `may_contain_text` below drop every
            // span on the page, so both say which page and why. ~keep
            tracing::debug!(
                target: LOG_TARGET,
                page_index,
                reason = "no /Font resources and no Form XObjects",
                "skipping page text extraction"
            );
            return Ok(InterpretedPage::skipped());
        }

        let content_data = match self.get_page_content_shared(page_index) {
            Ok(data) => data,
            Err(error) => {
                crate::diagnostics::diag_warn!(
                    target: crate::LOG_TARGET_ROOT,
                    operation = "decode_page_content",
                    page_index,
                    error_code = error.telemetry_code(),
                    error_offset = ?error.telemetry_offset(),
                    "returning empty page content after decode failure"
                );
                return Ok(InterpretedPage::skipped());
            }
        };

        if !Self::may_contain_text(&content_data) {
            tracing::debug!(
                target: LOG_TARGET,
                page_index,
                content_bytes = content_data.len(),
                reason = "content stream has no BT and no Do operator",
                "skipping page text extraction"
            );
            return Ok(InterpretedPage::skipped());
        }

        let mut extractor = TextExtractor::with_config(config);
        extractor.preserve_script_baselines = matches!(script_geometry, ScriptGeometry::Preserve);
        if script_geometry == ScriptGeometry::Flatten && visibility == TextVisibility::All {
            extractor.unordered_fold_sequences = Some(Vec::new());
        }
        extractor.skip_nonpainting_text = visibility != TextVisibility::All;
        extractor.read_styles = self.reads_styles();
        if visibility != TextVisibility::PaintingAndWhite && !self.keeps_white_text() {
            extractor.invisible_text_page = Some(page_index);
        }
        // Stamp the page index so spans carry McidScope::Page(page_index)
        // by default; Form XObject Do invocations push their own scope
        // on top of the stack inside the extractor. ~keep ~keep
        extractor.set_page_index(page_index as u32);
        extractor.set_offpage_bounds(self.offpage_span_bounds(page_index));
        if !excluded_layers.is_empty() {
            extractor.set_excluded_layer_set(excluded_layers);
        }
        if !excluded_inks.is_empty() {
            extractor.set_excluded_inks(excluded_inks);
        }
        if let Some(resources) = page_dict.get("Resources") {
            extractor.set_resources(resources.clone());
            extractor.set_document(self);
            if let Err(error) = self.load_fonts(resources, &mut extractor) {
                crate::diagnostics::diag_warn!(
                    target: crate::LOG_TARGET_ROOT,
                    operation = "load_page_fonts",
                    page_index,
                    error_code = error.telemetry_code(),
                    error_offset = ?error.telemetry_offset(),
                    "using fallback font encoding"
                );
            }
        }

        if capture_cmsy {
            extractor.cmsy_witnesses = Some(Vec::new());
        }
        let (spans, preserved) = if pair_geometries && script_geometry == ScriptGeometry::Flatten {
            #[cfg(test)]
            PAIRED_FINISHES.with(|count| count.set(count.get() + 1));
            let (flattened, preserved) = extractor.extract_text_spans_in_both_script_geometries(&content_data)?;
            (flattened, Some(preserved))
        } else {
            (extractor.extract_text_spans(&content_data)?, None)
        };
        span.record("spans", spans.len());
        let cmsy = capture_cmsy.then(|| Arc::new(extractor.cmsy_witnesses.take().unwrap_or_default()));
        let unordered_fold_sequences = extractor.unordered_fold_sequences.take().map(|mut sequences| {
            sequences.sort_unstable();
            sequences.dedup();
            sequences
        });
        Ok(InterpretedPage {
            spans: Arc::new(spans),
            unordered_fold_sequences,
            mc_actualtext: Some(Arc::new(extractor.take_mc_actualtext_mcids())),
            cmsy,
            warnings: Arc::default(),
            recovered: Default::default(),
            script_baselines: std::mem::take(&mut extractor.raw_script_baselines),
            preserved,
        })
    }

    /// Internal Core bridge for text over a scanned picture. Render modes 3 and 7
    /// advance the text position but contribute no text to the returned page. ~keep
    #[doc(hidden)]
    pub fn extract_text_without_nonpainting_glyphs(&self, page_index: usize) -> Result<String> {
        let spans = self.extract_painting_and_white_spans(page_index)?;
        self.assemble_painting_text(page_index, spans)
    }

    /// Return the painting transcript and the positioned spans from the same extraction. ~keep
    #[doc(hidden)]
    pub fn extract_painting_text_and_spans(&self, page_index: usize) -> Result<(String, Vec<crate::layout::TextSpan>)> {
        let spans = self.extract_painting_and_white_spans(page_index)?;
        let text = self.assemble_painting_text(page_index, spans.clone())?;
        Ok((text, spans))
    }

    /// The spans of [`Self::extract_painting_text_and_spans`] without assembling the transcript. ~keep
    #[doc(hidden)]
    pub fn extract_painting_and_white_spans(&self, page_index: usize) -> Result<Vec<crate::layout::TextSpan>> {
        self.painting_spans(page_index, TextVisibility::PaintingAndWhite)
    }

    fn assemble_painting_text(&self, page_index: usize, spans: Vec<crate::layout::TextSpan>) -> Result<String> {
        let text = self.assemble_text_from_spans(page_index, spans, &Default::default(), &Default::default())?;
        Ok(Self::apply_mixed_rtl_line_pass(text))
    }

    /// The spans of [`Self::extract_spans`] less the text in render modes 3 and 7. White text
    /// follows the same rule in both reads, so the two differ only by the text that paints nothing.
    #[doc(hidden)]
    pub fn extract_painting_spans(&self, page_index: usize) -> Result<Vec<crate::layout::TextSpan>> {
        self.painting_spans(page_index, TextVisibility::Painting)
    }

    fn painting_spans(&self, page_index: usize, visibility: TextVisibility) -> Result<Vec<crate::layout::TextSpan>> {
        let spans = self.extract_spans_impl(
            page_index,
            crate::extractors::TextExtractionConfig::default(),
            crate::optional_content::ExcludedLayers::new(),
            HashSet::new(),
            ScriptGeometry::Flatten,
            visibility,
        )?;
        self.postprocess_spans(page_index, spans)
    }

    /// Reuse a conservative small-text density probe across planning and rendering.
    #[doc(hidden)]
    pub fn has_small_painted_text_for_ocr(&self) -> bool {
        self.small_painted_text_evidence(|| self.probe_small_painted_text())
    }

    fn small_painted_text_evidence(&self, probe: impl FnOnce() -> bool) -> bool {
        *self.small_painted_text.get_or_init(probe)
    }

    /// Extract text from a page, excluding content from specified layers and inks.
    ///
    /// Uses the same full text assembly pipeline as [`extract_text`](Self::extract_text)
    /// (structure-tree ordering, table detection, column detection), but with
    /// layer/ink-excluded spans removed before assembly.
    ///
    /// **Ink filtering note:** For DeviceN color spaces, text is suppressed if
    /// ANY ink in the DeviceN array matches an excluded ink name. Tint values
    /// are not evaluated — this is an all-or-nothing match.
    ///
    /// # Arguments
    ///
    /// * `page_index` - Zero-based page index
    /// * `excluded_layers` - OCG layer names to suppress (empty = no layer filtering)
    /// * `excluded_inks` - Separation/DeviceN ink names to suppress (empty = no ink filtering)
    pub fn extract_text_filtered(
        &self,
        page_index: usize,
        excluded_layers: HashSet<String>,
        excluded_inks: HashSet<String>,
    ) -> Result<String> {
        if excluded_layers.is_empty() && excluded_inks.is_empty() {
            return self.extract_text(page_index);
        }

        let spans = self.extract_spans_filtered(page_index, excluded_layers.clone(), excluded_inks)?;
        let options = crate::converters::ConversionOptions {
            extract_tables: true,
            ..Default::default()
        };
        self.assemble_text_from_spans(page_index, spans, &options, &excluded_layers)
    }

    /// Extract text from a region of a page with layer/ink filtering applied.
    ///
    /// Composes [`Self::extract_text_filtered`] with [`Self::extract_text_in_rect`]: spans
    /// are filtered by layer/ink first, then by region, then assembled via
    /// the full text pipeline (structure-tree ordering, table detection,
    /// column detection, whitespace + line breaks).
    pub fn extract_text_filtered_in_rect(
        &self,
        page_index: usize,
        excluded_layers: HashSet<String>,
        excluded_inks: HashSet<String>,
        region: crate::geometry::Rect,
        mode: crate::layout::RectFilterMode,
    ) -> Result<String> {
        let spans = if excluded_layers.is_empty() && excluded_inks.is_empty() {
            self.extract_spans(page_index)?
        } else {
            self.extract_spans_filtered(page_index, excluded_layers.clone(), excluded_inks)?
        };
        let options = crate::converters::ConversionOptions {
            extract_tables: true,
            include_region: Some((region, mode)),
            ..Default::default()
        };
        self.assemble_text_from_spans(page_index, spans, &options, &excluded_layers)
    }

    /// Geometric `ColumnAware` (XY-cut) span ordering. Shared by the
    /// `ColumnAware` and `Structure` reading-order branches (the latter uses it
    /// as its baseline and its tiebreak for unstructured spans).
    fn order_spans_column_aware(
        &self,
        spans: Vec<crate::layout::TextSpan>,
        page_index: usize,
    ) -> Result<Vec<crate::layout::TextSpan>> {
        use crate::pipeline::reading_order::{ReadingOrderContext as ROContext, ReadingOrderStrategy, XYCutStrategy};
        let strategy = XYCutStrategy::new();
        // The heading-run pre-pass needs the gutter to tell a heading opening
        // the other column apart from a second `Tj` segment of the same
        // heading line (GH#1757). This is the ordering that reaches the text
        // and markdown lenses, so leaving it `None` leaves the defect live
        // even when `postprocess_spans` has the gutter. ~keep
        let mut context = ROContext::new().with_page(page_index as u32);
        if let Some(gutter_x) = Self::detect_column_gutter(&spans) {
            context = context.with_column_gutter(gutter_x);
        }
        let ordered = strategy.apply(spans, &context)?;
        Ok(ordered.into_iter().map(|o| o.span).collect())
    }

    /// Extract text spans from a page using a specified reading order strategy.
    ///
    /// This method extracts text spans identically to [`extract_spans`](Self::extract_spans),
    /// then applies the chosen reading order strategy to sort them.
    ///
    /// # Arguments
    ///
    /// * `page_index` - Zero-based page index
    /// * `reading_order` - The reading order strategy to apply
    ///
    /// # Returns
    ///
    /// Vector of TextSpan objects sorted according to the chosen reading order.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use xberg_native_pdf::document::{PdfDocument, ReadingOrder};
    /// # fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut doc = PdfDocument::open("two_column.pdf")?;
    /// let spans = doc.extract_spans_with_reading_order(0, ReadingOrder::ColumnAware)?;
    /// for span in spans {
    ///     println!("{}", span.text);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn extract_spans_with_reading_order(
        &self,
        page_index: usize,
        reading_order: ReadingOrder,
    ) -> Result<Vec<crate::layout::TextSpan>> {
        self.extract_spans_filtered_with_reading_order(page_index, reading_order, HashSet::new(), HashSet::new())
    }

    /// Extract positioned spans in a reading order, excluding optional-content
    /// layers and/or Separation/DeviceN inks.
    ///
    /// This is [`extract_spans_with_reading_order`](Self::extract_spans_with_reading_order)
    /// and [`extract_text_filtered`](Self::extract_text_filtered) combined: the
    /// former cannot filter, and the latter returns assembled text rather than
    /// positioned spans. A consumer that lays spans out itself - an HTML/XML
    /// emitter placing each span at its own rectangle - needs both at once.
    ///
    /// The motivating case is render/extract parity. `render_page` honours the
    /// document's default configuration `/OCProperties/D`, but span extraction
    /// treats everything as visible unless the caller names layers (see the
    /// `optional_content` module note). Passing
    /// `optional_content::compute_default_off_ocgs(&doc)` as `excluded_layers`
    /// makes extraction agree with what the page actually displays - without it,
    /// a default-OFF layer holding a copy of the page contributes a SECOND copy
    /// of every word.
    ///
    /// Empty sets are exactly equivalent to the unfiltered call, so this is a
    /// superset of the existing API and costs nothing when no filtering is asked
    /// for.
    ///
    /// # Arguments
    ///
    /// * `page_index` - Zero-based page index
    /// * `reading_order` - The reading order strategy to apply
    /// * `excluded_layers` - OCG layer names to suppress (empty = no filtering)
    /// * `excluded_inks` - Separation/DeviceN ink names to suppress (empty = none)
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use xberg_native_pdf::document::{PdfDocument, ReadingOrder};
    /// # use xberg_native_pdf::optional_content;
    /// # fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let doc = PdfDocument::open("layered.pdf")?;
    /// // Agree with what the page displays: drop the default-off layers.
    /// let hidden = optional_content::compute_default_off_ocgs(&doc);
    /// let spans = doc.extract_spans_filtered_with_reading_order(
    ///     0,
    ///     ReadingOrder::ColumnAware,
    ///     hidden,
    ///     Default::default(),
    /// )?;
    /// for span in spans {
    ///     println!("{}", span.text);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// **Rotation is handled differently here than in [`Self::extract_spans`].**
    /// This function only reads the raw spans and drops the off-page ones as
    /// `drop_offpage_spans` does (see the comment in `order_extracted_spans`) and deliberately
    /// skips `postprocess_spans`, so `map_span_into_rotated_frame` never runs on
    /// this path and every returned span's `page_rotation_applied` is always
    /// `0`. Bboxes here stay in raw user space even on a `/Rotate`d page; the
    /// caller owns the upright transform. xberg's own extraction layer — the
    /// only caller of this function — already does this via `upright_origin`,
    /// which rotates by the span's own content-matrix angle. Making this path
    /// call `postprocess_spans` "for consistency" would be a regression, not a
    /// fix: `upright_origin` would then rotate a bbox `postprocess_spans` had
    /// already mapped into the displayed frame, double-transforming it into a
    /// third, wrong coordinate — this was worked out numerically, not assumed.
    pub fn extract_spans_filtered_with_reading_order(
        &self,
        page_index: usize,
        reading_order: ReadingOrder,
        excluded_layers: HashSet<String>,
        excluded_inks: HashSet<String>,
    ) -> Result<Vec<crate::layout::TextSpan>> {
        self.extract_spans_filtered_with_reading_order_with_layers(
            page_index,
            reading_order,
            crate::optional_content::ExcludedLayers::from_names(excluded_layers),
            excluded_inks,
        )
    }

    /// Like [`Self::extract_spans_filtered_with_reading_order`], with identity-aware layers.
    #[doc(hidden)]
    pub fn extract_spans_filtered_with_reading_order_with_layers(
        &self,
        page_index: usize,
        reading_order: ReadingOrder,
        excluded_layers: crate::optional_content::ExcludedLayers,
        excluded_inks: HashSet<String>,
    ) -> Result<Vec<crate::layout::TextSpan>> {
        let raw = self.raw_page_spans_with_layers(page_index, excluded_layers, excluded_inks)?;
        self.order_raw_page_spans(&raw, reading_order)
    }

    /// [`Self::raw_page_spans_with_layers`] with the excluded layers given by name.
    #[cfg(test)]
    pub(crate) fn raw_page_spans(
        &self,
        page_index: usize,
        excluded_layers: HashSet<String>,
        excluded_inks: HashSet<String>,
    ) -> Result<RawPageSpans> {
        self.raw_page_spans_with_layers(
            page_index,
            crate::optional_content::ExcludedLayers::from_names(excluded_layers),
            excluded_inks,
        )
    }

    /// The page's spans before reading order, with identity-aware optional-content and ink exclusions.
    ///
    /// These are the spans [`Self::extract_spans_filtered_with_reading_order_with_layers`] orders, read once
    /// so that [`Self::order_raw_page_spans`] can order them several ways without reading the page again.
    ///
    /// Empty sets read through the page-pass cache, as the unfiltered call does; any exclusion
    /// interprets the page with it. The read has the document effects that call's read has.
    ///
    /// # Errors
    /// Returns an error when the page, fonts or content cannot be decoded.
    #[doc(hidden)]
    pub fn raw_page_spans_with_layers(
        &self,
        page_index: usize,
        excluded_layers: crate::optional_content::ExcludedLayers,
        excluded_inks: HashSet<String>,
    ) -> Result<RawPageSpans> {
        let filtered = !excluded_layers.is_empty() || !excluded_inks.is_empty();
        let read = if filtered {
            self.note_page_pass(PagePassEvent::UncachedRead);
            // Captured only so that a later ordering can repeat them; the pushes and charges
            // still reach the document now. ~keep
            let ((page, warnings), recovered) =
                crate::extractors::recovery_tally::capture_recoveries(self.recovery_counts(), || {
                    crate::extractors::warnings::capture_pushes(&self.warning_sink, || {
                        self.interpret_page_spans(PageInterpretation {
                            page_index,
                            config: crate::extractors::TextExtractionConfig::default(),
                            excluded_layers,
                            excluded_inks,
                            script_geometry: ScriptGeometry::Flatten,
                            visibility: TextVisibility::All,
                            capture_cmsy: false,
                            pair_geometries: false,
                            caller: "raw_filtered",
                        })
                    })
                });
            let mut page = page?;
            page.warnings = Arc::new(warnings);
            page.recovered = recovered;
            self.record_mc_actualtext(page_index, page.mc_actualtext.as_deref().cloned());
            Arc::new(page)
        } else {
            self.cached_page_read(page_index, ScriptGeometry::Flatten, None)?
        };
        Ok(RawPageSpans {
            page: page_index,
            read,
            filtered,
            ordered: AtomicBool::new(false),
            document: std::ptr::from_ref(self) as usize,
        })
    }

    /// [`Self::extract_spans_filtered_with_reading_order`] over spans [`Self::raw_page_spans_with_layers`]
    /// read: equal to that call's result, and to its document effects when each ordering after
    /// the first stands for another read.
    ///
    /// Every ordering records the read's MC-scope /ActualText entry again, which a read of the
    /// page with other exclusions may have replaced since; every ordering after the first also
    /// pushes the read's warnings, charges its recoveries and records its script baselines again,
    /// as a cache hit does. Only the spans on the page are copied.
    ///
    /// # Errors
    /// Returns an error when an ordering pass fails.
    #[doc(hidden)]
    pub fn order_raw_page_spans(
        &self,
        raw: &RawPageSpans,
        reading_order: ReadingOrder,
    ) -> Result<Vec<crate::layout::TextSpan>> {
        debug_assert_eq!(
            raw.document,
            std::ptr::from_ref(self) as usize,
            "RawPageSpans ordered through a document other than the one that read it"
        );
        if raw.ordered.swap(true, Ordering::Relaxed) {
            tracing::trace!(
                target: LOG_TARGET,
                page_index = raw.page,
                outcome = "reordered",
                filtered = raw.filtered,
                "page pass read"
            );
            let script_geometry = (!raw.filtered).then_some(ScriptGeometry::Flatten);
            self.replay_read_effects(raw.page, script_geometry, &raw.read);
        } else {
            self.record_mc_actualtext(raw.page, raw.read.mc_actualtext.as_deref().cloned());
        }
        let spans = match self.offpage_span_bounds(raw.page) {
            Some(bounds) => raw
                .read
                .spans
                .iter()
                .filter(|span| span.overlaps(bounds))
                .cloned()
                .collect(),
            None => Vec::clone(&raw.read.spans),
        };
        self.order_onpage_spans(raw.page, reading_order, spans)
    }

    fn order_extracted_spans(
        &self,
        page_index: usize,
        reading_order: ReadingOrder,
        mut spans: Vec<crate::layout::TextSpan>,
    ) -> Result<Vec<crate::layout::TextSpan>> {
        // Drop text lying entirely off the MediaBox - a doc that reuses one big
        // Form XObject across pages relies on the `W n` clip to hide the off-page
        // portion, which the raw extractor does not honour. `extract_spans` applies
        // this via `postprocess_spans`; the reading-order path must too, or it
        // emits every page's worth of spans (measured: a stats report emitted a
        // chart's full hidden data table, ~5x the visible label count).
        //
        // This ports only the off-page filter out of `postprocess_spans`, not the
        // whole pipeline: the page-/Rotate mapping it also does (via
        // `map_span_into_rotated_frame`) is deliberately left out, so
        // `page_rotation_applied` stays 0 on every span this function returns.
        // See this function's doc comment above for why adding that mapping back
        // in would make results wrong, not just more consistent. ~keep
        self.drop_offpage_spans(page_index, &mut spans);
        self.order_onpage_spans(page_index, reading_order, spans)
    }

    /// Top-to-bottom ordering anchor: a short sideways label standing in the outer page margin
    /// aligns with the row it belongs to, while body text and figure labels keep their run
    /// baseline so their existing reading order is preserved.
    fn top_to_bottom_anchor(span: &crate::layout::TextSpan, page_width: f32) -> f32 {
        if span.wmode != 0 {
            return span.reading_order_y();
        }
        if span.rotation_degrees == 0.0 {
            return span.bbox.y;
        }
        let painted = span.page_bbox();
        let font = if span.font_size.is_finite() && span.font_size > 0.0 {
            span.font_size
        } else {
            painted.height
        };
        let in_side_margin = painted.x <= page_width * 0.1 || painted.right() >= page_width * 0.9;
        let short_label = painted.height <= font * 2.5 && painted.width <= font * 2.5;
        if in_side_margin && short_label {
            crate::layout::column_tail::page_vertical_anchor(span)
        } else {
            span.bbox.y
        }
    }

    /// [`Self::order_extracted_spans`] after off-page spans are dropped.
    fn order_onpage_spans(
        &self,
        page_index: usize,
        reading_order: ReadingOrder,
        spans: Vec<crate::layout::TextSpan>,
    ) -> Result<Vec<crate::layout::TextSpan>> {
        let mut spans = crate::layout::column_tail::coalesce_vertical_glyph_runs(spans);
        match reading_order {
            ReadingOrder::TopToBottom => {
                let page_width = self
                    .get_page_media_box(page_index)
                    .map(|(left, _, right, _)| right - left)
                    .unwrap_or(f32::INFINITY);
                crate::utils::sort_by_visual_rows_oriented(
                    &mut spans,
                    |span| Self::top_to_bottom_anchor(span, page_width),
                    |span| span.font_size.max(span.reading_order_height()),
                    |span| span.bbox.x,
                    |span| span.wmode != 0,
                    |span| !span.text.trim().is_empty(),
                );
            }
            ReadingOrder::ColumnAware => {
                spans = self.order_spans_column_aware(spans, page_index)?;
            }
            ReadingOrder::Structure => {
                // Geometric order is the baseline. The structure tree then fixes ONLY
                // the spans it can fix unambiguously: TABLE cells.
                //
                // A geometric XY-cut reads a wide table column-major and drops cells;
                // the structure tree's pre-order traversal gives the authoritative
                // row-major order (§14.8.2.3). But applying that traversal to the WHOLE
                // page also reorders flowing prose - where the tree's section order can
                // legitimately differ from visual order (it de-prioritises page
                // artifacts, for one) - which is a change, not an improvement. So table
                // content is reordered IN PLACE by structure rank while every non-table
                // span keeps its geometric position. ~keep
                let mut ordered = self.order_spans_column_aware(spans, page_index)?;
                if let Some(tree) = self.struct_tree_trustworthy() {
                    // The structure content carries the per-MCID `in_table` flag the
                    // mcid-order list does not. ~keep
                    let all_content = self.structure_content_for(&tree);
                    let content: &[crate::structure::OrderedContent] = all_content
                        .get(&(page_index as u32))
                        .map(Vec::as_slice)
                        .unwrap_or_default();

                    let page_scope = crate::structure::McidScope::Page(page_index as u32);
                    let mut table_rank: HashMap<(crate::structure::McidScope, u32), usize> = HashMap::new();
                    for (i, c) in content.iter().enumerate() {
                        if let (true, Some(m)) = (c.in_table, c.mcid) {
                            let scope = c.mcid_scope.clone().unwrap_or_else(|| page_scope.clone());
                            table_rank.entry((scope, m)).or_insert(i);
                        }
                    }

                    if !table_rank.is_empty() {
                        let key_of = |s: &crate::layout::TextSpan| {
                            s.mcid.and_then(|m| {
                                let scope = s.mcid_scope.clone().unwrap_or_else(|| page_scope.clone());
                                table_rank
                                    .get(&(scope, m))
                                    .or_else(|| table_rank.get(&(page_scope.clone(), m)))
                                    .copied()
                            })
                        };
                        let mut slots: Vec<usize> = Vec::new();
                        let mut cells: Vec<(usize, crate::layout::TextSpan)> = Vec::new();
                        for (idx, s) in ordered.iter().enumerate() {
                            if let Some(r) = key_of(s) {
                                slots.push(idx);
                                cells.push((r, s.clone()));
                            }
                        }
                        // Re-fill those exact slots with the cells in structure
                        // (row-major) order. Non-table spans never move. ~keep
                        cells.sort_by_key(|(r, _)| *r);
                        for (slot, (_, cell)) in slots.into_iter().zip(cells) {
                            ordered[slot] = cell;
                        }
                    }
                }
                spans = ordered;
            }
        }

        if reading_order == ReadingOrder::ColumnAware {
            reorder_ltr_key_value_rows(&mut spans);
        }

        let erase = self.erase_regions.lock_or_recover().get(&page_index).cloned();
        if let Some(regions) = erase {
            spans.retain(|span| !regions.iter().any(|r| r.intersects(&span.bbox)));
        }

        self.apply_actualtext_to_spans(page_index, &mut spans);

        Ok(spans)
    }

    /// Extract complete page text data in a single call.
    ///
    /// Returns a [`PageText`](crate::layout::text_block::PageText) containing spans in reading order, per-character
    /// data derived from those spans (using font-metric widths when available),
    /// and the page dimensions. Uses the default `TopToBottom` reading order.
    ///
    /// # Arguments
    ///
    /// * `page_index` - Zero-based page index
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use xberg_native_pdf::document::PdfDocument;
    /// # fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut doc = PdfDocument::open("example.pdf")?;
    /// let page_text = doc.extract_page_text(0)?;
    /// println!("Page {}x{} pt", page_text.page_width, page_text.page_height);
    /// println!("{} spans, {} chars", page_text.spans.len(), page_text.chars.len());
    /// # Ok(())
    /// # }
    /// ```
    pub fn extract_page_text(&self, page_index: usize) -> Result<crate::layout::PageText> {
        self.extract_page_text_with_options(page_index, ReadingOrder::default())
    }

    /// Extract a page as typed [`StructuredPage`](crate::structured::StructuredPage)
    /// regions.
    ///
    /// Returns the page's text grouped into
    /// [`StructuredRegion`](crate::structured::StructuredRegion)s — body blocks,
    /// headings, header/footer/page-number chrome, and marginal labels — in
    /// reading order, with a best-effort `column_index` for two-column bodies.
    ///
    /// Roles are derived from signals already attached to each span: `/Artifact`
    /// marked content (ISO 32000-1:2008 §14.8.2.2), structure-tree heading levels
    /// (§14.7.2), and span geometry (§14.8.2.3.1). A tagged PDF with a
    /// trustworthy `/StructTreeRoot` (see
    /// [`prefers_structure_reading_order`](Self::prefers_structure_reading_order))
    /// therefore yields tree-driven roles; untagged PDFs use the geometric /
    /// font-size fallbacks. This is an additive aggregation layer — it does not
    /// change any existing extraction output.
    ///
    /// # Arguments
    ///
    /// * `page_index` - Zero-based page index
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use xberg_native_pdf::document::PdfDocument;
    /// # fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut doc = PdfDocument::open("two_column.pdf")?;
    /// let page = doc.extract_structured(0)?;
    /// for region in &page.regions {
    ///     println!("{:?} col={:?}: {}", region.kind, region.column_index, region.text);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn extract_structured(&self, page_index: usize) -> Result<crate::structured::StructuredPage> {
        self.extract_structured_with_column_mode(page_index, crate::structured::ColumnMode::Auto)
    }

    /// Extract a page as [`StructuredPage`](crate::structured::StructuredPage)
    /// regions with an explicit column-detection
    /// [`ColumnMode`](crate::structured::ColumnMode) (Fix 3).
    ///
    /// `Auto` runs the geometric gutter heuristic (same as
    /// [`extract_structured`](Self::extract_structured)); `Two` forces a
    /// two-column split for layouts the conservative heuristic rejects (short,
    /// ragged reference-edition lines); `Single` suppresses column detection.
    /// The override applies to the geometric path only — ISO 32000-1:2008
    /// §14.8.2.3 leaves untagged reading order undefined — and never overrides a
    /// trustworthy structure tree.
    pub fn extract_structured_with_column_mode(
        &self,
        page_index: usize,
        column_mode: crate::structured::ColumnMode,
    ) -> Result<crate::structured::StructuredPage> {
        let page_text = self.extract_page_text(page_index)?;
        let struct_info = self.structured_mcid_info(page_index);
        Ok(crate::structured::build_structured_page_full(
            page_index,
            page_text.page_width,
            page_text.page_height,
            page_text.spans,
            column_mode,
            &struct_info,
        ))
    }

    /// Per-MCID structure facts for `extract_structured` (ISO 32000-1:2008
    /// §14.8.4): which MCIDs are `Lbl` labels and which logical `Sect`/`Art`
    /// section each belongs to. Empty for untagged or suspect-tagged PDFs, so
    /// the structured output is identical to the geometric path there. Section
    /// ids are document-stable (the same `Sect` element yields the same id on
    /// every page it spans), giving cross-page chapter continuity for free
    /// (§4/§5/§6).
    fn structured_mcid_info(&self, page_index: usize) -> crate::structured::McidStructInfo {
        let mut info = crate::structured::McidStructInfo::default();
        let Some(ref struct_tree) = self.struct_tree_trustworthy() else {
            return info;
        };
        if let Some(content) = self.structure_content_for(struct_tree).get(&(page_index as u32)) {
            for item in content {
                if let Some(mcid) = item.mcid {
                    if matches!(item.list_role, Some(crate::structure::ListRole::Lbl)) {
                        info.lbl.insert(mcid);
                    }
                    if let Some(sid) = item.section_id {
                        info.section.insert(mcid, sid as usize);
                    }
                }
            }
        }
        info
    }

    /// Extract complete page text data with a specific reading order.
    ///
    /// Like [`extract_page_text`](Self::extract_page_text) but allows choosing
    /// between `TopToBottom` and `ColumnAware` reading order.
    ///
    /// # Arguments
    ///
    /// * `page_index` - Zero-based page index
    /// * `reading_order` - Reading order strategy to apply
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use xberg_native_pdf::document::{PdfDocument, ReadingOrder};
    /// # fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut doc = PdfDocument::open("two_column.pdf")?;
    /// let page_text = doc.extract_page_text_with_options(0, ReadingOrder::ColumnAware)?;
    /// for span in &page_text.spans {
    ///     println!("{}", span.text);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn extract_page_text_with_options(
        &self,
        page_index: usize,
        reading_order: ReadingOrder,
    ) -> Result<crate::layout::PageText> {
        let mut page = self.extract_page_spans_with_options(page_index, reading_order)?;
        page.chars = page.spans.iter().flat_map(|s| s.to_chars()).collect();
        Ok(page)
    }

    /// [`Self::extract_page_text_with_options`] without the per-character list:
    /// `chars` is left empty and every other field is the same, for callers
    /// that read only the spans and the page size.
    ///
    /// # Errors
    /// Returns an error when the page, fonts or content cannot be decoded.
    #[doc(hidden)]
    pub fn extract_page_spans_with_options(
        &self,
        page_index: usize,
        reading_order: ReadingOrder,
    ) -> Result<crate::layout::PageText> {
        let spans = self.extract_spans_with_reading_order(page_index, reading_order)?;

        let media_box = self.get_page_media_box(page_index)?;

        Ok(crate::layout::PageText {
            spans,
            chars: Vec::new(),
            // GH#1653: MediaBox is (llx, lly, urx, ury); the page EXTENT is
            // (urx - llx, ury - lly), not the raw upper-right corner. A
            // non-zero-origin MediaBox (e.g. `[10 -100 622 692]`) previously
            // reported 622x692 instead of the true 612x792. ~keep
            page_width: media_box.2 - media_box.0,
            page_height: media_box.3 - media_box.1,
        })
    }

    /// Like [`Self::extract_page_spans_with_options`] with optional-content layers excluded and
    /// optional preserved script geometry / CMSY witnesses.
    ///
    /// Empty `excluded_layers` goes through the same cached read as
    /// [`Self::extract_page_spans_with_options`] / [`Self::extract_page_spans_with_cmsy_capture`].
    #[doc(hidden)]
    pub fn extract_page_spans_filtered_with_layers(
        &self,
        page_index: usize,
        reading_order: ReadingOrder,
        excluded_layers: crate::optional_content::ExcludedLayers,
        preserve_script_geometry: bool,
        witnesses: Option<&mut Vec<crate::layout::TextSpan>>,
    ) -> Result<crate::layout::PageText> {
        let geometry = if preserve_script_geometry {
            ScriptGeometry::Preserve
        } else {
            ScriptGeometry::Flatten
        };
        let page = self.filtered_page_span_read(page_index, excluded_layers, geometry, witnesses)?;
        self.ordered_filtered_page_text(page_index, reading_order, page)
    }

    /// The flattened table read and the sorted origins of its noncontiguous native span folds.
    /// A missing receipt gives no evidence that the origin sequence covers a span.
    #[doc(hidden)]
    pub fn extract_table_page_spans_with_source_order(
        &self,
        page_index: usize,
        reading_order: ReadingOrder,
        excluded_layers: crate::optional_content::ExcludedLayers,
    ) -> Result<(crate::layout::PageText, Option<Vec<usize>>)> {
        let page = self.filtered_page_span_read(page_index, excluded_layers, ScriptGeometry::Flatten, None)?;
        let unordered = page.unordered_fold_sequences.clone();
        let text = self.ordered_filtered_page_text(page_index, reading_order, page)?;
        Ok((text, unordered))
    }

    fn filtered_page_span_read(
        &self,
        page_index: usize,
        excluded_layers: crate::optional_content::ExcludedLayers,
        script_geometry: ScriptGeometry,
        witnesses: Option<&mut Vec<crate::layout::TextSpan>>,
    ) -> Result<Arc<InterpretedPage>> {
        let witnesses = witnesses.filter(|_| script_geometry == ScriptGeometry::Preserve);
        if excluded_layers.is_empty() {
            return self.cached_page_read(page_index, script_geometry, witnesses);
        }
        let page = self.interpret_page_spans(PageInterpretation {
            page_index,
            config: crate::extractors::TextExtractionConfig::default(),
            excluded_layers,
            excluded_inks: HashSet::new(),
            script_geometry,
            visibility: TextVisibility::All,
            capture_cmsy: witnesses.is_some(),
            pair_geometries: false,
            caller: "filtered_page_spans",
        })?;
        self.record_mc_actualtext(page_index, page.mc_actualtext.as_deref().cloned());
        if let (Some(output), Some(found)) = (witnesses, &page.cmsy) {
            output.clone_from(found);
        }
        Ok(Arc::new(page))
    }

    fn ordered_filtered_page_text(
        &self,
        page_index: usize,
        reading_order: ReadingOrder,
        page: Arc<InterpretedPage>,
    ) -> Result<crate::layout::PageText> {
        let spans = match Arc::try_unwrap(page) {
            Ok(page) => Arc::unwrap_or_clone(page.spans),
            Err(page) => Vec::clone(&page.spans),
        };
        let spans = self.order_extracted_spans(page_index, reading_order, spans)?;
        let media_box = self.get_page_media_box(page_index)?;
        Ok(crate::layout::PageText {
            spans,
            chars: Vec::new(),
            page_width: media_box.2 - media_box.0,
            page_height: media_box.3 - media_box.1,
        })
    }

    /// Extract positioned page spans while retaining script baselines.
    ///
    /// Reading order, clipping and erase filtering match
    /// [`Self::extract_page_text_with_options`]. Superscript baselines are
    /// restored after the extractor's sorting pass, before deduplication and
    /// merging, so structure consumers can retain script annotations. Explicit
    /// text rise remains in [`crate::layout::TextSpan::text_rise`].
    ///
    /// # Errors
    /// Returns an error when the page, fonts or content cannot be decoded.
    pub fn extract_page_text_with_script_geometry(
        &self,
        page_index: usize,
        reading_order: ReadingOrder,
    ) -> Result<crate::layout::PageText> {
        self.extract_page_text_with_cmsy_capture(page_index, reading_order, None)
    }

    /// Extract native page text and optionally capture source glyph witnesses from the same pass.
    #[doc(hidden)]
    pub fn extract_page_text_with_cmsy_capture(
        &self,
        page_index: usize,
        reading_order: ReadingOrder,
        witnesses: Option<&mut Vec<crate::layout::TextSpan>>,
    ) -> Result<crate::layout::PageText> {
        let mut page = self.extract_page_spans_with_cmsy_capture(page_index, reading_order, witnesses)?;
        page.chars = page.spans.iter().flat_map(|span| span.to_chars()).collect();
        Ok(page)
    }

    /// [`Self::extract_page_text_with_cmsy_capture`] without the per-character
    /// list: `chars` is left empty and every other field is the same.
    ///
    /// # Errors
    /// Returns an error when the page, fonts or content cannot be decoded.
    #[doc(hidden)]
    pub fn extract_page_spans_with_cmsy_capture(
        &self,
        page_index: usize,
        reading_order: ReadingOrder,
        witnesses: Option<&mut Vec<crate::layout::TextSpan>>,
    ) -> Result<crate::layout::PageText> {
        let spans = self.cached_page_spans(page_index, ScriptGeometry::Preserve, witnesses)?;
        let spans = self.order_extracted_spans(page_index, reading_order, spans)?;
        let media_box = self.get_page_media_box(page_index)?;
        Ok(crate::layout::PageText {
            spans,
            chars: Vec::new(),
            page_width: media_box.2 - media_box.0,
            page_height: media_box.3 - media_box.1,
        })
    }

    /// Extract text spans from a page with custom configuration.
    ///
    /// This method allows controlling span merging behavior through configuration,
    /// including adaptive threshold settings for improved extraction quality.
    ///
    /// Like [`Self::extract_spans`], this retains whole merged spans whose bounding
    /// boxes overlap the normalized page MediaBox expanded by 2 points. Partially
    /// overlapping spans are kept without clipping. Membership is tested in
    /// unrotated PDF coordinates. Configured spans retain extractor coordinates
    /// without the page rotation or other post-processing of `extract_spans`.
    ///
    /// # Arguments
    ///
    /// * `page_index` - Zero-based page index
    /// * `config` - SpanMergingConfig controlling extraction parameters
    ///
    /// # Returns
    ///
    /// A vector of TextSpan objects extracted from the page with applied configuration.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use xberg_native_pdf::document::PdfDocument;
    /// # use xberg_native_pdf::extractors::SpanMergingConfig;
    /// # fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut doc = PdfDocument::open("example.pdf")?;
    ///
    /// // Use adaptive threshold configuration
    /// let config = SpanMergingConfig::adaptive();
    /// let spans = doc.extract_spans_with_config(0, config)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn extract_spans_with_config(
        &self,
        page_index: usize,
        config: crate::extractors::SpanMergingConfig,
    ) -> Result<Vec<crate::layout::TextSpan>> {
        use crate::extractors::TextExtractor;

        let page = self.get_page_shared(page_index)?;
        let page_dict = page.as_dict().ok_or_else(|| Error::ParseError {
            offset: 0,
            reason: "Page is not a dictionary".to_string(),
        })?;

        // Fast pre-check: skip image-only pages before decompression ~keep
        if self.page_cannot_have_text(page_dict) {
            return Ok(Vec::new());
        }

        // Get content stream data — skip page on decode failure (Annex I) ~keep
        let content_data = match self.get_page_content_shared(page_index) {
            Ok(data) => data,
            Err(error) => {
                crate::diagnostics::diag_warn!(
                    target: crate::LOG_TARGET_ROOT,
                    operation = "decode_page_content",
                    page_index,
                    error_code = error.telemetry_code(),
                    error_offset = ?error.telemetry_offset(),
                    "returning empty page content after decode failure"
                );
                return Ok(Vec::new());
            }
        };

        // Early-out for pages with no text content (§9.4.3) ~keep
        if !Self::may_contain_text(&content_data) {
            return Ok(Vec::new());
        }

        let mut extractor = TextExtractor::new().with_merging_config(config);
        extractor.set_page_index(page_index as u32);
        extractor.set_offpage_bounds(self.offpage_span_bounds(page_index));

        if let Some(resources) = page_dict.get("Resources") {
            extractor.set_resources(resources.clone());
            extractor.set_document(self);

            if let Err(error) = self.load_fonts(resources, &mut extractor) {
                crate::diagnostics::diag_warn!(
                    target: crate::LOG_TARGET_ROOT,
                    operation = "load_page_fonts",
                    page_index,
                    error_code = error.telemetry_code(),
                    error_offset = ?error.telemetry_offset(),
                    "using fallback font encoding"
                );
            }
        }

        let mut spans = extractor.extract_text_spans(&content_data)?;
        self.drop_offpage_spans(page_index, &mut spans);
        Ok(spans)
    }

    /// List all Optional Content Group (OCG) layer names in the document.
    ///
    /// Reads `/OCProperties` from the document catalog and returns the `/Name`
    /// of each OCG dictionary listed in `/OCGs`. These names can be passed to
    /// `extract_text_filtered` / `extract_chars_filtered` via `excluded_layers`.
    ///
    /// Returns an empty vec if the document has no optional content.
    pub fn get_layers(&self) -> Result<Vec<String>> {
        let catalog = self.catalog()?;
        let catalog_dict = catalog
            .as_dict()
            .ok_or_else(|| Error::InvalidPdf("Catalog is not a dictionary".to_string()))?;

        let oc_props = match catalog_dict.get("OCProperties") {
            Some(obj) => {
                if let Some(r) = obj.as_reference() {
                    self.load_object(r)?
                } else {
                    obj.clone()
                }
            }
            None => return Ok(Vec::new()),
        };

        let oc_dict = match oc_props.as_dict() {
            Some(d) => d,
            None => return Ok(Vec::new()),
        };

        let ocgs_obj = match oc_dict.get("OCGs") {
            Some(obj) => {
                if let Some(r) = obj.as_reference() {
                    self.load_object(r)?
                } else {
                    obj.clone()
                }
            }
            None => return Ok(Vec::new()),
        };

        let ocgs_arr = match ocgs_obj.as_array() {
            Some(a) => a,
            None => return Ok(Vec::new()),
        };

        let mut names = Vec::new();
        for item in ocgs_arr {
            let ocg_obj = if let Some(r) = item.as_reference() {
                match self.load_object(r) {
                    Ok(o) => o,
                    Err(_) => continue,
                }
            } else {
                item.clone()
            };
            if let Some(d) = ocg_obj.as_dict() {
                if let Some(Object::Name(n)) = d.get("Name") {
                    names.push(n.clone());
                } else if let Some(Object::String(s)) = d.get("Name")
                    && let Ok(text) = String::from_utf8(s.clone())
                {
                    names.push(text);
                }
            }
        }
        Ok(names)
    }

    /// List ink / separation names used on a specific page.
    ///
    /// Scans the page's `/Resources /ColorSpace` dictionary for `/Separation`
    /// and `/DeviceN` color space definitions and returns their ink names.
    /// These names can be passed to `extract_text_filtered` /
    /// `extract_chars_filtered` via `excluded_inks`.
    ///
    /// **Note:** Only the page's own `/Resources` is walked. Spot inks
    /// declared inside a Form XObject's local `/Resources /ColorSpace`
    /// dictionary will not be enumerated — even though the renderer and
    /// extractor will still honor them at use time. Callers populating a
    /// UI picker from this list may miss XObject-local inks.
    ///
    /// For the full walk that follows `Do` operators into Form XObject
    /// resources, use [`Self::get_page_inks_deep`] — that is what the
    /// separation renderer uses to allocate plates.
    pub fn get_page_inks(&self, page_index: usize) -> Result<Vec<String>> {
        let page = self.get_page_shared(page_index)?;
        let page_dict = page.as_dict().ok_or_else(|| Error::ParseError {
            offset: 0,
            reason: "Page is not a dictionary".to_string(),
        })?;

        let Some(resources_entry) = page_dict.get("Resources") else {
            return Ok(Vec::new());
        };
        let resources = self.resolve_borrowed(resources_entry)?;

        let res_dict = match resources.as_dict() {
            Some(d) => d,
            None => return Ok(Vec::new()),
        };

        let Some(cs_entry) = res_dict.get("ColorSpace") else {
            return Ok(Vec::new());
        };
        let cs_obj = self.resolve_borrowed(cs_entry)?;

        let cs_dict = match cs_obj.as_dict() {
            Some(d) => d,
            None => return Ok(Vec::new()),
        };

        // Resolve any indirect references so the extractor sees inline
        // arrays. Mirrors the pre-existing per-entry resolve loop. ~keep
        let mut resolved: std::collections::HashMap<String, Object> =
            std::collections::HashMap::with_capacity(cs_dict.len());
        for (name, cs_def) in cs_dict.iter() {
            let v = if let Some(r) = cs_def.as_reference() {
                match self.load_object(r) {
                    Ok(o) => o,
                    Err(_) => continue,
                }
            } else {
                cs_def.clone()
            };
            resolved.insert(name.clone(), v);
        }

        let mut ink_names = Vec::new();
        extract_inks_from_color_space_dict(&resolved, Some(self), &mut ink_names);

        ink_names.sort();
        ink_names.dedup();
        Ok(ink_names)
    }

    /// List ink / separation names declared on a page **including** those
    /// declared inside Form XObjects reached through the page's content-stream
    /// `Do` operators.
    ///
    /// Walks the page's content stream looking for `Do` operators that invoke
    /// Form XObjects (§8.10), recurses into each form's `/Resources/ColorSpace`
    /// dictionary, and accumulates `/Separation` and `/DeviceN` ink names from
    /// every visited resource tree.
    ///
    /// **Cycle handling:** indirect XObject references are deduplicated by
    /// `ObjectRef`, and a cycle is silently terminated. Forms deeper than
    /// [`ResourceLimits::max_form_depth`](crate::ResourceLimits::max_form_depth)
    /// are not read.
    ///
    /// **Out of scope:** tiling / shading patterns (§8.7) and annotation
    /// appearance streams (§12.5.5) — both can declare their own colour
    /// spaces but the separation renderer does not paint into them, so
    /// surfacing their inks here would create plates that stay empty.
    pub fn get_page_inks_deep(&self, page_index: usize) -> Result<Vec<String>> {
        let _warnings = self.warning_scope();
        let resources = self.get_page_resources_shared(page_index)?;
        let content_data = self.get_page_content_shared(page_index)?;
        let operators = crate::content::parser::parse_content_stream_for(&content_data, self.limits())?;

        let mut ink_names: Vec<String> = Vec::new();
        let mut visited: std::collections::HashSet<crate::object::ObjectRef> = std::collections::HashSet::new();

        self.collect_inks_from_resources(&resources, &mut ink_names)?;
        self.walk_form_xobject_tree_for_inks(&operators, &resources, &mut ink_names, &mut visited, 0)?;
        // The walk skips a form it cannot parse, a cancelled parse included. ~keep
        self.limits().check_interrupt()?;

        ink_names.sort();
        ink_names.dedup();
        Ok(ink_names)
    }

    /// Append inks declared in `resources./ColorSpace` (resolving indirect
    /// references) to `out`. Internal helper for both
    /// [`Self::get_page_inks_deep`] and the recursive form walker.
    fn collect_inks_from_resources(&self, resources: &Object, out: &mut Vec<String>) -> Result<()> {
        let res_dict = match resources.as_dict() {
            Some(d) => d,
            None => return Ok(()),
        };
        let cs_obj = match res_dict.get("ColorSpace") {
            Some(obj) => self.resolve_borrowed(obj)?,
            None => return Ok(()),
        };
        let cs_dict_raw = match cs_obj.as_dict() {
            Some(d) => d,
            None => return Ok(()),
        };

        let mut resolved: std::collections::HashMap<String, Object> =
            std::collections::HashMap::with_capacity(cs_dict_raw.len());
        for (name, cs_def) in cs_dict_raw.iter() {
            let v = match cs_def.as_reference() {
                Some(r) => match self.load_object(r) {
                    Ok(o) => o,
                    Err(_) => continue,
                },
                None => cs_def.clone(),
            };
            resolved.insert(name.clone(), v);
        }
        extract_inks_from_color_space_dict(&resolved, Some(self), out);
        Ok(())
    }

    /// Recursive walker: for every `Operator::Do { name }` in `operators` that
    /// resolves to a Form XObject, scan that form's `/Resources/ColorSpace`
    /// and recurse into the form's own content stream.
    ///
    /// `visited` is keyed on the XObject's `ObjectRef` (indirect references
    /// only). Inline-stream forms cannot self-reference (no name to invoke);
    /// the depth limit is the backstop for any other malformed shape.
    fn walk_form_xobject_tree_for_inks(
        &self,
        operators: &[crate::content::operators::Operator],
        parent_resources: &Object,
        out: &mut Vec<String>,
        visited: &mut std::collections::HashSet<crate::object::ObjectRef>,
        depth: u32,
    ) -> Result<()> {
        if depth >= self.limits().max_form_depth {
            return Ok(());
        }
        let xobjects = match parent_resources.as_dict() {
            Some(rd) => match rd.get("XObject") {
                Some(o) => self.resolve_borrowed(o)?,
                None => return Ok(()),
            },
            None => return Ok(()),
        };
        let xobj_dict = match xobjects.as_dict() {
            Some(d) => d,
            None => return Ok(()),
        };

        let mut forms = FormInks {
            doc: self,
            parent_resources,
            xobjects: xobj_dict,
            out,
            visited,
            depth,
            result: Ok(()),
        };
        let mut walk = ContentWalk::new(());
        for operator in operators {
            if !walk.step(&mut forms, operator) {
                break;
            }
        }
        forms.result
    }

    /// Extract individual characters from a PDF page.
    ///
    /// This is a **low-level API** for character-level granularity. For most use cases,
    /// prefer [`Self::extract_spans`] which provides complete text strings as PDF defines them.
    ///
    /// Characters retain raw PDF coordinates, including characters entirely outside
    /// the page MediaBox. This API does not apply the span APIs' page-bounds filter
    /// or page rotation; use spans when page-bounded text is required.
    ///
    /// # Character-level extraction details:
    ///
    /// - Returns individual `TextChar` objects with position, font, and style information
    /// - Characters are sorted in reading order (top-to-bottom, left-to-right)
    /// - Overlapping characters (rendered multiple times for effects) are deduplicated
    /// - Useful for layout analysis, debugging, or custom text processing pipelines
    ///
    /// # Arguments
    ///
    /// * `page_index` - Page number (0-indexed)
    ///
    /// # Returns
    ///
    /// Vector of `TextChar` objects in reading order, or error if extraction fails
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use xberg_native_pdf::document::PdfDocument;
    /// # fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut doc = PdfDocument::open("document.pdf")?;
    /// let chars = doc.extract_chars(0)?;
    /// for ch in chars {
    ///     println!("'{}' at ({:.1}, {:.1}), font: {}",
    ///         ch.char, ch.bbox.x, ch.bbox.y, ch.font_name);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Performance Note
    ///
    /// Character extraction is typically 30-50% faster than span extraction
    /// because it skips the text grouping and merging logic.
    pub fn extract_chars(&self, page_index: usize) -> Result<Vec<crate::layout::TextChar>> {
        Ok((*self.cached_page_chars(page_index)?).clone())
    }

    /// Shared, cached character sequence for a page — identical to what
    /// [`Self::extract_chars`] returns, minus the clone. Only the unfiltered
    /// extraction is cached; the layer/ink-filtered variant is keyed on its
    /// filters and stays uncached. Internal Core bridge: core's table and
    /// script passes read a page's characters without copying them.
    #[doc(hidden)]
    pub fn cached_page_chars(&self, page_index: usize) -> Result<std::sync::Arc<Vec<crate::layout::TextChar>>> {
        if let Some(cached) = self.page_chars_cache.lock_or_recover().get(&page_index) {
            return Ok(std::sync::Arc::clone(cached));
        }
        let mut chars = self.extract_chars_impl(
            page_index,
            crate::optional_content::ExcludedLayers::new(),
            HashSet::new(),
        )?;
        // The cached page outlives the extractor's growth slack. ~keep
        chars.shrink_to_fit();
        let chars = std::sync::Arc::new(chars);
        self.page_chars_cache
            .lock_or_recover()
            .insert(page_index, std::sync::Arc::clone(&chars));
        Ok(chars)
    }

    /// Extract characters from a page, excluding content from specified layers and inks.
    ///
    /// # Arguments
    ///
    /// * `page_index` - Zero-based page index
    /// * `excluded_layers` - OCG layer names to suppress (empty = no layer filtering)
    /// * `excluded_inks` - Separation/DeviceN ink names to suppress (empty = no ink filtering)
    pub fn extract_chars_filtered(
        &self,
        page_index: usize,
        excluded_layers: HashSet<String>,
        excluded_inks: HashSet<String>,
    ) -> Result<Vec<crate::layout::TextChar>> {
        self.extract_chars_impl(
            page_index,
            crate::optional_content::ExcludedLayers::from_names(excluded_layers),
            excluded_inks,
        )
    }

    pub(crate) fn extract_chars_impl(
        &self,
        page_index: usize,
        excluded_layers: crate::optional_content::ExcludedLayers,
        excluded_inks: HashSet<String>,
    ) -> Result<Vec<crate::layout::TextChar>> {
        use crate::extractors::TextExtractor;

        let page = self.get_page_shared(page_index)?;
        let page_dict = page.as_dict().ok_or_else(|| Error::ParseError {
            offset: 0,
            reason: "Page is not a dictionary".to_string(),
        })?;

        let content_data = match self.get_page_content_shared(page_index) {
            Ok(data) => data,
            Err(error) => {
                crate::diagnostics::diag_warn!(
                    target: crate::LOG_TARGET_ROOT,
                    operation = "decode_page_content",
                    page_index,
                    error_code = error.telemetry_code(),
                    error_offset = ?error.telemetry_offset(),
                    "returning empty page content after decode failure"
                );
                return Ok(Vec::new());
            }
        };

        if !Self::may_contain_text(&content_data) {
            return Ok(Vec::new());
        }

        let mut extractor = TextExtractor::new();
        extractor.set_page_index(page_index as u32);
        // Drop the white glyphs the span layer drops, so table and script passes reading chars
        // see the page text extraction does. ~keep
        if !self.keeps_white_text() {
            extractor.invisible_text_page = Some(page_index);
        }
        if !excluded_layers.is_empty() {
            extractor.set_excluded_layer_set(excluded_layers);
        }
        if !excluded_inks.is_empty() {
            extractor.set_excluded_inks(excluded_inks);
        }

        if let Some(resources) = page_dict.get("Resources") {
            extractor.set_resources(resources.clone());
            extractor.set_document(self);
            if let Err(error) = self.load_fonts(resources, &mut extractor) {
                crate::diagnostics::diag_warn!(
                    target: crate::LOG_TARGET_ROOT,
                    operation = "load_page_fonts",
                    page_index,
                    error_code = error.telemetry_code(),
                    error_offset = ?error.telemetry_offset(),
                    "using fallback font encoding"
                );
            }
        }

        let mut chars = extractor.extract_owned(&content_data)?;

        chars.sort_by(|a, b| {
            let y_cmp = crate::utils::safe_float_cmp(b.bbox.y, a.bbox.y);
            if y_cmp != std::cmp::Ordering::Equal {
                return y_cmp;
            }
            crate::utils::safe_float_cmp(a.bbox.x, b.bbox.x)
        });

        Ok(chars)
    }

    /// Extract words from a page.
    ///
    /// Groups characters into words based on spatial proximity.
    /// Uses adaptive thresholds based on the document's font size and spacing.
    ///
    /// # Example
    ///
    /// ```ignore
    /// let words = doc.extract_words(0)?;
    /// for word in words {
    ///     println!("Word: {} at {:?}", word.text, word.bbox);
    /// }
    /// ```
    pub fn extract_words(&self, page_index: usize) -> Result<Vec<crate::layout::Word>> {
        self.extract_words_with_thresholds(page_index, None, None)
    }

    /// Extract words from a page with optional threshold and profile overrides.
    ///
    /// When `word_gap_threshold` is `None`, the adaptive threshold is computed
    /// automatically from page statistics (median character width × 0.3).
    /// Providing a value (in PDF points) overrides the adaptive computation,
    /// which is useful for tuning word segmentation on specific document types.
    ///
    /// When `profile` is provided, it controls how the underlying text spans are
    /// extracted from the PDF content stream (TJ offset thresholds, word margin
    /// ratios). This affects the raw character data before word clustering.
    pub fn extract_words_with_thresholds(
        &self,
        page_index: usize,
        word_gap_threshold: Option<f32>,
        profile: Option<crate::config::ExtractionProfile>,
    ) -> Result<Vec<crate::layout::Word>> {
        // Default: include /Artifact-tagged spans (matches pre-0.3.42
        // behavior). The spec-correct (§14.8.2.2.1) variant lives in
        // [`Self::extract_words_with_thresholds_no_artifacts`]. ~keep
        Ok(self
            .extract_words_inner(page_index, word_gap_threshold, profile, true)?
            .0)
    }

    /// Same as [`Self::extract_words_with_thresholds`] but drops spans tagged
    /// as `/Artifact` (running headers/footers, page numbers, watermarks;
    /// ISO 32000-1:2008 §14.8.2.2.1). The spec-correct variant.
    pub fn extract_words_with_thresholds_no_artifacts(
        &self,
        page_index: usize,
        word_gap_threshold: Option<f32>,
        profile: Option<crate::config::ExtractionProfile>,
    ) -> Result<Vec<crate::layout::Word>> {
        Ok(self
            .extract_words_inner(page_index, word_gap_threshold, profile, false)?
            .0)
    }

    pub(super) fn extract_words_inner(
        &self,
        page_index: usize,
        word_gap_threshold: Option<f32>,
        profile: Option<crate::config::ExtractionProfile>,
        include_artifacts: bool,
    ) -> Result<(Vec<crate::layout::Word>, Vec<bool>, Vec<bool>)> {
        // Span source. The default (no profile) flows through the canonical
        // `page_reading_order` helper: tagged → struct tree,
        // untagged → geometric top-to-bottom. The legacy profile path keeps
        // its previous XY-Cut + row-aware-sort behavior pending the planned
        // removal of `profile`. ~keep
        let spans: Vec<crate::layout::TextSpan> = match profile {
            Some(p) => {
                use crate::pipeline::reading_order::xycut::XYCutStrategy;
                let config = crate::extractors::TextExtractionConfig::new().with_profile(p);
                let mut s = self.extract_spans_raw_with_extraction_config(page_index, config)?;
                crate::layout::column_tail::sort_by_reading_order(
                    &mut s,
                    |span| span.reading_order_y(),
                    |span| span.bbox.x,
                    |span| span.wmode != 0,
                    |span| !span.text.trim().is_empty(),
                );
                if !include_artifacts {
                    s.retain(|span| span.artifact_type.is_none());
                }
                let erase = self.erase_regions.lock_or_recover().get(&page_index).cloned();
                if let Some(regions) = erase {
                    s.retain(|span| !regions.iter().any(|r| r.intersects(&span.bbox)));
                }
                let strategy = XYCutStrategy::new();
                let column_gutter = Self::detect_column_gutter(&s);
                strategy
                    .partition_region(&s, column_gutter)
                    .into_iter()
                    .flatten()
                    .collect()
            }
            None => {
                let ordered = if include_artifacts {
                    crate::pipeline::page_reading_order(self, page_index)?
                } else {
                    crate::pipeline::page_reading_order_no_artifacts(self, page_index)?
                };
                ordered.into_iter().map(|os| os.span).collect()
            }
        };
        let media_box = self.get_page_media_box(page_index).unwrap_or((0.0, 0.0, 612.0, 792.0));
        let page_bbox = crate::geometry::Rect::new(media_box.0, media_box.1, media_box.2, media_box.3);
        Self::assemble_positioned_words(&spans, page_bbox, word_gap_threshold)
    }

    /// Internal Core bridge for word boundaries in a filtered set of positioned spans. ~keep
    #[doc(hidden)]
    pub fn assemble_positioned_words(
        spans: &[crate::layout::TextSpan],
        page_bbox: crate::geometry::Rect,
        word_gap_threshold: Option<f32>,
    ) -> Result<(Vec<crate::layout::Word>, Vec<bool>, Vec<bool>)> {
        use crate::layout::{AdaptiveLayoutParams, DocumentProperties, Word, clustering};

        if spans.is_empty() {
            return Ok((Vec::new(), Vec::new(), Vec::new()));
        }

        // Materialize each span's chars ONCE (to_chars allocates + decodes); the
        // word-clustering loop below reuses chars_per_span instead of calling
        // to_chars a second time per span. Byte-identical, halves to_chars work. ~keep
        let mut all_chars: Vec<_> = Vec::with_capacity(spans.iter().map(|s| s.text.chars().count()).sum());
        let mut span_char_ranges: Vec<std::ops::Range<usize>> = Vec::with_capacity(spans.len());
        for s in spans.iter() {
            let start = all_chars.len();
            all_chars.extend(s.to_chars());
            span_char_ranges.push(start..all_chars.len());
        }
        if all_chars.is_empty() {
            return Ok((Vec::new(), Vec::new(), Vec::new()));
        }
        let props = DocumentProperties::analyze(&all_chars, page_bbox).map_err(Error::LayoutAnalysis)?;
        let mut params = AdaptiveLayoutParams::from_properties(&props);

        if let Some(wgt) = word_gap_threshold {
            params.word_gap_threshold = wgt;
        }

        // Walk spans in canonical reading order, clustering chars within each span
        // into words. Since spans come pre-ordered, a flat iteration suffices —
        // no block-by-block partition is needed.
        //
        // Track word indices where the source span had split_boundary_before = true.
        // The post-processing merge must not cross these boundaries (table cells, columns). ~keep
        let mut split_boundary_word_indices: std::collections::HashSet<usize> = std::collections::HashSet::new();
        // Track word indices produced from spans drawn with a rotated text matrix
        // (rotation_degrees != 0 — figure/axis labels, rotated table headers,
        // vertical margin stamps). Such a run's glyphs advance along a rotated
        // axis, but the span bbox flattens them onto the x-axis (width = Σ glyph
        // advances, height = font). Its flattened bbox therefore overlaps
        // unrelated perpendicular columns, and the reading-order-adjacent word
        // merge below would fuse those columns into one giant token (a whole
        // rotated column returned as a 1000+ char "word"). Never merge
        // into or out of a rotated run. ~keep
        let mut rotated_word_indices: std::collections::HashSet<usize> = std::collections::HashSet::new();
        let mut words = Vec::new();
        // continues_prev[i]: the span-level merger joined word i to word i-1
        // with no word boundary — their glyphs are consecutive in one span
        // with not even a whitespace char between them, and only the
        // geometric clustering below re-split them. Kept parallel to
        // `words` through the merge loop; consumed by the table path, which
        // must not re-decide a join the merger already made from per-glyph
        // advance evidence. ~keep
        let mut continues_prev: Vec<bool> = Vec::new();
        // space_before[i]: word i's first glyph is immediately preceded in the
        // source span by a whitespace character. This is the producer's own word
        // boundary, and it outranks the geometric merge below: a space whose
        // glyphs happen to abut or overlap their neighbours (a tight Times face at
        // 7.83 pt in GH#1948) has a gap of zero or less, which the merge would
        // otherwise read as "one word" and fuse. Kept parallel to `words`,
        // surviving the merge loop, and consumed by the table path, which must
        // re-emit the source space even when the two words' boxes touch. ~keep
        let mut space_before: Vec<bool> = Vec::new();
        for (span_idx, span) in spans.iter().enumerate() {
            let span_chars = &all_chars[span_char_ranges[span_idx].clone()];
            if span_chars.is_empty() {
                continue;
            }

            // Group characters within THIS SPAN. Since PDF spans are often words or line fragments,
            // this is much safer than global character clustering. ~keep
            let clusters = clustering::cluster_chars_into_words(span_chars, params.word_gap_threshold);

            // Record split boundary: the first word created from this span is a hard
            // boundary when split_boundary_before = true (e.g. table cell boundary). ~keep
            let first_word_idx = words.len();
            let is_split_boundary = span.split_boundary_before;
            let is_rotated_run = span.rotation_degrees != 0.0;

            // Source-index interval of each word emitted for this span,
            // aligned to `words[first_word_idx..]`. Two words continue each
            // other exactly when the second's lowest source index directly
            // follows the first's highest — a dropped whitespace char (or a
            // glyph of another word) in between would occupy that index. ~keep
            let mut word_src_ranges: Vec<(usize, usize)> = Vec::new();
            // Whether a word's first glyph is preceded by source whitespace; see
            // `space_before`. Read from the span's own character stream so the
            // marker reflects source order even when the clustering below visited
            // the glyphs in a different (x-sorted) order. ~keep
            let preceded_by_space = |lo: usize| {
                lo > 0 && {
                    let prev = span_chars[lo - 1].char;
                    prev.is_whitespace() || prev == '\n' || prev == '\r'
                }
            };
            for cluster_indices in clusters {
                let mut current_word_chars = Vec::new();
                let mut src_lo = usize::MAX;
                let mut src_hi = 0usize;
                for &ci in &cluster_indices {
                    let c = span_chars[ci].clone();
                    if c.char.is_whitespace() || c.char == '\n' || c.char == '\r' {
                        if !current_word_chars.is_empty() {
                            let mut word = Word::from_chars(std::mem::take(&mut current_word_chars));
                            word.sequence = span.sequence;
                            words.push(word);
                            continues_prev.push(false);
                            space_before.push(preceded_by_space(src_lo));
                            word_src_ranges.push((src_lo, src_hi));
                            src_lo = usize::MAX;
                            src_hi = 0;
                        }
                    } else {
                        current_word_chars.push(c);
                        src_lo = src_lo.min(ci);
                        src_hi = src_hi.max(ci);
                    }
                }
                if !current_word_chars.is_empty() {
                    let mut word = Word::from_chars(current_word_chars);
                    word.sequence = span.sequence;
                    words.push(word);
                    continues_prev.push(false);
                    space_before.push(preceded_by_space(src_lo));
                    word_src_ranges.push((src_lo, src_hi));
                }
            }
            // Rotated and vertical runs advance perpendicular to the line
            // axis the clustering assumes, so every glyph lands in its own
            // cluster and index adjacency would mark a whole column as one
            // continued word. Leave those unmarked; the rotated case is also
            // what the merge loop below skips.
            //
            // The mark is a source-order statement only. It deliberately
            // carries no geometric test: `to_chars` stamps the span's single
            // `bbox.y` onto every glyph it emits, so all words from one span
            // share a y and no same-line test can discriminate here. Geometry
            // is the consumer's job, where the real coordinates are in hand. ~keep
            if !is_rotated_run && span.wmode == 0 {
                for k in 1..word_src_ranges.len() {
                    let (_, prev_hi) = word_src_ranges[k - 1];
                    let (cur_lo, _) = word_src_ranges[k];
                    if cur_lo == prev_hi + 1 {
                        continues_prev[first_word_idx + k] = true;
                    }
                }
            }

            if is_split_boundary && words.len() > first_word_idx {
                split_boundary_word_indices.insert(first_word_idx);
            }
            if is_rotated_run {
                rotated_word_indices.extend(first_word_idx..words.len());
            }
        }

        // Post-processing: merge adjacent words whose spans abut or overlap on
        // the same line. PDFs (especially tagged CJK documents) sometimes encode
        // typographically-adjacent glyphs as separate marked-content runs, e.g.
        // "Q" and "（peu/d）" with a gap of -0.18 points. Without merging these
        // remain separate tokens and never match the ground-truth "Q（peu/d）". ~keep
        //
        // Merge condition: same line (y_diff ≤ 0.5 × max line height) AND
        // horizontal gap ≤ 0.15 × font_size (same threshold as should_insert_space).
        // Skip merge when the current word index is a split boundary.
        //
        // `gap` has no lower bound above, so a word that BACKTRACKS far behind
        // the previous word's origin also satisfies `gap ≤ 0.15 × font_size`
        // (a large negative number is always ≤ a small positive one). Displayed
        // math draws a fraction's denominator AFTER the relation sign that
        // follows the numerator (`dx/dt = …` → the `=` is emitted, then `dt`
        // starts ~2em further left at a small baseline offset) — this is the
        // exact geometry `assemble_text_from_spans`'s backtrack branch breaks
        // the line on, just reached here through word bboxes instead of span
        // bboxes. Left unguarded, this loop fuses the pair into `"=dt"`, and
        // because the merge is incremental (`prev` grows to the union bbox),
        // a chain of such backtracks collapses into one word spanning an
        // entire equation — the far worse case reported against `main`.
        // Mirror the emitter's guard: a word that starts at-or-left of the
        // previous word's ORIGIN (not just its end), with a real baseline
        // offset and an overlap far beyond ordinary kerning, is a backtrack,
        // not a same-line neighbour — never merge across it. Gated off for
        // RTL text, whose leftward flow is ordinary reading order. ~keep
        let mut merged: Vec<Word> = Vec::with_capacity(words.len());
        // RTL-ness of each entry in `merged`, carried alongside it. `looks_rtl`
        // scans a whole string, and `prev` below GROWS by `push_str` on every
        // merge — re-deriving it per iteration made a chain of k merges cost
        // O(k^2) characters, the same blow-up the backtrack guard above exists
        // to prevent. It is an `any()` over the chars, so
        // `looks_rtl(a + b) == looks_rtl(a) || looks_rtl(b)`: maintain it
        // incrementally instead. ~keep
        let mut merged_rtl: Vec<bool> = Vec::with_capacity(words.len());
        let mut merged_continues: Vec<bool> = Vec::with_capacity(words.len());
        let mut merged_space_before: Vec<bool> = Vec::with_capacity(words.len());
        let mut prev_rotated = false;
        for (idx, ((word, word_continues), word_space_before)) in
            words.into_iter().zip(continues_prev).zip(space_before).enumerate()
        {
            let cur_rotated = rotated_word_indices.contains(&idx);
            let word_rtl = crate::text::bidi::looks_rtl(&word.text);
            if !cur_rotated
                && !prev_rotated
                && !word_space_before
                && !split_boundary_word_indices.contains(&idx)
                && let Some(prev) = merged.last_mut()
            {
                let gap = word.bbox.x - (prev.bbox.x + prev.bbox.width);
                let y_diff = (word.bbox.y - prev.bbox.y).abs();
                let delta_x = word.bbox.x - prev.bbox.x;
                let line_h = prev.bbox.height.max(word.bbox.height);
                let font_size = prev.avg_font_size.max(word.avg_font_size).max(1.0);
                let not_rtl = !merged_rtl.last().copied().unwrap_or(false) && !word_rtl;
                // Disjoint ink wholly left of the preceding origin cannot continue an LTR word,
                // even when adjacent table values have sub-point baseline jitter. ~keep
                let is_disjoint_ltr_backtrack = word.bbox.right() < prev.bbox.x && not_rtl;
                let is_math_backtrack = y_diff > 1.0 && delta_x <= 0.5 && gap < -font_size && not_rtl;
                // A LINE WRAP can land at nearly the same y as the line
                // above it (some producers emit sub-1pt baseline drift
                // between consecutive lines, so `y_diff > 1.0` above
                // doesn't always hold), but it always resets x back
                // toward the page's left margin — an order of magnitude
                // further than any real same-line construct (ordinary
                // kerning is near 0; the math backtrack above is ~1-2em).
                // A multi-em backtrack this large can only be two
                // different lines, never a genuine adjacency — reject it
                // regardless of y_diff, or a wrapped line's tail gets
                // fused onto its own next line's head (e.g. "of whom" +
                // "tered with books" → "whomteredwithbooks"). ~keep
                let is_line_wrap_reset = delta_x < -5.0 * font_size && not_rtl;
                if y_diff <= line_h * 0.5
                    && gap <= font_size * 0.15
                    && !is_disjoint_ltr_backtrack
                    && !is_math_backtrack
                    && !is_line_wrap_reset
                {
                    // Incremental merge — O(k) per merge, O(total_chars) overall.
                    // Avoids the O(n²) clone+from_chars pattern that caused
                    // catastrophic slowdown on TOC dot-leader pages. ~keep
                    prev.absorb(word);
                    if let Some(flag) = merged_rtl.last_mut() {
                        *flag |= word_rtl;
                    }
                    continue;
                }
            }
            merged.push(word);
            merged_rtl.push(word_rtl);
            merged_continues.push(word_continues);
            merged_space_before.push(word_space_before);
            prev_rotated = cur_rotated;
        }

        Ok((merged, merged_continues, merged_space_before))
    }

    /// Extract text lines from a page.
    ///
    /// Groups words into lines based on vertical proximity.
    ///
    /// # Example
    ///
    /// ```ignore
    /// let lines = doc.extract_text_lines(0)?;
    /// for line in lines {
    ///     println!("Line: {} at {:?}", line.text, line.bbox);
    /// }
    /// ```
    pub fn extract_text_lines(&self, page_index: usize) -> Result<Vec<crate::layout::TextLine>> {
        self.extract_text_lines_with_thresholds(page_index, None, None, None)
    }

    /// Extract text lines from a page with optional threshold and profile overrides.
    ///
    /// When thresholds are `None`, adaptive values are computed automatically
    /// from page statistics. Providing values (in PDF points) overrides the
    /// adaptive computation for fine-grained control over segmentation.
    ///
    /// When `profile` is provided, it controls how the underlying text spans are
    /// extracted from the PDF content stream (TJ offset thresholds, word margin
    /// ratios). This affects the raw character data before word/line clustering.
    ///
    /// # Arguments
    ///
    /// * `page_index` - Zero-based page index
    /// * `word_gap_threshold` - Optional override for the horizontal gap (in PDF points)
    ///   used to split characters into words. Smaller values produce more words.
    /// * `line_gap_threshold` - Optional override for the vertical gap (in PDF points)
    ///   used to group words into lines. Smaller values produce more lines.
    /// * `profile` - Optional extraction profile for span-level tuning.
    ///
    /// # Example
    ///
    /// ```ignore
    /// // Use adaptive thresholds (default behavior)
    /// let lines = doc.extract_text_lines_with_thresholds(0, None, None, None)?;
    ///
    /// // Tune both thresholds for dense forms
    /// let lines = doc.extract_text_lines_with_thresholds(0, Some(1.5), Some(4.0), None)?;
    /// ```
    pub fn extract_text_lines_with_thresholds(
        &self,
        page_index: usize,
        word_gap_threshold: Option<f32>,
        line_gap_threshold: Option<f32>,
        profile: Option<crate::config::ExtractionProfile>,
    ) -> Result<Vec<crate::layout::TextLine>> {
        self.extract_text_lines_inner(page_index, word_gap_threshold, line_gap_threshold, profile, true)
    }

    /// Same as [`Self::extract_text_lines_with_thresholds`] but drops spans
    /// tagged as `/Artifact` (running headers/footers, page numbers,
    /// watermarks; ISO 32000-1:2008 §14.8.2.2.1). Spec-correct variant.
    pub fn extract_text_lines_with_thresholds_no_artifacts(
        &self,
        page_index: usize,
        word_gap_threshold: Option<f32>,
        line_gap_threshold: Option<f32>,
        profile: Option<crate::config::ExtractionProfile>,
    ) -> Result<Vec<crate::layout::TextLine>> {
        self.extract_text_lines_inner(page_index, word_gap_threshold, line_gap_threshold, profile, false)
    }

    fn extract_text_lines_inner(
        &self,
        page_index: usize,
        word_gap_threshold: Option<f32>,
        line_gap_threshold: Option<f32>,
        profile: Option<crate::config::ExtractionProfile>,
        include_artifacts: bool,
    ) -> Result<Vec<crate::layout::TextLine>> {
        use crate::layout::{AdaptiveLayoutParams, DocumentProperties, TextLine, Word, clustering};

        // Span source. Default (no profile) → canonical `page_reading_order`
        // helper. Legacy profile path keeps XY-Cut + row-aware
        // sort pending the planned removal of `profile`. ~keep
        let spans: Vec<crate::layout::TextSpan> = match profile {
            Some(p) => {
                use crate::pipeline::reading_order::xycut::XYCutStrategy;
                let config = crate::extractors::TextExtractionConfig::new().with_profile(p);
                let mut s = self.extract_spans_raw_with_extraction_config(page_index, config)?;
                crate::layout::column_tail::sort_by_reading_order(
                    &mut s,
                    |span| span.reading_order_y(),
                    |span| span.bbox.x,
                    |span| span.wmode != 0,
                    |span| !span.text.trim().is_empty(),
                );
                if !include_artifacts {
                    s.retain(|span| span.artifact_type.is_none());
                }
                let erase = self.erase_regions.lock_or_recover().get(&page_index).cloned();
                if let Some(regions) = erase {
                    s.retain(|span| !regions.iter().any(|r| r.intersects(&span.bbox)));
                }
                let strategy = XYCutStrategy::new();
                let column_gutter = Self::detect_column_gutter(&s);
                strategy
                    .partition_region(&s, column_gutter)
                    .into_iter()
                    .flatten()
                    .collect()
            }
            None => {
                let ordered = if include_artifacts {
                    crate::pipeline::page_reading_order(self, page_index)?
                } else {
                    crate::pipeline::page_reading_order_no_artifacts(self, page_index)?
                };
                ordered.into_iter().map(|os| os.span).collect()
            }
        };
        if spans.is_empty() {
            return Ok(Vec::new());
        }

        let media_box = self.get_page_media_box(page_index).unwrap_or((0.0, 0.0, 612.0, 792.0));
        let page_bbox = crate::geometry::Rect::new(media_box.0, media_box.1, media_box.2, media_box.3);

        // Materialize each span's chars once (see extract_text_as_words). ~keep
        let mut all_chars: Vec<_> = Vec::with_capacity(spans.iter().map(|s| s.text.chars().count()).sum());
        let mut span_char_ranges: Vec<std::ops::Range<usize>> = Vec::with_capacity(spans.len());
        for s in spans.iter() {
            let start = all_chars.len();
            all_chars.extend(s.to_chars());
            span_char_ranges.push(start..all_chars.len());
        }
        let props = DocumentProperties::analyze(&all_chars, page_bbox).map_err(Error::LayoutAnalysis)?;
        let mut params = AdaptiveLayoutParams::from_properties(&props);

        if let Some(wgt) = word_gap_threshold {
            params.word_gap_threshold = wgt;
        }
        if let Some(lgt) = line_gap_threshold {
            params.line_gap_threshold = lgt;
        }

        // Walk spans in canonical reading order, clustering chars → words.
        // No block partition; spans are already pre-ordered.
        //
        // `word_rot_run` maps each word to the index of the rotated span it came
        // from (`None` for horizontal spans). A rotated run's glyphs advance
        // along a rotated axis but the span bbox flattens them onto the x-axis,
        // so the flattened y-band line clustering below would fuse the run with
        // its perpendicular neighbours into one giant line. Rotated runs
        // are therefore lifted out and each emitted as its own line. ~keep
        let mut words: Vec<Word> = Vec::new();
        let mut word_rot_run: Vec<Option<usize>> = Vec::new();
        for (span_idx, span) in spans.iter().enumerate() {
            let span_chars = &all_chars[span_char_ranges[span_idx].clone()];
            if span_chars.is_empty() {
                continue;
            }
            let rot_run = (span.rotation_degrees != 0.0).then_some(span_idx);

            let clusters = clustering::cluster_chars_into_words(span_chars, params.word_gap_threshold);
            for cluster_indices in clusters {
                let cluster_chars: Vec<_> = cluster_indices.iter().map(|&i| span_chars[i].clone()).collect();
                let mut current_word_chars = Vec::new();
                for c in cluster_chars {
                    if c.char.is_whitespace() || c.char == '\n' || c.char == '\r' {
                        if !current_word_chars.is_empty() {
                            let mut word = Word::from_chars(current_word_chars);
                            word.sequence = span.sequence;
                            words.push(word);
                            word_rot_run.push(rot_run);
                            current_word_chars = Vec::new();
                        }
                    } else {
                        current_word_chars.push(c);
                    }
                }
                if !current_word_chars.is_empty() {
                    let mut word = Word::from_chars(current_word_chars);
                    word.sequence = span.sequence;
                    words.push(word);
                    word_rot_run.push(rot_run);
                }
            }
        }

        if words.is_empty() {
            return Ok(Vec::new());
        }

        // Fast path (byte-identical): no rotated runs on the page → cluster every
        // word by global y-tolerance exactly as before. Same-y words merge into
        // the same line regardless of source span (span ordering already handled
        // the multi-column / structure-tree sequencing upstream). ~keep
        if word_rot_run.iter().all(Option::is_none) {
            let line_clusters = clustering::cluster_words_into_lines(&words, params.line_gap_threshold);
            let mut all_lines = Vec::new();
            for cluster_indices in line_clusters {
                let cluster_words: Vec<_> = cluster_indices.iter().map(|&i| words[i].clone()).collect();
                all_lines.push(TextLine::new(cluster_words));
            }
            return Ok(all_lines);
        }

        let horizontal: Vec<Word> = words
            .iter()
            .zip(word_rot_run.iter())
            .filter(|(_, r)| r.is_none())
            .map(|(w, _)| w.clone())
            .collect();
        let mut lines: Vec<Vec<Word>> = Vec::new();
        if !horizontal.is_empty() {
            for cluster_indices in clustering::cluster_words_into_lines(&horizontal, params.line_gap_threshold) {
                lines.push(cluster_indices.iter().map(|&i| horizontal[i].clone()).collect());
            }
        }
        // Rotated runs, grouped into lines. A run's own extents are recorded in
        // its frame, so the offset BETWEEN lines is the coordinate the run does
        // not advance along: x for a +-90 degree run, y for 180. Runs that share
        // that offset are one visual line however many `Tm`s drew them — a
        // rotated table row is typically one run per cell. Grouping by run alone
        // returns one line per cell; grouping without the rotation key
        // fuses perpendicular columns into one line. ~keep
        let mut run_first_word: Vec<(usize, usize)> = Vec::new();
        let mut run_start = 0;
        while run_start < words.len() {
            match word_rot_run[run_start] {
                None => run_start += 1,
                Some(run_id) => {
                    let mut run_end = run_start + 1;
                    while run_end < words.len() && word_rot_run[run_end] == Some(run_id) {
                        run_end += 1;
                    }
                    run_first_word.push((run_start, run_end));
                    run_start = run_end;
                }
            }
        }

        // On a /Rotate page `postprocess_spans` rect-maps each span's bbox into
        // the displayed frame but leaves `rotation_degrees` describing the
        // pre-display one, so the bbox axes and the rotation no longer agree and
        // the offset read below would be taken off the wrong axis. ~keep
        let page_is_unrotated = self.get_page_rotation(page_index).unwrap_or(0) == 0;

        let mut rotated_lines: Vec<(f32, f32, Vec<Word>)> = Vec::new();
        // Offsets of the quarter-turn lines, quantized to 1/100 pt, mapped to
        // the indices of the lines carrying them. The match below used to scan
        // every line built so far, which is O(runs^2) — and a rotated table,
        // the exact page this grouping exists for, is where the run count
        // climbs. The index answers the same question over a bounded range.
        //
        // Semantics are preserved exactly. A line's offset is frozen when it is
        // created, and the winner is the FIRST such line in insertion order, so
        // candidates are filtered by the original predicate and the smallest
        // index wins. Merging neighbours instead would group differently:
        // offsets 0, 3, 6 with tolerance 4 give {0,3},{6} under this rule but
        // {0,3,6} under a chained merge. ~keep
        let mut offset_index: std::collections::BTreeMap<i64, Vec<usize>> = std::collections::BTreeMap::new();
        for (start, end) in run_first_word {
            let word = &words[start];
            let rotation = spans[word_rot_run[start].expect("rotated run")].rotation_degrees;
            // Only a quarter-turn run has its line offset on x; 180 degrees and
            // free angles keep one line per run, as before. Widening past this
            // merges runs that were never one line. ~keep
            let quarter_turn = (rotation.abs() - 90.0).abs() < 0.5;
            if !quarter_turn || !page_is_unrotated {
                rotated_lines.push((rotation, f32::NAN, words[start..end].to_vec()));
                continue;
            }
            let across = word.bbox.x;
            let tolerance = word.bbox.height.max(1.0) * 0.5;
            let quantize = |v: f32| (f64::from(v) * 100.0).round() as i64;
            // Widened by one step each way so a value sitting on a bucket edge
            // cannot be missed by rounding. Saturating: the cast in `quantize`
            // clamps |v| >= ~9.2e16 to i64::MAX/MIN, and a plain +-1 there
            // overflows (panic in debug, an inverted `range` panic in release). ~keep
            let (lo, hi) = (
                quantize(across - tolerance).saturating_sub(1),
                quantize(across + tolerance).saturating_add(1),
            );
            let winner = offset_index
                .range(lo..=hi)
                .flat_map(|(_, indices)| indices.iter().copied())
                .filter(|&i| {
                    let (rot, off, _) = &rotated_lines[i];
                    (*rot - rotation).abs() < 0.5 && (*off - across).abs() <= tolerance
                })
                .min();
            match winner {
                Some(i) => rotated_lines[i].2.extend_from_slice(&words[start..end]),
                None => {
                    offset_index
                        .entry(quantize(across))
                        .or_default()
                        .push(rotated_lines.len());
                    rotated_lines.push((rotation, across, words[start..end].to_vec()));
                }
            }
        }
        // A quarter-turn span's glyphs advance along x in `to_chars` while the
        // span carries one shared y, so a word's own start along the writing
        // axis is the span's y plus its x offset inside the span. ~keep
        let rotated_span_origin: std::collections::HashMap<usize, (f32, f32)> = spans
            .iter()
            .filter(|s| s.rotation_degrees != 0.0)
            .map(|s| (s.sequence, (s.bbox.x, s.bbox.y)))
            .collect();
        lines.extend(rotated_lines.into_iter().flat_map(|(rot, off, mut line)| {
            // A merged quarter-turn line collects its runs in arrival order,
            // which is content-stream order: a subscript drawn after the
            // line's tail lands at the end of the string. Order members
            // along the writing axis instead — ascending y for +90,
            // descending for -90 — the order the text assembler reads them
            // in. Stable, so runs sharing a coordinate keep drawing order. ~keep
            if off.is_nan() {
                return vec![line];
            }
            if rot > 0.0 {
                line.sort_by(|a, b| a.bbox.y.total_cmp(&b.bbox.y));
            } else {
                line.sort_by(|a, b| b.bbox.y.total_cmp(&a.bbox.y));
            }
            // Runs merge by their offset ACROSS the writing axis and say nothing
            // about their separation ALONG it, so two rotated columns fused into
            // single lines however wide the gutter. The horizontal path splits at
            // `max(3 x font size, 30 pt)`; a rotated line gets the same rule
            // measured along its own writing axis (ISO 32000-1:2008 §9.4.4). A
            // word's `width` is its advance along that axis and `bbox.y` its
            // origin. ~keep
            let sign = if rot > 0.0 { 1.0 } else { -1.0 };
            let along = |w: &crate::layout::Word| {
                let (span_x, span_y) = rotated_span_origin
                    .get(&w.sequence)
                    .copied()
                    .unwrap_or((w.bbox.x, w.bbox.y));
                sign * span_y + (w.bbox.x - span_x)
            };
            let mut split: Vec<Vec<crate::layout::Word>> = Vec::new();
            let mut current: Vec<crate::layout::Word> = Vec::new();
            for word in line {
                if let Some(prev) = current.last() {
                    let gap = along(&word) - (along(prev) + prev.bbox.width);
                    let font_size_ref = word.avg_font_size.max(prev.avg_font_size);
                    if gap >= (font_size_ref * 3.0).max(30.0) {
                        split.push(std::mem::take(&mut current));
                    }
                }
                current.push(word);
            }
            if !current.is_empty() {
                split.push(current);
            }
            split
        }));
        // Reading order: sort lines by the span sequence of their first word
        // (stable so intra-line order is preserved). ~keep
        lines.sort_by_key(|line| line.first().map(|w| w.sequence).unwrap_or(usize::MAX));

        Ok(lines.into_iter().map(TextLine::new).collect())
    }

    /// Get the raw content stream data for a page.
    ///
    /// This returns the decoded content stream bytes for the specified page.
    /// The content stream contains PDF operators that define the page's appearance.
    pub fn get_page_content_data(&self, page_index: usize) -> Result<Vec<u8>> {
        Ok((*self.get_page_content_shared(page_index)?).clone())
    }

    /// Shared, cached content-stream bytes for a page — the same data
    /// [`Self::get_page_content_data`] returns, minus the copy. Extraction
    /// only ever reads the bytes, and a single `extract_words` page touches
    /// this twice (once for spans, once for chars), so handing back the `Arc`
    /// avoids copying the decompressed stream on every call.
    ///
    /// # Errors
    /// Returns an error when the page or its content stream cannot be decoded.
    pub fn get_page_content_shared(&self, page_index: usize) -> Result<std::sync::Arc<Vec<u8>>> {
        // The generation is captured with the miss: the decode below runs unlocked, and a clear
        // that lands meanwhile (`authenticate`) retires the settings those bytes were read under.
        let (generation, cached) = {
            let mut cache = self.page_content_cache.lock_or_recover();
            let generation = cache.generation();
            (generation, cache.get(&page_index).cloned())
        };
        if let Some(data) = cached {
            return Ok(data);
        }

        self.ensure_encryption_initialized()?;

        let page = self.get_page_shared(page_index)?;
        let page_dict = page.as_dict().ok_or_else(|| Error::ParseError {
            offset: 0,
            reason: "Page is not a dictionary".to_string(),
        })?;

        // Get content stream(s) — Contents is optional per ISO 32000-1:2008 Table 30 ~keep
        let contents_ref = match page_dict.get("Contents") {
            Some(Object::Null) | None => {
                tracing::debug!(target: LOG_TARGET, "Page {} has no /Contents (blank page)", page_index);
                return Ok(std::sync::Arc::new(Vec::new()));
            }
            Some(c) => c,
        };

        let content_data = if let Some(contents_ref_val) = contents_ref.as_reference() {
            let contents = self
                .load_object_shared(contents_ref_val)
                .inspect_err(|_| self.note_unreadable_content(page_index, generation))?;

            if let Some(contents_array) = contents.as_array() {
                self.combine_content_array(contents_array, page_index, generation)?
            } else {
                let decoded = self.decode_stream_with_encryption(&contents, contents_ref_val);
                self.check_page_content(
                    page_index,
                    generation,
                    Some(contents_ref_val),
                    &contents,
                    decoded.is_ok(),
                );
                decoded?
            }
        } else if let Some(contents_array) = contents_ref.as_array() {
            self.combine_content_array(contents_array, page_index, generation)?
        } else {
            // Direct stream object (rare but possible)
            // For direct objects, use regular decoding (no encryption key) ~keep
            let decoded = self.decode_stream(contents_ref);
            self.check_page_content(page_index, generation, None, contents_ref, decoded.is_ok());
            decoded?
        };

        tracing::trace!(target: LOG_TARGET,
            page = page_index,
            bytes = content_data.len(),
            "retrieved page content data"
        );

        // Concatenation and stream decoding grow the buffer by doubling; the cache keeps every page's
        // copy for the whole run, so the unused tail is held memory. ~keep
        let mut content_data = content_data;
        content_data.shrink_to_fit();
        let content_data = std::sync::Arc::new(content_data);
        #[cfg(test)]
        if let Some(hook) = AFTER_PAGE_CONTENT_DECODE.with(std::cell::Cell::take) {
            hook(self);
        }
        self.page_content_cache.lock_or_recover().insert_if_current(
            page_index,
            std::sync::Arc::clone(&content_data),
            generation,
        );

        Ok(content_data)
    }

    /// Concatenate a /Contents array, decoding each distinct reference once and bounding the combined size.
    fn combine_content_array(&self, contents_array: &[Object], page_index: usize, generation: u64) -> Result<Vec<u8>> {
        if contents_array.len() > MAX_PAGE_CONTENT_ITEMS {
            self.note_unreadable_content(page_index, generation);
            return Err(Error::InvalidPdf(format!(
                "page {page_index} /Contents array has {} entries (limit {MAX_PAGE_CONTENT_ITEMS})",
                contents_array.len()
            )));
        }
        let mut combined = Vec::new();
        let mut decoded_by_ref: std::collections::HashMap<ObjectRef, Option<std::sync::Arc<Vec<u8>>>> =
            std::collections::HashMap::new();

        for content_item in contents_array.iter() {
            if matches!(content_item, Object::Null) {
                continue;
            }
            let decoded = if let Some(ref_val) = content_item.as_reference() {
                if let Some(cached) = decoded_by_ref.get(&ref_val) {
                    cached.clone()
                } else {
                    let result = self
                        .load_object_shared(ref_val)
                        .inspect_err(|_| self.note_unreadable_content(page_index, generation))
                        .and_then(|content_obj| {
                            let decoded = self.decode_stream_with_encryption(&content_obj, ref_val);
                            self.check_page_content(
                                page_index,
                                generation,
                                Some(ref_val),
                                &content_obj,
                                decoded.is_ok(),
                            );
                            decoded
                        });
                    let entry = self
                        .page_content_item_or_warn(result, page_index)
                        .map(std::sync::Arc::new);
                    decoded_by_ref.insert(ref_val, entry.clone());
                    entry
                }
            } else {
                let decoded = self.decode_stream(content_item);
                self.check_page_content(page_index, generation, None, content_item, decoded.is_ok());
                self.page_content_item_or_warn(decoded, page_index)
                    .map(std::sync::Arc::new)
            };
            if let Some(decoded) = decoded {
                if combined.len().saturating_add(decoded.len()).saturating_add(1) > MAX_PAGE_CONTENT_BYTES {
                    self.note_unreadable_content(page_index, generation);
                    return Err(Error::InvalidPdf(format!(
                        "page {page_index} content streams exceed the {MAX_PAGE_CONTENT_BYTES} byte limit"
                    )));
                }
                combined.extend_from_slice(&decoded);
                combined.push(b'\n');
            }
        }
        Ok(combined)
    }

    fn page_content_item_or_warn(&self, result: Result<Vec<u8>>, page_index: usize) -> Option<Vec<u8>> {
        match result {
            Ok(decoded) => Some(decoded),
            Err(error) => {
                crate::diagnostics::diag_warn!(
                    target: crate::LOG_TARGET_ROOT,
                    operation = "decode_optional_page_content",
                    page_index,
                    error_code = error.telemetry_code(),
                    error_offset = ?error.telemetry_offset(),
                    "skipping corrupt optional page content stream"
                );
                None
            }
        }
    }
}

#[cfg(test)]
#[test]
fn small_painted_text_probe_reuses_positive_and_negative_evidence() {
    for expected in [true, false] {
        let doc = PdfDocument::from_bytes(super::tests::common::build_minimal_pdf(b"")).unwrap();
        let calls = std::cell::Cell::new(0);
        for _ in 0..2 {
            assert_eq!(
                doc.small_painted_text_evidence(|| {
                    calls.set(calls.get() + 1);
                    expected
                }),
                expected
            );
        }
        assert_eq!(calls.get(), 1);
    }
}

#[cfg(test)]
mod order_on_script_base_lines_tests {
    use super::*;
    use crate::layout::TextSpan;

    fn span(text: &str, x: f32, y: f32, width: f32, font_size: f32, sequence: usize) -> TextSpan {
        TextSpan {
            text: text.to_string(),
            bbox: crate::geometry::Rect::new(x, y, width, font_size),
            font_size,
            sequence,
            ..Default::default()
        }
    }

    fn page() -> Vec<TextSpan> {
        vec![
            span("n", 110.0, 703.0, 4.0, 8.0, 5),
            span("near-other", 500.0, 702.0, 20.0, 12.0, 5),
            span("near-base", 100.0, 700.0, 10.0, 12.0, 1),
            span("f", 210.0, 605.5, 4.0, 8.0, 5),
            span("far-other", 500.0, 602.0, 20.0, 12.0, 5),
            span("far-base", 200.0, 600.0, 10.0, 12.0, 2),
        ]
    }

    fn by_row(spans: &mut [TextSpan]) {
        spans.sort_by(|a, b| b.bbox.y.total_cmp(&a.bbox.y).then(a.bbox.x.total_cmp(&b.bbox.x)));
    }

    fn texts(spans: &[TextSpan]) -> Vec<&str> {
        spans.iter().map(|span| span.text.as_str()).collect()
    }

    #[test]
    fn should_move_a_wide_raised_run_behind_its_base_when_the_page_keeps_stream_order() {
        let mut spans = vec![
            span("against the", 100.0, 250.0, 40.0, 12.0, 1),
            span("nd", 140.0, 227.52, 8.16, 8.04, 3),
            span("refusal on 2", 80.0, 222.96, 60.0, 12.0, 2),
            span("June", 148.0, 222.96, 20.0, 12.0, 4),
        ];
        // A single-column page's reorder pass keeps stream order, so the snap alone cannot fix
        // the position. The mark must land behind its base before the grouper reads the stream.
        order_on_script_base_lines(&mut spans, |_| {});
        assert_eq!(texts(&spans), ["against the", "refusal on 2", "nd", "June"]);
    }

    #[test]
    fn should_rebuild_a_split_cluster_in_glyph_order_including_its_trailing_glyph() {
        let mut spans = vec![
            span("/t", 134.0, 703.0, 7.0, 7.0, 5),
            span("(1 \u{2212} \u{3b4})", 100.0, 700.0, 30.0, 10.0, 1),
            span("1", 130.0, 703.0, 4.0, 7.0, 5),
        ];
        // `1/t` arrives with only its first glyph ahead of the base. Moving that glyph alone
        // leaves the exponent as `/t1`; the whole cluster must follow the base in glyph order.
        order_on_script_base_lines(&mut spans, |_| {});
        assert_eq!(texts(&spans), ["(1 \u{2212} \u{3b4})", "1", "/t"]);
    }

    #[test]
    fn should_move_a_nested_mark_with_the_parent_the_stream_put_ahead_of_its_base() {
        let mut spans = vec![
            span("2", 120.0, 703.5, 4.0, 9.0, 5),
            span("3", 124.0, 706.5, 3.0, 7.0, 5),
            span("(0)", 100.0, 700.0, 20.0, 12.0, 1),
        ];
        // `2` annotates the label and arrives ahead of it; `3` annotates `2` but follows it, so
        // its own base index does not put it ahead of anything. It belongs to the cluster `2` is
        // pulled into and must travel with it.
        order_on_script_base_lines(&mut spans, |_| {});
        assert_eq!(texts(&spans), ["(0)", "2", "3"]);
    }

    #[test]
    fn should_leave_a_lone_raised_mark_ahead_of_its_base_on_a_stream_ordered_page() {
        let mut spans = vec![
            span("against the", 100.0, 250.0, 40.0, 12.0, 1),
            span("f", 140.0, 227.52, 4.0, 8.0, 3),
            span("refusal on 2", 80.0, 222.96, 60.0, 12.0, 2),
            span("June", 148.0, 222.96, 20.0, 12.0, 4),
        ];
        order_on_script_base_lines(&mut spans, |_| {});
        assert_eq!(texts(&spans), ["against the", "f", "refusal on 2", "June"]);
    }

    #[test]
    fn should_order_a_mark_within_035em_with_its_base_and_leave_a_wider_one_raw() {
        let mut spans = page();
        order_on_script_base_lines(&mut spans, |spans| by_row(spans));
        assert_eq!(
            texts(&spans),
            ["near-other", "near-base", "n", "f", "far-other", "far-base"]
        );
    }

    fn mark_beside_base(mark_x: f32, mark_size: f32) -> Vec<TextSpan> {
        vec![
            span("2", mark_x, 703.0, 4.0, mark_size, 5),
            span("other", 500.0, 702.0, 20.0, 10.0, 5),
            span("base", 100.0, 700.0, 10.0, 10.0, 1),
        ]
    }

    const SNAPPED: [&str; 3] = ["other", "base", "2"];
    const RAW: [&str; 3] = ["2", "other", "base"];

    #[test]
    fn should_order_a_mark_of_exactly_08_of_its_base_size() {
        let mut spans = mark_beside_base(110.0, 8.0);
        order_on_script_base_lines(&mut spans, |spans| by_row(spans));
        assert_eq!(texts(&spans), SNAPPED);
    }

    #[test]
    fn should_not_order_a_mark_larger_than_08_of_its_base_size() {
        let mut spans = mark_beside_base(110.0, 8.1);
        order_on_script_base_lines(&mut spans, |spans| by_row(spans));
        assert_eq!(texts(&spans), RAW);
    }

    #[test]
    fn should_order_a_mark_02em_right_of_its_base() {
        let mut spans = mark_beside_base(112.0, 7.0);
        order_on_script_base_lines(&mut spans, |spans| by_row(spans));
        assert_eq!(texts(&spans), SNAPPED);
    }

    #[test]
    fn should_not_order_a_mark_03em_right_of_its_base() {
        let mut spans = mark_beside_base(113.0, 7.0);
        order_on_script_base_lines(&mut spans, |spans| by_row(spans));
        assert_eq!(texts(&spans), RAW);
    }

    #[test]
    fn should_snap_a_raised_cluster_all_or_nothing() {
        let mut spans = vec![
            span("(", 110.0, 703.0, 2.9, 6.0, 5),
            span("\u{2217}", 112.9, 703.0, 3.8, 6.0, 5),
            span(")", 116.7, 703.0, 2.9, 6.0, 5),
            span("other", 500.0, 702.0, 20.0, 10.0, 5),
            span("base", 100.0, 700.0, 10.0, 10.0, 1),
        ];
        order_on_script_base_lines(&mut spans, |spans| by_row(spans));
        assert_eq!(texts(&spans), ["other", "base", "(", "\u{2217}", ")"]);
    }

    #[test]
    fn should_snap_a_whole_raised_cluster_whose_glyphs_all_abut_the_base() {
        let mut spans = vec![
            span("(", 110.0, 703.0, 0.8, 6.0, 5),
            span("\u{2217}", 110.8, 703.0, 0.8, 6.0, 5),
            span(")", 111.6, 703.0, 0.8, 6.0, 5),
            span("other", 500.0, 702.0, 20.0, 10.0, 5),
            span("base", 100.0, 700.0, 10.0, 10.0, 1),
        ];
        order_on_script_base_lines(&mut spans, |spans| by_row(spans));
        assert_eq!(texts(&spans), ["other", "base", "(", "\u{2217}", ")"]);
    }

    #[test]
    fn should_snap_a_touching_exponent_whose_first_glyph_abuts_the_base() {
        let mut spans = vec![
            span("1", 130.0, 703.0, 4.0, 7.0, 5),
            span("/t", 134.0, 703.0, 7.0, 7.0, 5),
            span("other", 500.0, 702.0, 20.0, 10.0, 5),
            span("(1 \u{2212} \u{3b4})", 100.0, 700.0, 30.0, 10.0, 1),
        ];
        order_on_script_base_lines(&mut spans, |spans| by_row(spans));
        assert_eq!(texts(&spans), ["other", "(1 \u{2212} \u{3b4})", "1", "/t"]);
    }

    #[test]
    fn should_not_pull_pull_quote_lines_onto_a_large_opening_quote() {
        let mut spans = vec![
            span("the types of content that", 80.0, 1013.0, 160.0, 17.0, 5),
            span("other", 500.0, 1012.0, 20.0, 17.0, 5),
            span("\u{201c}", 60.0, 1000.0, 20.0, 40.0, 1),
        ];
        order_on_script_base_lines(&mut spans, |spans| by_row(spans));
        assert_eq!(texts(&spans), ["the types of content that", "other", "\u{201c}"]);
    }

    #[test]
    fn should_not_treat_a_bullet_glyph_as_a_raised_mark() {
        let mut spans = mark_beside_base(110.0, 7.0);
        spans[0].text = "\u{2022}".to_string();
        order_on_script_base_lines(&mut spans, |spans| by_row(spans));
        assert_eq!(texts(&spans), ["\u{2022}", "other", "base"]);
    }

    #[test]
    fn should_keep_a_phrase_that_abuts_its_base_on_the_base_line() {
        let mut spans = vec![
            span("(see instructions):", 142.9, 427.7, 62.0, 8.0, 5),
            span("other", 500.0, 427.5, 20.0, 9.0, 5),
            span("Dependents", 100.0, 427.2, 40.0, 9.5, 1),
        ];
        order_on_script_base_lines(&mut spans, |spans| by_row(spans));
        assert_eq!(texts(&spans), ["other", "Dependents", "(see instructions):"]);
    }

    #[test]
    fn should_not_pull_a_phrase_set_apart_from_a_larger_glyph_onto_its_line() {
        let mut spans = vec![
            span("Step 3", 128.0, 286.6, 40.0, 10.0, 5),
            span("other", 500.0, 286.4, 20.0, 10.0, 5),
            span("\u{a0}", 100.0, 286.1, 20.0, 12.0, 1),
        ];
        order_on_script_base_lines(&mut spans, |spans| by_row(spans));
        assert_eq!(texts(&spans), ["Step 3", "other", "\u{a0}"]);
    }

    #[test]
    fn should_not_snap_prose_that_is_only_slightly_smaller_than_a_bullet_beside_it() {
        let mut spans = vec![
            span("item text", 110.0, 700.5, 100.0, 10.0, 2),
            span("\u{2022}", 100.0, 700.0, 4.0, 12.0, 1),
        ];
        order_on_script_base_lines(&mut spans, |spans| by_row(spans));
        assert_eq!(texts(&spans), ["item text", "\u{2022}"]);
    }

    #[test]
    fn should_not_snap_a_word_that_sits_far_from_a_larger_icon() {
        let mut spans = vec![
            span("during", 118.0, 508.0, 30.0, 10.0, 2),
            span("!", 100.0, 504.5, 6.0, 19.0, 1),
        ];
        order_on_script_base_lines(&mut spans, |spans| by_row(spans));
        assert_eq!(texts(&spans), ["during", "!"]);
    }

    #[test]
    fn should_restore_raw_baselines_and_keep_sequence_while_ordering() {
        let mut spans = page();
        let sequences: Vec<_> = spans.iter().map(|span| (span.text.clone(), span.sequence)).collect();
        order_on_script_base_lines(&mut spans, |spans| {
            for span in spans.iter() {
                assert!(
                    sequences.contains(&(span.text.clone(), span.sequence)),
                    "{} had its sequence rewritten while ordering",
                    span.text
                );
            }
            by_row(spans);
        });
        let raw: std::collections::HashMap<_, _> = page().into_iter().map(|span| (span.text, span.bbox.y)).collect();
        for span in &spans {
            assert_eq!(span.bbox.y, raw[&span.text], "{} raw baseline", span.text);
        }
        assert_eq!(spans.iter().filter(|span| span.sequence == 5).count(), 4);
    }
}

#[cfg(test)]
mod content_warning_generation_tests {
    use super::PageContentCache;

    #[test]
    fn retired_reads_cannot_add_or_erase_current_warnings() {
        let mut cache = PageContentCache::with_byte_budget(2, 1024);
        let retired = cache.generation();
        cache.note_unreadable(0, retired);
        cache.clear();
        let current = cache.generation();
        cache.note_unreadable(1, current);
        cache.note_unreadable(0, retired);
        assert_eq!(cache.unreadable_pages(), [1]);
    }
}
