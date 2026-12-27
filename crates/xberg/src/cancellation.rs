//! Cancellation token for extraction operations.
//!
//! Provides a lightweight, FFI-friendly cancellation primitive based on
//! `Arc<AtomicBool>`. The token can be cloned and shared across threads;
//! any holder can request cancellation and all other holders will observe
//! the request on their next check.
//!
//! # Design
//!
//! - `Arc<AtomicBool>` is used rather than `tokio_util::CancellationToken` so
//!   the type has no Tokio dependency at the type level and is usable from both
//!   sync and async contexts.
//! - `Ordering::Relaxed` is sufficient: we only need eventual visibility, not
//!   happens-before ordering relative to other memory accesses.
//! - The token wraps an `Arc<AtomicBool>`, so the engine can carry a clone in
//!   `ExtractionConfig::runtime`.
//!
//! # Rust callers
//!
//! Rust callers pass one clone through [`ExtractOptions::with_cancel`] to an
//! entry point that takes [`ExtractOptions`] (the `*_with_options` functions at the crate
//! root, the extraction methods of [`Engine`](crate::engine::Engine), `split_and_extract`
//! and `extract_batch_streaming`), and retain another clone in the application layer. Calling [`CancellationToken::cancel`]
//! requests that extraction stop when the active pipeline reaches its next
//! cancellation checkpoint. One token passed to a batch call cancels every input
//! of that batch. Cancellation is cooperative rather than immediate,
//! so latency depends on the extractor and operation currently in progress.
//!
//! # FFI and bindings
//!
//! No binding can pass this type to the pipeline: it, [`ExtractOptions`] and the
//! `ExtractionConfig::runtime` field carry `#[cfg_attr(alef, alef(skip))]`.
//! The `xberg_cancel_token_*` symbols and `*_cancellable` functions of
//! `crates/xberg-ffi` are a separate mechanism that alef generates: they race the
//! call against their own handle and drop the future when it is cancelled.
//!
//! Xberg also uses the same token internally for extraction timeouts and the
//! REST async-job cancellation path (`DELETE /v2/jobs/{job_id}`).

use crate::core::clock::now;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use web_time::Instant;

use crate::core::config::RenderAdmissionHook;

/// A lightweight, cloneable, one-shot cancellation token.
///
/// Create one with [`CancellationToken::new`], pass one clone to extraction
/// through [`ExtractOptions::with_cancel`], and retain another clone in the
/// caller. Calling [`cancel`](Self::cancel) requests cooperative cancellation;
/// extraction stops when it reaches an existing cancellation checkpoint.
///
/// A token cannot be reset. Once cancellation has been requested, all current
/// and future clones continue to report that request. Create a new token for an
/// unrelated extraction operation.
///
/// Cloning is cheap (increments the `Arc` reference count only).
///
/// # Example
///
/// ```
/// use xberg::cancellation::{CancellationToken, ExtractOptions};
///
/// let caller_token = CancellationToken::new();
/// let options = ExtractOptions::new().with_cancel(caller_token.clone());
///
/// caller_token.cancel();
/// assert!(options.cancel.is_some_and(|token| token.is_cancelled()));
/// ```
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
    /// The flags of the tokens this one is a [`child`](Self::child) of.
    inherited: Vec<Arc<AtomicBool>>,
    stop: Arc<StopState>,
    /// Per-input page budget, copied by value when scoping a request.
    pub(crate) pdf_page_limit: Option<usize>,
    /// Shared with every scoped token, so that an outer timer and the reads under it see each other.
    #[cfg(any(test, all(feature = "tokio-runtime", not(target_arch = "wasm32"))))]
    pacing: Arc<Pacing>,
}

/// What an outer timer and the paced page reads below it tell each other.
#[cfg(any(test, all(feature = "tokio-runtime", not(target_arch = "wasm32"))))]
#[derive(Debug, Default)]
struct Pacing {
    /// Set when page reads are paced.
    #[cfg(all(
        any(feature = "ocr", feature = "ocr-pipeline"),
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    paced: AtomicBool,
    /// The timer around this one, which the same reads are under.
    #[cfg(all(
        any(feature = "ocr", feature = "ocr-pipeline"),
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    outer: Option<Arc<Pacing>>,
    /// The end of a server job, and when the job was given it.
    #[cfg(all(
        any(feature = "ocr", feature = "ocr-pipeline"),
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    job: Arc<OnceLock<(Instant, Instant)>>,
}

/// Per-call options for the extraction entry points that accept them.
///
/// Runtime state that belongs to one call rather than to the configuration. The engine installs
/// [`cancel`](Self::cancel), [`render_admission_hook`](Self::render_admission_hook) and
/// [`max_threads`](Self::max_threads) into its per-call copy of the configuration, so the caller's
/// `ExtractionConfig` is never modified.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
#[cfg_attr(alef, alef(skip))]
pub struct ExtractOptions {
    /// Cancels the call, or every input of a batch call, when requested.
    pub cancel: Option<CancellationToken>,
    /// Asked with each page's planned raster size before the automatic mixed PDF OCR route
    /// rasterizes it; `None` renders every selected page. A call with a hook neither reads nor
    /// writes the extraction cache.
    pub render_admission_hook: Option<RenderAdmissionHook>,
    /// Thread budget of this call, which a batch divides between its inputs. It wins over
    /// [`EngineBuilder::with_default_max_threads`](crate::engine::EngineBuilder::with_default_max_threads),
    /// which wins over the configuration. It sizes the call's fan-out and never resizes the
    /// process-wide pools. Zero fails the call with a validation error.
    pub max_threads: Option<usize>,
}

impl ExtractOptions {
    /// Create options with no cancellation token, render admission hook or thread budget.
    pub fn new() -> Self {
        Self::default()
    }

    /// Cancel the call through `token`.
    #[must_use]
    pub fn with_cancel(mut self, token: CancellationToken) -> Self {
        self.cancel = Some(token);
        self
    }

    /// Let `hook` admit or skip each page before it is rasterized for OCR.
    #[must_use]
    pub fn with_render_admission_hook(mut self, hook: RenderAdmissionHook) -> Self {
        self.render_admission_hook = Some(hook);
        self
    }

    /// Give the call a thread budget of `max_threads`.
    #[must_use]
    pub fn with_max_threads(mut self, max_threads: usize) -> Self {
        self.max_threads = Some(max_threads);
        self
    }

    /// `config` with this call's token and hook installed. The engine adds the thread budget,
    /// which also has an engine-wide default.
    pub(crate) fn apply<'a>(
        &self,
        config: &'a crate::core::config::ExtractionConfig,
    ) -> std::borrow::Cow<'a, crate::core::config::ExtractionConfig> {
        if self.cancel.is_none() && self.render_admission_hook.is_none() {
            return std::borrow::Cow::Borrowed(config);
        }
        let mut resolved = config.clone();
        if let Some(token) = &self.cancel {
            resolved.runtime.cancel_token = Some(token.clone());
        }
        if let Some(hook) = &self.render_admission_hook {
            resolved.runtime.render_admission_hook = Some(hook.clone());
            // A hook's decisions are part of no cache key.
            resolved.use_cache = false;
        }
        std::borrow::Cow::Owned(resolved)
    }
}

/// Soft-stop state of one timed extraction.
///
/// A soft stop is the extraction time limit asking page loops to finish the page in hand and
/// return what they hold, where [`CancellationToken::cancel`] makes them fail. It is internal:
/// only the timeout wrapper requests it and only page loops observe it. A timed extraction
/// works on a [`scoped`](CancellationToken::scoped) token, so a caller's token that is reused
/// for another extraction never carries it over.
// Read only by the page loops and the timeout wrapper, which are feature-gated; a build with
// neither has no reader. ~keep
#[cfg_attr(
    not(any(
        test,
        feature = "pdf",
        feature = "ocr",
        feature = "ocr-pipeline",
        all(feature = "tokio-runtime", not(target_arch = "wasm32"))
    )),
    allow(dead_code)
)]
#[derive(Debug)]
struct StopState {
    requested: AtomicBool,
    // Counted by the PDF page loops and read by the native timeout wrapper; an OCR-only wasm build has
    // neither. ~keep
    #[cfg_attr(
        not(any(test, feature = "pdf", all(feature = "tokio-runtime", not(target_arch = "wasm32")))),
        allow(dead_code)
    )]
    active_page_loops: AtomicUsize,
    first_unread_page: AtomicU32,
    /// A pass that only decorates pages already read stopped early.
    page_pass_cut: AtomicBool,
    // Written by the picture reads and read by the native timeout wrapper. ~keep
    #[cfg_attr(
        not(any(test, all(feature = "tokio-runtime", not(target_arch = "wasm32")))),
        allow(dead_code)
    )]
    background_read_overtaken: AtomicBool,
    #[cfg_attr(
        not(any(test, all(feature = "tokio-runtime", not(target_arch = "wasm32")))),
        allow(dead_code)
    )]
    unread_pictures: AtomicUsize,
    #[cfg_attr(
        not(any(test, all(feature = "tokio-runtime", not(target_arch = "wasm32")))),
        allow(dead_code)
    )]
    first_page_with_an_unread_picture: AtomicU32,
    deadline: OnceLock<Instant>,
    stage_cut: AtomicBool,
    #[cfg(all(
        any(feature = "ocr", feature = "ocr-pipeline"),
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    end_work: OnceLock<std::time::Duration>,
    /// When the time limit was set.
    #[cfg(all(
        any(feature = "ocr", feature = "ocr-pipeline"),
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    armed: OnceLock<Instant>,
}

impl Default for StopState {
    fn default() -> Self {
        Self {
            requested: AtomicBool::new(false),
            active_page_loops: AtomicUsize::new(0),
            first_unread_page: AtomicU32::new(NO_UNREAD_PAGE),
            page_pass_cut: AtomicBool::new(false),
            background_read_overtaken: AtomicBool::new(false),
            unread_pictures: AtomicUsize::new(0),
            first_page_with_an_unread_picture: AtomicU32::new(NO_UNREAD_PAGE),
            deadline: OnceLock::new(),
            stage_cut: AtomicBool::new(false),
            #[cfg(all(
                any(feature = "ocr", feature = "ocr-pipeline"),
                feature = "pdf",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            ))]
            end_work: OnceLock::new(),
            #[cfg(all(
                any(feature = "ocr", feature = "ocr-pipeline"),
                feature = "pdf",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            ))]
            armed: OnceLock::new(),
        }
    }
}

const NO_UNREAD_PAGE: u32 = u32::MAX;

/// Marks a page loop that honours the soft stop as running; dropping it marks the loop as done.
#[cfg(any(
    test,
    feature = "pdf",
    feature = "ocr",
    all(feature = "tokio-runtime", not(target_arch = "wasm32"))
))]
#[derive(Debug)]
pub(crate) struct PageLoopGuard(Arc<StopState>);

#[cfg(any(
    test,
    feature = "pdf",
    feature = "ocr",
    all(feature = "tokio-runtime", not(target_arch = "wasm32"))
))]
impl Drop for PageLoopGuard {
    fn drop(&mut self) {
        self.0.active_page_loops.fetch_sub(1, Ordering::Relaxed);
    }
}

impl CancellationToken {
    /// Create a new, uncancelled token.
    pub fn new() -> Self {
        Self::default()
    }

    /// Request cooperative cancellation.
    ///
    /// All clones of this token will observe [`is_cancelled`](Self::is_cancelled)
    /// returning `true` on their next check. This operation is idempotent and
    /// the token remains cancelled permanently.
    ///
    /// This method does not forcibly interrupt the currently executing parser,
    /// native call, or model invocation. Extraction stops when the active path
    /// reaches an existing cancellation checkpoint, so no maximum cancellation
    /// latency is implied.
    #[inline]
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    /// Request cancellation for a hard timeout and report whether this request set the flag.
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    pub(crate) fn cancel_for_timeout(&self) -> bool {
        !self.cancelled_above() && !self.cancelled.swap(true, Ordering::Relaxed)
    }

    /// Returns `true` if cancellation has been requested on any clone, or on a token this one is a
    /// [`child`](Self::child) of.
    ///
    /// This reports the token's request flag. It does not prove that a particular
    /// extraction terminated because cancellation can race with normal completion.
    #[inline]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed) || self.cancelled_above()
    }

    #[inline]
    fn cancelled_above(&self) -> bool {
        self.inherited.iter().any(|flag| flag.load(Ordering::Relaxed))
    }

    /// A token for one input of a call: cancelled when this token is, while cancelling it, or
    /// reaching its time limit, leaves this token untouched.
    ///
    /// The timer around this token still sees the paced page reads of the child, and no other
    /// child does, so inputs that share a token do not give one another the grace of a timer.
    #[must_use]
    pub fn child(&self) -> Self {
        let mut inherited = self.inherited.clone();
        inherited.push(Arc::clone(&self.cancelled));
        Self {
            cancelled: Arc::default(),
            inherited,
            stop: Arc::default(),
            pdf_page_limit: self.pdf_page_limit,
            #[cfg(any(test, all(feature = "tokio-runtime", not(target_arch = "wasm32"))))]
            pacing: Arc::new(self.child_pacing()),
        }
    }

    #[cfg(any(test, all(feature = "tokio-runtime", not(target_arch = "wasm32"))))]
    fn child_pacing(&self) -> Pacing {
        Pacing {
            #[cfg(all(
                any(feature = "ocr", feature = "ocr-pipeline"),
                feature = "pdf",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            ))]
            paced: AtomicBool::new(false),
            #[cfg(all(
                any(feature = "ocr", feature = "ocr-pipeline"),
                feature = "pdf",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            ))]
            outer: Some(Arc::clone(&self.pacing)),
            #[cfg(all(
                any(feature = "ocr", feature = "ocr-pipeline"),
                feature = "pdf",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            ))]
            job: Arc::clone(&self.pacing.job),
        }
    }

    /// A token that shares this token's cancellation but has its own soft-stop state.
    #[cfg(any(test, all(feature = "tokio-runtime", not(target_arch = "wasm32"))))]
    pub(crate) fn scoped(&self) -> Self {
        Self {
            cancelled: Arc::clone(&self.cancelled),
            inherited: self.inherited.clone(),
            stop: Arc::default(),
            pdf_page_limit: self.pdf_page_limit,
            pacing: Arc::clone(&self.pacing),
        }
    }

    /// Ask page loops to stop at the next page boundary and return the pages they hold.
    #[cfg(any(test, all(feature = "tokio-runtime", not(target_arch = "wasm32"))))]
    pub(crate) fn request_stop(&self) {
        self.stop.requested.store(true, Ordering::Relaxed);
    }

    /// Record the instant the extraction time limit ends, for stages that run too long between two
    /// awaits to be reached by the timeout: the future that enforces the limit is polled by the
    /// extraction's own task, so a model call that never yields keeps it from firing at all.
    #[cfg(any(test, all(feature = "tokio-runtime", not(target_arch = "wasm32"))))]
    pub(crate) fn set_deadline(&self, deadline: Instant) {
        let _ = self.stop.deadline.set(deadline);
        #[cfg(all(
            any(feature = "ocr", feature = "ocr-pipeline"),
            feature = "pdf",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let _ = self.stop.armed.set(now());
    }

    /// Whether the extraction time limit has been reached: a stop was requested or the deadline
    /// passed. Stages that run model calls ask this between batches and stop early when it holds.
    pub(crate) fn time_limit_reached(&self) -> bool {
        self.stop_requested() || self.deadline_elapsed()
    }

    /// Whether half of the time limit or more is used. An optional check stops there.
    #[cfg(all(
        feature = "ocr",
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    pub(crate) fn past_half_of_time_limit(&self) -> bool {
        self.nearest_limit()
            .is_some_and(|(end, start)| now().saturating_duration_since(start) >= end.saturating_duration_since(now()))
    }

    /// The end and the start of the time limit that ends first: the token's own or that of its server job.
    #[cfg(all(
        feature = "ocr",
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    fn nearest_limit(&self) -> Option<(Instant, Instant)> {
        let own = self.stop.deadline.get().copied().zip(self.stop.armed.get().copied());
        own.into_iter().chain(self.pacing.job.get().copied()).min()
    }

    /// The whole time limit, from the moment it was armed to its deadline.
    #[cfg(all(
        feature = "ocr",
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    pub(crate) fn time_limit(&self) -> Option<std::time::Duration> {
        self.nearest_limit()
            .map(|(end, start)| end.saturating_duration_since(start))
    }

    /// A time limit that started `used` ago and ends `left` from now.
    #[cfg(all(
        test,
        feature = "ocr",
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    pub(crate) fn set_used_deadline(&self, used: std::time::Duration, left: std::time::Duration) {
        let now = now();
        let _ = self.stop.deadline.set(now + left);
        let _ = self.stop.armed.set(now.checked_sub(used).expect("an earlier instant"));
    }

    /// Whether the recorded deadline has passed, independently of the cooperative stop flag.
    pub(crate) fn deadline_elapsed(&self) -> bool {
        self.stop.deadline.get().is_some_and(|deadline| now() >= *deadline)
    }

    /// Pace the page reads that follow so that the extraction ends inside its time limit. The time used
    /// until now stands for the work that is left after the reads.
    #[cfg(all(
        any(feature = "ocr", feature = "ocr-pipeline"),
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    pub(crate) fn pace_page_reads(&self) {
        let job_start = || self.pacing.job.get().map(|(_, start)| start);
        if let Some(armed) = self.stop.armed.get().or_else(job_start) {
            let _ = self.stop.end_work.set(now().saturating_duration_since(*armed));
            let mut pacing = Some(&self.pacing);
            while let Some(timer) = pacing {
                timer.paced.store(true, Ordering::Relaxed);
                pacing = timer.outer.as_ref();
            }
        }
    }

    /// The instant the limit ends and the time to leave before it, for paced page reads.
    #[cfg(all(
        any(feature = "ocr", feature = "ocr-pipeline"),
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    pub(crate) fn page_read_pace(&self) -> Option<(Instant, std::time::Duration)> {
        let job_end = self.pacing.job.get().map(|(end, _)| *end);
        let deadline = self.stop.deadline.get().copied().into_iter().chain(job_end).min()?;
        Some((deadline, *self.stop.end_work.get()?))
    }

    /// Whether page reads under this token are paced, so that an outer timer owes them the grace.
    #[cfg(all(
        feature = "tokio-runtime",
        not(target_arch = "wasm32"),
        any(
            feature = "api",
            all(test, any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf")
        )
    ))]
    pub(crate) fn has_paced_reads(&self) -> bool {
        #[cfg(all(
            any(feature = "ocr", feature = "ocr-pipeline"),
            feature = "pdf",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        {
            self.pacing.paced.load(Ordering::Relaxed)
        }
        #[cfg(not(all(
            any(feature = "ocr", feature = "ocr-pipeline"),
            feature = "pdf",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        )))]
        {
            false
        }
    }

    /// Give the page reads of a server job its end, which one timer sets for all its documents.
    #[cfg(feature = "api")]
    pub(crate) fn set_job_limit(&self, limit: std::time::Duration) {
        #[cfg(all(
            any(feature = "ocr", feature = "ocr-pipeline"),
            feature = "pdf",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        {
            let now = now();
            let _ = self.pacing.job.set((now + limit, now));
        }
        let _ = limit;
    }

    /// Record that a post-processing stage, or a paced page read, gave up output because of the time limit.
    pub(crate) fn note_stage_cut(&self) {
        self.stop.stage_cut.store(true, Ordering::Relaxed);
    }

    /// Whether the returned document is partial: a page loop left pages unread, a picture has no read
    /// or a post-processing stage dropped its output. Such a document must not be cached.
    pub(crate) fn result_is_partial(&self) -> bool {
        self.cut_short_by_time_limit() || self.stop.stage_cut.load(Ordering::Relaxed) || self.unread_pictures() > 0
    }

    /// Returns `true` once [`request_stop`](Self::request_stop) was called on this extraction's token.
    pub(crate) fn stop_requested(&self) -> bool {
        self.stop.requested.load(Ordering::Relaxed)
    }

    /// Mark a page loop that honours [`stop_requested`](Self::stop_requested) as running, so the
    /// timeout wrapper knows that waiting for it can return a partial result. The mark ends when
    /// the guard is dropped, so a timeout in a later stage does not wait for a loop that is over.
    /// Offloaded post-processing stages hold it too: the limit can fire while one of them runs.
    #[cfg(any(
        test,
        feature = "pdf",
        feature = "ocr",
        all(feature = "tokio-runtime", not(target_arch = "wasm32"))
    ))]
    pub(crate) fn enter_page_loop(&self) -> PageLoopGuard {
        self.stop.active_page_loops.fetch_add(1, Ordering::Relaxed);
        PageLoopGuard(Arc::clone(&self.stop))
    }

    #[cfg(any(test, all(feature = "tokio-runtime", not(target_arch = "wasm32"))))]
    pub(crate) fn page_loop_running(&self) -> bool {
        self.stop.active_page_loops.load(Ordering::Relaxed) > 0
    }

    /// Whether an extraction at its limit can still return a partial result: a page loop is running,
    /// or its page reads are paced, so a read may have given up and the rest of the work remains. So
    /// does one that the limit already cut: only the later stages of the pages it kept remain.
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    pub(crate) fn keeps_partial_result(&self) -> bool {
        self.own_reads_are_paced()
            || self.page_loop_running()
            || self.first_unread_page().is_some()
            || self.result_is_partial()
    }

    /// Whether the page reads of this extraction are paced. The grace period is then theirs, and what
    /// they gave up is a partial result.
    #[cfg(any(test, all(feature = "tokio-runtime", not(target_arch = "wasm32"))))]
    fn own_reads_are_paced(&self) -> bool {
        #[cfg(all(
            any(feature = "ocr", feature = "ocr-pipeline"),
            feature = "pdf",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        {
            self.stop.end_work.get().is_some()
        }
        #[cfg(not(all(
            any(feature = "ocr", feature = "ocr-pipeline"),
            feature = "pdf",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        )))]
        {
            false
        }
    }

    /// Record that the time limit fell in a read of a picture on another background, which can be dropped.
    #[cfg(any(test, all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32"))))]
    pub(crate) fn note_background_read_overtaken(&self) {
        self.stop.background_read_overtaken.store(true, Ordering::Relaxed);
    }

    /// Record that the time limit left a picture without any read, and its page (1-based) when known.
    #[cfg(any(test, all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32"))))]
    pub(crate) fn note_unread_picture(&self, page: Option<u32>) {
        self.stop
            .first_page_with_an_unread_picture
            .fetch_min(page.unwrap_or(NO_UNREAD_PAGE), Ordering::Relaxed);
        self.stop.unread_pictures.fetch_add(1, Ordering::Relaxed);
    }

    /// The lowest page (1-based) that is known to hold a picture without any read.
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    pub(crate) fn first_page_with_an_unread_picture(&self) -> Option<u32> {
        match self.stop.first_page_with_an_unread_picture.load(Ordering::Relaxed) {
            NO_UNREAD_PAGE => None,
            page => Some(page),
        }
    }

    /// How many pictures the time limit left without any read. A document that is returned names them.
    pub(crate) fn unread_pictures(&self) -> usize {
        self.stop.unread_pictures.load(Ordering::Relaxed)
    }

    /// Whether the grace period that a droppable read opened cost the text of a picture. Such an
    /// extraction ends with the timeout error. A stage that was cut is no lost text: the text that was
    /// read stays, and a warning names the stage.
    #[cfg(any(test, all(feature = "tokio-runtime", not(target_arch = "wasm32"))))]
    pub(crate) fn lost_text_to_time_limit(&self) -> bool {
        self.stop.background_read_overtaken.load(Ordering::Relaxed)
            && !self.own_reads_are_paced()
            && self.first_unread_page().is_none()
            && self.unread_pictures() > 0
    }

    /// Record that a page loop stopped before reading `page` (1-based). The lowest page wins.
    #[cfg(any(test, feature = "pdf"))]
    pub(crate) fn note_unread_page(&self, page: u32) {
        self.stop.first_unread_page.fetch_min(page, Ordering::Relaxed);
    }

    /// Put the first unread page back to `page` after a run whose result is not returned.
    #[cfg(all(
        any(feature = "ocr", feature = "ocr-pipeline"),
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    pub(crate) fn restore_first_unread_page(&self, page: Option<u32>) {
        self.stop
            .first_unread_page
            .store(page.unwrap_or(NO_UNREAD_PAGE), Ordering::Relaxed);
    }

    /// Record that a table or structure pass stopped early. The text of its pages is already read,
    /// so no page is reported as unread.
    #[cfg(any(feature = "pdf", all(test, feature = "tokio-runtime")))]
    pub(crate) fn note_page_pass_cut(&self) {
        self.stop.page_pass_cut.store(true, Ordering::Relaxed);
    }

    /// Whether the extraction time limit cut a page loop short: the stop was requested and a loop left
    /// pages unread, or a table or structure pass stopped early. The stages after such a loop only
    /// decorate the pages already read, so they give way to returning them inside the grace period.
    pub(crate) fn cut_short_by_time_limit(&self) -> bool {
        self.stop_requested() && (self.first_unread_page().is_some() || self.stop.page_pass_cut.load(Ordering::Relaxed))
    }

    /// The lowest page (1-based) a stopped page loop did not read, if any loop stopped early.
    pub(crate) fn first_unread_page(&self) -> Option<u32> {
        match self.stop.first_unread_page.load(Ordering::Relaxed) {
            NO_UNREAD_PAGE => None,
            page => Some(page),
        }
    }
}

pub(crate) fn check_cancelled(token: Option<&CancellationToken>) -> crate::Result<()> {
    if token.is_some_and(CancellationToken::is_cancelled) {
        return Err(crate::XbergError::Cancelled);
    }
    Ok(())
}

/// Fails with [`crate::XbergError::Cancelled`] once the token is cancelled or the extraction time
/// limit is reached. For loops with no partial result to return: the timeout wrapper discards
/// what such a loop would still produce.
// Read only by the PST, PPTX, NER model and transcription loops, which are feature-gated. ~keep
#[cfg_attr(
    not(any(
        feature = "email",
        feature = "office",
        feature = "ner-onnx",
        feature = "ner-candle-backend",
        feature = "transcription"
    )),
    allow(dead_code)
)]
pub(crate) fn check_stopped(token: Option<&CancellationToken>) -> crate::Result<()> {
    if token.is_some_and(|token| token.is_cancelled() || token.time_limit_reached()) {
        return Err(crate::XbergError::Cancelled);
    }
    Ok(())
}

/// Cancels the extraction a request started when the request future is dropped.
///
/// Dropping a handler future stops its `await` but not blocking work already running; that
/// work stops only by observing the token. [`disarm`](Self::disarm) once the extraction has
/// returned so a finished request does not signal a token other work might still hold.
#[cfg(any(feature = "api", feature = "mcp"))]
pub(crate) struct CancelOnDrop(Option<CancellationToken>);

#[cfg(any(feature = "api", feature = "mcp"))]
impl CancelOnDrop {
    /// Create a fresh token and the guard that cancels it on drop.
    pub(crate) fn new() -> Self {
        Self(Some(CancellationToken::new()))
    }

    /// The guarded token, for tests that assert it is cancelled.
    #[cfg(all(test, feature = "api"))]
    pub(crate) fn token(&self) -> CancellationToken {
        self.0
            .clone()
            .expect("only `disarm`, which consumes the guard, removes the token")
    }

    /// Per-call options carrying the guarded token.
    pub(crate) fn options(&self) -> ExtractOptions {
        ExtractOptions {
            cancel: self.0.clone(),
            ..Default::default()
        }
    }

    pub(crate) fn disarm(mut self) {
        self.0 = None;
    }
}

#[cfg(any(feature = "api", feature = "mcp"))]
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(token) = self.0.take() {
            token.cancel();
        }
    }
}

impl Serialize for CancellationToken {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let state = self.is_cancelled();
        state.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CancellationToken {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let cancelled = bool::deserialize(deserializer)?;
        Ok(CancellationToken {
            cancelled: Arc::new(AtomicBool::new(cancelled)),
            inherited: Vec::new(),
            stop: Arc::default(),
            pdf_page_limit: None,
            #[cfg(any(test, all(feature = "tokio-runtime", not(target_arch = "wasm32"))))]
            pacing: Arc::default(),
        })
    }
}

/// A post-processor that reports the token of a call whose content it recognises and then never returns.
#[cfg(all(test, any(feature = "api", feature = "mcp")))]
pub(crate) mod probe {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::Duration;

    use tokio::sync::mpsc;

    use super::CancellationToken;
    use crate::core::config::ExtractionConfig;
    use crate::plugins::{Plugin, PostProcessor, ProcessingStage, register_post_processor};
    use crate::types::ExtractedDocument;

    const PREFIX: &str = "cancel-probe:";
    const NAME: &str = "cancel-probe";

    type Routes = Mutex<HashMap<String, mpsc::UnboundedSender<Option<CancellationToken>>>>;

    fn routes() -> &'static Routes {
        static ROUTES: OnceLock<Routes> = OnceLock::new();
        ROUTES.get_or_init(Default::default)
    }

    struct TokenProbe;

    impl Plugin for TokenProbe {
        fn name(&self) -> &str {
            NAME
        }
    }

    #[async_trait::async_trait]
    impl PostProcessor for TokenProbe {
        async fn process(&self, result: &mut ExtractedDocument, config: &ExtractionConfig) -> crate::Result<()> {
            let token = config.runtime.cancel_token.clone();
            if let Some(sender) = routes().lock().unwrap().get(&result.content) {
                let _ = sender.send(token);
            }
            std::future::pending().await
        }

        fn processing_stage(&self) -> ProcessingStage {
            ProcessingStage::Early
        }

        fn should_process(&self, result: &ExtractedDocument, _config: &ExtractionConfig) -> bool {
            result.content.starts_with(PREFIX)
        }
    }

    /// Receives the token of the call whose input is [`Probe::content`].
    pub(crate) struct Probe {
        content: String,
        seen: mpsc::UnboundedReceiver<Option<CancellationToken>>,
    }

    impl Probe {
        /// Each test names its own call; the registry is process-wide.
        pub(crate) fn register(call: &str) -> Self {
            // Other tests clear the registry, so register on every use; a repeat is rejected harmlessly.
            // A registry held by another test's extraction rejects the update until it finishes, so retry.
            // Tests that use a probe are `#[serial]`, which keeps the clearing tests out of the interval
            // between this registration and the extraction's processor snapshot.
            for _ in 0..1000 {
                match register_post_processor(Arc::new(TokenProbe)) {
                    Err(crate::XbergError::RegistryBusy { .. }) => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    _ => break,
                }
            }
            let content = format!("{PREFIX}{call}");
            let (sender, seen) = mpsc::unbounded_channel();
            routes().lock().unwrap().insert(content.clone(), sender);
            Self { content, seen }
        }

        /// The plain-text content that makes a call reach the probe.
        pub(crate) fn content(&self) -> &str {
            &self.content
        }

        /// The token of the next call that reaches the probe.
        pub(crate) async fn token(&mut self) -> CancellationToken {
            tokio::time::timeout(Duration::from_secs(60), self.seen.recv())
                .await
                .expect("the extraction must reach the probe")
                .expect("the probe stays routed")
                .expect("the call must run with a cancellation token")
        }
    }

    pub(crate) async fn assert_cancelled(token: &CancellationToken) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !token.is_cancelled() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the extraction's token must be cancelled");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_render_admission_hook_is_installed_in_the_runtime_of_the_call() {
        let hook = RenderAdmissionHook::new(|_| crate::core::config::RenderAdmissionDecision::Skip);
        let options = ExtractOptions::new().with_render_admission_hook(hook);
        let config = crate::core::config::ExtractionConfig::default();

        let applied = options.apply(&config);

        assert!(applied.runtime.render_admission_hook.is_some());
        assert!(applied.runtime.cancel_token.is_none());
        assert!(config.runtime.render_admission_hook.is_none());
    }

    #[test]
    fn a_call_with_a_render_admission_hook_does_not_use_the_extraction_cache() {
        let hook = RenderAdmissionHook::new(|_| crate::core::config::RenderAdmissionDecision::Skip);
        let config = crate::core::config::ExtractionConfig {
            use_cache: true,
            ..Default::default()
        };

        let hooked = ExtractOptions::new().with_render_admission_hook(hook);
        let cancellable = ExtractOptions::new().with_cancel(CancellationToken::new());

        assert!(!hooked.apply(&config).use_cache);
        assert!(cancellable.apply(&config).use_cache);
    }

    #[test]
    fn options_without_a_token_borrow_the_configuration() {
        let config = crate::core::config::ExtractionConfig::default();

        assert!(matches!(
            ExtractOptions::new().apply(&config),
            std::borrow::Cow::Borrowed(_)
        ));
        let token = CancellationToken::new();
        let applied = ExtractOptions::new().with_cancel(token.clone()).apply(&config);
        token.cancel();
        assert!(
            applied
                .runtime
                .cancel_token
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
        );
        assert!(config.runtime.cancel_token.is_none());
    }

    #[test]
    fn check_cancelled_only_rejects_a_cancelled_token() {
        let token = CancellationToken::new();
        assert!(check_cancelled(None).is_ok());
        assert!(check_cancelled(Some(&token)).is_ok());

        token.cancel();
        assert!(matches!(
            check_cancelled(Some(&token)),
            Err(crate::XbergError::Cancelled)
        ));
    }

    #[cfg(any(feature = "api", feature = "mcp"))]
    #[test]
    fn cancel_on_drop_cancels_the_installed_token_only_while_armed() {
        let guard = CancelOnDrop::new();
        let token = guard.options().cancel.expect("the guard holds a token");
        assert!(!token.is_cancelled());
        drop(guard);
        assert!(token.is_cancelled(), "dropping the guard must cancel the extraction");

        let guard = CancelOnDrop::new();
        let token = guard.options().cancel.expect("the guard holds a token");
        guard.disarm();
        assert!(!token.is_cancelled(), "a disarmed guard must leave the token alone");
    }

    #[test]
    fn test_new_token_is_not_cancelled() {
        let token = CancellationToken::new();
        assert!(!token.is_cancelled());
    }

    #[test]
    fn test_cancel_sets_flag() {
        let token = CancellationToken::new();
        token.cancel();
        assert!(token.is_cancelled());
    }

    #[test]
    fn test_clone_shares_state() {
        let token = CancellationToken::new();
        let clone = token.clone();
        assert!(!clone.is_cancelled());
        token.cancel();
        assert!(clone.is_cancelled());
    }

    #[test]
    fn test_cancel_is_idempotent() {
        let token = CancellationToken::new();
        token.cancel();
        token.cancel();
        assert!(token.is_cancelled());
    }

    #[test]
    fn test_default_is_not_cancelled() {
        let token = CancellationToken::default();
        assert!(!token.is_cancelled());
    }

    #[test]
    fn a_scoped_token_shares_cancellation_but_not_the_soft_stop() {
        let caller = CancellationToken::new();
        let scoped = caller.scoped();
        scoped.request_stop();
        scoped.note_unread_page(3);

        assert!(scoped.stop_requested());
        assert!(!caller.stop_requested(), "the caller's token must not carry the stop");
        assert_eq!(caller.first_unread_page(), None);

        caller.cancel();
        assert!(scoped.is_cancelled());
        let next_extraction = caller.scoped();
        assert!(!next_extraction.stop_requested());
    }

    #[test]
    fn cancelling_a_child_leaves_its_parent_and_siblings_running() {
        let parent = CancellationToken::new();
        let (child, sibling) = (parent.child(), parent.child());

        child.cancel();

        assert!(child.is_cancelled());
        assert!(!parent.is_cancelled());
        assert!(!sibling.is_cancelled());
    }

    #[test]
    fn cancelling_a_parent_cancels_its_descendants() {
        let mut parent = CancellationToken::new();
        parent.pdf_page_limit = Some(3);
        let child = parent.child();
        let grandchild = child.child();

        parent.cancel();

        assert!(child.is_cancelled());
        assert!(grandchild.is_cancelled());
        assert_eq!(grandchild.pdf_page_limit, Some(3));
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[test]
    fn a_time_limit_after_the_parent_was_cancelled_is_not_the_cause() {
        let parent = CancellationToken::new();
        let child = parent.child();
        parent.cancel();

        assert!(!child.cancel_for_timeout());
    }

    #[cfg(all(
        any(feature = "ocr", feature = "ocr-pipeline"),
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    #[test]
    fn paced_reads_reach_their_own_timer_and_the_one_around_it_only() {
        let job = CancellationToken::new();
        let (first, second) = (job.child(), job.child());
        let reads = first.scoped();
        reads.set_deadline(Instant::now());
        reads.pace_page_reads();

        assert!(first.has_paced_reads());
        assert!(
            job.has_paced_reads(),
            "the timer around the document owes the grace too"
        );
        assert!(!second.has_paced_reads(), "another document must not get the grace");
        assert!(!job.child().has_paced_reads(), "a later document must not get it");
        job.cancel();
        assert!(first.is_cancelled());
    }

    #[test]
    fn only_an_unread_picture_after_a_dropped_read_loses_text() {
        let token = CancellationToken::new();
        token.note_unread_picture(None);
        assert!(
            !token.lost_text_to_time_limit(),
            "no droppable read opened the grace period"
        );
        token.note_background_read_overtaken();
        assert!(token.lost_text_to_time_limit());
        token.note_stage_cut();
        assert!(
            token.lost_text_to_time_limit(),
            "a cut stage does not bring the picture back"
        );
        token.note_unread_page(2);
        assert!(!token.lost_text_to_time_limit(), "the warning names the unread page");

        let dropped_only = CancellationToken::new();
        dropped_only.note_background_read_overtaken();
        assert!(!dropped_only.lost_text_to_time_limit());
        dropped_only.note_stage_cut();
        assert!(
            !dropped_only.lost_text_to_time_limit(),
            "a cut stage leaves the text as it was read"
        );
        assert!(dropped_only.result_is_partial(), "the document must not be cached");
    }

    #[cfg(all(
        any(feature = "ocr", feature = "ocr-pipeline"),
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    #[test]
    fn a_paced_extraction_keeps_its_partial_result_after_a_dropped_background_read() {
        let token = CancellationToken::new();
        token.set_deadline(Instant::now() + std::time::Duration::from_secs(60));
        token.pace_page_reads();
        token.note_background_read_overtaken();
        token.note_unread_picture(None);
        assert!(token.keeps_partial_result());
        assert!(!token.lost_text_to_time_limit(), "the paced reads own the grace period");
        assert!(
            token.result_is_partial(),
            "a document without the read of a picture is not cached"
        );
    }

    #[test]
    fn a_page_loop_is_running_until_its_guard_drops() {
        let token = CancellationToken::new();
        assert!(!token.page_loop_running());

        let guard = token.enter_page_loop();
        let second = token.enter_page_loop();
        assert!(token.page_loop_running());
        drop(guard);
        assert!(token.page_loop_running());
        drop(second);
        assert!(!token.page_loop_running());
    }

    #[test]
    fn the_lowest_unread_page_wins() {
        let token = CancellationToken::new();
        token.note_unread_page(9);
        token.note_unread_page(4);
        token.note_unread_page(6);
        assert_eq!(token.first_unread_page(), Some(4));
    }

    #[test]
    fn a_time_limit_cuts_a_page_loop_short_only_with_a_stop_and_an_unread_page() {
        let token = CancellationToken::new();
        assert!(!token.cut_short_by_time_limit());

        token.request_stop();
        assert!(
            !token.cut_short_by_time_limit(),
            "a stop that left no page unread cut nothing short"
        );

        token.note_unread_page(5);
        assert!(token.cut_short_by_time_limit());

        let unstopped = CancellationToken::new();
        unstopped.note_unread_page(5);
        assert!(!unstopped.cut_short_by_time_limit());
    }

    #[test]
    fn the_time_limit_is_reached_by_a_stop_request_or_a_passed_deadline_only() {
        let token = CancellationToken::new();
        assert!(!token.time_limit_reached(), "no deadline and no stop is no limit");

        token.set_deadline(Instant::now() + std::time::Duration::from_secs(3600));
        assert!(!token.time_limit_reached());

        let past = CancellationToken::new();
        past.set_deadline(Instant::now());
        assert!(past.time_limit_reached(), "a passed deadline needs no stop request");

        let stopped = CancellationToken::new();
        stopped.request_stop();
        assert!(stopped.time_limit_reached());
    }

    /// A server job has no deadline of its own on the token, so an optional check must see the job's end.
    #[cfg(all(
        feature = "api",
        feature = "ocr",
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    #[test]
    fn the_limit_of_a_server_job_bounds_an_optional_check() {
        use std::time::Duration;

        let token = CancellationToken::new();
        assert_eq!(token.time_limit(), None);
        assert!(!token.past_half_of_time_limit());

        token.set_job_limit(Duration::from_secs(600));
        assert_eq!(token.time_limit(), Some(Duration::from_secs(600)));
        assert!(!token.past_half_of_time_limit());

        token.set_used_deadline(Duration::from_secs(20), Duration::from_secs(20));
        assert_eq!(
            token.time_limit(),
            Some(Duration::from_secs(40)),
            "the limit that ends first"
        );
        assert!(token.past_half_of_time_limit());

        let late = CancellationToken::new();
        late.set_job_limit(Duration::ZERO);
        assert!(late.past_half_of_time_limit(), "the job has no time left");
    }

    #[test]
    fn a_stage_cut_makes_the_result_partial_even_when_no_page_was_left_unread() {
        let token = CancellationToken::new();
        assert!(!token.result_is_partial());

        token.note_stage_cut();
        assert!(token.result_is_partial());
        assert!(!token.cut_short_by_time_limit(), "the page loops were not cut short");

        let unread = CancellationToken::new();
        unread.request_stop();
        unread.note_unread_page(2);
        assert!(unread.result_is_partial());
    }
}
