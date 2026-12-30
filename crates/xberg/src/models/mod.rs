//! Model files and loaded models: the registry of pinned files, downloading, the read-only store,
//! and the pools and caches of loaded models.

/// Bounded pool of loaded models.
#[cfg(any(
    feature = "classification-onnx",
    feature = "captioning-onnx",
    all(
        feature = "layout-detection",
        any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
    )
))]
pub mod cache;

#[cfg(all(not(target_arch = "wasm32"), any(test, model_download)))]
pub(crate) mod download;

/// Process-wide caches of loaded model engines.
#[cfg(any(
    feature = "embeddings",
    feature = "static-embeddings",
    feature = "reranker",
    feature = "sparse-embeddings",
    feature = "late-interaction",
    feature = "candle-trocr",
    feature = "candle-paddleocr-vl",
    feature = "candle-glm-ocr",
    feature = "candle-deepseek-ocr",
    feature = "chunking-tokenizers",
    feature = "transcription",
    feature = "ner-onnx",
    feature = "ner-candle-backend"
))]
pub(crate) mod engine_cache;

mod registry;

#[cfg(all(unix, not(target_arch = "wasm32"), any(test, model_download)))]
pub mod store;

pub use registry::{ModelFamily, ModelManifestEntry, manifest};
#[cfg(any(
    feature = "embeddings",
    feature = "static-embeddings",
    feature = "reranker",
    feature = "sparse-embeddings",
    feature = "late-interaction"
))]
pub use registry::{WarmTarget, warm};
