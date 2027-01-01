//! Every setting a caller can send has exactly one class, and the classes hold.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use serde_json::{Value, json};

use super::classes::{
    CHECKED_AGAINST_OPERATOR, FIELD_CLASSES, FieldClass, OPEN_SUBTREES, STAGE_LLM_LOCATION, llm_locations,
};
use super::*;
use crate::core::config::extraction::{ImageOutputFormat, LegacyOcrSwitches, OcrSwitches};
use crate::core::config::layout::{FormulaModel, VlmRegionConfig};
use crate::core::config::llm::CredentialProviderConfig;
use crate::core::config::redaction::{ExternalRedactionFinding, RedactionPattern, RedactionTerm};
use crate::core::config::*;
use crate::security::SecurityLimits;

/// A directory, model or similar string that is only ever serialized here.
fn text() -> String {
    "x".to_string()
}

fn path() -> Option<PathBuf> {
    Some(PathBuf::from("x"))
}

fn llm() -> LlmConfig {
    LlmConfig {
        model: text(),
        api_key: Some(text()),
        base_url: Some(text()),
        timeout_secs: Some(1),
        max_retries: Some(1),
        temperature: Some(0.5),
        max_tokens: Some(1),
        top_p: Some(0.5),
        stop: Some(vec![text()]),
        seed: Some(1),
        presence_penalty: Some(0.5),
        frequency_penalty: Some(0.5),
        reasoning_effort: Some(text()),
        extra_body: Some(json!({"x": 1})),
        load_env: Some(true),
        headers: Some(HashMap::from([(text(), text())])),
        providers: Some(vec![LlmProviderConfig::default()]),
        cache: Some(Box::default()),
        budget: Some(Box::default()),
        rate_limit: Some(Box::default()),
        cost_tracking: Some(true),
        tracing: Some(true),
        cooldown_secs: Some(1),
        health_check_secs: Some(1),
        bedrock: Some(Box::default()),
        credential_provider: Some(Box::new(CredentialProviderConfig::VertexAdc { scope: None })),
        max_concurrency: Some(1),
        max_response_bytes: Some(1),
    }
}

fn tesseract() -> crate::types::TesseractConfig {
    crate::types::TesseractConfig {
        psm: Some(3),
        ..Default::default()
    }
}

fn paddle() -> crate::PaddleOcrConfig {
    crate::PaddleOcrConfig {
        cache_dir: path(),
        inference_backend: Some(crate::PaddleInferenceBackend::Tract),
        ..Default::default()
    }
}

fn ocr() -> OcrConfig {
    OcrConfig {
        enabled: true,
        backend: text(),
        language: vec![text()],
        tesseract_config: Some(tesseract()),
        preprocessing: Some(Default::default()),
        output_format: Some(OutputFormat::default()),
        paddle_ocr_settings: Some(paddle()),
        backend_options: Some(json!({"x": 1})),
        element_config: Some(Default::default()),
        quality_thresholds: Some(Default::default()),
        pipeline: Some(OcrPipelineConfig {
            stages: vec![OcrPipelineStage {
                backend: text(),
                priority: 1,
                language: Some(vec![text()]),
                tesseract_config: Some(tesseract()),
                preprocessing: Some(Default::default()),
                paddle_ocr_settings: Some(paddle()),
                vlm_config: Some(llm()),
                backend_options: Some(json!({"x": 1})),
            }],
            quality_thresholds: Default::default(),
        }),
        auto_rotate: Some(true),
        vlm_fallback: VlmFallbackPolicy::OnLowQuality { quality_threshold: 0.5 },
        vlm_escalation_max_pages: Some(1),
        vlm_config: Some(llm()),
        vlm_prompt: Some(text()),
        acceleration: None,
        security_limits: None,
        tessdata_bytes: None,
        tessdata_path: path(),
        tessdata_model: Some(TessdataModel::Best),
        numeric_repair: true,
        image_paddle_fallback: true,
        call_context: Default::default(),
        read_runtime: Default::default(),
    }
}

#[cfg(feature = "chunking-tokenizers")]
fn sizing() -> ChunkSizing {
    ChunkSizing::Tokenizer {
        model: text(),
        cache_dir: path(),
    }
}

#[cfg(not(feature = "chunking-tokenizers"))]
fn sizing() -> ChunkSizing {
    ChunkSizing::Characters
}

fn chunking() -> ChunkingConfig {
    ChunkingConfig {
        max_size: 1000,
        overlap: 100,
        trim: true,
        chunker_type: ChunkerType::default(),
        embedding: Some(EmbeddingConfig {
            model: EmbeddingModelType::Llm { llm: Box::new(llm()) },
            normalize: true,
            batch_size: 1,
            show_download_progress: true,
            cache_dir: path(),
            acceleration: Some(AccelerationConfig::default()),
            embed_timeout_secs: 1,
            max_sequence_length: Some(1),
            dimensions: Some(1),
        }),
        sparse_embedding: Some(SparseEmbeddingConfig {
            model: SparseEmbeddingModelType::Custom {
                model_id: text(),
                model_file: Some(text()),
                additional_files: vec![text()],
                max_length: Some(1),
                revision: Some(text()),
            },
            batch_size: 1,
            max_length: 1,
            show_download_progress: true,
            cache_dir: path(),
            acceleration: Some(AccelerationConfig::default()),
            embed_timeout_secs: 1,
        }),
        late_interaction: Some(LateInteractionConfig {
            model: LateInteractionModelType::Custom {
                model_id: text(),
                model_file: Some(text()),
                additional_files: vec![text()],
                max_length: Some(1),
                revision: Some(text()),
            },
            batch_size: 1,
            max_length: 1,
            query_max_length: 1,
            show_download_progress: true,
            cache_dir: path(),
            acceleration: Some(AccelerationConfig::default()),
            embed_timeout_secs: 1,
        }),
        preset: Some(text()),
        sizing: sizing(),
        topic_threshold: Some(0.5),
        table_chunking: TableChunkingMode::default(),
    }
}

fn images() -> ImageExtractionConfig {
    ImageExtractionConfig {
        output_format: ImageOutputFormat::Jpeg { quality: 85 },
        archive_member_image_ocr: HashMap::from([("application/pdf".to_string(), false)]),
        ..Default::default()
    }
}

fn pdf_options() -> PdfConfig {
    PdfConfig {
        passwords: Some(vec![text()]),
        hierarchy: Some(HierarchyConfig::default()),
        plan_regions: Some(PlanRegionConfig::default()),
        ..Default::default()
    }
}

fn keywords() -> KeywordConfig {
    KeywordConfig {
        algorithm: Default::default(),
        max_keywords: 1,
        max_input_bytes: 1,
        min_score: 0.5,
        ngram_range: Default::default(),
        language: Some(text()),
        yake_params: Some(YakeParams::default()),
        rake_params: Some(RakeParams::default()),
    }
}

#[cfg(feature = "html")]
fn html_options() -> html_to_markdown_rs::ConversionOptions {
    html_to_markdown_rs::ConversionOptions {
        data_as_elements: Some(vec![text()]),
        ..Default::default()
    }
}

fn html_output() -> HtmlOutputConfig {
    HtmlOutputConfig {
        css: Some(text()),
        css_file: path(),
        theme: HtmlTheme::default(),
        class_prefix: text(),
        embed_css: true,
    }
}

fn layout() -> LayoutDetectionConfig {
    LayoutDetectionConfig {
        strategy: LayoutStrategy::default(),
        confidence_threshold: Some(0.5),
        apply_heuristics: true,
        table_model: TableModel::default(),
        formula_model: Some(FormulaModel::Vlm),
        table_overlap_preference: Default::default(),
        acceleration: Some(AccelerationConfig::default()),
        enable_chart_understanding: true,
        rectify_pages: true,
        model: LayoutDetectionModel::default(),
        auto_graphics_pages: true,
        vlm_regions: Some(VlmRegionConfig {
            tables: true,
            figures: true,
            table_prompt: Some(text()),
            formula_prompt: Some(text()),
        }),
    }
}

fn transcription() -> TranscriptionConfig {
    TranscriptionConfig {
        enabled: true,
        model: WhisperModel::default(),
        language: Some(text()),
        timestamps: true,
        max_duration_ms: Some(1),
        max_bytes: Some(1),
        transcription_timeout_secs: 1,
        model_cache_dir: path(),
        allow_network: true,
        verify_hash: true,
    }
}

fn structured_extraction() -> StructuredExtractionConfig {
    StructuredExtractionConfig {
        schema: json!({"type": "object"}),
        schema_name: text(),
        schema_description: Some(text()),
        strict: true,
        prompt: Some(text()),
        llm: llm(),
    }
}

fn ner() -> NerConfig {
    NerConfig {
        backend: NerBackendKind::Llm,
        categories: vec![crate::types::EntityCategory::Person],
        model: Some(text()),
        llm: Some(llm()),
        custom_labels: vec![text()],
        acceleration: Some(AccelerationConfig::default()),
        cache_dir: path(),
    }
}

fn redaction() -> RedactionConfig {
    RedactionConfig {
        categories: HashSet::from([crate::types::PiiCategory::Email]),
        strategy: Default::default(),
        ner: Some(ner()),
        preserve_offsets: true,
        custom_terms: vec![RedactionTerm {
            label: text(),
            value: text(),
            case_sensitive: true,
        }],
        custom_patterns: vec![RedactionPattern {
            label: text(),
            pattern: text(),
            case_sensitive: true,
        }],
        findings: vec![ExternalRedactionFinding {
            label: text(),
            text: Some(text()),
            start: Some(0),
            end: Some(1),
            score: Some(0.5),
        }],
        min_score: Some(0.5),
        findings_path: path(),
        findings_offset_encoding: Default::default(),
        countries: vec![text()],
    }
}

fn summarization() -> SummarizationConfig {
    SummarizationConfig {
        strategy: Default::default(),
        max_tokens: Some(1),
        llm: Some(llm()),
    }
}

fn translation() -> TranslationConfig {
    TranslationConfig {
        target_lang: text(),
        source_lang: Some(text()),
        preserve_markup: true,
        max_segment_chars: 1,
        llm: llm(),
    }
}

fn page_classification() -> PageClassificationConfig {
    PageClassificationConfig {
        prompt_template: Some(text()),
        labels: vec![text()],
        multi_label: true,
        max_pages: Some(1),
        llm: llm(),
    }
}

fn chunk_classification() -> ChunkClassificationConfig {
    ChunkClassificationConfig {
        prompt_template: Some(text()),
        definitions: vec![ChunkClassificationDefinition {
            label: text(),
            description: text(),
        }],
        llm: llm(),
        batch_size: 1,
        max_concurrency: 1,
    }
}

fn captioning() -> CaptioningConfig {
    CaptioningConfig {
        llm: llm(),
        prompt: Some(text()),
        min_image_area: 1,
        alt_text: Default::default(),
        max_images: Some(1),
    }
}

fn image_classification() -> ImageClassificationConfig {
    ImageClassificationConfig {
        llm: llm(),
        labels: vec![text()],
        prompt: Some(text()),
        min_image_area: 1,
        classify_below_confidence: 0.5,
    }
}

fn scan_switches() -> OcrSwitches {
    serde_json::from_value(json!({"ocr_strategy": {"mode": "scanned_pages", "min_confidence": 0.5}}))
        .expect("stored switches")
}

/// No `..Default::default()`: a new field must be set here, and then needs a class.
fn every_field() -> ExtractionConfig {
    ExtractionConfig {
        mime_detection_policy: MimeDetectionPolicy::default(),
        use_cache: true,
        enable_quality_processing: true,
        ocr: Some(ocr()),
        tessdata_model: Some(TessdataModel::Best),
        ocr_mode: OcrMode::ForcePages { pages: vec![1] },
        ocr_switches: Some(scan_switches()),
        ocr_near_empty_fallback: Some(true),
        ocr_scanned_page_quality_gate: Some(true),
        ocr_embedded_images: Some(true),
        chunking: Some(chunking()),
        content_filter: Some(ContentFilterConfig::default()),
        images: Some(images()),
        pdf_options: Some(pdf_options()),
        token_reduction: Some(TokenReductionOptions::default()),
        language_detection: Some(LanguageDetectionConfig::default()),
        pages: Some(PageConfig::default()),
        keywords: Some(keywords()),
        postprocessor: Some(PostProcessorConfig::default()),
        #[cfg(feature = "html")]
        html_options: Some(html_options()),
        html_output: Some(html_output()),
        extraction_timeout_secs: 1,
        max_concurrent_extractions: Some(1),
        result_format: crate::types::ResultFormat::Unified,
        security_limits: Some(SecurityLimits::default()),
        max_embedded_file_bytes: Some(1),
        output_format: OutputFormat::default(),
        escape_markdown: true,
        table_anchors: true,
        jupyter_cell_rendering: JupyterCellRendering::Both,
        apply_notebook_cell_tags: true,
        layout: Some(layout()),
        transcription: Some(transcription()),
        use_layout_for_markdown: true,
        include_document_structure: true,
        strict_parse: true,
        acceleration: Some(AccelerationConfig::default()),
        cache_namespace: Some(text()),
        cache_ttl_secs: Some(1),
        email: Some(EmailConfig::default()),
        csv: Some(CsvConfig::default()),
        geojson: Some(GeoJsonExtractionConfig::default()),
        allow_raw_html: true,
        url: UrlExtractionConfig::default(),
        max_archive_depth: 1,
        tree_sitter: Some(TreeSitterConfig::default()),
        structured_extraction: Some(structured_extraction()),
        ner: Some(ner()),
        redaction: Some(redaction()),
        summarization: Some(summarization()),
        translation: Some(translation()),
        page_classification: Some(page_classification()),
        chunk_classification: Some(chunk_classification()),
        captioning: Some(captioning()),
        image_classification: Some(image_classification()),
        qr_codes: Some(true),
        spreadsheet_options: Some(SpreadsheetConfig::default()),
        runtime: Default::default(),
    }
}

/// The per-input counterpart of [`every_field`].
fn every_file_field() -> FileExtractionConfig {
    let legacy: LegacyOcrSwitches = serde_json::from_value(json!({
        "force_ocr": false,
        "ocr_strategy": {"mode": "scanned_pages", "min_confidence": 0.5},
        "force_ocr_pages": [1],
        "disable_ocr": false
    }))
    .expect("1.x switches");
    FileExtractionConfig {
        mime_detection_policy: Some(MimeDetectionPolicy::default()),
        enable_quality_processing: Some(true),
        ocr: Some(ocr()),
        ocr_mode: Some(OcrMode::ScannedPages { min_confidence: 0.5 }),
        legacy_ocr_switches: Some(legacy),
        chunking: Some(chunking()),
        content_filter: Some(ContentFilterConfig::default()),
        images: Some(images()),
        pdf_options: Some(pdf_options()),
        token_reduction: Some(TokenReductionOptions::default()),
        language_detection: Some(LanguageDetectionConfig::default()),
        pages: Some(PageConfig::default()),
        keywords: Some(keywords()),
        postprocessor: Some(PostProcessorConfig::default()),
        #[cfg(feature = "html")]
        html_options: Some(html_options()),
        html_output: Some(html_output()),
        result_format: Some(crate::types::ResultFormat::Unified),
        output_format: Some(OutputFormat::default()),
        include_document_structure: Some(true),
        strict_parse: Some(true),
        layout: Some(layout()),
        transcription: Some(transcription()),
        extraction_timeout_secs: Some(1),
        tree_sitter: Some(TreeSitterConfig::default()),
        structured_extraction: Some(structured_extraction()),
        url: Some(UrlExtractionConfig::default()),
        ner: Some(ner()),
        redaction: Some(redaction()),
        summarization: Some(summarization()),
        translation: Some(translation()),
        page_classification: Some(page_classification()),
        chunk_classification: Some(chunk_classification()),
        captioning: Some(captioning()),
        qr_codes: Some(true),
        spreadsheet_options: Some(SpreadsheetConfig::default()),
        image_classification: Some(image_classification()),
        ocr_near_empty_fallback: Some(true),
        ocr_scanned_page_quality_gate: Some(true),
        ocr_embedded_images: Some(true),
        escape_markdown: Some(true),
        table_anchors: Some(true),
        jupyter_cell_rendering: Some(JupyterCellRendering::Both),
        apply_notebook_cell_tags: Some(true),
        email: Some(EmailConfig::default()),
        csv: Some(CsvConfig::default()),
        geojson: Some(GeoJsonExtractionConfig::default()),
    }
}

/// The model variants the two full configs do not carry.
fn other_variants() -> Vec<Value> {
    let embedding = |model: EmbeddingModelType| json!({"chunking": {"embedding": {"model": model}}});
    vec![
        embedding(EmbeddingModelType::Preset { name: text() }),
        embedding(EmbeddingModelType::Custom {
            model_id: text(),
            dimensions: 1,
            model_file: Some(text()),
            revision: Some(text()),
            pooling: Some(text()),
            additional_files: vec![text()],
        }),
        json!({"chunking": {"sparse_embedding": {"model": SparseEmbeddingModelType::Preset { name: text() }}}}),
        json!({"chunking": {"late_interaction": {"model": LateInteractionModelType::Preset { name: text() }}}}),
    ]
}

fn collect_leaves(value: &Value, pointer: &str, whole: &dyn Fn(&str) -> bool, leaves: &mut BTreeSet<String>) {
    if !whole(pointer) {
        match value {
            Value::Object(fields) if !fields.is_empty() => {
                for (key, field) in fields {
                    collect_leaves(field, &format!("{pointer}/{key}"), whole, leaves);
                }
                return;
            }
            Value::Array(items) if items.iter().any(Value::is_object) => {
                for item in items {
                    collect_leaves(item, &format!("{pointer}/*"), whole, leaves);
                }
                return;
            }
            _ => {}
        }
    }
    leaves.insert(pointer.to_string());
}

#[test]
fn should_give_every_setting_exactly_one_class() {
    let mut whole: HashSet<String> = OPEN_SUBTREES.iter().map(|pointer| pointer.to_string()).collect();
    whole.extend(llm_locations().map(|location| format!("{location}/extra_body")));
    whole.extend(
        FIELD_CLASSES
            .iter()
            .filter(|(_, class)| *class == FieldClass::OperatorOwned)
            .map(|(pointer, _)| pointer.clone()),
    );

    let mut documents = other_variants();
    documents.push(serde_json::to_value(every_field()).expect("config serializes"));
    documents.push(serde_json::to_value(every_file_field()).expect("file config serializes"));
    let mut leaves = BTreeSet::new();
    for document in &documents {
        collect_leaves(document, "", &|pointer| whole.contains(pointer), &mut leaves);
    }

    let rows = |leaf: &str| FIELD_CLASSES.iter().filter(|(pointer, _)| pointer == leaf).count();
    let unclassified: Vec<&String> = leaves.iter().filter(|leaf| rows(leaf) == 0).collect();
    let classified_twice: Vec<&String> = leaves.iter().filter(|leaf| rows(leaf) > 1).collect();
    let stale_rows: Vec<&String> = FIELD_CLASSES
        .iter()
        .map(|(pointer, _)| pointer)
        .filter(|pointer| !leaves.contains(*pointer))
        .collect();

    assert_eq!(unclassified, Vec::<&String>::new());
    assert_eq!(classified_twice, Vec::<&String>::new());
    assert_eq!(stale_rows, Vec::<&String>::new());
    assert!(leaves.len() > 700, "the fixtures lost leaves: {}", leaves.len());
}

#[test]
fn should_gate_every_llm_gated_setting_with_an_llm_location() {
    assert_eq!(STAGE_LLM_LOCATION, "/ocr/pipeline/stages/*/vlm_config");
    for (pointer, class) in FIELD_CLASSES.iter() {
        if *class == FieldClass::LlmGated {
            assert!(
                llm_locations().any(|location| pointer.starts_with(&format!("{location}/"))),
                "{pointer} is outside every LLM stage"
            );
        }
    }
}

#[test]
fn should_refuse_every_operator_owned_setting() {
    for (pointer, class) in FIELD_CLASSES.iter() {
        if *class != FieldClass::OperatorOwned || CHECKED_AGAINST_OPERATOR.contains(&pointer.as_str()) {
            continue;
        }
        let caller = nested(pointer, json!("x"));
        assert!(
            super::validate_caller_extraction_config(&caller).is_err(),
            "{pointer} was accepted"
        );
    }
}

/// `leaf` at `pointer`, with a one-element array for each `*`.
fn nested(pointer: &str, leaf: Value) -> Value {
    pointer
        .split('/')
        .skip(1)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .fold(leaf, |value, segment| match segment {
            "*" => json!([value]),
            key => json!({key: value}),
        })
}

#[test]
fn should_require_the_object_form_for_sections_with_operator_settings() {
    for (caller, reason) in [
        (json!([true]), "Caller extraction config must be an object"),
        (
            json!({"acceleration": ["cpu", 0]}),
            "Caller extraction config must give acceleration as an object",
        ),
        (
            json!({"ocr": {"vlm_config": ["x"]}}),
            "Caller extraction config must give ocr.vlm_config as an object",
        ),
        (
            json!({"ocr": {"pipeline": {"stages": [["tesseract"]]}}}),
            "Caller extraction config must give ocr.pipeline.stages[0] as an object",
        ),
    ] {
        let refused = super::validate_caller_extraction_config(&caller).map_err(|error| error.reason);
        assert_eq!(refused, Err(reason.to_string()), "{caller}");
    }
}

/// `(pointer, the operator's value, a looser caller value)` for every tighten-only row.
fn looser_values() -> Vec<(&'static str, Value, Value)> {
    #[allow(unused_mut)]
    let mut cases = vec![
        ("/extraction_timeout_secs", json!(30), json!(0)),
        ("/max_concurrent_extractions", json!(1), json!(9)),
        ("/max_embedded_file_bytes", json!(10), json!(1000)),
        ("/max_archive_depth", json!(1), json!(9)),
        ("/security_limits/max_archive_size", json!(10), json!(1000)),
        ("/security_limits/max_compression_ratio", json!(10), json!(1000)),
        ("/security_limits/max_files_in_archive", json!(10), json!(1000)),
        ("/security_limits/max_nesting_depth", json!(10), json!(1000)),
        ("/security_limits/max_entity_length", json!(10), json!(1000)),
        ("/security_limits/max_content_size", json!(10), json!(1000)),
        ("/security_limits/max_iterations", json!(10), json!(1000)),
        ("/security_limits/max_xml_depth", json!(10), json!(1000)),
        ("/security_limits/max_table_cells", json!(10), json!(1000)),
        ("/security_limits/max_pages", json!(10), json!(1000)),
        ("/security_limits/max_html_elements", json!(10), json!(1000)),
        ("/url/max_document_urls_per_result", json!(1), json!(9)),
        ("/url/max_total_urls", json!(1), json!(9)),
        ("/url/allow_local_file_inputs", json!(false), json!(true)),
        ("/url/allow_file_uris", json!(false), json!(true)),
        ("/chunking/embedding/embed_timeout_secs", json!(30), json!(0)),
        ("/chunking/sparse_embedding/embed_timeout_secs", json!(30), json!(0)),
        ("/chunking/late_interaction/embed_timeout_secs", json!(30), json!(0)),
        ("/keywords/max_input_bytes", json!(10), json!(1000)),
        ("/pdf_options/plan_regions/max_segments", json!(10), json!(1000)),
        ("/page_classification/max_pages", json!(10), json!(1000)),
        ("/captioning/max_images", json!(10), json!(1000)),
    ];
    #[cfg(feature = "html")]
    cases.extend([
        ("/html_options/max_image_size", json!(10), json!(1000)),
        ("/html_options/max_input_size", json!(10), json!(1000)),
        ("/html_options/max_depth", json!(2), json!(50)),
    ]);
    #[cfg(feature = "svg")]
    cases.push(("/images/svg/sanitize", json!(true), json!(false)));
    #[cfg(feature = "transcription-types")]
    cases.extend([
        ("/transcription/max_duration_ms", json!(10), json!(1000)),
        ("/transcription/max_bytes", json!(10), json!(1000)),
        ("/transcription/transcription_timeout_secs", json!(30), json!(0)),
        ("/transcription/allow_network", json!(false), json!(true)),
        ("/transcription/verify_hash", json!(true), json!(false)),
    ]);
    #[cfg(feature = "url-config-types")]
    cases.extend([
        ("/url/crawl/max_depth", json!(2), json!(50)),
        ("/url/crawl/max_pages", json!(2), json!(9)),
        ("/url/crawl/max_links_per_page", json!(2), json!(9)),
        ("/url/crawl/max_concurrent", json!(2), json!(9)),
        ("/url/crawl/max_body_size", json!(10), json!(1000)),
        ("/url/crawl/max_asset_size", json!(10), json!(1000)),
        ("/url/crawl/map_limit", json!(2), json!(9)),
        ("/url/crawl/document_max_size", json!(10), json!(1000)),
        ("/url/crawl/document_url_depth", json!(1), json!(5)),
        ("/url/crawl/request_timeout", json!(1000), json!(60000)),
        ("/url/crawl/retry_count", json!(1), json!(5)),
        ("/url/crawl/rate_limit_ms", json!(500), json!(100)),
        ("/url/crawl/respect_robots_txt", json!(true), json!(false)),
        ("/url/crawl/browser/timeout", json!(1000), json!(60000)),
        ("/url/crawl/browser/overall_timeout", json!(1000), json!(60000)),
        ("/url/crawl/browser/shutdown_timeout", json!(1000), json!(60000)),
    ]);
    cases
}

#[test]
fn should_replace_a_looser_caller_value_with_the_operators() {
    let cases = looser_values();
    let covered: BTreeSet<&str> = cases.iter().map(|(pointer, ..)| *pointer).collect();
    let tighten_only: BTreeSet<&str> = FIELD_CLASSES
        .iter()
        .filter(|(_, class)| *class == FieldClass::TightenOnly)
        .map(|(pointer, _)| pointer.as_str())
        .filter(|pointer| cfg!(feature = "transcription-types") || !pointer.starts_with("/transcription/"))
        .collect();
    assert_eq!(covered, tighten_only);

    for (pointer, operator_value, caller_value) in cases {
        let mut operator = nested(pointer, operator_value.clone());
        // The fields these sections require beside the limit.
        let required = [
            ("page_classification", json!({"labels": ["a"], "llm": llm()})),
            ("captioning", json!({"llm": llm()})),
        ];
        for (section, fields) in required {
            if let (Some(section), Value::Object(fields)) =
                (operator.get_mut(section).and_then(Value::as_object_mut), fields)
            {
                section.extend(fields);
            }
        }
        let operator: ExtractionConfig = serde_json::from_value(operator).expect("operator config");
        let caller = nested(pointer, caller_value);
        let resolved = super::resolve_caller_extraction_config(&operator, Some(&caller))
            .map_err(|error| error.reason)
            .expect("caller config resolves");
        let resolved = serde_json::to_value(resolved).expect("config serializes");
        assert_eq!(resolved.pointer(pointer), Some(&operator_value), "{pointer}");
    }
}

#[cfg(feature = "url-config-types")]
#[test]
fn should_hold_crawl_values_to_the_crawler_defaults_when_the_operator_sets_none() {
    let operator = ExtractionConfig::default();
    for (caller, expected) in [
        (
            json!({"max_body_size": 209_715_200, "max_links_per_page": 20_000, "rate_limit_ms": 0}),
            (Some(52_428_800), Some(10_000), Some(200)),
        ),
        (
            json!({"max_body_size": 1024, "max_links_per_page": 5, "rate_limit_ms": 500}),
            (Some(1024), Some(5), Some(500)),
        ),
        (json!({}), (None, None, None)),
    ] {
        let caller = json!({"url": {"crawl": caller}});
        let crawl = super::resolve_caller_extraction_config(&operator, Some(&caller))
            .map_err(|error| error.reason)
            .expect("caller config resolves")
            .url
            .crawl;
        assert_eq!(
            (crawl.max_body_size, crawl.max_links_per_page, crawl.rate_limit_ms),
            expected,
            "{caller}"
        );
    }
}

#[cfg(feature = "url-config-types")]
#[test]
fn should_bound_max_body_size_by_the_operators_document_max_size() {
    for (document_max_size, expected) in [(10_485_760, 10_485_760), (209_715_200, 104_857_600)] {
        let operator: ExtractionConfig =
            serde_json::from_value(json!({"url": {"crawl": {"document_max_size": document_max_size}}}))
                .expect("operator config");
        let caller = json!({"url": {"crawl": {"max_body_size": 157_286_400}}});
        let crawl = super::resolve_caller_extraction_config(&operator, Some(&caller))
            .map_err(|error| error.reason)
            .expect("caller config resolves")
            .url
            .crawl;
        assert_eq!(crawl.max_body_size, Some(expected), "{document_max_size}");
    }
}

#[cfg(feature = "url-config-types")]
#[test]
fn should_hold_max_concurrent_to_the_crawler_default() {
    let caller = json!({"url": {"crawl": {"max_concurrent": 100}}});
    let crawl = super::resolve_caller_extraction_config(&ExtractionConfig::default(), Some(&caller))
        .map_err(|error| error.reason)
        .expect("caller config resolves")
        .url
        .crawl;
    assert_eq!(crawl.max_concurrent, Some(10));
}

#[cfg(feature = "url-config-types")]
#[test]
fn should_bound_document_url_depth_by_the_operators_max_depth() {
    let operator: ExtractionConfig =
        serde_json::from_value(json!({"url": {"crawl": {"max_depth": 2}}})).expect("operator config");
    let caller = json!({"url": {"crawl": {"document_url_depth": 9}}});
    let crawl = super::resolve_caller_extraction_config(&operator, Some(&caller))
        .map_err(|error| error.reason)
        .expect("caller config resolves")
        .url
        .crawl;
    assert_eq!(crawl.document_url_depth, Some(2));
}

#[cfg(feature = "svg")]
#[test]
fn should_keep_svg_sanitizing_on_when_the_operator_has_no_images_section() {
    let caller = json!({"images": {"svg": {"sanitize": false}}});
    let images = super::resolve_caller_extraction_config(&ExtractionConfig::default(), Some(&caller))
        .map_err(|error| error.reason)
        .expect("caller config resolves")
        .images
        .expect("an images section");
    assert!(images.svg.sanitize);
}

#[test]
fn should_tighten_a_per_input_override() {
    let effective = ExtractionConfig::default();
    let mut file: FileExtractionConfig = serde_json::from_value(json!({
        "chunking": {"embedding": {"embed_timeout_secs": 0}}
    }))
    .expect("file config");

    adopt_file_operator_policy(&mut file, &effective);

    let embedding = file.chunking.and_then(|chunking| chunking.embedding);
    assert_eq!(embedding.map(|embedding| embedding.embed_timeout_secs), Some(60));
}

#[test]
fn should_hold_size_limits_to_the_defaults_when_the_operator_sets_none() {
    let caller = json!({
        "keywords": {"max_input_bytes": 1_073_741_824},
        "pdf_options": {"plan_regions": {"max_segments": 1_000_000}}
    });
    let resolved = super::resolve_caller_extraction_config(&ExtractionConfig::default(), Some(&caller))
        .map_err(|error| error.reason)
        .expect("caller config resolves");
    assert_eq!(
        resolved.keywords.map(|keywords| keywords.max_input_bytes),
        Some(4_194_304)
    );
    assert_eq!(
        resolved
            .pdf_options
            .and_then(|pdf| pdf.plan_regions)
            .map(|regions| regions.max_segments),
        Some(20_000)
    );
}

#[cfg(feature = "html")]
#[test]
fn should_keep_the_operators_html_limits_when_a_caller_drops_the_section() {
    let operator: ExtractionConfig =
        serde_json::from_value(json!({"html_options": {"max_image_size": 10, "max_depth": 2}}))
            .expect("operator config");
    let resolved = super::resolve_caller_extraction_config(&operator, Some(&json!({"html_options": null})))
        .map_err(|error| error.reason)
        .expect("caller config resolves");
    assert_eq!(
        resolved.html_options.map(|html| (html.max_image_size, html.max_depth)),
        Some((10, Some(2)))
    );
}

#[cfg(feature = "html")]
#[test]
fn should_tighten_html_limits_of_a_per_input_override() {
    let effective: ExtractionConfig = serde_json::from_value(json!({
        "html_options": {"max_image_size": 10, "max_input_size": 10, "max_depth": 2}
    }))
    .expect("request config");
    let mut file: FileExtractionConfig = serde_json::from_value(json!({
        "html_options": {"max_image_size": 1000, "max_input_size": 1000, "max_depth": 50}
    }))
    .expect("file config");

    adopt_file_operator_policy(&mut file, &effective);

    assert_eq!(
        file.html_options
            .map(|html| (html.max_image_size, html.max_input_size, html.max_depth)),
        Some((10, Some(10), Some(2)))
    );
}

#[test]
fn should_tighten_size_limits_of_a_per_input_override() {
    let effective: ExtractionConfig =
        serde_json::from_value(json!({"keywords": {"max_input_bytes": 10}})).expect("request config");
    let mut file: FileExtractionConfig = serde_json::from_value(json!({
        "keywords": {"max_input_bytes": 1000},
        "pdf_options": {"plan_regions": {"max_segments": 1_000_000}}
    }))
    .expect("file config");

    adopt_file_operator_policy(&mut file, &effective);

    assert_eq!(file.keywords.map(|keywords| keywords.max_input_bytes), Some(10));
    assert_eq!(
        file.pdf_options
            .and_then(|pdf| pdf.plan_regions)
            .map(|regions| regions.max_segments),
        Some(20_000)
    );
}

#[test]
fn should_range_check_a_callers_paddle_ocr_numbers() {
    let settings = json!({"det_limit_side_len": 1_000_000, "rec_batch_num": 1_000_000, "padding": 1_000_000});
    let caller = json!({"ocr": {
        "paddle_ocr_settings": settings,
        "pipeline": {"stages": [{"backend": "paddleocr", "paddle_ocr_settings": settings}]}
    }});
    let ocr = super::resolve_remote_caller_extraction_config(&ExtractionConfig::default(), Some(&caller), false)
        .map_err(|error| error.reason)
        .expect("caller config resolves")
        .ocr
        .expect("an ocr section");
    let stage = ocr.pipeline.and_then(|pipeline| pipeline.stages.into_iter().next());

    for settings in [
        ocr.paddle_ocr_settings,
        stage.and_then(|stage| stage.paddle_ocr_settings),
    ] {
        assert_eq!(
            settings.map(|settings| (settings.det_limit_side_len, settings.rec_batch_num, settings.padding)),
            Some((4096, 64, 100))
        );
    }
}

#[test]
fn should_let_a_caller_set_the_cache_time_to_live() {
    let operator: ExtractionConfig = serde_json::from_value(json!({"cache_ttl_secs": 60})).expect("operator config");
    let resolved =
        super::resolve_remote_caller_extraction_config(&operator, Some(&json!({"cache_ttl_secs": 3600})), false)
            .map_err(|error| error.reason)
            .expect("caller config resolves");
    assert_eq!(resolved.cache_ttl_secs, Some(3600));
}

#[cfg(feature = "url-config-types")]
#[test]
fn should_let_a_caller_set_crawl_auth_and_custom_headers() {
    let caller = json!({"url": {"crawl": {
        "auth": {"type": "bearer", "token": "t"},
        "custom_headers": {"x-tenant": "a"}
    }}});
    let resolved = super::resolve_remote_caller_extraction_config(&ExtractionConfig::default(), Some(&caller), false)
        .map_err(|error| error.reason)
        .expect("caller config resolves");
    let resolved = serde_json::to_value(resolved).expect("config serializes");

    for pointer in ["/url/crawl/auth", "/url/crawl/custom_headers"] {
        assert_eq!(resolved.pointer(pointer), caller.pointer(pointer), "{pointer}");
    }
}

#[cfg(feature = "url-config-types")]
#[test]
fn should_leave_the_operators_crawl_credentials_out_of_a_remote_callers_config() {
    let operator: ExtractionConfig = serde_json::from_value(json!({"url": {"crawl": {
        "auth": {"type": "bearer", "token": "operator-token"},
        "custom_headers": {"x-operator": "operator-token"},
        "subdomain_header_allowlist": ["x-operator"]
    }}}))
    .expect("operator config");
    let own = json!({"url": {"crawl": {"custom_headers": {"x-tenant": "a"}}}});

    for (caller, expected_headers) in [(None, json!({})), (Some(&own), json!({"x-tenant": "a"}))] {
        let resolved = super::resolve_remote_caller_extraction_config(&operator, caller, false)
            .map_err(|error| error.reason)
            .expect("caller config resolves");
        let crawl = serde_json::to_value(&resolved.url.crawl).expect("config serializes");

        assert!(resolved.url.crawl.auth.is_none(), "{caller:?}");
        assert_eq!(crawl["custom_headers"], expected_headers, "{caller:?}");
        assert!(resolved.url.crawl.subdomain_header_allowlist.is_empty(), "{caller:?}");
    }

    let local = super::resolve_caller_extraction_config(&operator, None)
        .map_err(|error| error.reason)
        .expect("the operator's own config resolves");
    assert!(local.url.crawl.auth.is_some());
    assert_eq!(local.url.crawl.custom_headers.len(), 1);
}

#[cfg(feature = "url-config-types")]
#[test]
fn should_isolate_operator_browser_state_for_remote_crawls() {
    let mut operator = ExtractionConfig::default();
    let crawl = &mut operator.url.crawl;
    crawl.browser_profile = Some("operator-profile".to_string());
    crawl.save_browser_profile = true;
    crawl.browser.session_affinity = true;
    crawl.ssrf.scheme_allowlist = vec!["https".to_string()];
    crawl.max_redirects = 2;
    crawl.proxy = Some(crawlberg::ProxyConfig {
        url: "http://proxy.example.invalid:8080".to_string(),
        username: None,
        password: None,
    });
    crawl.browser.proxy = Some(crawlberg::ProxyConfig {
        url: "http://browser-proxy.example.invalid:8080".to_string(),
        username: None,
        password: None,
    });
    crawl.browser.chrome_args = vec![
        "--lang=en-US".to_string(),
        "--profile-directory=Office".to_string(),
        "--load-extension=office-extension".to_string(),
        "--disable-extensions-except ".to_string(),
    ];
    #[cfg(feature = "url-ingestion-browser")]
    {
        crawl.browser.endpoint = Some("ws://browser.example.invalid/devtools".to_string());
        crawl.browser_pool = Some(crawlberg::BrowserPool::new(crawlberg::BrowserPoolConfig {
            browser_endpoint: crawl.browser.endpoint.clone(),
            ..Default::default()
        }));
        crawl.browser_session_pool = Some(std::sync::Arc::new(crawlberg::BrowserSessionPool::new()));
    }

    let request = json!({"url": {"crawl": {"max_depth": 2}}});
    for caller in [None, Some(&request)] {
        let effective = super::resolve_remote_caller_extraction_config(&operator, caller, false)
            .expect("remote caller config resolves");
        let mut override_json = json!({"url": {"crawl": {"max_depth": 1}}});
        super::merge_caller_input_override(&effective, &mut override_json).expect("input override merges");
        let mut input: FileExtractionConfig = serde_json::from_value(override_json).expect("input override resolves");
        super::adopt_file_operator_policy(&mut input, &effective);
        let input_config = effective.with_file_overrides(&input);

        assert_eq!(input_config.url.crawl.max_depth, Some(1));
        for crawl in [&effective.url.crawl, &input_config.url.crawl] {
            assert!(crawl.browser_profile.is_none());
            assert!(!crawl.save_browser_profile);
            assert!(!crawl.browser.session_affinity);
            assert!(crawl.browser.endpoint.is_none());
            assert_eq!(crawl.browser.chrome_args, ["--lang=en-US"]);
            #[cfg(feature = "url-ingestion-browser")]
            {
                assert!(crawl.browser_pool.is_none());
                assert!(crawl.browser_session_pool.is_none());
            }
            assert_eq!(crawl.ssrf.scheme_allowlist, operator.url.crawl.ssrf.scheme_allowlist);
            assert_eq!(crawl.max_redirects, operator.url.crawl.max_redirects);
            assert_eq!(
                crawl.proxy.as_ref().map(|proxy| proxy.url.as_str()),
                Some("http://proxy.example.invalid:8080")
            );
            assert_eq!(
                crawl.browser.proxy.as_ref().map(|proxy| proxy.url.as_str()),
                Some("http://browser-proxy.example.invalid:8080")
            );
        }
    }

    let local = super::resolve_caller_extraction_config(&operator, None).expect("trusted caller config resolves");
    let crawl = &local.url.crawl;
    assert_eq!(crawl.browser_profile.as_deref(), Some("operator-profile"));
    assert!(crawl.save_browser_profile);
    assert!(crawl.browser.session_affinity);
    assert_eq!(crawl.browser.endpoint, operator.url.crawl.browser.endpoint);
    assert_eq!(crawl.browser.chrome_args, operator.url.crawl.browser.chrome_args);
    #[cfg(feature = "url-ingestion-browser")]
    {
        assert!(std::sync::Arc::ptr_eq(
            crawl.browser_pool.as_ref().unwrap(),
            operator.url.crawl.browser_pool.as_ref().unwrap()
        ));
        assert!(std::sync::Arc::ptr_eq(
            crawl.browser_session_pool.as_ref().unwrap(),
            operator.url.crawl.browser_session_pool.as_ref().unwrap()
        ));
    }
}

#[cfg(feature = "api-compat")]
#[test]
fn should_recognise_every_config_setting_by_name() {
    for name in [
        "redaction",
        "ner",
        "force_ocr",
        "disable_ocr",
        "force_ocr_pages",
        "ocr_strategy",
        "tessdata_model",
        "qr_codes",
        "html_options",
        "url",
    ] {
        assert!(is_config_field(name), "{name}");
    }
    for name in ["image_export_mode", "md_page_break_placeholder", "llm", "model"] {
        assert!(!is_config_field(name), "{name}");
    }
}

#[cfg(feature = "url-config-types")]
#[test]
fn should_hold_url_following_to_the_engine_defaults_when_the_operator_sets_no_limit() {
    let operator: ExtractionConfig = serde_json::from_value(json!({"url": {
        "max_total_urls": null,
        "max_document_urls_per_result": null,
        "crawl": {"follow_document_urls": true}
    }}))
    .expect("operator config");

    for (caller_crawl, expected_depth) in [
        (json!({"document_url_depth": 1_000_000}), Some(1)),
        (json!({"max_depth": 100}), Some(1)),
        (json!({}), None),
    ] {
        let caller = json!({"url": {
            "max_total_urls": 4_000_000_000_u32,
            "max_document_urls_per_result": 4_000_000_000_u32,
            "crawl": caller_crawl
        }});
        let url = super::resolve_caller_extraction_config(&operator, Some(&caller))
            .map_err(|error| error.reason)
            .expect("caller config resolves")
            .url;

        assert_eq!(url.max_total_urls, Some(1_000), "{caller}");
        assert_eq!(url.max_document_urls_per_result, Some(100), "{caller}");
        assert_eq!(url.crawl.document_url_depth, expected_depth, "{caller}");
    }
}
