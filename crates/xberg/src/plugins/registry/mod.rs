//! Plugin registration and discovery.
//!
//! This module provides registries for managing plugins of different types.
//! Each plugin type (OcrBackend, DocumentExtractor, etc.) has its own registry
//! with type-safe registration and lookup.

mod embedding;
mod extractor;
mod named;
mod ocr;
mod processor;
mod renderer;
mod reranker;
mod tokenizer;
mod validator;

pub use embedding::EmbeddingBackendRegistry;
pub(crate) use embedding::RegisteredBackend;
pub use extractor::DocumentExtractorRegistry;
pub(crate) use extractor::RegisteredDocumentExtractor;
pub(crate) use named::{
    clear_gated, clear_unlocked, register_gated, register_unlocked, replace_gated, replace_unlocked, unregister_gated,
    unregister_unlocked,
};
pub use ocr::OcrBackendRegistry;
#[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
pub(crate) use ocr::ocr_backend_answers_in_markdown;
#[cfg(feature = "pdf")]
pub(crate) use ocr::raster_deskew_requires_explicit_request;
#[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
pub(crate) use ocr::uses_stock_tesseract_profile;
pub(crate) use ocr::{
    CANDLE_DEEPSEEK_OCR, CANDLE_GLM_OCR, CANDLE_PADDLEOCR_VL, CANDLE_TROCR, PADDLE_OCR, PADDLE_OCR_ALIAS, SCEPTRE,
    TESSERACT, VLM, backend_is, builtin_ocr_backend_names, canonical_builtin_name, canonical_ocr_backend_name,
};
pub use processor::PostProcessorRegistry;
pub(crate) use renderer::RegisteredRenderer;
pub use renderer::RendererRegistry;
// ~keep Read only by the redaction engine and the PDF extractor; see
// `renderer::DOCX_RENDERER_NAME` (GH#1951).
#[allow(unused_imports)]
pub(crate) use renderer::{holds_encoded_package, renders_structure};
pub use reranker::RerankerBackendRegistry;
pub use tokenizer::TokenizerBackendRegistry;
pub use validator::ValidatorRegistry;

use crate::plugins::set::default_plugin_set;
use crate::{Result, XbergError};
// ~keep Recursive: some routes ask a registry again while their thread already reads it, and a plain
// lock would block that second read behind a waiting registration.
use parking_lot::RecursiveRwLock as RwLock;
use std::sync::Arc;
use std::sync::LazyLock;

/// Validate a plugin name before registration.
///
/// # Rules
///
/// - Name cannot be empty
/// - Name cannot contain whitespace
/// - Name should follow kebab-case convention (lowercase with hyphens)
///
/// # Errors
///
/// Returns `ValidationError` if the name is invalid.
pub(super) fn validate_plugin_name(name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(XbergError::Validation {
            message: "Plugin name cannot be empty".to_string(),
            source: None,
        });
    }

    if name.contains(char::is_whitespace) {
        return Err(XbergError::Validation {
            message: format!("Plugin name '{}' cannot contain whitespace", name),
            source: None,
        });
    }

    Ok(())
}

/// Global OCR backend registry singleton.
pub static OCR_BACKEND_REGISTRY: LazyLock<Arc<RwLock<OcrBackendRegistry>>> =
    LazyLock::new(|| Arc::new(RwLock::new(OcrBackendRegistry::new())));

/// Global embedding backend registry singleton.
pub static EMBEDDING_BACKEND_REGISTRY: LazyLock<Arc<RwLock<EmbeddingBackendRegistry>>> =
    LazyLock::new(|| Arc::new(RwLock::new(EmbeddingBackendRegistry::new())));

/// Global reranker backend registry singleton.
///
pub static RERANKER_BACKEND_REGISTRY: LazyLock<Arc<RwLock<RerankerBackendRegistry>>> =
    LazyLock::new(|| Arc::new(RwLock::new(RerankerBackendRegistry::new())));

/// Global tokenizer backend registry singleton.
pub static TOKENIZER_BACKEND_REGISTRY: LazyLock<Arc<RwLock<TokenizerBackendRegistry>>> =
    LazyLock::new(|| Arc::new(RwLock::new(TokenizerBackendRegistry::new())));

/// Global document extractor registry singleton.
pub static DOCUMENT_EXTRACTOR_REGISTRY: LazyLock<Arc<RwLock<DocumentExtractorRegistry>>> =
    LazyLock::new(|| Arc::new(RwLock::new(DocumentExtractorRegistry::new())));

/// Global post-processor registry singleton.
pub static POST_PROCESSOR_REGISTRY: LazyLock<Arc<RwLock<PostProcessorRegistry>>> =
    LazyLock::new(|| Arc::new(RwLock::new(PostProcessorRegistry::new())));

/// Global validator registry singleton.
pub static VALIDATOR_REGISTRY: LazyLock<Arc<RwLock<ValidatorRegistry>>> =
    LazyLock::new(|| Arc::new(RwLock::new(ValidatorRegistry::new())));

/// Global renderer registry singleton.
pub static RENDERER_REGISTRY: LazyLock<Arc<RwLock<RendererRegistry>>> =
    LazyLock::new(|| Arc::new(RwLock::new(RendererRegistry::new())));

/// Get the global OCR backend registry.
#[cfg_attr(alef, alef(skip))]
pub fn get_ocr_backend_registry() -> Arc<RwLock<OcrBackendRegistry>> {
    default_plugin_set().ocr()
}

/// Whether the OCR backend an AUTOMATIC trigger would use is actually registered.
///
/// `ocr-pipeline` can be enabled with no backend at all -- `ocr` implies
/// `ocr-pipeline`, not the reverse -- and a host application can clear the registry at
/// runtime. In such a build an automatic trigger has nothing to run, and attempting it
/// turned an ordinary extraction that never requested OCR into a hard `Plugin` error
/// naming a backend the caller never chose.
///
/// EXPLICIT requests deliberately do not consult this. `force_ocr`, `force_ocr_pages`,
/// `ocr_inline_images` and a caller-supplied `ocr` config all asked for something this
/// build cannot do, and must be told so rather than silently given native text. The
/// `ocr_*` opt-ins on `ExtractionConfig` (GH#1752) are automatic triggers for this
/// purpose: they name a behaviour, not a backend, so they consult this like any other.
///
/// A configured pipeline resolves each of its own stage backends internally, so this
/// reports available for it and leaves that route's behaviour unchanged. See GH#1610. ~keep
///
/// Lives here rather than in `extractors/pdf` because the PDF page routes and the
/// container embedded-image route (`extraction::image_ocr`) must answer this one
/// question the same way. ~keep
#[cfg(all(
    feature = "ocr-pipeline",
    any(feature = "pdf", all(feature = "ocr", feature = "tokio-runtime"))
))]
pub(crate) fn automatic_ocr_backend_is_registered(plugins: &crate::plugins::set::PluginSet) -> bool {
    let ocr_config = crate::core::config::OcrConfig::default();
    if ocr_config.pipeline.is_some() {
        return true;
    }
    let registry = plugins.ocr();
    let registry = registry.read();
    registry.get(&ocr_config.backend).is_ok()
}

/// Get the global embedding backend registry.
#[cfg_attr(alef, alef(skip))]
pub fn get_embedding_backend_registry() -> Arc<RwLock<EmbeddingBackendRegistry>> {
    default_plugin_set().embedding()
}

/// Get the global reranker backend registry.
///
#[cfg_attr(alef, alef(skip))]
pub fn get_reranker_backend_registry() -> Arc<RwLock<RerankerBackendRegistry>> {
    default_plugin_set().reranker()
}

/// Get the global tokenizer backend registry.
#[cfg_attr(alef, alef(skip))]
pub fn get_tokenizer_backend_registry() -> Arc<RwLock<TokenizerBackendRegistry>> {
    default_plugin_set().tokenizer()
}

/// Get the global document extractor registry.
#[cfg_attr(alef, alef(skip))]
pub fn get_document_extractor_registry() -> Arc<RwLock<DocumentExtractorRegistry>> {
    default_plugin_set().extractors()
}

/// Get the global post-processor registry.
#[cfg_attr(alef, alef(skip))]
pub fn get_post_processor_registry() -> Arc<RwLock<PostProcessorRegistry>> {
    default_plugin_set().processors()
}

/// Get the global validator registry.
#[cfg_attr(alef, alef(skip))]
pub fn get_validator_registry() -> Arc<RwLock<ValidatorRegistry>> {
    default_plugin_set().validators()
}

/// Get the global renderer registry.
#[cfg_attr(alef, alef(skip))]
pub fn get_renderer_registry() -> Arc<RwLock<RendererRegistry>> {
    default_plugin_set().renderers()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_global_registry_access() {
        let ocr_registry = get_ocr_backend_registry();
        let _ = ocr_registry.read().list();

        let extractor_registry = get_document_extractor_registry();
        let _ = extractor_registry.read().list();

        let processor_registry = get_post_processor_registry();
        let _ = processor_registry.read().list();

        let validator_registry = get_validator_registry();
        let _ = validator_registry.read().list();

        let renderer_registry = get_renderer_registry();
        let _ = renderer_registry.read().list();
    }
}
