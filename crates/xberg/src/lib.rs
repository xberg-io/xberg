//! Xberg - High-Performance Document Intelligence Library
//!
//! Xberg is a Rust-first document extraction library with language-agnostic plugin support.
//! It provides fast, accurate extraction from PDFs, images, Office documents, emails, and more.
//!
//! # Quick Start
//!
//! ```rust,no_run
//! use xberg::{extract, ExtractInput, ExtractionConfig};
//!
//! # async fn run() -> xberg::Result<()> {
//! let config = ExtractionConfig::default();
//! let output = extract(ExtractInput::from_uri("document.pdf"), &config).await?;
//! println!("Extracted: {}", output.results[0].content);
//! # Ok(())
//! # }
//! ```
//!
//! # Architecture
//!
//! - **Core Module** (`core`): Main extraction orchestration, MIME detection, config loading
//! - **Plugin System**: Language-agnostic plugin architecture
//! - **Extractors**: Format-specific extraction (PDF, images, Office docs, email, etc.)
//! - **OCR**: Multiple OCR backend support (Tesseract, PaddleOCR, VLM)
//!
//! # Supported paths
//!
//! Semantic versioning covers the functions, types, traits and constants defined or re-exported at
//! the crate root, not the modules declared there, and the paths below: they break only in a major
//! release.
//! Each needs the Cargo feature its module or item is gated on. Other public paths carry no such
//! promise. Types owned by other crates are not covered, whether re-exported here or carried in an
//! error variant.
//!
//! - `models`: every public item
//! - `structured`: every public item (rasterize, chunk, schema, finalize, citations, prompts)
//! - `cache`: `cache_version_tag`
//! - `configure_runtime`
//! - `engine`: `Engine`, `EngineBuilder`, and in `engine::seams` the `CacheBackend`,
//!   `ProgressSink` and `LlmClient` traits, their in-crate implementations, `CacheKey`,
//!   `ProgressEvent` and the
//!   `LlmClient` request and response types `ChatRequest`, `ChatPart`, `ChatResponseFormat`,
//!   `ChatResponse`, `EmbedRequest`, `EmbedResponse`, `RerankRequest` and `RerankResponse`
//! - `core::config`: the configuration types it exports; in `core::config::layout`,
//!   `FormulaModel` and `TableOverlapPreference`
//! - `core::config::policy`: every public item
//! - `chunking`: `chunk_text`, `ChunkingResult`, `TokenizerSource`, `try_count_tokens`
//! - `embeddings`: `EMBEDDING_PRESETS`, `EmbeddingBackend`, `warm_embedding_config`, `embed_texts`
//! - `reranking`: `rerank`; `sparse_embeddings`: `embed_sparse`; `late_interaction`:
//!   `embed_multi_vector`
//! - `embeddings`, `reranking`, `sparse_embeddings`, `late_interaction`: `set_engine_cache_limit`
//! - `text::ner`: `manifest`, `known_models`, `default_model_name`, `download_model`,
//!   `get_or_init_backend`, `GLINER_MODELS_REPO`, `GLINER_MODELS_REVISION`
//! - `classification::llm`: `classify_text`, `classify_chunks_owned`, `classify_chunk_texts`,
//!   `ChunkTextClassifications`, `prepare_text_classification`,
//!   `prepare_text_classification_with_abstention`, `PreparedTextClassification`
//! - `classification::local`: `LocalClassificationConfig`
//! - `captioning`: `caption_image_with_usage`; `captioning::local`: `LocalCaptioningConfig`
//! - `text::redaction`: `redact_with_entities`
//! - `text::summarization::textrank`: `summarize`
//! - `keywords`: `extract_keywords`
//! - `layout`: `LayoutModelManager`, `LayoutError`
//! - `ocr`: `TessdataManager`, `validate_language_code`, `OcrError`
//! - `formula_recognition`: `manifest`, `models_cached_in`, `ensure_models_in`, `FormulaModelPaths`
//! - `candle_ocr`: `TrocrBackendOptions`, `PaddleOcrVlBackendOptions`, `GlmOcrBackendOptions`,
//!   `DeepseekOcrBackendOptions`, and the types of their fields: `CandleDevicePreference`,
//!   `CandleTrocrVariant`, `PaddleOcrVlTaskKind`, `GlmOcrTaskKind`, `GlmOcrLayoutMode`,
//!   `CandleDeepseekOcrDtype`
//! - `diff`: `compare`
//! - `service::cache_admin`: `warm`, `WarmOptions`, `WarmReport`, `WarmedModel`, `WarmStatus`,
//!   `WarmError`, `PaddleOcrDir`, `FormulaWarm`, `LayoutWarm`, `LayoutSet`, `WHISPER_MODELS`
//! - `service::remote`: `is_remote_uri`
//! - `ort_discovery`: `parse_execution_provider_override`
//! - `plugins`: `PluginSet`
//! - `plugins::registry`: `get_ocr_backend_registry`, `OcrBackendRegistry`
//! - `llm`: `structured::complete_with_json_schema`, `vlm_ocr::VlmOcrBackend`
//! - `extractors`: `CodeExtractor`
//! - `types::internal`: `InternalDocument`, `InternalElement`, `ElementKind`
//!
//! # Features
//!
//! - Fast parallel processing with async/await
//! - Priority-based extractor selection
//! - Comprehensive MIME type detection (165 file extensions)
//! - Configurable caching and quality processing
//! - Cross-language plugin support (Python, Node.js planned)

#![deny(clippy::print_stdout, clippy::print_stderr)]
#![cfg_attr(test, allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro))]
// std and dependency deprecations (for example `Atomic::fetch_update`) are addressed when the toolchain pin moves. ~keep
#![allow(deprecated)]
#![deny(unsafe_code)]
// The PDF extractor's async-trait future embeds liter-llm's HTTP/2 client state; proving it `Send`
// needs more than the default 128 levels (E0275 on the `liter-llm` feature leg). ~keep
#![recursion_limit = "256"]

// The tests in `builder_output_tests` name the crate as its users do.
#[cfg(test)]
extern crate self as xberg;

/// Return the source build identifier embedded in this Xberg library.
///
/// This is intended for executable provenance checks, not as a stable content
/// or cache identifier.
#[doc(hidden)]
#[cfg_attr(alef, alef(skip))]
#[must_use]
pub const fn embedded_build_id() -> &'static str {
    env!("XBERG_BUILD_ID")
}

/// Whether this build includes any OCR support.
///
/// Integration tests that assert the behaviour of a build compiled without OCR use this instead
/// of mirroring Cargo's feature lists.
#[doc(hidden)]
#[cfg_attr(alef, alef(skip))]
#[must_use]
pub const fn ocr_support_compiled() -> bool {
    crate::core::extractor::OCR_SUPPORT_COMPILED
}

#[cfg(all(
    feature = "sceptre-ocr-ort",
    any(target_arch = "wasm32", target_os = "android", target_os = "ios")
))]
compile_error!("`sceptre-ocr-ort` supports desktop and server targets only; use `sceptre-ocr-tract` on mobile");

#[cfg(all(
    feature = "paddle-ocr-ort",
    any(target_arch = "wasm32", target_os = "android", target_os = "ios")
))]
compile_error!("`paddle-ocr-ort` supports desktop and server targets only; use `paddle-ocr-tract` on mobile");

#[cfg(all(
    any(feature = "classification-onnx", feature = "captioning-onnx"),
    any(target_arch = "wasm32", target_os = "android", target_os = "ios")
))]
compile_error!("`-onnx` adapters are desktop/server only; use the `-types` features for portable DTOs");

pub mod cache;
pub(crate) mod cache_dir;
pub mod cancellation;
pub mod core;
pub mod engine;
pub mod error;
/// Format-specific document extraction implementations and office metadata types.
pub mod extraction;
pub mod extractors;
mod fork_safety;
#[cfg(any(
    feature = "classification-onnx",
    feature = "captioning-onnx",
    all(
        feature = "layout-detection",
        any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
    )
))]
pub mod model_cache;
pub mod plugins;
pub mod rendering;
mod retrieval;
pub mod telemetry;
// `otel` declares tracing-opentelemetry for the embedder to install as its tracing layer, and
// opentelemetry_sdk for the #332 telemetry test (a dev-dependency would build it for every test
// build); the library never names either, so this marks them used for cargo's
// unused_dependencies lint. ~keep
#[cfg(feature = "otel")]
use opentelemetry_sdk as _;
#[cfg(feature = "otel")]
use tracing_opentelemetry as _;
// `ocr-pipeline` enables strsim for the PDF OCR passes, which only compile with `pdf` too; a
// build with `ocr-pipeline` and without `pdf` (e.g. `sceptre-ocr-ort`) never names it. ~keep
#[cfg(feature = "ocr-pipeline")]
use strsim as _;
// `heic` enables nom-exif for HEIC EXIF blocks, but the only consumer is the EXIF module, which
// compiles with the image extractor (`ocr`, `ocr-wasm` or `ocr-pipeline`). Under `heic` alone
// (`no-ort-target`) nothing names it. ~keep
#[cfg(all(
    feature = "heic",
    not(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))
))]
use nom_exif as _;
/// Text post-processing: NER, summarisation, redaction, token reduction, and translation.
pub mod text;
pub mod types;
pub mod utils;

/// Pure-arithmetic sub/superscript ("script run") decision rule, shared by PDF prose assembly
/// and native table cells.
///
/// Gated on `pdf` alone, NOT on `table_core`'s wider `any(ocr, pdf, paddle_ocr)`: both consumers
/// (`pdf::structure::pipeline`, `pdf::native::table`) are `pdf`-only, so the wider gate left every
/// item here dead on an `ocr`-without-`pdf` leg -- which CI builds with `-D warnings`. ~keep
#[cfg(feature = "pdf")]
pub(crate) mod script_run;

#[cfg(any(feature = "ocr", feature = "pdf", paddle_ocr))]
pub(crate) mod table_core;

pub mod service;

#[cfg(feature = "api")]
pub mod api;

#[cfg(feature = "mcp")]
pub mod mcp;

pub mod models;

#[cfg(all(test, any(feature = "api", feature = "mcp")))]
mod batch_layout_probe;

#[cfg(feature = "chunking")]
pub mod chunking;

#[cfg(feature = "diff")]
pub mod diff;

#[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
pub mod llm;

#[cfg(feature = "embedding-presets")]
pub mod embeddings;

#[cfg(any(feature = "reranker-presets", feature = "reranker"))]
pub mod reranking;

/// Shared ONNX Runtime model-loading helpers (download, tokenizer, session).
#[cfg(feature = "onnx-runtime")]
pub(crate) mod onnx;

/// Shared session pools and ORT initializer sharing, for every pooled ORT engine.
#[cfg(any(feature = "onnx-runtime", feature = "transcription"))]
#[cfg_attr(
    not(any(onnx_retrieval, feature = "transcription")),
    allow(dead_code, reason = "other ORT engines use only a part of it")
)]
pub(crate) mod ort_pool;

#[cfg(all(
    ort_session_providers,
    any(
        feature = "layout-detection",
        feature = "transcription",
        all(inference_ort, any(layout_detection, auto_rotate))
    )
))]
pub(crate) mod ort_session;

// ~keep Feature-independent: the options are a plain DTO with no ORT dependency, and a
// binding gate on a cfg its own crate cannot observe (the `paddle_ocr` build-script cfg)
// would drop the type from builds that still need it. A build with no ORT-backed feature
// exposes them without having a session to apply them to.
mod ort_options;

pub use ort_options::{
    OrtSessionOptions, ort_session_options, ort_sessions_per_model, set_ort_session_options, set_ort_sessions_per_model,
};

/// Sparse (SPLADE) learned embeddings for hybrid dense+sparse retrieval.
#[cfg(any(feature = "sparse-embedding-presets", feature = "sparse-embeddings"))]
pub mod sparse_embeddings;

/// ColBERT late-interaction (multi-vector) embeddings for MaxSim retrieval.
#[cfg(any(feature = "late-interaction-presets", feature = "late-interaction"))]
pub mod late_interaction;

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
mod engine_cache;

/// The time limit of a retrieval call.
#[cfg(any(
    feature = "embeddings",
    feature = "static-embeddings",
    feature = "reranker",
    feature = "sparse-embeddings",
    feature = "late-interaction"
))]
mod deadline;

// `layout-detection` renders PDF pages itself and needs `image::dpi` to honour a configured
// render DPI (#1577); it does not imply `ocr-pipeline`, so the module gate has to cover both or
// `pdf + layout-detection` fails to compile. The submodules that genuinely need the OCR
// dependency set stay gated inside `image/mod.rs`, and the model preprocessors cover the
// layout/orientation features. ~keep
#[cfg(any(
    feature = "ocr-pipeline",
    feature = "layout-detection",
    feature = "layout-tract",
    feature = "auto-rotate",
    feature = "auto-rotate-tract"
))]
/// Image preprocessing and DPI utilities for OCR and layout pipelines.
pub mod image;

#[cfg(feature = "language-detection")]
pub mod language_detection;

#[cfg(feature = "stopwords")]
pub mod stopwords;

#[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
pub mod keywords;

#[cfg(feature = "heuristics")]
pub mod heuristics;

#[cfg(feature = "heuristics")]
pub use heuristics::{
    BoundaryReason, ConfidenceSignals, ConfidenceWeights, DocumentBoundary, MultidocInput, MultidocThresholds,
    PageSignals, StructuredCallMode, StructuredInput, StructuredThresholds, boundaries_from_extraction_result,
    choose_call_mode, detect_boundaries, score_confidence,
};

// No `#[cfg]` here: alef applies a root module's gate to every item whose path contains
// `::structured::`, which would put `extraction::structured::StructuredDataResult` of the bindings
// behind `heuristics`. The file gates itself. ~keep
pub mod structured;

#[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
pub mod ocr;

/// Canonical OCR metadata key names, shared across every OCR-producing and
/// OCR-consuming feature domain. Deliberately ungated — see the module docs.
pub(crate) mod ocr_metadata_keys;

/// Typed access to the raster size and segmentation mode an OCR read publishes. Ungated with the
/// key names it reads.
pub(crate) mod ocr_receipt;

/// hOCR element attribute keys shared across feature domains. Deliberately
/// ungated so non-`ocr` builds can read keys the parser writes.
pub(crate) mod hocr_attributes;

/// The OCR language table every backend reads. Ungated, so that configuration validation gives the
/// same answer in every build.
pub(crate) mod ocr_language;

pub mod doctor;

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
pub mod ort_discovery;

#[cfg(all(not(target_arch = "wasm32"), any(test, model_download)))]
pub(crate) mod model_download;

#[cfg(all(unix, not(target_arch = "wasm32"), any(test, model_download)))]
pub mod model_store;

/// Engine-neutral inference seam (issue #1275): backend/session traits over ONNX
/// Runtime on native builds and the pure-Rust `tract` engine on no-ORT targets
/// (Android x86_64; WASM once embedded-weight loading lands). `auto_rotate` covers
/// both the ORT `auto-rotate` and the tract `auto-rotate-tract` variants; `layout_detection`
/// covers both the ORT `layout-detection` and the tract `layout-tract` variants.
#[cfg(any(layout_detection, auto_rotate))]
pub(crate) mod inference;

pub mod paddle_ocr;

#[cfg(all(paddle_ocr, sceptre_ocr, not(target_arch = "wasm32")))]
#[cfg_attr(alef, alef(skip))]
pub mod classic_ocr_cache;

#[cfg(all(sceptre_ocr, not(target_arch = "wasm32")))]
pub mod sceptre_ocr;

#[cfg(any(sceptre_ocr, feature = "sceptre-wasm"))]
mod sceptre_languages;

#[cfg(feature = "sceptre-wasm")]
pub mod sceptre_wasm;

#[cfg(feature = "candle-ocr")]
pub mod candle_ocr;

#[cfg(feature = "auto-rotate-types")]
pub mod doc_orientation;

#[cfg(feature = "layout-types")]
pub mod layout;

/// LaTeX recognition for rasterized formula regions (RapidLaTeXOCR ONNX).
#[cfg(feature = "formula-recognition")]
pub mod formula_recognition;

#[cfg(feature = "pdf")]
pub mod pdf;

#[cfg(feature = "transcription")]
pub mod transcription;

pub mod captioning;

/// Pinned inventory of experimental candidate models staged on owned Hugging Face repositories.
/// Compiled whenever the inventory checks can run: tests always exercise it, and production builds
/// only where the shared model downloader exists.
#[cfg(all(not(target_arch = "wasm32"), any(test, model_download)))]
// Part of the inventory's read API is consumed by tests and by staged-model consumers that are
// feature-gated separately; keep its completeness checked without dead-code noise. ~keep
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) mod candidate_models;

#[cfg(any(feature = "captioning-onnx", feature = "classification-onnx"))]
mod local_control;

// No `#[cfg]` here or on `captioning`: alef applies a root module's gate to every item whose path
// contains `::classification::` or `::captioning::`, which would put the config and result types of
// the bindings behind it. Each file gates itself. ~keep
pub mod classification;

// Rust only: both types are `alef(skip)`, and alef does not follow a `crate::` re-export. ~keep
pub use crate::cancellation::{CancellationToken, ExtractOptions};
pub use error::{ErrorKind, FailureKind, Result, XbergError};
pub use types::{
    AnnotationKind, AnnotationPoint, ArchiveEntry, ArchiveMetadata, AudioMetadata, BibtexMetadata, BoundingBox,
    CellChange, Chunk, ChunkMetadata, ChunkType, CitationMetadata, ClassificationLabel, CodeChunkInfo,
    CodeDataAttribute, CodeDataNode, CodeDataNodeKind, CodeMetadata, ContentLayer, ContributorRole, CoordinateOrigin,
    CoordinateUnit, CsvMetadata, DbfFieldInfo, DbfMetadata, DiffLine, DocumentCounts, DocumentNode,
    DocumentRelationship, DocumentRevision, DocumentStructure, DocumentSummary, DocxMetadata, DxfMetadata, Element,
    ElementMetadata, ElementType, EmailAttachment, EmailExtractionResult, EmailMetadata, Entity, EntityCategory,
    EpubMetadata, ExcelMetadata, ExcelSheet, ExcelWorkbook, ExtractedDocument, ExtractedImage, ExtractedUri,
    ExtractionMethod, FictionBookMetadata, FormFieldType, FormatMetadata, Formula, GeoJsonGeometryTypes,
    GeoJsonMetadata, GeoTiffBounds, GeoTiffMetadata, GmlMetadata, GpxMetadata, GridCell, HeaderMetadata,
    HeadingContext, HeadingLevel, HierarchicalBlock, HierarchicalBoundingBox, HtmlMetadata, IfcMetadata, IgesMetadata,
    ImageDimensions, ImageDpi, ImageDpiConfig, ImageKind, ImageMetadata, ImageMetadataType, ImagePreprocessingConfig,
    ImagePreprocessingMetadata, ImageType, JatsMetadata, KeyValueAttribute, LanguageConfidence, LayoutRegion,
    LinkMetadata, LinkType, LlmUsage, MarkdownCodeBlock, MarkdownLink, MeasureData, Metadata, NodeContent, NodeId,
    NodeIndex, OcrBoundingGeometry, OcrConfidence, OcrElement, OcrElementConfig, OcrElementLevel, OcrExtractionResult,
    OcrMetadata, OcrPageCoordinateFrame, OcrPageFailure, OcrPoint, OcrRotation, OcrTable, OcrTableBoundingBox,
    PageBoundary, PageClassification, PageContent, PageDimensions, PageGeometry, PageHierarchy, PageInfo,
    PageOcrConfidence, PageSpan, PageStructure, PageUnitType, PageViewport, PdfAnnotation, PdfAnnotationType,
    PdfFormField, PdfMetadata, PdfPageCoordinateFrame, PiiCategory, PixelDimensions, PlanRegion, PptxMetadata,
    ProcessingWarning, PropertyChange, PstMetadata, QrBoundingBox, QrCode, RedactionFinding, RedactionReport,
    RedactionStrategy, RegionKind, RelationshipKind, ResultFormat, RevisionAnchor, RevisionDelta, RevisionKind,
    ShapefileAttributes, ShapefileBounds, ShapefileCrs, ShapefileField, ShapefileGeometry, ShapefileLayer,
    ShapefileMetadata, SourceInfo, StructuredData, StructuredDataType, SummaryStrategy, Table, TableCellAnnotation,
    TableCellStyle, TableGrid, TesseractConfig, TesseractOutputFormat, TextAnnotation, TextDirection, TextMetadata,
    Translation, UriKind, VectorColor, VectorDashPattern, VectorLineCap, VectorLineJoin, VectorPath, VectorPoint,
    VectorSegment, VectorStroke, VectorSubpath, XmlMetadata, YearRange, table_to_markdown,
};

// root (`#[frb(mirror(CoreProperties))]` → `xberg::CoreProperties`).
pub use types::office_properties::{CoreProperties, DocxAppProperties};

#[cfg(feature = "redaction")]
pub use core::extract::extract_with_external_redaction;
#[cfg(feature = "redaction")]
pub use core::extract::extract_with_external_redaction_with_options;
#[cfg(all(feature = "pdf", feature = "layout-detection"))]
pub use core::extract::extract_with_layout_pages;
#[cfg(all(feature = "pdf", feature = "layout-detection"))]
pub use core::extract::extract_with_layout_pages_with_options;
#[cfg(feature = "url-ingestion")]
pub use core::extract::map_url;
pub use core::extract::{
    extract, extract_batch, extract_batch_json, extract_batch_json_with_options, extract_batch_with_options,
    extract_with_options,
};
#[cfg(feature = "pdf")]
pub use core::split::{SplitConfig, SplitSegment, SplitStrategy, split_and_extract};
#[cfg(feature = "pdf")]
pub use extraction::plan_geometry::write::{PolygonAnnotationInput, PolygonAnnotationPlacement};
#[cfg(feature = "redaction")]
pub use text::redaction::redact_external;

pub use core::config::EmbedRole;
pub use core::config::concurrency::configure_runtime;
pub use core::config::{
    AccelerationConfig, BedrockConfig, CallMode, CaptionAltTextMode, CaptioningConfig, ChunkClassificationConfig,
    ChunkClassificationDefinition, ChunkSizing, ChunkerType, ChunkingConfig, ConcurrencyConfig, ContentFilterConfig,
    CredentialProviderConfig, CsvConfig, EmailConfig, EmbeddingConfig, EmbeddingModelType, ExecutionProviderType,
    ExternalRedactionFinding, ExtractInput, ExtractInputKind, ExtractionConfig, ExtractionErrorItem,
    ExtractionErrorType, ExtractionResult, ExtractionSummary, FileExtractionConfig, GeoJsonExtractionConfig,
    ImageClassificationConfig, ImageExtractionConfig, JupyterCellRendering, LanguageDetectionConfig, LlmBudgetConfig,
    LlmCacheConfig, LlmConfig, LlmProviderConfig, LlmRateLimitConfig, MergeMode, MimeDetectionPolicy, NerBackendKind,
    NerConfig, OcrConfig, OutputFormat, PageClassificationConfig, PageConfig, PostProcessorConfig, RedactionConfig,
    RedactionOffsetEncoding, RedactionPattern, RedactionTerm, ReductionLevel, RenderAdmissionDecision,
    RenderAdmissionHook, RenderAdmissionRequest, RerankerConfig, RerankerHead, RerankerModelType, SpreadsheetConfig,
    StructuredExtractionConfig, SummarizationConfig, TableChunkingMode, TessdataBytes, TessdataModel,
    TextLayerImagePolicy, TokenReductionOptions, TranslationConfig, UrlExtractionConfig, UrlExtractionMode,
};
pub use core::config::{
    LateInteractionConfig, LateInteractionModelType, SparseEmbeddingConfig, SparseEmbeddingModelType,
};
pub use core::config::{TranscriptionConfig, WhisperModel};
#[cfg(any(feature = "url-ingestion", feature = "url-config-types"))]
pub use crawlberg::{
    AssetCategory, AuthConfig, BrowserBackend, BrowserConfig, BrowserMode, BrowserWait, ContentConfig, CrawlConfig,
    ProxyConfig, SsrfPolicy,
};
#[cfg(feature = "url-ingestion")]
pub use crawlberg::{MapResult, SitemapUrl};
pub use extractors::security::SecurityLimits;

#[cfg_attr(alef, alef(skip))]
pub use retrieval::rrf_fuse;

#[cfg(all(
    feature = "ner-llm",
    not(target_arch = "wasm32"),
    not(all(target_os = "android", target_arch = "x86_64"))
))]
#[cfg_attr(alef, alef(skip))]
pub use text::ner::llm::LlmBackend;

#[cfg(feature = "ner")]
pub use text::ner::NerBackend;

#[cfg(feature = "ner-onnx")]
pub use text::ner::gline::GlineBackend;

#[cfg(feature = "ner")]
#[cfg_attr(alef, alef(skip))]
pub use text::ner::detect_entities;

#[cfg(feature = "classification")]
#[cfg_attr(alef, alef(skip))]
pub use classification::llm::classify_document;

#[cfg(feature = "redaction")]
pub use text::redaction::strategy::TokenCounter;

#[cfg(feature = "api-types")]
pub use core::server_config::ServerConfig;

pub use core::config::{HierarchyConfig, PdfBackend, PdfConfig};

pub use core::config::{HtmlOutputConfig, HtmlTheme};
// `ExtractionConfig::html_options` and `FileConfig::html_options` are public fields of this
// external type, so callers already have to name it; without this re-export they must take a
// direct `html-to-markdown-rs` dependency and keep its version in lockstep with ours. It is
// also what the generated bindings resolve against — the wasm serde mirror emits
// `xberg::ConversionOptions`, which is the same path every sibling config type uses. ~keep
#[cfg(feature = "html")]
pub use html_to_markdown_rs::ConversionOptions;

pub use paddle_ocr::{ModelPaths, PaddleInferenceBackend, PaddleLanguage, PaddleOcrConfig};

#[cfg(paddle_ocr)]
pub use paddle_ocr::{ModelCacheStats, ModelManager, PaddleOcrBackend};

#[cfg_attr(alef, alef(skip))]
pub use models::{ModelFamily, ModelManifestEntry};

pub use cache::CacheStats;

pub use types::confidence::{ExtractionConfidence, SchemaCompliance};
pub use types::keywords::{Keyword, KeywordAlgorithm};

pub use types::ranking::{
    LateInteractionMatch, LateInteractionPreset, MultiVectorEmbedding, RerankedDocument, SparseEmbedding,
    SparseEmbeddingPreset,
};

pub use core::config::{LayoutDetectionConfig, LayoutDetectionModel, LayoutStrategy, TableModel};

#[cfg(feature = "layout-types")]
pub use layout::types::{BBox, DetectionResult, LayoutClass, LayoutDetection, PageDeformation, Point2D};

#[cfg(feature = "layout-types")]
pub use layout::types::RecognizedTable;
#[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
pub use ocr::types::PSMMode;

#[allow(deprecated)]
pub use core::config::OcrStrategy;
pub use core::config::{OcrMode, OcrPipelineConfig, OcrPipelineStage, OcrQualityThresholds, VlmFallbackPolicy};

#[cfg(feature = "auto-rotate-types")]
pub use doc_orientation::OrientationResult;

pub use core::config::{KeywordConfig, NgramRange, RakeParams, YakeParams};

#[cfg(feature = "markdown-footnotes")]
pub use text::markdown_footnotes::{
    Citation, FootnoteAnchor, FootnoteConfig, FootnoteDefinition, find_footnote_anchors, find_inference_markers,
    find_unmarked_claims, parse_citations, parse_footnote_definitions, verify_excerpt,
};

#[cfg(feature = "diff")]
pub use diff::{DiffHunk, DiffOptions, EmbeddedChanges, EmbeddedDiff, ExtractionDiff, MetadataChange, TableDiff};

pub use core::config::{CodeContentMode, TreeSitterConfig, TreeSitterProcessConfig};
#[cfg(feature = "tree-sitter")]
pub use tree_sitter_language_pack::{
    CommentKind, DiagnosticSeverity, ExportKind, FileMetrics, ProcessConfig, StructureKind,
};

pub use core::mime::{
    SUPPORTED_EXTENSION_COUNT, SUPPORTED_FORMAT_COUNT, SupportedFormat, canonical_mime_type,
    detect_mime_type_from_bytes, get_extensions_for_mime, list_supported_formats, mime_aliases,
};
// Rust only, like `CancellationToken` above. ~keep
pub use crate::core::mime::validate_mime_type;

/// Detect the MIME type of a file at the given path.
///
/// Detection uses the path's extension and does not read the file. Set `check_exists`
/// to verify that the path exists first. To inspect document content directly, use
/// [`detect_mime_type_from_bytes`].
///
/// # Errors
///
/// Returns an I/O error when `check_exists` is `true` and the path does not exist,
/// or an unsupported-format or validation error when the extension cannot be resolved.
pub fn detect_mime_type(path: String, check_exists: bool) -> crate::Result<String> {
    core::mime::detect_mime_type(path, check_exists)
}

#[cfg(feature = "pdf")]
pub use pdf::render::{pdf_page_count, pdf_page_proven_source_dpi, render_pdf_page_to_png};

#[cfg(feature = "api-types")]
pub use doctor::doctor_with_server_config;
pub use doctor::{DoctorCheck, DoctorReport, ProbeStatus, doctor};

#[cfg_attr(alef, alef(skip))]
pub use plugins::{
    clear_document_extractors, clear_embedding_backends, clear_ocr_backends, clear_post_processors, clear_renderers,
    clear_reranker_backends, clear_tokenizer_backends, clear_validators, list_document_extractors,
    list_embedding_backends, list_ocr_backend_capabilities, list_ocr_backend_capabilities_for, list_ocr_backends,
    list_post_processors, list_renderers, list_reranker_backends, list_tokenizer_backends, list_validators,
    ocr_backend_supports_language, ocr_backend_supports_language_for, register_document_extractor,
    register_embedding_backend, register_ocr_backend, register_post_processor, register_renderer,
    register_reranker_backend, register_tokenizer_backend, register_validator, replace_document_extractor,
    replace_embedding_backend, replace_ocr_backend, replace_post_processor, replace_renderer, replace_reranker_backend,
    replace_tokenizer_backend, replace_validator, unregister_document_extractor, unregister_embedding_backend,
    unregister_ocr_backend, unregister_post_processor, unregister_renderer, unregister_reranker_backend,
    unregister_tokenizer_backend, unregister_validator,
};

#[cfg_attr(alef, alef(skip))]
pub use plugins::{
    ConfidenceSemantics, DocumentExtractor, EmbeddingBackend, InternalDocumentExtractor, OcrBackend,
    OcrBackendCapabilities, OcrBackendType, OcrCapabilities, OcrRaster, PageOrientationHandling, Plugin, PostProcessor,
    ProcessingStage, Renderer, RendererCapabilities, RerankerBackend, TokenizerBackend, Validator,
};

#[cfg(feature = "embedding-presets")]
pub use embeddings::EmbeddingPreset;

#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
pub use embeddings::embed_texts;

#[cfg(all(
    feature = "tokio-runtime",
    any(feature = "embeddings", feature = "static-embeddings")
))]
pub use embeddings::embed_texts_async;

#[cfg(all(
    feature = "tokio-runtime",
    any(feature = "embeddings", feature = "static-embeddings")
))]
#[cfg_attr(alef, alef(skip))]
pub use embeddings::embed_texts_async_with_usage;

#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
#[cfg_attr(alef, alef(skip))]
pub use embeddings::embed_texts_with_usage;

/// The version of the `xberg` crate this build was compiled from, for example `"2.0.0"`.
///
/// Equal to the `xberg` package version in `Cargo.toml`. Bindings expose their own version
/// through their package metadata, so this is not bound to other languages.
#[cfg_attr(alef, alef(skip))]
#[must_use]
pub const fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Bound every in-memory model engine cache, or lift the bound with `None`.
///
/// Covers the dense, static, sparse and late-interaction embedding, reranker, tokenizer,
/// GLiNER, Candle NER, Whisper and Candle OCR caches. Each keeps at most `max_resident`
/// engines and drops the least recently used one when a new engine would exceed that. Lowering
/// the bound drops engines at once; a caller still holding a dropped engine keeps it until it
/// drops its handle. The default is 2 engines per cache, because a cache key comes from request
/// settings (model, path, revision) and a model is hundreds of MB to several GB.
///
/// The per-family setters (`embeddings::set_engine_cache_limit` and its reranker, sparse and
/// late-interaction counterparts) bound one cache and stay available. Not bound to other
/// languages, like them, because the argument is a `NonZeroUsize` option; bindings call
/// `set_engine_cache_limit` at the crate root.
///
/// In a forked child, engines inherited from the parent are leaked rather than dropped, so
/// destroying their ONNX Runtime sessions cannot hang on the parent's dead threads (GH#3849).
#[cfg_attr(alef, alef(skip))]
pub fn set_engine_cache_limits(max_resident: Option<std::num::NonZeroUsize>) {
    let _ = max_resident;
    #[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
    embeddings::set_engine_cache_limit(max_resident);
    #[cfg(feature = "reranker")]
    reranking::set_engine_cache_limit(max_resident);
    #[cfg(feature = "sparse-embeddings")]
    sparse_embeddings::set_engine_cache_limit(max_resident);
    #[cfg(feature = "late-interaction")]
    late_interaction::set_engine_cache_limit(max_resident);
    #[cfg(feature = "chunking-tokenizers")]
    chunking::tokenizer_cache::set_resident_limit(max_resident);
    #[cfg(feature = "ner-onnx")]
    text::ner::gline::set_resident_limit(max_resident);
    #[cfg(all(not(target_arch = "wasm32"), feature = "ner-candle-backend"))]
    text::ner::candle::set_resident_limit(max_resident);
    #[cfg(feature = "transcription")]
    extractors::transcription::set_resident_limit(max_resident);
    #[cfg(any(
        feature = "candle-trocr",
        feature = "candle-paddleocr-vl",
        all(
            not(target_arch = "wasm32"),
            any(feature = "candle-glm-ocr", feature = "candle-deepseek-ocr")
        )
    ))]
    candle_ocr::set_engine_cache_limit(max_resident);
}

/// Bound the embedding, reranker, tokenizer, GLiNER, Candle NER, Whisper and Candle OCR engine
/// caches, or lift the bound with no value.
///
/// Each of these caches keeps at most `max_resident` engines and drops the least recently used one when a
/// new engine would exceed that. The default is 2 engines per cache. A value of 0 is treated as
/// 1, because a cache cannot hold less than the engine in use. Lowering the bound drops engines
/// at once; work that already holds a dropped engine finishes with it.
pub fn set_engine_cache_limit(max_resident: Option<u32>) {
    set_engine_cache_limits(
        max_resident.map(|limit| std::num::NonZeroUsize::new(limit as usize).unwrap_or(std::num::NonZeroUsize::MIN)),
    );
}

/// Drop the resident dense, static, sparse and late-interaction embedding, reranker, Whisper
/// transcription and PaddleOCR engines. Returns the number of engines removed.
///
/// Other models stay loaded. GLiNER, Candle NER, tokenizer and Candle OCR engines are kept;
/// [`set_engine_cache_limit`] can shrink their caches.
///
/// A caller that still holds an engine keeps it alive until it drops its
/// handle. The next call that needs a model loads it again. In a forked child,
/// inherited engines are leaked instead of dropped so their ONNX Runtime sessions
/// cannot wait on the parent's dead threads (GH#3849). A build without any engine
/// feature has nothing to drop and returns 0.
pub fn clear_engine_caches() -> usize {
    let removed = 0;
    #[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
    let removed = removed + embeddings::clear_engine_cache();
    #[cfg(feature = "reranker")]
    let removed = removed + reranking::clear_engine_cache();
    #[cfg(feature = "sparse-embeddings")]
    let removed = removed + sparse_embeddings::clear_engine_cache();
    #[cfg(feature = "late-interaction")]
    let removed = removed + late_interaction::clear_engine_cache();
    #[cfg(feature = "transcription")]
    let removed = removed + extractors::transcription::clear_engine_cache();
    #[cfg(paddle_ocr)]
    let removed = removed + paddle_ocr::PaddleOcrBackend::clear_engine_caches();
    removed
}

#[cfg(all(test, feature = "onnx-runtime"))]
static ONNX_ENGINE_CACHE_CLEAR_CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Number of times [`clear_onnx_engine_caches`] ran in this test binary.
#[cfg(all(test, feature = "onnx-runtime"))]
pub(crate) fn onnx_engine_cache_clear_count() -> usize {
    ONNX_ENGINE_CACHE_CLEAR_CALLS.load(std::sync::atomic::Ordering::Acquire)
}

/// Drop only engines whose sessions use the shared ONNX Runtime session options. ~keep
#[cfg(feature = "onnx-runtime")]
pub(crate) fn clear_onnx_engine_caches() -> usize {
    #[cfg(test)]
    ONNX_ENGINE_CACHE_CLEAR_CALLS.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    let removed = 0;
    #[cfg(feature = "embeddings")]
    let removed = removed + embeddings::clear_onnx_engine_cache();
    #[cfg(feature = "reranker")]
    let removed = removed + reranking::clear_engine_cache();
    #[cfg(feature = "sparse-embeddings")]
    let removed = removed + sparse_embeddings::clear_engine_cache();
    #[cfg(feature = "late-interaction")]
    let removed = removed + late_interaction::clear_engine_cache();
    removed
}

/// Get an embedding preset by name.
///
/// Returns `None` if no preset with the given name exists. Returns an owned
/// clone so the value is safe to pass across FFI boundaries.
#[cfg(feature = "embedding-presets")]
#[cfg_attr(alef, alef(skip))]
pub fn get_embedding_preset(name: &str) -> Option<embeddings::EmbeddingPreset> {
    embeddings::get_preset(name)
}

/// List the names of all available embedding presets.
///
/// Returns owned `String`s so the values are safe to pass across FFI boundaries.
#[cfg(feature = "embedding-presets")]
#[cfg_attr(alef, alef(skip))]
pub fn list_embedding_presets() -> Vec<String> {
    embeddings::list_presets()
}

/// Re-export `RerankerPreset` when the `reranker-presets` feature is active.
///
#[cfg(feature = "reranker-presets")]
pub use reranking::RerankerPreset;

#[cfg(feature = "reranker")]
pub use reranking::rerank;

#[cfg(all(feature = "reranker", feature = "tokio-runtime"))]
pub use reranking::rerank_async;

#[cfg(all(feature = "reranker", feature = "tokio-runtime"))]
#[cfg_attr(alef, alef(skip))]
pub use reranking::rerank_async_with_usage;

#[cfg(feature = "reranker")]
#[cfg_attr(alef, alef(skip))]
pub use reranking::rerank_with_usage;

/// Get a reranker preset by name.
///
/// Returns `None` if no preset with the given name exists. Returns an owned
/// clone so the value is safe to pass across FFI boundaries.
///
#[cfg(feature = "reranker-presets")]
#[cfg_attr(alef, alef(skip))]
pub fn get_reranker_preset(name: &str) -> Option<reranking::RerankerPreset> {
    reranking::get_preset(name)
}

/// List the names of all available reranker presets.
///
/// Returns owned `String`s so the values are safe to pass across FFI boundaries.
///
#[cfg(feature = "reranker-presets")]
#[cfg_attr(alef, alef(skip))]
pub fn list_reranker_presets() -> Vec<String> {
    reranking::list_presets()
}

#[cfg(feature = "sparse-embeddings")]
#[cfg_attr(alef, alef(skip))]
pub use sparse_embeddings::embed_sparse;

#[cfg(all(feature = "sparse-embeddings", feature = "tokio-runtime"))]
#[cfg_attr(alef, alef(skip))]
pub use sparse_embeddings::embed_sparse_async;

/// Get a sparse-embedding preset by name.
///
#[cfg(feature = "sparse-embedding-presets")]
#[cfg_attr(alef, alef(skip))]
pub fn get_sparse_embedding_preset(name: &str) -> Option<sparse_embeddings::SparseEmbeddingPreset> {
    sparse_embeddings::get_preset(name)
}

/// List the names of all available sparse-embedding presets.
///
#[cfg(feature = "sparse-embedding-presets")]
#[cfg_attr(alef, alef(skip))]
pub fn list_sparse_embedding_presets() -> Vec<String> {
    sparse_embeddings::list_presets()
}

/// Re-export the pure-CPU MaxSim primitives when the presets feature is active.
///
#[cfg(feature = "late-interaction-presets")]
pub use late_interaction::{max_sim_rank, max_sim_score};

#[cfg(feature = "late-interaction")]
pub use late_interaction::embed_multi_vector;

#[cfg(all(feature = "late-interaction", feature = "tokio-runtime"))]
pub use late_interaction::embed_multi_vector_async;

/// Get a late-interaction preset by name.
///
#[cfg(feature = "late-interaction-presets")]
#[cfg_attr(alef, alef(skip))]
pub fn get_late_interaction_preset(name: &str) -> Option<late_interaction::LateInteractionPreset> {
    late_interaction::get_preset(name)
}

/// List the names of all available late-interaction presets.
///
#[cfg(feature = "late-interaction-presets")]
#[cfg_attr(alef, alef(skip))]
pub fn list_late_interaction_presets() -> Vec<String> {
    late_interaction::list_presets()
}

/// Caption a single image from bytes using a configured LLM.
///
/// # Arguments
///
/// * `image_bytes` - The image data.
/// * `llm_config` - LLM configuration for the VLM call.
/// * `custom_prompt` - Optional custom caption prompt. Uses the default
///   `RegionKind::Caption` prompt when `None`.
///
/// # Returns
///
/// The generated caption text.
///
/// # Errors
///
/// Returns an error if the VLM call fails or if image format detection fails.
///
/// # Example
///
/// ```ignore
/// use xberg::captioning::caption_image;
/// use xberg::LlmConfig;
///
/// # async fn example() -> xberg::Result<()> {
/// let image_bytes = std::fs::read("photo.jpg")?;
/// let config = LlmConfig {
///     model: "openai/gpt-4o-mini".to_string(),
///     ..Default::default()
/// };
/// let caption = caption_image(&image_bytes, &config, None).await?;
/// println!("Caption: {}", caption);
/// # Ok(())
/// # }
/// ```
#[cfg(all(feature = "captioning", feature = "tokio-runtime"))]
#[cfg_attr(alef, alef(skip))]
pub use captioning::caption_image;

/// Caption a single image from a file path using a configured LLM.
///
/// # Arguments
///
/// * `path` - Path to the image file.
/// * `llm_config` - LLM configuration for the VLM call.
/// * `custom_prompt` - Optional custom caption prompt. Uses the default
///   `RegionKind::Caption` prompt when `None`.
///
/// # Returns
///
/// The generated caption text.
///
/// # Errors
///
/// Returns an error if the file cannot be read, if image format detection fails,
/// or if the VLM call fails.
///
/// # Example
///
/// ```ignore
/// use xberg::captioning::caption_image_file;
/// use xberg::LlmConfig;
///
/// # async fn example() -> xberg::Result<()> {
/// let config = LlmConfig {
///     model: "openai/gpt-4o-mini".to_string(),
///     ..Default::default()
/// };
/// let caption = caption_image_file("document_page_001.png", &config, None).await?;
/// # Ok(())
/// # }
/// ```
#[cfg(all(feature = "captioning", feature = "tokio-runtime"))]
#[cfg_attr(alef, alef(skip))]
pub use captioning::caption_image_file;

/// Caption multiple images in a single batch.
///
/// Processes images sequentially (not in parallel). Returns one caption per input image
/// in the same order. If a caption fails, the error is returned immediately without
/// processing remaining images.
///
/// # Arguments
///
/// * `images` - Slice of image byte references to caption.
/// * `llm_config` - LLM configuration for the VLM calls.
/// * `custom_prompt` - Optional custom caption prompt. Uses the default
///   `RegionKind::Caption` prompt when `None`.
///
/// # Returns
///
/// A vector of captions, one per input image, in the same order.
///
/// # Errors
///
/// Returns an error if any VLM call fails.
///
/// # Example
///
/// ```ignore
/// use xberg::captioning::caption_images;
/// use xberg::LlmConfig;
///
/// # async fn example() -> xberg::Result<()> {
/// let image1 = std::fs::read("photo1.jpg")?;
/// let image2 = std::fs::read("photo2.jpg")?;
/// let images = vec![image1.as_ref(), image2.as_ref()];
/// let config = LlmConfig {
///     model: "openai/gpt-4o-mini".to_string(),
///     ..Default::default()
/// };
/// let captions = caption_images(&images, &config, None).await?;
/// assert_eq!(captions.len(), 2);
/// # Ok(())
/// # }
/// ```
#[cfg(all(feature = "captioning", feature = "tokio-runtime"))]
#[cfg_attr(alef, alef(skip))]
pub use captioning::caption_images;

/// Unified post-extraction enrichment: classification, chunk classification, NER
/// and captioning in a single composable call. Transcription is not an enrichment
/// stage — it runs at extraction time via [`core::config::ExtractionConfig`].
pub mod enrich;
#[cfg_attr(alef, alef(skip))]
pub use enrich::enrich;
pub use enrich::{EnrichError, EnrichedResult, EnrichmentConfig};

#[cfg(feature = "ner")]
pub use enrich::NerEnrichmentConfig;

#[cfg(feature = "classification")]
pub use enrich::{ChunkClassificationEnrichmentConfig, ClassificationEnrichmentConfig};

#[cfg(feature = "captioning")]
pub use enrich::CaptioningEnrichmentConfig;

#[cfg(all(
    test,
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "bundle-tessdata-eng"
))]
#[path = "../tests/embedded_psm6_2327/cache.rs"]
mod embedded_psm6_cache_tests;

// Renderer tests that build their documents with `InternalDocumentBuilder`, which is crate-private.
#[cfg(test)]
#[path = "../tests/builder_output/mod.rs"]
mod builder_output_tests;

#[cfg(test)]
mod public_api_compile_tests {
    #[test]
    fn llm_and_concurrency_configs_are_available_at_crate_root() {
        fn accept_root_types(
            _concurrency: Option<crate::ConcurrencyConfig>,
            _provider: Option<crate::LlmProviderConfig>,
            _cache: Option<crate::LlmCacheConfig>,
            _budget: Option<crate::LlmBudgetConfig>,
            _rate_limit: Option<crate::LlmRateLimitConfig>,
        ) {
        }

        accept_root_types(None, None, None, None, None);
    }

    #[test]
    fn version_matches_the_workspace_manifest() {
        let manifest = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml"))
            .expect("workspace manifest is readable from the xberg crate");
        let declared = manifest
            .lines()
            .skip_while(|line| line.trim() != "[workspace.package]")
            .find_map(|line| line.trim().strip_prefix("version = "))
            .map(|value| value.trim_matches('"'))
            .expect("workspace.package declares a version");

        assert_eq!(crate::version(), declared);
    }
}

#[cfg(all(test, feature = "pdf", feature = "ocr"))]
#[path = "../tests/ocr_pixel_phase_2711/fixture.rs"]
#[allow(dead_code)]
mod ocr_pixel_phase_fixture;
