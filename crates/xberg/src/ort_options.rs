//! Process-wide ONNX Runtime session options shared by every ORT-backed feature.

use serde::{Deserialize, Serialize};

/// Process-wide memory and threading options applied to the ONNX Runtime sessions of
/// embeddings, reranking, sparse embeddings, late-interaction engines and PaddleOCR.
///
/// The pure-Rust tract PaddleOCR backend ignores these options, and a build with neither
/// `onnx-runtime` nor `paddle-ocr-ort` exposes them without having a session to apply them to.
///
/// PaddleOCR applies `memory_pattern` and `cpu_arena` only; its intra-op thread count
/// is not changed by `max_threads`.
///
/// Other ORT users (layout detection, SLANet, TATR, the inference backend, Whisper,
/// GLiNER) build their own sessions and are not affected.
///
/// The defaults reproduce the historical behaviour: ORT's memory-pattern planner and
/// CPU arena stay enabled and the intra-op thread count follows the default thread
/// budget. Both ORT features retain allocations sized by the largest batch seen, which
/// is what makes resident memory grow with variable-length embedding batches and never
/// shrink. Turning them off trades some throughput for a bounded footprint.
///
/// Options are read when a session is built. [`set_ort_session_options`] clears the
/// engine caches when the options change, so resident engines are rebuilt on next use;
/// a caller still holding an engine keeps its old session until it drops it. PaddleOCR
/// engines are pooled per option set, so a changed option set builds new engines.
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
    /// Size of the one intra-op thread pool every ONNX Runtime session in the process shares.
    /// `None` (default) uses the standard thread budget (`min(cores, 8)` or the cgroup quota).
    /// Values below 1, negative ones included, are raised to 1. The pool is created with the
    /// first model load, so set this before then: a later change does not resize it (a warning
    /// is logged). Only the ORT intra-op pool is changed; `EMBED_SEMAPHORE` and other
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

static SESSION_OPTIONS: std::sync::RwLock<OrtSessionOptions> = std::sync::RwLock::new(OrtSessionOptions::DEFAULT);

/// Set the [`OrtSessionOptions`] used for ONNX sessions built from now on.
///
/// When the options actually change, the embedding, reranking, sparse-embedding and
/// late-interaction engine caches and the PaddleOCR engine pools are cleared, so resident
/// engines are rebuilt with the new options on next use.
pub fn set_ort_session_options(options: &OrtSessionOptions) {
    let changed = {
        let mut guard = SESSION_OPTIONS.write().unwrap_or_else(|e| e.into_inner());
        let changed = *guard != *options;
        guard.clone_from(options);
        changed
    };
    #[cfg(any(ort_session_providers, feature = "ner-onnx"))]
    if let Some(pool) = crate::ort_discovery::shared_thread_pool_size() {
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
    }
}

/// The [`OrtSessionOptions`] currently in effect.
pub fn ort_session_options() -> OrtSessionOptions {
    SESSION_OPTIONS.read().unwrap_or_else(|e| e.into_inner()).clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct RestoreOptions(OrtSessionOptions);
    impl Drop for RestoreOptions {
        fn drop(&mut self) {
            set_ort_session_options(&self.0);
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
    fn default_matches_the_const_default() {
        assert_eq!(OrtSessionOptions::default(), OrtSessionOptions::DEFAULT);
    }
}
