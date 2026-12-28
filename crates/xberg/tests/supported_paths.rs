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
fn extract_options_ocr_raster_and_config_helpers_are_public() {
    names::<xberg::ExtractOptions>();
    names::<xberg::OcrRaster>();
    let _: fn(&xberg::OcrConfig) -> xberg::Result<()> = xberg::OcrConfig::validate;
    let _: fn(&xberg::SecurityLimits, &xberg::SecurityLimits) -> xberg::SecurityLimits =
        xberg::SecurityLimits::tightened_by;
    assert_eq!(xberg::OcrPipelineStage::default().backend, "tesseract");
}

#[test]
fn cache_version_tag_is_public() {
    let tag_of: fn() -> &'static str = xberg::cache::cache_version_tag;
    let tag = tag_of();
    assert_eq!(tag.len(), 8);
    assert!(tag.chars().all(|c| c.is_ascii_hexdigit()));
}

#[test]
fn rrf_fuse_is_at_the_root_in_every_build() {
    type RankedScores = Vec<(usize, f64)>;
    let _: fn(&[&[usize]], f64) -> xberg::Result<RankedScores> = xberg::rrf_fuse;
}

#[test]
fn engine_and_its_seams() {
    use xberg::engine::seams::{
        CacheBackend, CacheKey, DiskCache, NoopCache, NoopProgressSink, ProgressEvent, ProgressSink,
    };

    names::<dyn CacheBackend>();
    names::<dyn ProgressSink>();
    names::<ProgressEvent>();
    let _disk: [DiskCache; 2] = [DiskCache::new(), DiskCache::with_dir(std::path::PathBuf::from("cache"))];
    let key = CacheKey::new("digest")
        .with_namespace(Some("tenant-a"))
        .with_max_age(Some(std::time::Duration::from_secs(60)));
    assert_eq!(key.digest, "digest");
    assert_eq!(key.namespace, Some("tenant-a"));
    assert_eq!(key.max_age, Some(std::time::Duration::from_secs(60)));
    let builder: xberg::engine::EngineBuilder = xberg::engine::Engine::builder();
    let _engine: xberg::engine::Engine = builder
        .with_cache_backend(std::sync::Arc::new(NoopCache))
        .with_progress_sink(std::sync::Arc::new(NoopProgressSink))
        .build();
}

#[test]
fn engine_plugin_set_and_runtime_sizing() {
    use xberg::engine::{Engine, EngineBuilder};
    use xberg::plugins::{OcrBackend, PluginSet, PostProcessor};

    let _: fn(EngineBuilder, std::sync::Arc<PluginSet>) -> xberg::Result<EngineBuilder> = EngineBuilder::with_plugins;
    let _: fn(EngineBuilder, std::sync::Arc<dyn PostProcessor>) -> xberg::Result<EngineBuilder> =
        EngineBuilder::with_post_processor;
    let _: fn(EngineBuilder, std::sync::Arc<dyn OcrBackend>) -> xberg::Result<EngineBuilder> =
        EngineBuilder::with_ocr_backend;
    let _: fn(&PluginSet, std::sync::Arc<dyn OcrBackend>) -> xberg::Result<()> = PluginSet::register_ocr_backend;
    let _: fn(&PluginSet, std::sync::Arc<dyn OcrBackend>) -> xberg::Result<bool> = PluginSet::replace_ocr_backend;
    let _ = PluginSet::unregister_ocr_backend;
    let _ = PluginSet::list_ocr_backends;
    let _: fn(EngineBuilder, usize) -> EngineBuilder = EngineBuilder::with_default_max_threads;
    let _: fn(EngineBuilder, xberg::core::config::ConcurrencyConfig) -> xberg::Result<EngineBuilder> =
        EngineBuilder::with_concurrency;
    let _ = xberg::configure_runtime;

    let plugins = std::sync::Arc::new(PluginSet::new().expect("built-ins register"));
    let engine = Engine::builder().with_plugins(plugins.clone()).unwrap().build();
    assert!(std::sync::Arc::ptr_eq(engine.plugins(), &plugins));
}

/// A new set registers its built-in post-processors itself, so it must name the same ones the
/// pipeline loads into the default set.
#[tokio::test]
async fn a_new_plugin_set_holds_the_built_in_post_processors_of_the_default_set() {
    let sorted = |mut names: Vec<String>| {
        names.sort();
        names
    };
    let input = xberg::ExtractInput::from_bytes(b"text".to_vec(), "text/plain", None);
    xberg::extract(input, &xberg::ExtractionConfig::default())
        .await
        .expect("extraction succeeds");

    let own = xberg::plugins::PluginSet::new().expect("built-ins register");

    assert_eq!(
        sorted(own.list_post_processors()),
        sorted(xberg::plugins::list_post_processors().expect("the default set lists"))
    );
}

#[test]
fn ranking_result_types_are_at_the_root_in_every_build() {
    names::<xberg::RerankedDocument>();
    names::<xberg::SparseEmbedding>();
    names::<xberg::SparseEmbeddingPreset>();
    names::<xberg::LateInteractionMatch>();
    names::<xberg::LateInteractionPreset>();

    let embedding: xberg::MultiVectorEmbedding =
        serde_json::from_value(serde_json::json!({ "num_tokens": 2, "dim": 1, "data": [0.5, 1.0] }))
            .expect("the type deserializes without the model features");
    assert!(embedding.is_well_formed());
}

#[test]
fn internal_document_types_are_in_types_internal() {
    use xberg::types::internal::{ElementKind, InternalDocument, InternalElement};

    names::<InternalDocument>();
    names::<InternalElement>();
    names::<ElementKind>();
}

#[test]
fn office_property_types_are_at_the_root_in_every_build() {
    names::<xberg::CoreProperties>();
    names::<xberg::DocxAppProperties>();
}

#[test]
fn document_payloads_deserialize_in_every_build() {
    let payload = serde_json::json!({
        "format_type": "pdf",
        "pdf_version": "1.7",
        "page_count": 3
    });
    let format: xberg::FormatMetadata = serde_json::from_value(payload.clone()).expect("PDF metadata");
    assert!(matches!(&format, xberg::FormatMetadata::Pdf(pdf) if pdf.page_count == Some(3)));
    assert_eq!(serde_json::to_value(&format).expect("PDF metadata serializes"), payload);

    for payload in [
        serde_json::json!({ "format_type": "docx" }),
        serde_json::json!({ "format_type": "audio", "codec": "flac" }),
        serde_json::json!({ "format_type": "code", "chunks": [] }),
    ] {
        let format: xberg::FormatMetadata = serde_json::from_value(payload.clone()).expect("format metadata");
        assert_eq!(serde_json::to_value(&format).expect("it serializes"), payload);
    }

    let mut value = serde_json::to_value(xberg::ExtractedDocument::default()).expect("a document serializes");
    value["extracted_keywords"] = serde_json::json!([{ "text": "invoice", "score": 0.5, "algorithm": "rake" }]);
    value["extraction_confidence"] = serde_json::json!({
        "text_coverage": 0.5,
        "ocr_aggregate": null,
        "schema_compliance": "all_valid",
        "combined": 0.5
    });
    value["code_intelligence"] = serde_json::json!({ "language": "python" });

    let document: xberg::ExtractedDocument = serde_json::from_value(value.clone()).expect("a full document");
    let keywords: &[xberg::Keyword] = &document.extracted_keywords;
    assert_eq!(keywords[0].algorithm, xberg::KeywordAlgorithm::Rake);
    let confidence: xberg::ExtractionConfidence = document.extraction_confidence.expect("confidence");
    assert_eq!(confidence.schema_compliance, xberg::SchemaCompliance::AllValid);
    let round_trip = serde_json::to_value(&document).expect("the document serializes");
    for field in ["extracted_keywords", "extraction_confidence", "code_intelligence"] {
        assert_eq!(round_trip[field], value[field], "{field}");
    }
}

#[test]
fn config_section_types_are_at_the_root_in_every_build() {
    names::<xberg::PdfConfig>();
    names::<xberg::HtmlOutputConfig>();
    names::<xberg::LayoutDetectionConfig>();
    names::<xberg::TranscriptionConfig>();
    names::<xberg::TreeSitterConfig>();
    names::<xberg::KeywordConfig>();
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
        let user_text = prompt.user_text.expect("text-only mode yields user text");
        let lines: Vec<&str> = user_text.lines().collect();
        assert_eq!(lines.len(), 3, "{user_text}");
        assert!(lines[0].starts_with("--- BEGIN EXTRACTED_TEXT_"), "{user_text}");
        assert_eq!(lines[1], "Total: 12 EUR");
        assert_eq!(lines[2], lines[0].replace("BEGIN", "END"));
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
        let output: citations::CitationOutput = citations::fuse(answer.clone(), &[], false, 0.8, 0.9);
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

#[test]
fn model_registry() {
    names::<xberg::ModelFamily>();
    let _: fn() -> Vec<xberg::ModelManifestEntry> = xberg::models::manifest;
}

#[cfg(any(
    feature = "embeddings",
    feature = "reranker",
    feature = "sparse-embeddings",
    feature = "late-interaction"
))]
#[test]
fn model_warming() {
    let _: fn(xberg::models::WarmTarget<'_>) -> xberg::Result<()> = xberg::models::warm;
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
    let _: fn(&xberg::EmbeddingConfig) -> xberg::Result<()> = xberg::embeddings::warm_embedding_config;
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

    let manifest: Vec<xberg::ModelManifestEntry> = ner::manifest();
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
    use xberg::classification::llm as classification;

    let _ = classification::classify_text;
    let _ = classification::classify_chunks_owned;
    let _ = classification::classify_chunk_texts;
    names::<classification::ChunkTextClassifications>();
    type Prepare =
        fn(&str, &xberg::PageClassificationConfig) -> xberg::Result<Option<classification::PreparedTextClassification>>;
    let _: Prepare = classification::prepare_text_classification;
    let _: Prepare = classification::prepare_text_classification_with_abstention;
}

#[cfg(feature = "captioning")]
#[test]
fn captioning() {
    let _ = xberg::captioning::caption_image_with_usage;
    let _ = xberg::captioning::llm::caption_image_with_usage;
}

#[cfg(feature = "captioning-onnx-types")]
#[test]
fn local_captioning() {
    names::<xberg::captioning::local::LocalCaptioningConfig>();
}

#[cfg(feature = "classification-onnx-types")]
#[test]
fn local_classification() {
    names::<xberg::classification::local::LocalClassificationConfig>();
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

#[cfg(feature = "layout-detection-types")]
#[test]
fn layout_config() {
    use xberg::core::config::layout::{FormulaModel, TableOverlapPreference};

    names::<FormulaModel>();
    names::<TableOverlapPreference>();
}

#[cfg(feature = "layout-detection")]
#[test]
fn layout_models() {
    use xberg::layout::{LayoutError, LayoutModel, LayoutModelManager, LayoutModelOutput};

    names::<dyn LayoutModel>();
    assert_eq!(LayoutModelOutput::new(Vec::new()).detections.len(), 0);

    assert!(!LayoutModelManager::manifest().is_empty());
    let _: fn(&LayoutModelManager) -> Result<(), LayoutError> = LayoutModelManager::ensure_all_models;
}

#[cfg(feature = "formula-recognition")]
#[test]
fn formula_models() {
    use xberg::formula_recognition;

    assert!(!formula_recognition::manifest().is_empty());
    let _: fn(Option<&std::path::Path>) -> bool = formula_recognition::models_cached_in;
    let _: fn(Option<&std::path::Path>) -> xberg::Result<formula_recognition::FormulaModelPaths> =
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

#[cfg(feature = "ocr-candle")]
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
    use xberg::inference::discovery::parse_execution_provider_override;

    assert_eq!(
        parse_execution_provider_override(" CUDA "),
        Some(ExecutionProviderType::Cuda)
    );
    assert_eq!(parse_execution_provider_override("gpu"), None);
}

#[cfg(feature = "diff")]
#[test]
fn diff_compare() {
    let _ = xberg::diff::compare;
}

#[cfg(feature = "liter-llm")]
#[test]
fn llm() {
    names::<dyn xberg::engine::seams::LlmClient>();
    names::<xberg::engine::seams::LiterLlmClient>();
    names::<xberg::engine::seams::ChatRequest>();
    names::<xberg::engine::seams::ChatPart>();
    names::<xberg::engine::seams::ChatResponseFormat>();
    names::<xberg::engine::seams::ChatResponse>();
    names::<xberg::engine::seams::EmbedRequest>();
    names::<xberg::engine::seams::EmbedResponse>();
    names::<xberg::engine::seams::RerankRequest>();
    names::<xberg::engine::seams::RerankResponse>();
    let _: fn(
        xberg::engine::EngineBuilder,
        std::sync::Arc<dyn xberg::engine::seams::LlmClient>,
    ) -> xberg::engine::EngineBuilder = xberg::engine::EngineBuilder::with_llm_client;
    names::<xberg::llm::vlm_ocr::VlmOcrBackend>();
    let _ = xberg::llm::structured::complete_with_json_schema;
}

#[test]
fn ocr_backend_registry() {
    use xberg::plugins::registry::{OcrBackendRegistry, get_ocr_backend_registry};

    names::<OcrBackendRegistry>();
    let _ = get_ocr_backend_registry;
}

#[cfg(any(feature = "api", feature = "mcp"))]
#[test]
fn caller_config_policy() {
    use xberg::core::config::policy;

    let operator = xberg::ExtractionConfig::default();
    let caller = serde_json::json!({ "html_output": { "css_file": "x" } });
    let error: policy::PolicyError =
        policy::resolve_caller_extraction_config(&operator, Some(&caller)).expect_err("css_file is the operator's");
    assert_eq!(error.pointer.as_deref(), Some("/html_output/css_file"));
    let _: &dyn std::error::Error = &error;
    let _ = policy::resolve_remote_caller_extraction_config;
    let _: fn(&mut xberg::ExtractionConfig, &xberg::ExtractionConfig) = policy::adopt_operator_policy;
}

#[cfg(feature = "tree-sitter")]
#[test]
fn code_extractor() {
    names::<xberg::extractors::CodeExtractor>();
}

#[test]
fn model_cache_warm_up() {
    use xberg::service::cache_admin::{WarmError, WarmOptions, WarmReport, warm};

    let warm: fn(&WarmOptions) -> Result<WarmReport, WarmError> = warm;
    let report = warm(&WarmOptions::default()).expect("nothing to fetch");
    assert!(report.models.is_empty());
}

#[cfg(feature = "transcription")]
#[test]
fn whisper_warm_up_models() {
    use xberg::service::cache_admin::WHISPER_MODELS;

    assert_eq!(WHISPER_MODELS.len(), 5);
}

#[test]
fn remote_uri_check() {
    let is_remote_uri: fn(&str) -> bool = xberg::service::remote::is_remote_uri;
    assert!(is_remote_uri("https://example.com/a.pdf"));
}

#[test]
fn embed_role_is_at_the_root_and_in_core_config() {
    let role: xberg::core::config::EmbedRole = xberg::EmbedRole::Query;
    assert_eq!(
        serde_json::to_value(role).expect("serializes"),
        serde_json::json!("query")
    );
}

#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
#[test]
fn embed_texts_takes_a_role() {
    type EmbedTexts = fn(&[String], &xberg::EmbeddingConfig, xberg::EmbedRole) -> xberg::Result<Vec<Vec<f32>>>;
    let _: EmbedTexts = xberg::embed_texts;
    let _: EmbedTexts = xberg::embeddings::embed_texts;
    // A function item's type name is the path of its definition, so a root wrapper would differ. ~keep
    assert_eq!(
        std::any::type_name_of_val(&xberg::embed_texts),
        std::any::type_name_of_val(&xberg::embeddings::embed_texts)
    );
}

#[cfg(feature = "late-interaction")]
#[test]
fn embed_multi_vector_takes_a_role() {
    let _: fn(
        &[String],
        &xberg::LateInteractionConfig,
        xberg::EmbedRole,
    ) -> xberg::Result<Vec<xberg::MultiVectorEmbedding>> = xberg::embed_multi_vector;
    let _: fn(
        &[String],
        &xberg::LateInteractionConfig,
        xberg::EmbedRole,
    ) -> xberg::Result<Vec<xberg::MultiVectorEmbedding>> = xberg::late_interaction::embed_multi_vector;
    assert_eq!(
        std::any::type_name_of_val(&xberg::embed_multi_vector),
        std::any::type_name_of_val(&xberg::late_interaction::embed_multi_vector)
    );
}

#[cfg(feature = "sparse-embeddings")]
#[test]
fn embed_sparse_has_one_definition() {
    type Embed = fn(&[String], &xberg::SparseEmbeddingConfig) -> xberg::Result<Vec<xberg::SparseEmbedding>>;
    let _: Embed = xberg::embed_sparse;
    let _: Embed = xberg::sparse_embeddings::embed_sparse;
    assert_eq!(
        std::any::type_name_of_val(&xberg::embed_sparse),
        std::any::type_name_of_val(&xberg::sparse_embeddings::embed_sparse)
    );
}

#[cfg(feature = "reranker")]
#[test]
fn rerank_has_one_definition() {
    type Rerank = fn(String, &[String], &xberg::RerankerConfig) -> xberg::Result<Vec<xberg::RerankedDocument>>;
    let _: Rerank = xberg::rerank;
    let _: Rerank = xberg::reranking::rerank;
    assert_eq!(
        std::any::type_name_of_val(&xberg::rerank),
        std::any::type_name_of_val(&xberg::reranking::rerank)
    );
}

#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
#[test]
fn embedding_calls_that_report_usage_are_at_the_root() {
    let _ = xberg::embed_texts_with_usage::<String>;
    #[cfg(feature = "tokio-runtime")]
    let _ = xberg::embed_texts_async_with_usage::<String>;
}

#[cfg(feature = "reranker")]
#[test]
fn rerank_calls_that_report_usage_are_at_the_root() {
    let _ = xberg::rerank_with_usage;
    #[cfg(feature = "tokio-runtime")]
    let _ = xberg::rerank_async_with_usage;
}
