//! What the running-artifact signature sweep needs from each page, kept from the page's first
//! read so the sweep does not interpret a page the page-pass cache could not hold.

use super::extract_api::{InterpretedPage, RawSpanKey, ScriptGeometry};
use super::page_pass_stats::PagePassEvent;
use super::{LOG_TARGET, PdfDocument};
use crate::cache::MutexExt as _;
use std::sync::Arc;

/// Estimated bytes of digests kept for one extraction, however many pages it has.
pub(super) const PAGE_ARTIFACT_DIGEST_MAX_BYTES: usize = 1024 * 1024;

/// The inputs the sweep derives from one page's flattened spans once they are mapped into the
/// displayed frame.
pub(super) struct PageArtifactInputs {
    /// Whether any non-blank span lies outside the chrome band.
    pub(super) has_body_content: bool,
    /// Bounding box and trimmed text of each non-blank span inside the chrome band, in span order.
    pub(super) chrome: Vec<(crate::geometry::Rect, String)>,
}

impl PageArtifactInputs {
    /// `spans` are the page's flattened spans already mapped into the displayed frame.
    pub(super) fn from_spans(spans: &[crate::layout::TextSpan], page_width: f32, page_height: f32) -> Self {
        let vertical = PdfDocument::page_is_vertical(spans);
        let has_body_content = spans.iter().any(|s| {
            !s.text.trim().is_empty() && !PdfDocument::in_chrome_band(&s.bbox, page_width, page_height, vertical)
        });
        let chrome = spans
            .iter()
            .filter_map(|s| {
                let trimmed = s.text.trim();
                (!trimmed.is_empty() && PdfDocument::in_chrome_band(&s.bbox, page_width, page_height, vertical))
                    .then(|| (s.bbox, trimmed.to_string()))
            })
            .collect();
        Self {
            has_body_content,
            chrome,
        }
    }

    fn estimated_bytes(&self) -> usize {
        size_of::<Self>()
            + self
                .chrome
                .iter()
                .map(|(_, text)| size_of::<(crate::geometry::Rect, String)>() + text.capacity())
                .sum::<usize>()
    }
}

/// The sweep inputs of a page and the document effects of the read they came from.
pub(super) struct PageArtifactDigest {
    pub(super) inputs: PageArtifactInputs,
    /// The interpretation's effects with no spans, replayed exactly as a cache hit replays them.
    effects: InterpretedPage,
}

impl PdfDocument {
    /// Declare that the running-artifact sweep runs later in these page passes, after the reads
    /// that follow: from then on, a page the page-pass cache refuses keeps what the sweep needs of
    /// it so the sweep does not interpret it again. Without the declaration no page digest is
    /// built. It lasts until the sweep starts or the passes end, and does nothing outside them.
    #[doc(hidden)]
    pub fn expect_running_artifact_sweep(&self) {
        if let Some(caches) = self.raw_page_spans_cache.lock_or_recover().as_mut() {
            caches.expect_sweep();
        }
    }

    /// Stop building digests: the sweep is reading the pages now.
    pub(super) fn note_artifact_sweep_started(&self) {
        if let Some(caches) = self.raw_page_spans_cache.lock_or_recover().as_mut() {
            caches.sweep_started();
        }
    }

    /// Keep the sweep inputs of `page`, a fresh flattened interpretation, when the passes run, a
    /// sweep is expected, no digest of the page exists yet and the page-pass cache does not hold
    /// the page (its later reads are hits then), and the read started under the caches'
    /// `generation`. A page whose digest cannot be built or kept is read by the sweep.
    pub(super) fn record_artifact_digest(
        &self,
        page_index: usize,
        key: &RawSpanKey,
        page: &InterpretedPage,
        generation: Option<u64>,
    ) {
        let wanted = self
            .raw_page_spans_cache
            .lock_or_recover()
            .as_ref()
            .is_some_and(|caches| caches.wants_digest(page_index, key));
        if !wanted {
            return;
        }
        let signatures_unset = self.running_artifact_signatures.lock_or_recover().is_none();
        if !signatures_unset || !self.page_count().is_ok_and(|pages| pages >= 2) {
            return;
        }
        let Some(digest) = self.build_artifact_digest(page_index, page) else {
            return;
        };
        let bytes =
            size_of::<PageArtifactDigest>() + digest.inputs.estimated_bytes() + digest.effects.estimated_bytes();
        if let Some(caches) = self.raw_page_spans_cache.lock_or_recover().as_mut() {
            caches.insert_digest(generation, page_index, Arc::new(digest), bytes);
        }
    }

    fn build_artifact_digest(&self, page_index: usize, page: &InterpretedPage) -> Option<PageArtifactDigest> {
        let (_, _, page_width, page_height) = self.get_page_media_box(page_index).ok().filter(|media| media.3 > 0.0)?;
        let mut spans = Vec::clone(&page.spans);
        self.map_spans_into_displayed_frame(page_index, &mut spans);
        Some(PageArtifactDigest {
            inputs: PageArtifactInputs::from_spans(&spans, page_width, page_height),
            effects: InterpretedPage {
                spans: Arc::default(),
                mc_actualtext: page.mc_actualtext.clone(),
                cmsy: None,
                warnings: Arc::clone(&page.warnings),
                recovered: page.recovered,
                script_baselines: page.script_baselines.clone(),
                preserved: None,
            },
        })
    }

    /// The digest of `page_index`, after reproducing on the document what an unfiltered flattened
    /// read of the page does, or `None` when the page has none and must be read.
    pub(super) fn replay_artifact_digest(&self, page_index: usize) -> Option<Arc<PageArtifactDigest>> {
        let digest = self
            .raw_page_spans_cache
            .lock_or_recover()
            .as_ref()
            .and_then(|caches| caches.digest(page_index))?;
        self.note_page_pass(PagePassEvent::DigestReplay);
        tracing::trace!(
            target: LOG_TARGET,
            page_index,
            geometry = ?ScriptGeometry::Flatten,
            outcome = "digest_replay",
            "page pass read"
        );
        self.replay_read_effects(page_index, Some(ScriptGeometry::Flatten), &digest.effects);
        Some(digest)
    }
}
