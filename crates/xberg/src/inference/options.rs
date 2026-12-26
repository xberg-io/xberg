//! Process-wide ONNX Runtime session options shared by every ORT-backed feature.

use serde::{Deserialize, Serialize};

/// Process-wide ONNX Runtime session options shared by every ORT-backed feature.
///
/// `memory_pattern` and `cpu_arena` apply to every ONNX Runtime session xberg builds:
/// embeddings, reranking, sparse embeddings, late-interaction, local classification/captioning,
/// PaddleOCR, layout detection, table structure, orientation detection (Sceptre's included), Whisper
/// and GLiNER, but not the Sceptre OCR text models. The pure-Rust tract backends ignore them, and a build with no ONNX Runtime feature exposes these
/// options without having a session to apply them to.
///
/// In a build without `sceptre-ocr-ort`, `max_threads` sizes the one intra-op thread pool that
/// every ONNX Runtime session in the process shares, including layout detection, SLANet, TATR, the
/// inference backend, PaddleOCR, Whisper, GLiNER and local classification/captioning. The pool is
/// created with the first model load; a later change only logs a warning and does not resize it.
/// Layout, TATR, SLANet and table-classifier caches drop the per-session thread budget from their
/// keys while the shared pool is active, so a changed budget reuses the resident session instead
/// of rebuilding it.
///
/// With `sceptre-ocr-ort` (part of `full`) there is no shared pool, and each session has its own
/// intra-op threads. A set `max_threads` is then that count for embedding, reranking,
/// sparse-embedding, late-interaction, layout detection, table structure and classification, formula
/// recognition, orientation detection, local classification/captioning, Whisper and GLiNER
/// sessions, in place of any thread budget of the call. PaddleOCR and Sceptre OCR text sessions
/// take xberg's thread budget.
///
/// The defaults reproduce the historical behaviour: ORT's memory-pattern planner and
/// CPU arena stay enabled and the intra-op thread count follows the default thread
/// budget. Both ORT features retain allocations sized by the largest batch seen, which
/// is what makes resident memory grow with variable-length embedding batches and never
/// shrink. Turning them off trades some throughput for a bounded footprint.
///
/// Options are read when a session is built. [`set_ort_session_options`] clears the retrieval,
/// PaddleOCR, Whisper and GLiNER caches and the Tesseract and PaddleOCR orientation detectors when
/// the options change, so those engines are rebuilt on next use; a caller still holding an engine
/// keeps its old session until it drops it. Layout, table, local classification/captioning and
/// Sceptre orientation models that are already resident keep their sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OrtSessionOptions {
    /// Enable ORT's memory-pattern optimization. Disable for variable input sizes.
    /// Default `true`.
    pub memory_pattern: bool,
    /// Enable the CPU execution provider's arena allocator. Disable so freed tensors
    /// return to the system allocator instead of being retained. Applies to the CPU
    /// execution provider only; CUDA/TensorRT device arenas are unaffected. Default `true`.
    pub cpu_arena: bool,
    /// Size of the one intra-op thread pool every ONNX Runtime session in the process shares, or,
    /// with `sceptre-ocr-ort`, which has no shared pool, the intra-op threads of each session
    /// named in the type documentation.
    /// `None` (default) uses the standard thread budget (`min(cores, 8)` or the cgroup quota).
    /// Values below 1, negative ones included, are raised to 1. The shared pool is created with
    /// the first model load, so set this before then: a later change does not resize it (a warning
    /// is logged). Only ORT intra-op threads are changed; `EMBED_SEMAPHORE` and other
    /// `resolve_thread_budget` callers are unaffected. ONNX Runtime builds that use OpenMP
    /// ignore this setting; configure `OMP_NUM_THREADS` for those builds.
    // ~keep Signed rather than `usize`: every language binding hands over a signed integer,
    // and the core has to see a negative value to raise it to 1 instead of letting the cast
    // wrap to `usize::MAX` at the binding boundary.
    pub max_threads: Option<i32>,
}

impl OrtSessionOptions {
    pub(crate) const DEFAULT: Self = Self {
        memory_pattern: true,
        cpu_arena: true,
        max_threads: None,
    };
}

// ~keep Literal fields rather than `Self::DEFAULT`: alef reads binding defaults from this impl.
impl Default for OrtSessionOptions {
    fn default() -> Self {
        Self {
            memory_pattern: true,
            cpu_arena: true,
            max_threads: None,
        }
    }
}

/// The intra-op threads `options` asks for: `max_threads` raised to at least 1, else the standard
/// thread budget. It sizes the shared pool, and each session that owns its threads.
#[cfg(ort_session_providers)]
// A build whose environment is Sceptre's and builds none of these sessions has no caller. ~keep
#[allow(dead_code)]
pub(crate) fn intra_thread_count(options: &OrtSessionOptions) -> usize {
    configured_thread_count(options).unwrap_or_else(|| crate::core::config::concurrency::resolve_thread_budget(None))
}

/// `options.max_threads` raised to at least 1, or `None` when the caller did not set it, so that a
/// session with a thread budget of its own keeps that budget.
#[cfg(ort_session_providers)]
pub(crate) fn configured_thread_count(options: &OrtSessionOptions) -> Option<usize> {
    options.max_threads.map(|n| usize::try_from(n.max(1)).unwrap_or(1))
}

/// The execution provider and device a session is built with, as a part of an engine cache key.
#[cfg(any(onnx_retrieval, feature = "transcription", feature = "ner-onnx"))]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct OnnxAccelerationCacheKey {
    provider: crate::core::config::acceleration::ExecutionProviderType,
    device_id: u32,
}

#[cfg(any(onnx_retrieval, feature = "transcription", feature = "ner-onnx"))]
impl OnnxAccelerationCacheKey {
    pub(crate) fn new(acceleration: Option<&crate::core::config::acceleration::AccelerationConfig>) -> Self {
        let provider = crate::inference::discovery::resolve_execution_provider(acceleration);
        Self::from_resolved(provider, acceleration.map_or(0, |config| config.device_id))
    }

    pub(crate) fn from_resolved(
        provider: crate::core::config::acceleration::ExecutionProviderType,
        configured_device_id: u32,
    ) -> Self {
        let device_id = match provider {
            crate::core::config::acceleration::ExecutionProviderType::Cuda
            | crate::core::config::acceleration::ExecutionProviderType::TensorRt => configured_device_id,
            _ => 0,
        };
        Self { provider, device_id }
    }
}

/// Apply `memory_pattern` and `cpu_arena` to a session builder. Call it after the execution
/// providers are registered, so the CPU provider it adds does not take priority over them.
#[cfg(all(
    ort_session_providers,
    any(
        feature = "onnx-runtime",
        feature = "layout-detection",
        all(inference_ort, any(layout_detection, auto_rotate)),
        feature = "transcription",
        feature = "ner-onnx"
    )
))]
pub(crate) fn apply_memory_options(
    mut builder: ort::session::builder::SessionBuilder,
    options: &OrtSessionOptions,
) -> ort::Result<ort::session::builder::SessionBuilder> {
    #[cfg(test)]
    APPLIED_MEMORY_OPTIONS.with(|applied| applied.borrow_mut().push((options.memory_pattern, options.cpu_arena)));
    if !options.memory_pattern {
        builder = builder
            .with_memory_pattern(false)
            .map_err(|e| ort::Error::new(e.message()))?;
    }
    if !options.cpu_arena {
        // Only sets the session-wide CPU arena flag; it does not change which
        // execution providers run the graph.
        builder = builder
            .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])
            .map_err(|e| ort::Error::new(e.message()))?;
    }
    Ok(builder)
}

#[cfg(all(
    test,
    ort_session_providers,
    any(
        feature = "onnx-runtime",
        feature = "layout-detection",
        all(inference_ort, any(layout_detection, auto_rotate)),
        feature = "transcription",
        feature = "ner-onnx"
    )
))]
thread_local! {
    /// `(memory_pattern, cpu_arena)` of each [`apply_memory_options`] call on this thread: ONNX Runtime
    /// does not report the options a session was built with.
    pub(crate) static APPLIED_MEMORY_OPTIONS: std::cell::RefCell<Vec<(bool, bool)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

static SESSION_OPTIONS: std::sync::RwLock<OrtSessionOptions> = std::sync::RwLock::new(OrtSessionOptions::DEFAULT);

/// Set the [`OrtSessionOptions`] used for ONNX sessions built from now on.
///
/// When the options actually change, the embedding, reranking, sparse-embedding,
/// late-interaction, Whisper and GLiNER caches, the Tesseract orientation detectors and the
/// PaddleOCR engine pools are cleared, so those engines are rebuilt with the new options on next
/// use. The Sceptre orientation detector keeps its session.
pub fn set_ort_session_options(options: &OrtSessionOptions) {
    let changed = {
        let mut guard = SESSION_OPTIONS.write().unwrap_or_else(|e| e.into_inner());
        let changed = *guard != *options;
        guard.clone_from(options);
        changed
    };
    #[cfg(any(ort_session_providers, feature = "ner-onnx"))]
    if let Some(pool) = crate::inference::discovery::shared_thread_pool_size() {
        let requested = options
            .max_threads
            .map_or(pool, |n| usize::try_from(n.max(1)).unwrap_or(1));
        if requested != pool {
            tracing::warn!(
                pool,
                requested,
                "ONNX Runtime's shared thread pool is already running; max_threads takes effect only if set before the first model loads"
            );
        }
    }
    if changed {
        #[cfg(feature = "onnx-runtime")]
        crate::clear_onnx_engine_caches();
        #[cfg(feature = "paddle-ocr-ort")]
        crate::paddle_ocr::clear_paddle_engine_caches();
        #[cfg(feature = "transcription")]
        crate::extractors::transcription::clear_engine_cache();
        #[cfg(feature = "ner-onnx")]
        crate::text::ner::gline::clear_engine_cache();
        #[cfg(all(auto_rotate, feature = "ocr", not(target_arch = "wasm32")))]
        crate::doc_orientation::detector::clear_tesseract_detectors();
    }
}

/// Largest number of sessions a model may be pooled over.
const MAX_SESSIONS_PER_MODEL: usize = 16;
/// Environment variable naming the default [`ort_sessions_per_model`].
const SESSIONS_PER_MODEL_ENV: &str = "XBERG_ORT_SESSIONS_PER_MODEL";
/// 0 while unset, so the environment variable (then 1) decides.
static SESSIONS_PER_MODEL: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn clamp_sessions_per_model(n: usize) -> usize {
    n.clamp(1, MAX_SESSIONS_PER_MODEL)
}

/// Set how many ONNX Runtime sessions each pooled model is served by.
///
/// Covers dense-embedding, reranker, sparse-embedding, late-interaction and Whisper transcription
/// models. Concurrent requests for one model run in parallel across its sessions instead of
/// queueing on one. The sessions of a model share one `PrepackedWeights` container and the model
/// initializers this build can read (raw or external tensor data of the supported numeric types),
/// so those weight buffers exist once; each session still holds its own model graph and any
/// unsupported initializers, so resident memory grows with the count. The default is 1, which is
/// the historical single session per model. Values are clamped to `1..=16`: values below 1,
/// negative ones included, are raised to 1.
///
/// Read when a model is loaded. A changed value clears the engine caches, so loaded engines are
/// rebuilt on next use; a caller still holding an engine keeps its old sessions. Without a call,
/// the `XBERG_ORT_SESSIONS_PER_MODEL` environment variable sets the default; a call overrides the
/// variable for the rest of the process. Available from every language binding.
// ~keep Kept out of `OrtSessionOptions`: the DTO is mirrored field-for-field by every generated
// language binding, while the session count is a scalar setter like the engine cache limits.
// Signed rather than `usize`: every language binding hands over a signed integer, and the core
// must see a negative value to raise it to 1 instead of letting the cast wrap to `usize::MAX` at
// the binding boundary (the same reason `OrtSessionOptions::max_threads` is `i32`).
pub fn set_ort_sessions_per_model(sessions: i32) {
    let clamped = usize::try_from(sessions).map(clamp_sessions_per_model).unwrap_or(1);
    let previous = ort_sessions_per_model();
    SESSIONS_PER_MODEL.store(clamped, std::sync::atomic::Ordering::Release);
    if ort_sessions_per_model() != previous {
        #[cfg(feature = "onnx-runtime")]
        crate::clear_onnx_engine_caches();
        #[cfg(feature = "transcription")]
        crate::extractors::transcription::clear_engine_cache();
    }
}

/// Sessions each pooled model is served by; see [`set_ort_sessions_per_model`].
///
/// Without a setter call, reads `XBERG_ORT_SESSIONS_PER_MODEL` (clamped to `1..=16`, default 1).
pub fn ort_sessions_per_model() -> usize {
    match SESSIONS_PER_MODEL.load(std::sync::atomic::Ordering::Acquire) {
        0 => std::env::var(SESSIONS_PER_MODEL_ENV)
            .ok()
            .and_then(|value| value.trim().parse::<usize>().ok())
            .map_or(1, clamp_sessions_per_model),
        set => set,
    }
}

/// The [`OrtSessionOptions`] currently in effect.
pub fn ort_session_options() -> OrtSessionOptions {
    SESSION_OPTIONS.read().unwrap_or_else(|e| e.into_inner()).clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(ort_session_providers)]
    #[test]
    fn configured_thread_count_is_none_until_max_threads_is_set() {
        for (max_threads, expected) in [
            (None, None),
            (Some(3), Some(3)),
            (Some(0), Some(1)),
            (Some(-4), Some(1)),
        ] {
            let options = OrtSessionOptions {
                max_threads,
                ..Default::default()
            };
            assert_eq!(
                configured_thread_count(&options),
                expected,
                "max_threads={max_threads:?}"
            );
        }
    }

    struct RestoreOptions(OrtSessionOptions);
    impl Drop for RestoreOptions {
        fn drop(&mut self) {
            set_ort_session_options(&self.0);
        }
    }

    struct RestoreSessions(usize);
    impl Drop for RestoreSessions {
        fn drop(&mut self) {
            SESSIONS_PER_MODEL.store(self.0, std::sync::atomic::Ordering::Release);
        }
    }

    struct RestoreEnv {
        name: &'static str,
        previous: Option<std::ffi::OsString>,
    }
    impl RestoreEnv {
        fn set(name: &'static str, value: Option<&str>) -> Self {
            let previous = std::env::var_os(name);
            #[allow(unsafe_code)]
            unsafe {
                match value {
                    Some(value) => std::env::set_var(name, value),
                    None => std::env::remove_var(name),
                }
            }
            Self { name, previous }
        }
    }
    impl Drop for RestoreEnv {
        fn drop(&mut self) {
            #[allow(unsafe_code)]
            unsafe {
                match &self.previous {
                    Some(value) => std::env::set_var(self.name, value),
                    None => std::env::remove_var(self.name),
                }
            }
        }
    }

    #[test]
    #[serial_test::serial]
    fn set_ort_session_options_round_trips() {
        let _restore = RestoreOptions(ort_session_options());
        let bounded = OrtSessionOptions {
            memory_pattern: false,
            cpu_arena: false,
            max_threads: Some(3),
        };
        set_ort_session_options(&bounded);
        assert_eq!(ort_session_options(), bounded);
    }

    #[test]
    fn sessions_per_model_is_clamped() {
        assert_eq!(clamp_sessions_per_model(0), 1);
        assert_eq!(clamp_sessions_per_model(3), 3);
        assert_eq!(clamp_sessions_per_model(10_000), MAX_SESSIONS_PER_MODEL);
    }

    #[test]
    #[serial_test::serial]
    fn negative_sessions_per_model_is_raised_to_one() {
        let _restore = RestoreSessions(SESSIONS_PER_MODEL.load(std::sync::atomic::Ordering::Acquire));
        let _unset = RestoreEnv::set(SESSIONS_PER_MODEL_ENV, None);
        SESSIONS_PER_MODEL.store(0, std::sync::atomic::Ordering::Release);

        set_ort_sessions_per_model(-4);
        assert_eq!(ort_sessions_per_model(), 1);

        set_ort_sessions_per_model(i32::MIN);
        assert_eq!(ort_sessions_per_model(), 1);

        set_ort_sessions_per_model(0);
        assert_eq!(ort_sessions_per_model(), 1);

        set_ort_sessions_per_model(10_000);
        assert_eq!(ort_sessions_per_model(), MAX_SESSIONS_PER_MODEL);
    }

    #[test]
    #[serial_test::serial]
    fn sessions_per_model_reads_the_env_var_and_clamps_it() {
        let _restore = RestoreSessions(SESSIONS_PER_MODEL.load(std::sync::atomic::Ordering::Acquire));
        SESSIONS_PER_MODEL.store(0, std::sync::atomic::Ordering::Release);

        let _set = RestoreEnv::set(SESSIONS_PER_MODEL_ENV, Some("3"));
        assert_eq!(ort_sessions_per_model(), 3);

        let _clamped = RestoreEnv::set(SESSIONS_PER_MODEL_ENV, Some("100"));
        assert_eq!(ort_sessions_per_model(), MAX_SESSIONS_PER_MODEL);

        let _unset = RestoreEnv::set(SESSIONS_PER_MODEL_ENV, None);
        assert_eq!(ort_sessions_per_model(), 1);
    }

    #[cfg(feature = "onnx-runtime")]
    #[test]
    #[serial_test::serial]
    fn setting_sessions_per_model_clears_caches_only_when_the_count_changes() {
        let _restore = RestoreSessions(SESSIONS_PER_MODEL.load(std::sync::atomic::Ordering::Acquire));
        let _unset = RestoreEnv::set(SESSIONS_PER_MODEL_ENV, None);
        SESSIONS_PER_MODEL.store(0, std::sync::atomic::Ordering::Release);

        let before = crate::onnx_engine_cache_clear_count();
        set_ort_sessions_per_model(2);
        let changed = crate::onnx_engine_cache_clear_count();
        assert_eq!(changed, before + 1, "a changed count must clear the engine caches");

        set_ort_sessions_per_model(2);
        assert_eq!(
            crate::onnx_engine_cache_clear_count(),
            changed,
            "an unchanged count must leave the caches alone"
        );

        set_ort_sessions_per_model(1);
        assert_eq!(crate::onnx_engine_cache_clear_count(), changed + 1);
        assert_eq!(ort_sessions_per_model(), 1);
    }

    #[cfg(all(feature = "onnx-runtime", not(feature = "sceptre-ocr-ort")))]
    struct WarnCapture(std::sync::Arc<std::sync::Mutex<Vec<tracing::Level>>>);

    #[cfg(all(feature = "onnx-runtime", not(feature = "sceptre-ocr-ort")))]
    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for WarnCapture {
        fn on_event(&self, event: &tracing::Event<'_>, _ctx: tracing_subscriber::layer::Context<'_, S>) {
            self.0.lock().unwrap().push(*event.metadata().level());
        }
    }

    #[cfg(all(feature = "onnx-runtime", not(feature = "sceptre-ocr-ort")))]
    #[test]
    #[serial_test::serial]
    fn a_late_max_threads_change_warns_once_the_pool_exists() {
        let name = "a_late_max_threads_change_warns_once_the_pool_exists";
        if crate::inference::discovery::test_ort_environment(name).is_none() {
            return;
        }
        let pool = crate::inference::discovery::shared_thread_pool_size().expect("shared pool size");
        let requested = i32::try_from(if pool == 1 { 2 } else { pool - 1 }).expect("thread count fits i32");
        let _restore = RestoreOptions(ort_session_options());

        let levels = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let capture = WarnCapture(std::sync::Arc::clone(&levels));
        use tracing_subscriber::layer::SubscriberExt as _;
        let subscriber = tracing_subscriber::registry()
            .with(tracing_subscriber::EnvFilter::new("warn"))
            .with(capture);
        tracing::subscriber::with_default(subscriber, || {
            set_ort_session_options(&OrtSessionOptions {
                max_threads: Some(requested),
                ..Default::default()
            });
        });
        let warnings = levels
            .lock()
            .unwrap()
            .iter()
            .filter(|level| **level == tracing::Level::WARN)
            .count();
        assert_eq!(
            warnings, 1,
            "a different max_threads after pool creation must log a warning"
        );
    }

    #[cfg(all(auto_rotate, feature = "ocr", not(target_arch = "wasm32")))]
    #[test]
    #[serial_test::serial]
    fn changed_options_drop_the_shared_orientation_detector() {
        use crate::doc_orientation::detector::tesseract_detector;
        let _restore = RestoreOptions(ort_session_options());
        let before = tesseract_detector(None);

        set_ort_session_options(&OrtSessionOptions {
            memory_pattern: !ort_session_options().memory_pattern,
            ..ort_session_options()
        });

        assert!(!std::sync::Arc::ptr_eq(&before, &tesseract_detector(None)));
    }

    #[cfg(feature = "ner-onnx")]
    #[test]
    #[serial_test::serial]
    fn changed_options_clear_the_gliner_cache() {
        use crate::text::ner::gline::ENGINE_CACHE_CLEARS;
        use std::sync::atomic::Ordering::SeqCst;
        let _restore = RestoreOptions(ort_session_options());
        let before = ENGINE_CACHE_CLEARS.load(SeqCst);

        set_ort_session_options(&OrtSessionOptions {
            cpu_arena: !ort_session_options().cpu_arena,
            ..ort_session_options()
        });

        assert!(ENGINE_CACHE_CLEARS.load(SeqCst) > before);
    }

    #[test]
    fn default_matches_the_const_default() {
        assert_eq!(OrtSessionOptions::default(), OrtSessionOptions::DEFAULT);
    }
}
