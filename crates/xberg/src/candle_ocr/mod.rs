//! Candle-based VLM OCR backends.
//!
//! Pure-Rust transformer OCR via the `xberg-candle-ocr` crate. This module
//! holds the `OcrBackend + Plugin` impls and the per-model configuration
//! plumbing; model code itself lives in `xberg-candle-ocr::models`.

#[cfg(any(
    feature = "ocr-candle-trocr",
    feature = "ocr-candle-paddleocr-vl",
    all(
        not(target_arch = "wasm32"),
        any(feature = "ocr-candle-deepseek", feature = "ocr-candle-glm")
    )
))]
async fn read_image_file(
    path: &std::path::Path,
    limits: &crate::extractors::security::SecurityLimits,
) -> crate::Result<Vec<u8>> {
    use tokio::io::AsyncReadExt as _;

    let file = tokio::fs::File::open(path).await?;
    let limit = u64::try_from(limits.max_content_size).unwrap_or(u64::MAX);
    let size_error = || {
        crate::XbergError::validation(format!(
            "The encoded image file exceeds security_limits.max_content_size ({limit} bytes)"
        ))
    };
    if file.metadata().await?.len() > limit {
        return Err(size_error());
    }
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1)).read_to_end(&mut bytes).await?;
    if bytes.len() > limits.max_content_size {
        return Err(size_error());
    }
    Ok(bytes)
}

/// Whether each `(repository, revision, file)` is in the model store or the Hugging Face cache.
/// Reads no network and hashes nothing.
#[cfg(any(
    feature = "ocr-candle-trocr",
    all(not(target_arch = "wasm32"), feature = "ocr-candle-glm")
))]
fn hub_files_cached(
    files: &[(&str, &str, &str)],
    cache_dir: Option<&std::path::Path>,
) -> std::result::Result<bool, String> {
    for (repo_id, revision, filename) in files {
        let cached = crate::models::download::hf_files_cached(repo_id, &[*filename], Some(revision), cache_dir)
            .map_err(|error| error.to_string())?;
        if !cached {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The warning for a page whose decode stopped before the model ended its answer.
#[cfg(any(
    feature = "ocr-candle-trocr",
    feature = "ocr-candle-paddleocr-vl",
    all(
        not(target_arch = "wasm32"),
        any(feature = "ocr-candle-deepseek", feature = "ocr-candle-glm")
    )
))]
fn truncation_warning(backend: &'static str) -> crate::types::ProcessingWarning {
    crate::core::diagnostics::warning(
        backend,
        "the model stopped before the end of its answer (token limit or repetition guard); \
         text may be missing",
    )
}

/// Adds [`truncation_warning`] to `warnings` when the engine reported a cut-off answer.
#[cfg(any(
    feature = "ocr-candle-trocr",
    feature = "ocr-candle-paddleocr-vl",
    all(
        not(target_arch = "wasm32"),
        any(feature = "ocr-candle-deepseek", feature = "ocr-candle-glm")
    )
))]
fn push_truncation_warning(
    warnings: &mut Vec<crate::types::ProcessingWarning>,
    backend: &'static str,
    truncated: bool,
) {
    if truncated {
        warnings.push(truncation_warning(backend));
    }
}

#[cfg(any(
    feature = "ocr-candle-trocr",
    feature = "ocr-candle-paddleocr-vl",
    all(
        not(target_arch = "wasm32"),
        any(feature = "ocr-candle-deepseek", feature = "ocr-candle-glm")
    )
))]
mod cancellation {
    /// Carries the request's OCR cancellation context onto the blocking thread, so a decode loop
    /// can observe a cancelled or timed-out extraction. Without the `ocr` feature nothing sets one.
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    pub(crate) fn inherit_ocr_context<T>(operation: impl FnOnce() -> T) -> impl FnOnce() -> T {
        crate::core::extractor::cacheability::blocking(operation)
    }

    #[cfg(not(all(feature = "ocr", not(target_arch = "wasm32"))))]
    pub(crate) fn inherit_ocr_context<T>(operation: impl FnOnce() -> T) -> impl FnOnce() -> T {
        operation
    }

    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    pub(crate) fn ocr_stop_requested() -> bool {
        crate::core::extractor::cacheability::ocr_stop_requested()
    }

    #[cfg(not(all(feature = "ocr", not(target_arch = "wasm32"))))]
    pub(crate) fn ocr_stop_requested() -> bool {
        false
    }

    /// Maps an engine failure to the extraction error: a stopped decode is
    /// [`crate::XbergError::Cancelled`], anything else an OCR error labelled with `context`.
    pub(crate) fn engine_error(context: &str, error: xberg_candle_ocr::CandleOcrError) -> crate::XbergError {
        match error {
            xberg_candle_ocr::CandleOcrError::Cancelled => crate::XbergError::Cancelled,
            error => crate::XbergError::Ocr {
                message: format!("{context}: {error}"),
                source: Some(Box::new(error)),
            },
        }
    }
}

#[cfg(any(
    feature = "ocr-candle-trocr",
    feature = "ocr-candle-paddleocr-vl",
    all(
        not(target_arch = "wasm32"),
        any(feature = "ocr-candle-deepseek", feature = "ocr-candle-glm")
    )
))]
pub(crate) use cancellation::{engine_error, inherit_ocr_context, ocr_stop_requested};

mod config;

// Shared `ExtractedDocument` construction (metadata, tables, detected_languages)
// used by every candle-* backend below, so the same logic isn't pasted per
// backend (issue #179).
//
// Gated on the union of the concrete backends that consume it, NOT on the umbrella
// `ocr-candle` feature. The umbrella can be enabled on its own -- `xberg-cli`'s
// `ocr-candle` feature profile does exactly that -- which compiles this module with
// no backend to call into it, and every item here becomes dead code under
// `-D warnings`. Same union the device-preference helpers below use. ~keep
#[cfg(any(
    feature = "ocr-candle-trocr",
    feature = "ocr-candle-paddleocr-vl",
    all(
        not(target_arch = "wasm32"),
        any(feature = "ocr-candle-glm", feature = "ocr-candle-deepseek")
    )
))]
mod ocr_result;

#[cfg(feature = "ocr-candle-trocr")]
pub mod trocr_backend;

#[cfg(feature = "ocr-candle-trocr")]
mod trocr_segmentation;

#[cfg(feature = "ocr-candle-paddleocr-vl")]
pub mod paddleocr_vl_backend;

#[cfg(all(feature = "ocr-candle-glm", not(target_arch = "wasm32")))]
pub mod glm_ocr_backend;

#[cfg(any(
    feature = "ocr-candle-paddleocr-vl",
    all(feature = "ocr-candle-deepseek", not(target_arch = "wasm32"))
))]
pub(crate) mod model_stager;

#[cfg(all(feature = "ocr-candle-deepseek", not(target_arch = "wasm32")))]
pub mod deepseek_ocr_backend;

pub use config::{
    CandleDeepseekOcrDtype, CandleDevicePreference, CandleTrocrVariant, DeepseekOcrBackendOptions,
    GlmOcrBackendOptions, GlmOcrLayoutMode, GlmOcrTaskKind, PaddleOcrVlBackendOptions, PaddleOcrVlTaskKind,
    TrocrBackendOptions,
};

/// Bound the resident engines of every Candle OCR pool, or lift the bound with `None`.
#[cfg(any(
    feature = "ocr-candle-trocr",
    feature = "ocr-candle-paddleocr-vl",
    all(
        not(target_arch = "wasm32"),
        any(feature = "ocr-candle-glm", feature = "ocr-candle-deepseek")
    )
))]
pub(crate) fn set_engine_cache_limit(max_resident: Option<std::num::NonZeroUsize>) {
    #[cfg(feature = "ocr-candle-trocr")]
    trocr_backend::set_resident_limit(max_resident);
    #[cfg(feature = "ocr-candle-paddleocr-vl")]
    paddleocr_vl_backend::set_resident_limit(max_resident);
    #[cfg(all(feature = "ocr-candle-glm", not(target_arch = "wasm32")))]
    glm_ocr_backend::set_resident_limit(max_resident);
    #[cfg(all(feature = "ocr-candle-deepseek", not(target_arch = "wasm32")))]
    deepseek_ocr_backend::set_resident_limit(max_resident);
}

#[cfg(feature = "ocr-candle-trocr")]
pub use trocr_backend::TrocrBackend;

#[cfg(feature = "ocr-candle-paddleocr-vl")]
pub use paddleocr_vl_backend::PaddleOcrVlBackend;

#[cfg(all(feature = "ocr-candle-glm", not(target_arch = "wasm32")))]
pub use glm_ocr_backend::GlmOcrBackend;

#[cfg(all(feature = "ocr-candle-deepseek", not(target_arch = "wasm32")))]
pub use deepseek_ocr_backend::DeepseekOcrBackend;

#[cfg(any(
    feature = "ocr-candle-trocr",
    feature = "ocr-candle-paddleocr-vl",
    all(
        not(target_arch = "wasm32"),
        any(feature = "ocr-candle-glm", feature = "ocr-candle-deepseek")
    )
))]
use crate::core::config::{AccelerationConfig, ExecutionProviderType, OcrConfig};
#[cfg(any(
    feature = "ocr-candle-trocr",
    feature = "ocr-candle-paddleocr-vl",
    all(
        not(target_arch = "wasm32"),
        any(feature = "ocr-candle-glm", feature = "ocr-candle-deepseek")
    )
))]
use xberg_candle_ocr::DevicePreference;

/// Check `backend_options` for the candle backend named `backend`.
///
/// Uses the same check the backend runs on each page. A backend that is not a
/// compiled candle backend has nothing to check here. ~keep
#[cfg(any(
    feature = "ocr-candle-trocr",
    feature = "ocr-candle-paddleocr-vl",
    all(
        not(target_arch = "wasm32"),
        any(feature = "ocr-candle-glm", feature = "ocr-candle-deepseek")
    )
))]
pub(crate) fn validate_backend_options(backend: &str, value: Option<&serde_json::Value>) -> crate::Result<()> {
    match crate::plugins::registry::canonical_ocr_backend_name(backend).as_str() {
        #[cfg(feature = "ocr-candle-trocr")]
        "candle-trocr" => trocr_backend::check_backend_options(value).map(drop),
        #[cfg(feature = "ocr-candle-paddleocr-vl")]
        "candle-paddleocr-vl" => paddleocr_vl_backend::check_backend_options(value).map(drop),
        #[cfg(all(feature = "ocr-candle-glm", not(target_arch = "wasm32")))]
        "candle-glm-ocr" => glm_ocr_backend::check_backend_options(value).map(drop),
        #[cfg(all(feature = "ocr-candle-deepseek", not(target_arch = "wasm32")))]
        "candle-deepseek-ocr" => deepseek_ocr_backend::check_backend_options(value).map(drop),
        _ => Ok(()),
    }
}

/// Resolve a candle [`DevicePreference`] from the centralised acceleration
/// config plus a validated backend-specific device override.
///
/// Precedence (highest first):
/// 1. The typed backend option's device (when present) — an explicit per-call override.
/// 2. `OcrConfig.acceleration.provider` — the central config that already
///    drives layout-detection and embeddings.
/// 3. `DevicePreference::Auto`.
///
/// The mapping from [`ExecutionProviderType`] (ORT-flavoured) to
/// [`DevicePreference`] (candle-flavoured) is:
/// - `Auto`     -> `DevicePreference::Auto`
/// - `Cpu`      -> `DevicePreference::Cpu`
/// - `Cuda`     -> `DevicePreference::Cuda`
/// - `CoreMl`   -> `DevicePreference::Metal` (Apple Neural Engine + GPU runs on Metal in candle)
/// - `TensorRt` -> `DevicePreference::Cuda` (TensorRT runs on CUDA hardware; candle has no separate TRT path)
#[cfg(any(
    feature = "ocr-candle-trocr",
    feature = "ocr-candle-paddleocr-vl",
    all(
        not(target_arch = "wasm32"),
        any(feature = "ocr-candle-glm", feature = "ocr-candle-deepseek")
    )
))]
pub(crate) fn resolve_device_preference(
    config: &OcrConfig,
    explicit: Option<CandleDevicePreference>,
) -> DevicePreference {
    if let Some(explicit) = explicit {
        return explicit.into();
    }

    if let Some(accel) = &config.acceleration {
        return device_preference_from_acceleration(accel);
    }

    DevicePreference::Auto
}

/// Pick the floating-point precision that matches the actual compute device.
///
/// A BF16 checkpoint loaded as F32 doubles the weight footprint for no accuracy benefit -- on
/// an L4 (24 GB) this was the 16.5 GB reported in #1674 for a 3B-parameter model whose weights
/// are 6.67 GB in their native BF16 form. Metal's BF16 kernel coverage is incomplete, so F16 is
/// the safe default there instead; CPU inference stays F32 for broad portability. Shared by
/// the backends whose checkpoint is not tied to F32.
#[cfg(any(
    feature = "ocr-candle-paddleocr-vl",
    all(not(target_arch = "wasm32"), feature = "ocr-candle-deepseek")
))]
pub(crate) fn default_dtype_for(device: &xberg_candle_ocr::Device) -> xberg_candle_ocr::DType {
    match device {
        xberg_candle_ocr::Device::Cuda(_) => xberg_candle_ocr::DType::BF16,
        xberg_candle_ocr::Device::Metal(_) => xberg_candle_ocr::DType::F16,
        xberg_candle_ocr::Device::Cpu => xberg_candle_ocr::DType::F32,
    }
}

/// Map an [`AccelerationConfig`] to the candle [`DevicePreference`] taxonomy.
///
/// Lifted out of `resolve_device_preference` so the mapping is independently
/// testable and reusable from future candle backends.
#[cfg(any(
    feature = "ocr-candle-trocr",
    feature = "ocr-candle-paddleocr-vl",
    all(
        not(target_arch = "wasm32"),
        any(feature = "ocr-candle-glm", feature = "ocr-candle-deepseek")
    )
))]
fn device_preference_from_acceleration(accel: &AccelerationConfig) -> DevicePreference {
    match accel.provider {
        ExecutionProviderType::Auto => DevicePreference::Auto,
        ExecutionProviderType::Cpu => DevicePreference::Cpu,
        ExecutionProviderType::Cuda | ExecutionProviderType::TensorRt => DevicePreference::Cuda,
        ExecutionProviderType::CoreMl => DevicePreference::Metal,
    }
}

#[cfg(all(
    test,
    any(
        feature = "ocr-candle-trocr",
        feature = "ocr-candle-paddleocr-vl",
        all(
            not(target_arch = "wasm32"),
            any(feature = "ocr-candle-deepseek", feature = "ocr-candle-glm")
        )
    )
))]
mod cancellation_tests {
    use xberg_candle_ocr::CandleOcrError;

    #[test]
    fn a_stopped_decode_surfaces_as_the_cancellation_error() {
        assert!(matches!(
            super::engine_error("TrOCR inference failed", CandleOcrError::Cancelled),
            crate::XbergError::Cancelled
        ));
    }

    #[test]
    fn other_engine_failures_keep_their_context() {
        let error = super::engine_error("TrOCR inference failed", CandleOcrError::InferenceFailed("boom".into()));
        assert!(
            matches!(&error, crate::XbergError::Ocr { message, .. } if message == "TrOCR inference failed: inference failed: boom")
        );
    }
}

#[cfg(all(
    test,
    any(
        feature = "ocr-candle-trocr",
        feature = "ocr-candle-paddleocr-vl",
        all(
            not(target_arch = "wasm32"),
            any(feature = "ocr-candle-deepseek", feature = "ocr-candle-glm")
        )
    )
))]
mod truncation_tests {
    #[test]
    fn a_truncated_answer_adds_one_warning_naming_the_backend() {
        let mut warnings = Vec::new();

        super::push_truncation_warning(&mut warnings, "candle-deepseek-ocr", false);
        assert_eq!(warnings.len(), 0);

        super::push_truncation_warning(&mut warnings, "candle-deepseek-ocr", true);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].source, "candle-deepseek-ocr");
        assert_eq!(
            warnings[0].message,
            "the model stopped before the end of its answer (token limit or repetition guard); \
             text may be missing"
        );
    }
}
