//! Names each item the crate docs list by name under "Supported paths", every public item of
//! `xberg::structured` and the root re-exports added with that list. Removing or moving one fails to
//! compile. For the async functions the test checks only that the path exists.

// Most of the file compiles only with the feature that gates the path it names. ~keep
#![allow(dead_code)]

fn names<T: ?Sized>() {}

#[test]
fn cancellation_token_is_at_the_root() {
    let token = xberg::CancellationToken::new();
    let clone = token.clone();
    token.cancel();
    assert!(clone.is_cancelled());
}

#[test]
fn validate_mime_type_is_at_the_root() {
    assert_eq!(
        xberg::validate_mime_type("application/pdf; charset=binary").expect("PDF is supported"),
        "application/pdf"
    );
    assert!(xberg::validate_mime_type("application/x-not-a-format").is_err());
}

#[test]
fn engine_and_its_seams() {
    use xberg::engine::seams::{CacheBackend, NoopCache, NoopProgressSink, ProgressEvent, ProgressSink};

    names::<dyn CacheBackend>();
    names::<dyn ProgressSink>();
    names::<ProgressEvent>();
    let builder: xberg::engine::EngineBuilder = xberg::engine::Engine::builder();
    let _engine: xberg::engine::Engine = builder
        .with_cache_backend(std::sync::Arc::new(NoopCache))
        .with_progress_sink(std::sync::Arc::new(NoopProgressSink))
        .build();
}

#[cfg(feature = "presets")]
#[test]
fn preset_resolver_seam() {
    names::<dyn xberg::engine::seams::PresetResolver>();
    names::<xberg::engine::seams::CorePresetResolver>();
}

#[cfg(feature = "heuristics")]
mod structured {
    use serde_json::json;
    use xberg::StructuredCallMode;
    use xberg::structured::{citations, prompts};

    #[test]
    fn prompts() {
        let prompt: prompts::BuiltPrompt = prompts::build_prompt(
            "Extract the {{kind}}.",
            None,
            "Total: 12 EUR",
            json!({ "kind": "invoice" }).as_object(),
            StructuredCallMode::TextOnly,
            None,
            4096,
        );
        assert_eq!(prompt.system, "Extract the invoice.");
        assert_eq!(prompt.user_text.as_deref(), Some("Total: 12 EUR"));
    }

    /// Compiled, not run: the calls pin the parameter and return types.
    fn fallback_prompts(
        confidence: &xberg::ExtractionConfidence,
    ) -> (prompts::BuiltPrompt, Option<prompts::BuiltPrompt>) {
        let prior = json!({});
        (
            prompts::build_vision_fallback_prompt("", None, "", None, &prior, confidence, None, 0),
            prompts::escalate_if_below_threshold("", None, "", None, &prior, confidence, 0.5, None, 0),
        )
    }

    #[test]
    fn citations() {
        super::names::<citations::CitedField>();
        super::names::<citations::CitationSource>();
        let answer = json!({ "total": "12 EUR" });
        let output: citations::CitationOutput = citations::fuse(answer.clone(), &[], &[], false, 0.8, 0.9);
        assert_eq!(output.structured_output, answer);
    }

    #[cfg(feature = "presets")]
    #[test]
    fn schema_and_finalize() {
        use xberg::MergeMode;
        use xberg::structured::{finalize, schema};

        let contract = json!({ "type": "object", "required": ["total"] });
        let merged: schema::MergedOutput =
            schema::validate_and_merge(vec![json!({ "total": 12 })], &contract, MergeMode::ObjectMerge);
        assert_eq!(merged.outcome, schema::Outcome::Success);

        let inputs = || finalize::CitationInputs {
            ocr_elements: &[],
            element_metadata: &[],
            emit_citations: false,
            match_threshold: 0.8,
            fused_confidence: 0.9,
        };
        let recovery: finalize::FinalizationRecovery =
            finalize::finalize_with_recovery(vec![json!({})], &contract, MergeMode::ObjectMerge, inputs());
        assert_eq!(recovery.strict.outcome, schema::Outcome::SchemaInvalid);
        assert_eq!(recovery.unvalidated_candidate, Some(json!({})));

        let finalized: finalize::FinalizedOutput = finalize::merge_and_cite(
            vec![json!({ "total": 12 })],
            &contract,
            MergeMode::ObjectMerge,
            inputs(),
        );
        assert_eq!(finalized.structured_output, json!({ "total": 12 }));

        let report: schema::ValidationReport =
            schema::validate_and_report(vec![json!({})], &contract, MergeMode::ObjectMerge);
        assert_eq!(report.batches.len(), 1);
        super::names::<schema::BatchValidationReport>();
        super::names::<schema::ValidationError>();
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn rasterize_and_chunk() {
        use xberg::structured::{chunk, rasterize};

        let page = |page_number| rasterize::PageImage {
            page_number,
            png_bytes: vec![0; 8],
        };
        let config = chunk::ChunkerConfig {
            max_input_tokens: 10,
            avg_tokens_per_image: 8,
            chars_per_token: 4,
        };
        let batches: Vec<chunk::Batch> = chunk::batch_pages(vec![page(1), page(2)], None, &config);
        assert_eq!(batches.len(), 2, "each page fills the 10 token budget on its own");

        super::names::<rasterize::RasterizeError>();
        super::names::<rasterize::RasterizeOptions>();
        let _ = rasterize::pages_for_call;
        let _ = rasterize::pages_for_call_with_security_limits;
        let _ = rasterize::pages_for_call_with_options;
    }
}

#[cfg(feature = "chunking")]
#[test]
fn chunk_text() {
    let result: xberg::chunking::ChunkingResult =
        xberg::chunking::chunk_text("One sentence.", &xberg::ChunkingConfig::default(), None).expect("text is chunked");
    assert_eq!(result.chunks.len(), 1);
}

#[cfg(feature = "chunking-tokenizers")]
#[test]
fn token_counting() {
    use xberg::chunking::{TokenizerSource, try_count_tokens};

    assert!(try_count_tokens("text", TokenizerSource::Bytes(b"not a tokenizer")).is_err());
}

#[cfg(feature = "embedding-presets")]
#[test]
fn embedding_presets() {
    use xberg::embeddings::{EMBEDDING_PRESETS, EmbeddingBackend};

    assert!(
        EMBEDDING_PRESETS
            .iter()
            .any(|preset| preset.backend == EmbeddingBackend::Onnx)
    );
}

#[cfg(feature = "embeddings")]
#[test]
fn embedding_engine() {
    let _: fn(&xberg::EmbeddingModelType, Option<std::path::PathBuf>) -> xberg::Result<()> =
        xberg::embeddings::warm_model;
    let _: fn(Option<std::num::NonZeroUsize>) = xberg::embeddings::set_engine_cache_limit;
}

#[cfg(feature = "reranker")]
#[test]
fn reranker_cache_limit() {
    let _: fn(Option<std::num::NonZeroUsize>) = xberg::reranking::set_engine_cache_limit;
}

#[cfg(feature = "sparse-embeddings")]
#[test]
fn sparse_embedding_cache_limit() {
    let _: fn(Option<std::num::NonZeroUsize>) = xberg::sparse_embeddings::set_engine_cache_limit;
}

#[cfg(feature = "late-interaction")]
#[test]
fn late_interaction_cache_limit() {
    let _: fn(Option<std::num::NonZeroUsize>) = xberg::late_interaction::set_engine_cache_limit;
}

#[cfg(feature = "ner-onnx")]
#[test]
fn ner_models() {
    use xberg::text::ner;

    let manifest: Vec<ner::GlinerManifestEntry> = ner::manifest();
    assert!(!manifest.is_empty());
    assert!(
        manifest
            .iter()
            .all(|entry| entry.source_url.contains(ner::GLINER_MODELS_REPO)
                && entry.source_url.contains(ner::GLINER_MODELS_REVISION))
    );
    assert_eq!(ner::known_models().len(), 3);
    assert_eq!(ner::default_model_name(), "balanced");
    let _: fn(&str, Option<std::path::PathBuf>) -> xberg::Result<std::path::PathBuf> = ner::download_model;
    let _ = ner::get_or_init_backend;
}

#[cfg(feature = "classification")]
#[test]
fn text_classification() {
    use xberg::text::classification;

    let _ = classification::classify_text;
    let _ = classification::classify_chunks_owned;
    type Prepare =
        fn(&str, &xberg::PageClassificationConfig) -> xberg::Result<Option<classification::PreparedTextClassification>>;
    let _: Prepare = classification::prepare_text_classification;
    let _: Prepare = classification::prepare_text_classification_with_abstention;
}

#[cfg(feature = "redaction")]
#[test]
fn redaction() {
    let _: fn(&mut xberg::ExtractedDocument, &xberg::RedactionConfig, &[xberg::Entity]) -> xberg::Result<()> =
        xberg::text::redaction::redact_with_entities;
}

#[cfg(feature = "summarization")]
#[test]
fn textrank() {
    assert_eq!(xberg::text::summarization::textrank::summarize("", None, None), None);
}

#[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
#[test]
fn keywords() {
    let _: fn(&str, &xberg::KeywordConfig) -> xberg::Result<Vec<xberg::Keyword>> = xberg::keywords::extract_keywords;
}

#[cfg(feature = "layout-types")]
#[test]
fn layout_config() {
    use xberg::core::config::layout::{FormulaModel, TableOverlapPreference};

    names::<FormulaModel>();
    names::<TableOverlapPreference>();
}

#[cfg(feature = "layout-detection")]
#[test]
fn layout_models() {
    use xberg::layout::{LayoutError, LayoutModelManager};

    assert!(!LayoutModelManager::manifest().is_empty());
    let _: fn(&LayoutModelManager) -> Result<(), LayoutError> = LayoutModelManager::ensure_all_models;
}

#[cfg(feature = "formula-recognition")]
#[test]
fn formula_models() {
    use xberg::formula_recognition;

    assert!(!formula_recognition::manifest().is_empty());
    let _: fn(Option<&std::path::Path>) -> bool = formula_recognition::models_cached_in;
    let _: fn(Option<&std::path::Path>) -> Result<formula_recognition::FormulaModelPaths, String> =
        formula_recognition::ensure_models_in;
}

#[cfg(feature = "ocr")]
#[test]
fn ocr_languages() {
    assert!(xberg::ocr::validate_language_code("eng+deu").is_ok());
    assert!(matches!(
        xberg::ocr::validate_language_code("not-a-language"),
        Err(xberg::ocr::OcrError::InvalidLanguageCode(_))
    ));
    let manager = xberg::ocr::TessdataManager::for_model(Some("tessdata".into()), xberg::TessdataModel::Best);
    assert_eq!(manager.model(), xberg::TessdataModel::Best);
}

#[cfg(feature = "candle-ocr")]
#[test]
fn candle_options() {
    use xberg::candle_ocr;

    names::<candle_ocr::TrocrBackendOptions>();
    names::<candle_ocr::PaddleOcrVlBackendOptions>();
    names::<candle_ocr::GlmOcrBackendOptions>();
    names::<candle_ocr::DeepseekOcrBackendOptions>();
    names::<candle_ocr::CandleDevicePreference>();
    names::<candle_ocr::CandleTrocrVariant>();
    names::<candle_ocr::PaddleOcrVlTaskKind>();
    names::<candle_ocr::GlmOcrTaskKind>();
    names::<candle_ocr::GlmOcrLayoutMode>();
    names::<candle_ocr::CandleDeepseekOcrDtype>();
}

// `ort_session_providers` is set by the crate's build script, which also applies to its tests. ~keep
#[cfg(ort_session_providers)]
#[test]
fn ort_execution_provider_override() {
    use xberg::ExecutionProviderType;
    use xberg::ort_discovery::parse_execution_provider_override;

    assert_eq!(
        parse_execution_provider_override(" CUDA "),
        Some(ExecutionProviderType::Cuda)
    );
    assert_eq!(parse_execution_provider_override("gpu"), None);
}

#[cfg(feature = "liter-llm")]
#[test]
fn llm() {
    names::<dyn xberg::engine::seams::LlmClient>();
    names::<xberg::engine::seams::LiterLlmClient>();
    names::<xberg::llm::vlm_ocr::VlmOcrBackend>();
    let _ = xberg::llm::structured::complete_with_json_schema;
}

#[cfg(feature = "tree-sitter")]
#[test]
fn code_extractor() {
    names::<xberg::extractors::CodeExtractor>();
}
