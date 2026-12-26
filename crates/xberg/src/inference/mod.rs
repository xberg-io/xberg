//! Inference: the engine-neutral seam, and the ONNX Runtime discovery, options and pools behind it.
//!
//! # The seam
//!
//! xberg runs its ONNX models — layout detection, table classification, document
//! orientation, and more — through a small backend abstraction rather than
//! calling an engine directly. Two traits split the concerns:
//!
//! - `InferenceBackend` loads an `.onnx` artifact into a session.
//! - `InferenceSession` runs it, exchanging `InferenceTensor` values.
//!
//! `default_backend` selects the engine at compile time via the `inference_ort`
//! cfg (set by `build.rs` whenever ONNX Runtime is linked, i.e. `ort-bundled` or
//! `ort-dynamic` is active): ONNX Runtime (`ort::backend::OrtBackend`) where it
//! links, the pure-Rust tract engine (`tract::TractBackend`) on no-ORT
//! targets (WASM, Android x86_64). ORT stays the native default even when the
//! `tract` feature is also on — tract compiles alongside it there only so the two
//! engines can be compared in cross-engine parity tests.
//!
//! Not part of the language-binding surface: apart from the session options re-exported at the
//! crate root, the generator emits nothing for this module.
//!

#[cfg(any(layout_detection, auto_rotate))]
mod backend;
#[cfg(any(layout_detection, auto_rotate))]
mod tensor;

#[cfg(all(test, feature = "layout-detection", inference_ort))]
pub(crate) mod recording;

/// Finding, loading and configuring ONNX Runtime.
#[cfg(any(
    paddle_ocr,
    feature = "sceptre-ocr-ort",
    feature = "embeddings",
    feature = "reranker",
    feature = "onnx-runtime",
    feature = "layout-detection",
    feature = "auto-rotate",
    feature = "transcription",
    feature = "ner-onnx"
))]
pub mod discovery;

// ~keep Feature-independent: the options are a plain DTO with no ORT dependency, and a
// binding gate on a cfg its own crate cannot observe (the `paddle_ocr` build-script cfg)
// would drop the type from builds that still need it. A build with no ORT-backed feature
// exposes them without having a session to apply them to.
pub(crate) mod options;

pub(crate) mod ort;

/// Shared session pools and ORT initializer sharing, for every pooled ORT engine.
#[cfg(any(feature = "onnx-runtime", feature = "transcription"))]
#[cfg_attr(
    not(any(onnx_retrieval, feature = "transcription")),
    allow(dead_code, reason = "other ORT engines use only a part of it")
)]
pub(crate) mod pool;

// Where ONNX Runtime is linked, tract is compiled only for the cross-engine parity tests, so there
// it is `cfg(test)`-only, keeping non-test builds dead-code-clean. `pub(crate)` so sibling modules
// can reuse the `cfg(test)` parity helpers (`parity_required` / `resolve_model` / `PARITY_REPO`)
// rather than re-deriving the cache-lookup-and-fail-loudly contract; see
// `crate::paddle_ocr::tract_parity`. ~keep
#[cfg(all(any(layout_detection, auto_rotate), feature = "tract", any(not(inference_ort), test)))]
pub(crate) mod tract;

#[cfg(all(test, any(feature = "layout-detection", auto_rotate)))]
pub(crate) use backend::InferenceError;
#[cfg(any(layout_detection, auto_rotate))]
pub(crate) use backend::{InferenceBackend, InferenceSession};
#[cfg(any(layout_detection, auto_rotate))]
pub(crate) use tensor::InferenceTensor;

/// Construct the default inference backend for this build.
///
/// Returns ONNX Runtime where it is linked (`inference_ort`), otherwise the
/// pure-Rust tract backend. The two are mutually exclusive *as the default*: on
/// native, ORT wins even when `tract` is compiled for parity tests; on no-ORT
/// targets only tract is available.
#[cfg(all(inference_ort, any(layout_detection, auto_rotate)))]
pub(crate) fn default_backend() -> Box<dyn InferenceBackend> {
    Box::new(ort::backend::OrtBackend::new())
}

/// tract-only builds (no ONNX Runtime linked): the pure-Rust engine is the default.
#[cfg(all(feature = "tract", not(inference_ort), any(layout_detection, auto_rotate)))]
pub(crate) fn default_backend() -> Box<dyn InferenceBackend> {
    Box::new(tract::TractBackend::new())
}

#[cfg(all(test, any(layout_detection, auto_rotate)))]
mod tests {
    /// Guards the `default_backend()` cfg selection. The value is largely
    /// compile-time: this only builds if *exactly one* of the two cfg-gated
    /// definitions is in scope — both would be a duplicate-definition error,
    /// neither an unresolved call. Constructing it confirms the selected
    /// zero-sized backend is usable for the compiled feature set.
    #[test]
    fn default_backend_selection_compiles_and_constructs() {
        let _backend = super::default_backend();
    }
}
