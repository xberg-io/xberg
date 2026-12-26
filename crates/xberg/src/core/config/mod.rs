//! Configuration loading and management.
//!
//! This module provides utilities for loading extraction configuration from various
//! sources (TOML, YAML, JSON) and discovering configuration files in the project hierarchy.

pub mod acceleration;
pub mod captioning;
pub mod chunk_classification;
pub mod classification;
pub mod concurrency;
pub mod content_filter;
pub mod csv;
pub(crate) mod download_progress;
pub mod email;
mod embed_role;
pub mod extraction;
pub mod formats;
pub mod geojson;
pub mod html_output;
pub mod image_classification;
pub mod keywords;
pub mod late_interaction;
pub mod layout;
pub mod llm;
pub mod merge;
pub mod ner;
pub mod ocr;
pub mod page;
pub mod pdf;
#[cfg(any(feature = "api", feature = "mcp"))]
pub mod policy;
pub mod processing;
pub mod redaction;
#[cfg(any(feature = "api", feature = "mcp", feature = "otel"))]
#[cfg_attr(
    not(any(feature = "api", feature = "mcp")),
    allow(dead_code, reason = "telemetry uses only the single-message redaction")
)]
pub(crate) mod remote_errors;
pub mod render_admission;
#[cfg(feature = "api-types")]
pub(crate) mod request_limits;
#[cfg(any(feature = "api", feature = "mcp"))]
pub(crate) mod request_security;
pub mod reranker;
pub mod sparse_embedding;
pub mod summarization;
pub(crate) mod timeout;
pub mod transcription;
pub mod translation;
pub mod tree_sitter;

pub use acceleration::{AccelerationConfig, ExecutionProviderType};
pub use concurrency::ConcurrencyConfig;
pub use content_filter::ContentFilterConfig;
pub use csv::CsvConfig;
#[allow(unused_imports)]
pub(crate) use download_progress::DownloadProgress;
pub use email::EmailConfig;
pub use embed_role::EmbedRole;
pub use extraction::{
    ExtractInput, ExtractInputKind, ExtractionConfig, ExtractionErrorItem, ExtractionErrorType, ExtractionResult,
    ExtractionRuntime, ExtractionSummary, FileExtractionConfig, ImageExtractionConfig, LanguageDetectionConfig,
    MimeDetectionPolicy, ReductionLevel, SpreadsheetConfig, TextLayerImagePolicy, TokenReductionOptions,
    UrlExtractionConfig, UrlExtractionMode,
};
pub use formats::{JupyterCellRendering, OutputFormat};
pub use geojson::GeoJsonExtractionConfig;
pub use html_output::{HtmlOutputConfig, HtmlTheme};
pub use keywords::{KeywordConfig, NgramRange, RakeParams, YakeParams};
pub use late_interaction::{LateInteractionConfig, LateInteractionModelType};
pub use layout::{LayoutDetectionConfig, LayoutDetectionModel, LayoutStrategy, TableModel};
pub use llm::{
    BedrockConfig, CallMode, CredentialProviderConfig, LlmBudgetConfig, LlmCacheConfig, LlmConfig, LlmProviderConfig,
    LlmRateLimitConfig, MergeMode, StructuredExtractionConfig,
};
#[doc(hidden)]
pub use ocr::OcrCallContext;
#[allow(deprecated)]
pub use ocr::{
    DEFAULT_SCANNED_MIN_CONFIDENCE, DEFAULT_TESSDATA_MODEL, OcrConfig, OcrMode, OcrPipelineConfig, OcrPipelineStage,
    OcrQualityThresholds, OcrStrategy, TessdataBytes, TessdataModel, VlmFallbackPolicy,
};
// Crate-internal only: the best-effort pipeline selection policy is derived from `OcrConfig`
// and threaded through OCR internals, deliberately not part of the public/binding-facing API (#1341).
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
pub(crate) use ocr::OcrPipelineSelection;
pub use page::PageConfig;
pub use pdf::{HierarchyConfig, PdfBackend, PdfConfig, PlanRegionConfig};
pub use processing::{
    ChunkSizing, ChunkerType, ChunkingConfig, EmbeddingConfig, EmbeddingModelType, PostProcessorConfig,
    TableChunkingMode,
};
pub use reranker::{RerankerConfig, RerankerHead, RerankerModelType};
pub use sparse_embedding::{SparseEmbeddingConfig, SparseEmbeddingModelType};
pub use tree_sitter::{CodeContentMode, TreeSitterConfig, TreeSitterProcessConfig};

pub use captioning::{CaptionAltTextMode, CaptioningConfig};
pub use chunk_classification::{ChunkClassificationConfig, ChunkClassificationDefinition};
pub use classification::PageClassificationConfig;
pub use image_classification::ImageClassificationConfig;
pub use ner::{NerBackendKind, NerConfig};
pub use redaction::{
    ExternalRedactionFinding, RedactionConfig, RedactionOffsetEncoding, RedactionPattern, RedactionTerm,
};
pub use render_admission::{RenderAdmissionDecision, RenderAdmissionHook, RenderAdmissionRequest};
pub use summarization::SummarizationConfig;
pub use translation::TranslationConfig;

pub use transcription::{TranscriptionConfig, WhisperModel};
