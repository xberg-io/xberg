//! The ONNX Runtime engine: the session recipe, model loading, the saved-graph cache and the
//! inference seam's backend.

#[cfg(all(inference_ort, any(layout_detection, auto_rotate)))]
pub(super) mod backend;

/// Shared ONNX Runtime model-loading helpers (download, tokenizer, session).
#[cfg(feature = "onnx-runtime")]
pub(crate) mod onnx;

#[cfg(all(inference_ort, model_download, unix, any(layout_detection, auto_rotate)))]
pub(crate) mod optimized;

#[cfg(all(
    ort_session_providers,
    any(
        feature = "layout-detection",
        feature = "transcription",
        all(inference_ort, any(layout_detection, auto_rotate))
    )
))]
pub(crate) mod session;
