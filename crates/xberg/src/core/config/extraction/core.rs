//! Main extraction configuration struct.
//!
//! This module contains the main `ExtractionConfig` struct that aggregates all
//! configuration options for the extraction process.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

use super::super::acceleration::AccelerationConfig;
use super::super::content_filter::ContentFilterConfig;
use super::super::formats::{JupyterCellRendering, OutputFormat};
use super::super::llm::LlmConfig;
use super::super::ocr::{OcrConfig, OcrMode};
use super::super::page::PageConfig;
use super::super::processing::{ChunkingConfig, PostProcessorConfig};
use super::file_config::FileExtractionConfig;
use super::types::{
    ImageExtractionConfig, LanguageDetectionConfig, MimeDetectionPolicy, TokenReductionOptions, UrlExtractionConfig,
};
use crate::plugins::set::{PluginSet, default_plugin_set};

/// Main extraction configuration.
///
/// This struct contains all configuration options for the extraction process.
/// It can be loaded from TOML, YAML, or JSON files, or created programmatically.
///
/// # Example
///
/// ```rust
/// use xberg::core::config::ExtractionConfig;
///
/// // Create with defaults
/// let config = ExtractionConfig::default();
///
/// // Load from TOML file
/// // let config = ExtractionConfig::from_toml_file("xberg.toml")?;
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "super::wire::ExtractionConfigWire")]
pub struct ExtractionConfig {
    /// ~keep: Controls whether MIME inference prefers content, a supported extension, or content alone.
    #[serde(default)]
    #[cfg_attr(feature = "alef-meta", alef(since = "1.1.0"))]
    pub mime_detection_policy: MimeDetectionPolicy,

    /// Cache extraction and OCR results. Off by default, so nothing is written to disk unless asked.
    #[serde(default)]
    pub use_cache: bool,

    /// Enable quality post-processing
    #[serde(default = "default_true")]
    pub enable_quality_processing: bool,

    /// OCR configuration.
    ///
    /// `None` does not run OCR for documents that already have usable text. Under
    /// [`OcrMode::Auto`], a PDF with no text layer at all (a scan) is still routed
    /// to OCR with default settings so it is not returned empty (#1338). Set
    /// [`Self::ocr_mode`] to [`OcrMode::Disabled`] to hard-disable OCR regardless of the
    /// detected content.
    #[serde(default)]
    pub ocr: Option<OcrConfig>,

    /// Tesseract model set (`"fast"` or `"best"`) for any OCR this extraction performs,
    /// automatic and fallback OCR included. `ocr.tessdata_model` overrides it; `None` means
    /// `fast`. Setting it does not enable OCR. `XBERG_OCR_TESSDATA_MODEL` sets it for every CLI
    /// command that extracts (see `ExtractionConfig::apply_env_tessdata_model`). See
    /// `OcrConfig::tessdata_model` for how a set is resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tessdata_model: Option<super::super::ocr::TessdataModel>,

    /// Which pages get OCR'd, and whether OCR runs at all.
    ///
    /// Defaults to [`OcrMode::Auto`], which OCRs only pages whose native text fails a
    /// quality check. Replaces the 1.x `force_ocr`, `force_ocr_pages`, `disable_ocr` and
    /// `ocr_strategy` switches. Those are still read from config files and other input that the
    /// Rust core parses; a config object built in another language does not have them, and most
    /// bindings ignore them without an error. Page selection applies to PDF documents;
    /// [`OcrMode::Disabled`] applies to every document type.
    #[serde(default)]
    pub ocr_mode: OcrMode,

    /// 1.x switches `ocr_mode` cannot express: ones a stronger switch shadows, or ones that
    /// contradict each other across layers. Internal state; use [`Self::ocr_mode`].
    #[doc(hidden)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(alef, alef(skip))]
    pub ocr_switches: Option<super::OcrSwitches>,

    /// Whether a PDF whose native text layer is empty or near-empty falls back to OCR
    /// under [`OcrMode::Auto`] (GH#1752).
    ///
    /// `None` (the default) derives the answer from whether [`Self::ocr`] is set, which is
    /// exactly the behaviour shipped before this field existed: with an `ocr` block the
    /// fallback always runs, and without one it runs only when the page's native text is
    /// *completely* empty (#1338). That carve-out means a scanned page carrying a visible
    /// page label, Bates number or scanner stamp keeps only that label.
    ///
    /// `Some(true)` applies the near-empty fallback without requiring an `ocr` block: the
    /// text-quality gate decides, using [`OcrConfig::default`]'s thresholds when no block is
    /// present, and an automatic OCR backend must be registered.
    ///
    /// `Some(false)` suppresses the fallback even when an `ocr` block is present. It also stops the
    /// read of a scanned page whose text layer holds no text, where letters and digits are under a
    /// tenth of the layer's characters.
    #[serde(default)]
    pub ocr_near_empty_fallback: Option<bool>,

    /// Whether [`OcrMode::ScannedPages`] folds the per-page text-quality gate into its
    /// page selection, on top of the pages scan detection flagged (GH#1752).
    ///
    /// `None` (the default) derives the answer from whether [`Self::ocr`] is set, which is
    /// exactly the behaviour shipped before this field existed. Without an `ocr` block
    /// `ScannedPages` therefore degrades to detected-scans-only.
    ///
    /// `Some(true)` runs the gate without requiring an `ocr` block, using
    /// [`OcrConfig::default`]'s thresholds; an automatic OCR backend must be registered.
    ///
    /// `Some(false)` selects detected scans only even when an `ocr` block is present, which
    /// is the setting that avoids paying for recognition across a whole mixed document.
    #[serde(default)]
    pub ocr_scanned_page_quality_gate: Option<bool>,

    /// Whether images embedded in a container document (DOCX, PPTX, ODT, HTML, ...) are sent
    /// to OCR (GH#1752).
    ///
    /// `None` (the default) derives the answer from whether [`Self::ocr`] is set, which is
    /// exactly the behaviour shipped before this field existed. `Some(true)` recognises
    /// picture text without requiring an `ocr` block; `Some(false)` suppresses it even when
    /// a block is present.
    ///
    /// Orthogonal to [`ImageExtractionConfig::run_ocr_on_images`], which still has to be
    /// `true` (its own default) for embedded-image OCR to run. See
    /// [`Self::runs_ocr_on_embedded_images`].
    #[serde(default)]
    pub ocr_embedded_images: Option<bool>,

    /// Text chunking configuration (None = chunking disabled)
    #[serde(default)]
    pub chunking: Option<ChunkingConfig>,

    /// Content filtering configuration (None = use extractor defaults).
    ///
    /// Controls whether document "furniture" (headers, footers, watermarks,
    /// repeating text) is included in or stripped from extraction results.
    /// See [`ContentFilterConfig`] for per-field documentation.
    #[serde(default)]
    pub content_filter: Option<ContentFilterConfig>,

    /// Image extraction configuration (None = no image extraction)
    #[serde(default)]
    pub images: Option<ImageExtractionConfig>,

    /// PDF-specific options (None = use defaults)
    #[serde(default)]
    pub pdf_options: Option<super::super::pdf::PdfConfig>,

    /// Token reduction configuration (None = no token reduction)
    #[serde(default)]
    pub token_reduction: Option<TokenReductionOptions>,

    /// Language detection configuration (None = no language detection)
    #[serde(default)]
    pub language_detection: Option<LanguageDetectionConfig>,

    /// Page extraction configuration (None = no page tracking)
    #[serde(default)]
    pub pages: Option<PageConfig>,

    /// Keyword extraction configuration (None = no keyword extraction)
    #[serde(default)]
    pub keywords: Option<crate::core::config::KeywordConfig>,

    /// Post-processor configuration (None = use defaults)
    #[serde(default)]
    pub postprocessor: Option<PostProcessorConfig>,

    /// HTML to Markdown conversion options (None = use defaults)
    ///
    /// Configure how HTML documents are converted to Markdown, including heading styles,
    /// list formatting, code block styles, and preprocessing options.
    #[cfg(feature = "html")]
    #[serde(default)]
    pub html_options: Option<html_to_markdown_rs::ConversionOptions>,

    /// Styled HTML output configuration.
    ///
    /// When set alongside `output_format = OutputFormat::Html`, the HTML body
    /// gets `kb-*` CSS class hooks and a wrapper, with theme CSS or
    /// user-supplied CSS in an optional `<style>` block.
    ///
    /// When `None`, the HTML has no classes, wrapper or CSS.
    #[serde(default)]
    pub html_output: Option<crate::core::config::html_output::HtmlOutputConfig>,

    /// Default per-file timeout in seconds for batch extraction.
    ///
    /// When set, each file in a batch will be canceled after this duration
    /// unless overridden by [`FileExtractionConfig::extraction_timeout_secs`].
    ///
    /// Defaults to `600` (10 minutes) to prevent pathological files
    /// (e.g. deeply nested archives, documents with millions of cells) from
    /// running indefinitely and exhausting caller resources, while still
    /// giving slow paths (VLM-based OCR, large scanned documents) enough
    /// headroom to finish. Set to `0` to disable the timeout for trusted
    /// input or long-running workloads.
    ///
    /// A PDF that hits the limit while reading pages returns the pages it
    /// finished with a `timeout` processing warning naming the first unread
    /// page, and may run up to 10 s past the limit. Otherwise (other formats,
    /// or a PDF that does not return in time) the input fails with a timeout
    /// error. The caller's cancellation token and the other inputs are not
    /// cancelled.
    #[serde(default = "ExtractionConfig::default_extraction_timeout")]
    pub extraction_timeout_secs: u64,

    /// Maximum concurrent document extractions in batch operations.
    ///
    /// This is a ceiling within the configured total thread budget, not an
    /// independent pool size. When unset, the scheduler derives document and
    /// per-document concurrency from the thread budget.
    #[serde(default)]
    pub max_concurrent_extractions: Option<usize>,

    /// Result structure format
    ///
    /// Controls whether results are returned in unified format (default) with all
    /// content in the `content` field, or element-based format with semantic
    /// elements (for Unstructured-compatible output).
    #[serde(default)]
    pub result_format: crate::types::ResultFormat,

    /// Security limits for archive extraction.
    ///
    /// Controls maximum archive size, compression ratio, file count, and other
    /// security thresholds to prevent decompression bomb attacks. Also caps
    /// nesting depth, iteration count, entity / token length, total content size,
    /// decoded image allocation, and table cell count for every extraction path
    /// that ingests user-controlled bytes.
    /// When `None`, default limits are used.
    #[serde(default)]
    pub security_limits: Option<crate::security::SecurityLimits>,

    /// Maximum uncompressed size in bytes for a single embedded file before
    /// recursive extraction is attempted (default: 50 MiB).
    ///
    /// Applies to embedded objects inside OOXML containers (DOCX, PPTX) and
    /// to email attachments processed via recursive extraction. Files that
    /// exceed this limit are skipped with a `ProcessingWarning` rather than
    /// passed to the extraction pipeline, preventing a single oversized
    /// embedded object from consuming unbounded memory or time.
    ///
    /// Set to `None` to disable the per-embedded-file cap (falls back to
    /// `security_limits.max_archive_size` as the only guard).
    #[serde(default = "ExtractionConfig::default_max_embedded_file_bytes")]
    pub max_embedded_file_bytes: Option<u64>,

    /// Content text format (default: Markdown).
    ///
    /// Controls the format of the extracted content:
    /// - `Plain`: Raw extracted text
    /// - `Markdown`: Markdown formatted output (default)
    /// - `Djot`: Djot markup format (requires djot feature)
    /// - `Html`: HTML formatted output
    ///
    /// When set to a structured format, extraction results will include
    /// formatted output. The `formatted_content` field may be populated
    /// when format conversion is applied.
    #[serde(default)]
    pub output_format: OutputFormat,

    /// Escape Markdown special characters in rendered prose (default: `true`).
    ///
    /// When `output_format` is `Markdown` or `Djot`, the renderer backslash-escapes
    /// CommonMark-significant leading characters (e.g. `-`, `#`) so that literal
    /// text such as `#06-18` or `- clause` round-trips safely through a CommonMark
    /// parser instead of being reinterpreted as a heading or list marker.
    ///
    /// Table cell text is never escaped, so escaped prose can look inconsistent
    /// with table cells containing the same characters. Set this to `false` to
    /// disable prose escaping and make `content`, `pages[].content`, and
    /// `chunks[].content` read identically to table cell text — useful for LLM
    /// prompts or search indexing where CommonMark round-tripping does not matter.
    ///
    /// Defaults to `true` to preserve existing behavior.
    #[serde(default = "default_true")]
    pub escape_markdown: bool,

    /// Emit an opt-in anchor marker before each table's rendered Markdown
    /// block (default: `false`).
    ///
    /// When `output_format` is `Markdown` (or `Djot`) and this is `true`, the
    /// renderer inserts a `[TABLE:{table_id}]` marker immediately before each
    /// table's Markdown in `content`, `pages[].content`, and
    /// `chunks[].content`, where `table_id` matches the corresponding
    /// entry's [`crate::types::Table::table_id`]. This lets a consumer
    /// reconcile a rendered Markdown table block with its structured
    /// `tables[]` entry.
    ///
    /// Defaults to `false` so existing output is byte-identical unless
    /// explicitly enabled.
    #[serde(default)]
    pub table_anchors: bool,

    /// Controls how Jupyter notebook (`.ipynb`) code cells are rendered.
    ///
    /// - `Both` (default): code source plus the notebook's saved outputs
    /// - `Source`: only the code source (fenced code blocks)
    /// - `Outputs`: only the saved outputs
    ///
    /// Cells are never executed; `Outputs`/`Both` surface only outputs already
    /// stored in the notebook.
    #[serde(default)]
    pub jupyter_cell_rendering: JupyterCellRendering,

    /// Apply Jupyter Book/MyST cell visibility tags while rendering notebooks.
    ///
    /// When enabled, `remove-cell`/`hide-cell`, `remove-input`/`hide-input`,
    /// and `remove-output`/`hide-output` suppress the corresponding saved
    /// source or output. Cells are never executed, and their metadata remains
    /// available even when their rendered content is suppressed.
    ///
    /// Defaults to `true`. Set this to `false` to preserve all saved notebook
    /// content regardless of cell tags. ~keep
    #[serde(default = "default_true")]
    #[cfg_attr(feature = "alef-meta", alef(since = "1.1.0"))]
    pub apply_notebook_cell_tags: bool,

    /// Layout detection configuration (None = layout detection disabled).
    ///
    /// When set, PDF pages and images are analyzed for document structure
    /// (headings, code, formulas, tables, figures, etc.) using RT-DETR models
    /// via ONNX Runtime. For PDFs, layout hints override paragraph classification
    /// in the markdown pipeline. For images, per-region OCR is performed with
    /// markdown formatting based on detected layout classes.
    /// The field exists in every build. Validation rejects it unless the build has
    /// `layout-detection`, which runs inference, or the no-ORT `layout-types`.
    #[serde(default)]
    pub layout: Option<super::super::layout::LayoutDetectionConfig>,

    /// Transcription (speech-to-text) configuration for audio/video files.
    ///
    /// When set and `enabled`, files with audio/video MIME types (mp3, mp4,
    /// m4a, wav, ogg, opus, webm, mpeg) are routed to the Whisper-based transcription
    /// pipeline. The actual heavy dependencies are only active under the
    /// `transcription` feature; the field is visible under `transcription-types`
    /// (including on WASM and Android targets that use the no-ORT preset).
    ///
    /// Default: `None` (transcription disabled). This is an additive,
    /// non-breaking change.
    #[serde(default)]
    pub transcription: Option<super::super::transcription::TranscriptionConfig>,

    /// Run layout detection on the non-OCR PDF markdown path.
    ///
    /// When `true` and `layout` is `Some(_)`, layout regions inform reading
    /// order, region grouping, and table detection while native font/tag
    /// semantics remain authoritative for headings, lists, code, and formulas.
    /// OCR layout classification is unchanged. This improves structural output
    /// at the cost of inference latency (~150-300ms/page CPU, ~20-50ms/page
    /// GPU). Default: `false`. Requires the `layout-detection` feature.
    #[serde(default)]
    pub use_layout_for_markdown: bool,

    /// Enable structured document tree output.
    ///
    /// When true, populates the `document` field on `ExtractedDocument` with a
    /// hierarchical `DocumentStructure` containing heading-driven section nesting,
    /// table grids, content layer classification, and inline annotations.
    ///
    /// Independent of `result_format` — can be combined with Unified or ElementBased.
    #[serde(default)]
    pub include_document_structure: bool,

    /// Fail extraction when a text-like document cannot be parsed in its own format.
    ///
    /// Default `false` (lenient): when structured parsing of YAML, JSON, TOML or XML fails
    /// (for example a Helm template, which is not YAML until rendered), or when the XML
    /// entity-length or table-cell security limit trips on a text-like input, the raw content
    /// is extracted as plain text (truncated to `security_limits.max_content_size`) and the
    /// reason is reported in `processing_warnings`. When `true`, those cases return the
    /// original error. Limits aimed at hostile input (archive size, nesting, XML depth) are
    /// never relaxed by this option.
    #[serde(default)]
    pub strict_parse: bool,

    /// Hardware acceleration configuration for ONNX Runtime models.
    ///
    /// Controls execution provider selection for layout detection and embedding
    /// models. When `None`, uses platform defaults (CoreML on macOS, CUDA on
    /// Linux, CPU on Windows).
    #[serde(default)]
    pub acceleration: Option<AccelerationConfig>,

    /// Cache namespace for tenant isolation.
    ///
    /// When set, cache entries are stored under `{cache_dir}/{namespace}/`, so different
    /// namespaces have isolated cache spaces on the same filesystem. A namespace is 1 to 128
    /// ASCII letters, digits, `-`, `_` or `.`, and does not start with `.`; anything else is a
    /// validation error.
    ///
    /// Scopes the extraction result cache only. The OCR result cache has no namespace.
    /// REST and MCP requests cannot set it; set it in the server's config.
    #[serde(default)]
    pub cache_namespace: Option<String>,

    /// Per-request cache TTL in seconds.
    ///
    /// Overrides the global `max_age_days` for this specific extraction.
    /// When `0`, caching is completely skipped (no read or write), including the OCR result cache.
    /// When `None`, the global TTL applies.
    ///
    /// A non-zero value applies to the extraction result cache only; the OCR result cache has no
    /// per-request TTL. The disk cache also deletes entries older than 30 days, so a longer value
    /// does not keep them.
    #[serde(default)]
    pub cache_ttl_secs: Option<u64>,

    /// Email extraction configuration (None = use defaults).
    ///
    /// Currently supports configuring the fallback codepage for MSG files
    /// that do not specify one. See [`crate::core::config::EmailConfig`] for details.
    #[serde(default)]
    pub email: Option<super::super::email::EmailConfig>,

    /// CSV/TSV extraction configuration (None = use defaults).
    ///
    /// Lets callers set an explicit delimiter and declare comment-line
    /// prefixes to skip, instead of relying solely on delimiter
    /// auto-detection. See [`crate::core::config::CsvConfig`] for details.
    #[serde(default)]
    #[cfg_attr(feature = "alef-meta", alef(since = "1.1.0"))]
    pub csv: Option<super::super::csv::CsvConfig>,

    /// GeoJSON extraction configuration (None = bounded summary).
    ///
    /// By default, GeoJSON coordinates are replaced by aggregate counts and bounds
    /// so large geometry arrays do not become unbounded rendered output. Set
    /// [`crate::core::config::GeoJsonExtractionConfig::include_full_coordinates`]
    /// explicitly to retain the legacy full-coordinate output.
    #[serde(default)]
    #[cfg_attr(feature = "alef-meta", alef(since = "1.1.0"))]
    pub geojson: Option<super::super::geojson::GeoJsonExtractionConfig>,

    /// URL ingestion and crawl configuration.
    #[serde(default)]
    pub url: UrlExtractionConfig,

    /// Maximum recursion depth for archive extraction (default: 3).
    /// Set to 0 to disable recursive extraction (legacy behavior).
    #[serde(default = "ExtractionConfig::default_archive_depth")]
    pub max_archive_depth: usize,

    /// Tree-sitter language pack configuration (None = tree-sitter disabled).
    ///
    /// When set, enables code file extraction using tree-sitter parsers.
    /// Controls grammar download behavior and code analysis options.
    #[serde(default)]
    pub tree_sitter: Option<super::super::tree_sitter::TreeSitterConfig>,

    /// Structured extraction via LLM (None = disabled).
    ///
    /// When set, the extracted document content is sent to an LLM with the
    /// provided JSON schema. The structured response is stored in
    /// `ExtractedDocument::structured_output`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_extraction: Option<super::super::llm::StructuredExtractionConfig>,

    /// Named-entity recognition configuration. When set, the NER post-processor runs at
    /// the Middle stage and populates `ExtractedDocument::entities`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "alef-meta", alef(since = "1.0.0"))]
    pub ner: Option<super::super::ner::NerConfig>,

    /// Redaction / anonymisation configuration. When set, the redaction post-processor
    /// runs at the Late stage and rewrites every textual field in `ExtractedDocument`,
    /// emitting an audit trail in `ExtractedDocument::redaction_report`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "alef-meta", alef(since = "1.0.0"))]
    pub redaction: Option<super::super::redaction::RedactionConfig>,

    /// Summarisation configuration. When set, the summarisation post-processor runs at
    /// the Middle stage and populates `ExtractedDocument::summary`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "alef-meta", alef(since = "1.0.0"))]
    pub summarization: Option<super::super::summarization::SummarizationConfig>,

    /// Translation configuration. When set, the translation post-processor runs at the
    /// Middle stage and populates `ExtractedDocument::translation`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "alef-meta", alef(since = "1.0.0"))]
    pub translation: Option<super::super::translation::TranslationConfig>,

    /// Per-page classification configuration. When set, the classification post-processor
    /// runs at the Middle stage and populates `ExtractedDocument::page_classifications`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "alef-meta", alef(since = "1.0.0"))]
    pub page_classification: Option<super::super::classification::PageClassificationConfig>,

    /// Per-chunk multi-label classification configuration. When set, the
    /// chunk-classification post-processor runs at the Middle stage (after
    /// chunking) and populates `ChunkMetadata::classifications` on every chunk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "alef-meta", alef(since = "1.0.0"))]
    pub chunk_classification: Option<super::super::chunk_classification::ChunkClassificationConfig>,

    /// VLM captioning configuration for extracted images. When set, the captioning
    /// post-processor runs at the Middle stage and writes a caption into each
    /// `ExtractedImage::caption`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "alef-meta", alef(since = "1.0.0"))]
    pub captioning: Option<super::super::captioning::CaptioningConfig>,

    /// Model-backed image-classification configuration. When set, the
    /// image-classification post-processor runs at the Middle stage and refines
    /// `ExtractedImage::image_kind` wherever the heuristic cascade was unsure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "alef-meta", alef(since = "2.0.0"))]
    pub image_classification: Option<super::super::image_classification::ImageClassificationConfig>,

    /// Enable QR-code detection in extracted images. When `true`, the QR post-processor
    /// runs at the Middle stage and populates `ExtractedImage::qr_codes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "alef-meta", alef(since = "1.0.0"))]
    pub qr_codes: Option<bool>,

    /// Spreadsheet-specific options (None = use defaults).
    ///
    /// `final_view` renders what a reader sees in the saved workbook instead of
    /// the raw saved cells; see [`SpreadsheetConfig`](super::super::extraction::SpreadsheetConfig).
    //
    #[serde(default)]
    pub spreadsheet_options: Option<super::types::SpreadsheetConfig>,

    /// Write HTML that the source document carries as raw blocks into HTML output as it is.
    ///
    /// Default `false`: HTML output escapes source markup. Enable it only for trusted
    /// documents. A server operator sets it; request configs may not.
    //
    // Add new fields after this one: generated bindings build positional constructors in field
    // order, so inserting a field would shift every later argument.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "alef-meta", alef(since = "2.0.0"))]
    pub allow_raw_html: bool,

    /// Engine state of the call this configuration runs in; not configuration.
    #[serde(skip)]
    #[cfg_attr(alef, alef(skip))]
    pub runtime: super::runtime::ExtractionRuntime,
}

impl ExtractionConfig {
    /// Default [`Self::max_archive_depth`]: 3 levels of nested archives.
    ///
    /// Public and on the type rather than a free private `fn` because generated bindings
    /// have to call it to reproduce the default, and a private one is out of their reach.
    pub fn default_archive_depth() -> usize {
        3
    }

    /// Default per-embedded-file cap: 50 MiB.
    ///
    /// A single embedded object larger than this can consume significant memory
    /// when the recursive extractor materialises it. 50 MiB is generous for
    /// real-world embedded documents while still bounding worst-case allocation.
    ///
    /// Public and on the type rather than a free private `fn` because generated bindings
    /// have to call it to reproduce the default, and a private one is out of their reach.
    pub fn default_max_embedded_file_bytes() -> Option<u64> {
        Some(50 * 1024 * 1024)
    }

    /// Default extraction timeout: 600 seconds (10 minutes).
    ///
    /// Pathological files (deeply nested archives, sheets with millions of cells,
    /// adversarial PDFs) can otherwise run indefinitely and exhaust caller
    /// resources. 600 s bounds the worst-case cost of a single untrusted input
    /// while giving legitimate but slow paths — VLM-based OCR, large scanned
    /// documents — enough headroom to finish instead of being cut off at the
    /// previous 60 s default.
    ///
    /// Public and on the type rather than a free private `fn` because generated bindings
    /// have to call it to reproduce the default, and a private one is out of their reach.
    pub fn default_extraction_timeout() -> u64 {
        600
    }
}

impl Default for ExtractionConfig {
    fn default() -> Self {
        Self {
            mime_detection_policy: MimeDetectionPolicy::default(),
            use_cache: false,
            enable_quality_processing: true,
            ocr: None,
            tessdata_model: None,
            ocr_mode: OcrMode::Auto,
            ocr_switches: None,
            ocr_near_empty_fallback: None,
            ocr_scanned_page_quality_gate: None,
            ocr_embedded_images: None,
            chunking: None,
            content_filter: None,
            images: None,
            pdf_options: None,
            spreadsheet_options: None,
            allow_raw_html: false,
            token_reduction: None,
            language_detection: None,
            pages: None,
            keywords: None,
            postprocessor: None,
            #[cfg(feature = "html")]
            html_options: None,
            html_output: None,
            extraction_timeout_secs: ExtractionConfig::default_extraction_timeout(),
            max_concurrent_extractions: None,
            security_limits: None,
            max_embedded_file_bytes: ExtractionConfig::default_max_embedded_file_bytes(),
            layout: None,
            transcription: None,
            use_layout_for_markdown: false,
            result_format: crate::types::ResultFormat::Unified,
            output_format: OutputFormat::Markdown,
            escape_markdown: true,
            table_anchors: false,
            jupyter_cell_rendering: JupyterCellRendering::Both,
            apply_notebook_cell_tags: true,
            include_document_structure: false,
            strict_parse: false,
            acceleration: None,
            cache_namespace: None,
            cache_ttl_secs: None,
            email: None,
            csv: None,
            geojson: None,
            url: UrlExtractionConfig::default(),
            max_archive_depth: ExtractionConfig::default_archive_depth(),
            tree_sitter: None,
            structured_extraction: None,
            ner: None,
            redaction: None,
            summarization: None,
            translation: None,
            page_classification: None,
            chunk_classification: None,
            captioning: None,
            image_classification: None,
            qr_codes: None,
            runtime: super::runtime::ExtractionRuntime::default(),
        }
    }
}

impl ExtractionConfig {
    /// Resolve layout acceleration, preferring an explicit nested setting.
    #[cfg(all(
        feature = "layout-detection",
        any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
    ))]
    pub(crate) fn resolved_layout_acceleration(&self) -> Option<&AccelerationConfig> {
        self.layout
            .as_ref()
            .and_then(|layout| layout.acceleration.as_ref())
            .or(self.acceleration.as_ref())
    }

    /// The thread budget that sizes this extraction's fan-out: the call's or engine's
    /// `max_threads`, else the one of [`configure_runtime`](crate::configure_runtime).
    /// It never resizes a process-wide pool.
    // Callers are feature-gated, so a narrow build compiles this with no users. ~keep
    #[allow(dead_code)]
    pub(crate) fn thread_budget(&self) -> usize {
        self.runtime
            .max_threads
            .unwrap_or_else(|| crate::core::config::concurrency::resolve_thread_budget(None))
    }

    /// The plugins this extraction resolves from: the set of the engine that runs it, else the
    /// default set.
    pub(crate) fn plugins(&self) -> &Arc<PluginSet> {
        match &self.runtime.plugins {
            Some(plugins) => plugins,
            None => default_plugin_set(),
        }
    }

    /// Give the document being extracted its own budget of optional OCR reads, replacing one
    /// inherited from a container.
    // Callers are feature-gated, so a narrow build compiles this with no users. ~keep
    #[allow(dead_code)]
    pub(crate) fn install_ocr_call_budget(&mut self) {
        let per_page = crate::security::OPTIONAL_READS_PER_PAGE;
        #[cfg(test)]
        let per_page = crate::security::TEST_OPTIONAL_READS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .filter(|(backend, _)| self.ocr.as_ref().is_some_and(|ocr| ocr.backend == *backend))
            .map_or(per_page, |(_, limit)| limit);
        self.runtime.ocr_call_budget = Some(crate::security::OcrCallBudget::new(per_page));
    }

    /// Make the optional reads made with `ocr` count against the zero-based document `page`.
    // Callers are feature-gated, so a narrow build compiles this with no users. ~keep
    #[allow(dead_code)]
    pub(crate) fn stamp_ocr_call_allowance(&self, ocr: &mut OcrConfig, page: usize) {
        if let Some(budget) = &self.runtime.ocr_call_budget {
            ocr.read_runtime.call_allowance = Some(budget.for_page(page));
        }
    }

    /// `ocr` with its optional reads counting against the zero-based document `page`.
    // Callers are feature-gated, so a narrow build compiles this with no users. ~keep
    #[allow(dead_code)]
    pub(crate) fn ocr_for_page(&self, ocr: &OcrConfig, page: usize) -> OcrConfig {
        let mut ocr = ocr.clone();
        self.stamp_ocr_call_allowance(&mut ocr, page);
        ocr
    }

    /// Take one optional read of the zero-based document `page`, for a retry that builds its
    /// config from this one.
    // Callers are feature-gated, so a narrow build compiles this with no users. ~keep
    #[allow(dead_code)]
    pub(crate) fn admit_optional_ocr_read(&self, page: usize) -> bool {
        self.runtime
            .ocr_call_budget
            .as_ref()
            .is_none_or(|budget| budget.for_page(page).admit())
    }

    /// The configuration for extracting the children of a container: one nesting level less,
    /// and one archive budget that every child and every deeper level charges.
    ///
    /// Call it once per container and use the result for all of its children; a second call on
    /// a configuration without a budget would start a new one.
    // Callers are feature-gated, so a narrow build compiles this with no users. ~keep
    #[allow(dead_code)]
    pub(crate) fn child_for_container(&self) -> ExtractionConfig {
        let mut child = self.clone();
        child.max_archive_depth = self.max_archive_depth.saturating_sub(1);
        child.runtime.ocr_call_budget = None;
        child.runtime.archive_member_image_ocr_override = None;
        if child.runtime.archive_budget.is_none() {
            let limits = self.security_limits.clone().unwrap_or_default();
            child.runtime.archive_budget = Some(std::sync::Arc::new(crate::security::ArchiveBudget::new(&limits)));
        }
        child
    }

    /// Resolve layout configuration with global acceleration as its fallback.
    ///
    /// An explicit layout-specific acceleration setting always takes precedence.
    #[cfg(all(
        feature = "layout-detection",
        any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
    ))]
    pub(crate) fn resolved_layout_config(
        &self,
    ) -> Option<std::borrow::Cow<'_, super::super::layout::LayoutDetectionConfig>> {
        let layout = self.layout.as_ref()?;
        let acceleration = self.resolved_layout_acceleration();
        if layout.acceleration.is_some() || acceleration.is_none() {
            return Some(std::borrow::Cow::Borrowed(layout));
        }

        let mut resolved = layout.clone();
        resolved.acceleration = acceleration.cloned();
        Some(std::borrow::Cow::Owned(resolved))
    }

    /// The Tesseract model set OCR in this extraction uses: `ocr.tessdata_model`, else
    /// [`Self::tessdata_model`], else `fast`.
    #[must_use]
    pub fn effective_tessdata_model(&self) -> super::super::ocr::TessdataModel {
        self.ocr
            .as_ref()
            .and_then(|ocr| ocr.tessdata_model)
            .or(self.tessdata_model)
            .unwrap_or_default()
    }

    /// The `ocr` section, or the default one OCR runs with when there is none, with the
    /// effective Tesseract model set filled in. Every fallback to a default `OcrConfig` goes
    /// through here so the top-level set reaches automatic and fallback OCR.
    pub(crate) fn ocr_or_default(&self) -> std::borrow::Cow<'_, OcrConfig> {
        match self.ocr.as_ref() {
            Some(ocr) if ocr.tessdata_model.is_some() || self.tessdata_model.is_none() => {
                std::borrow::Cow::Borrowed(ocr)
            }
            ocr => {
                let mut resolved = ocr.cloned().unwrap_or_default();
                resolved.tessdata_model = Some(self.effective_tessdata_model());
                std::borrow::Cow::Owned(resolved)
            }
        }
    }

    /// Copy the top-level Tesseract model set into an `ocr` section that does not name one, so
    /// code that only receives the `OcrConfig` sees the inherited set. Never creates a section.
    pub(crate) fn resolve_tessdata_model(&mut self) {
        let inherited = self.tessdata_model;
        if let Some(ocr) = self.ocr.as_mut()
            && ocr.tessdata_model.is_none()
        {
            ocr.tessdata_model = inherited;
        }
    }

    /// The config an extraction entry point runs with: a copy with the inherited Tesseract model set
    /// copied into an `ocr` section that names none, or `None` when nothing needs to change. Code
    /// that receives only `config.ocr` (for example `extraction::image_ocr::pdf_gap`) then sees
    /// the set. Boxed because the entry points hold it across awaits.
    pub(crate) fn resolved_for_extraction(&self) -> Option<Box<Self>> {
        self.has_unresolved_tessdata_model().then(|| {
            let mut resolved = Box::new(self.clone());
            resolved.resolve_tessdata_model();
            resolved
        })
    }

    /// Whether [`Self::resolve_tessdata_model`] would change anything.
    pub(crate) fn has_unresolved_tessdata_model(&self) -> bool {
        self.tessdata_model.is_some() && self.ocr.as_ref().is_some_and(|ocr| ocr.tessdata_model.is_none())
    }

    /// Install an internal cancellation token when a timeout is configured but no
    /// caller supplied one.
    ///
    /// `extraction_timeout_secs` cancels the token when the time limit is reached. Binding-
    /// driven and CLI-driven calls generally carry no token unless
    /// a Rust caller explicitly supplies one. Without this fallback, `token.cancel()`
    /// has nothing to signal: the timeout stops *waiting* and returns
    /// `XbergError::Timeout`, but spawned extraction work can continue running to
    /// completion and consume a worker thread.
    ///
    /// A caller-supplied token is always left untouched, so Rust callers and the
    /// REST cancellation path continue observing the same shared token.
    ///
    /// No-op when `extraction_timeout_secs` is `0`: without an internal timeout
    /// path there is no need to allocate a fallback token. Callers may still supply
    /// their own token for explicit cancellation.
    ///
    /// Gated like the time limit itself, which needs a native Tokio runtime.
    #[cfg(any(test, async_native))]
    pub(crate) fn ensure_cancel_token(&mut self) {
        if self.extraction_timeout_secs > 0 && self.runtime.cancel_token.is_none() {
            self.runtime.cancel_token = Some(crate::cancellation::CancellationToken::default());
        }
    }

    /// Create a new `ExtractionConfig` by applying per-file overrides from a
    /// [`FileExtractionConfig`]. Fields that are `Some` in the override replace the
    /// corresponding field in `self`; `None` fields keep the original value.
    ///
    /// Batch-level fields (`max_concurrent_extractions`, `use_cache`, `acceleration`,
    /// `security_limits`) are never affected by overrides.
    ///
    /// A `Some` section replaces the base section whole. JSON overrides from the REST API, MCP
    /// and the CLI are first merged over the base section by
    /// [`crate::core::config::merge::merge_file_override_json`], so they keep the fields they do
    /// not name.
    ///
    /// # Example
    ///
    /// ```ignore
    /// use xberg::{ExtractionConfig, FileExtractionConfig};
    ///
    /// let base = ExtractionConfig::default();
    /// let override_config = FileExtractionConfig {
    ///     ocr_mode: Some(xberg::OcrMode::Force),
    ///     ..Default::default()
    /// };
    /// let resolved = base.with_file_overrides(&override_config);
    /// assert!(resolved.ocr_mode.forces_all());
    /// ```
    pub(crate) fn with_file_overrides(&self, overrides: &FileExtractionConfig) -> Self {
        let FileExtractionConfig {
            ref mime_detection_policy,
            ref enable_quality_processing,
            ref ocr,
            ref ocr_mode,
            ref legacy_ocr_switches,
            ref chunking,
            ref content_filter,
            ref images,
            ref pdf_options,
            ref spreadsheet_options,
            ref token_reduction,
            ref language_detection,
            ref pages,
            ref keywords,
            ref postprocessor,
            #[cfg(feature = "html")]
            ref html_options,
            ref html_output,
            ref result_format,
            ref output_format,
            ref include_document_structure,
            ref strict_parse,
            ref layout,
            ref transcription,
            ref extraction_timeout_secs,
            ref tree_sitter,
            ref structured_extraction,
            ref url,
            ref ner,
            ref redaction,
            ref summarization,
            ref translation,
            ref page_classification,
            ref chunk_classification,
            ref captioning,
            ref qr_codes,
            ref image_classification,
            ref ocr_near_empty_fallback,
            ref ocr_scanned_page_quality_gate,
            ref ocr_embedded_images,
            ref escape_markdown,
            ref table_anchors,
            ref jupyter_cell_rendering,
            ref apply_notebook_cell_tags,
            ref email,
            ref csv,
            ref geojson,
        } = *overrides;

        let mut config = self.clone();

        if let Some(v) = mime_detection_policy {
            config.mime_detection_policy = *v;
        }

        if let Some(v) = enable_quality_processing {
            config.enable_quality_processing = *v;
        }
        if let Some(v) = ocr {
            let mut ocr = v.clone();
            // ~keep A per-file `ocr` section replaces the base one; an unset set inherits the
            // base section's instead of falling back to the top-level value.
            ocr.tessdata_model = ocr
                .tessdata_model
                .or_else(|| self.ocr.as_ref().and_then(|base| base.tessdata_model));
            config.ocr = Some(ocr);
        }
        if let Some(v) = ocr_mode {
            config.ocr_mode = v.clone();
            config.ocr_switches = None;
        } else if let Some(switches) = legacy_ocr_switches {
            config.set_ocr_switches(switches.overlay_onto(self.ocr_switches()));
        }
        if let Some(v) = chunking {
            config.chunking = Some(v.clone());
        }
        if let Some(v) = content_filter {
            config.content_filter = Some(v.clone());
        }
        if let Some(v) = images {
            config.images = Some(v.clone());
        }
        if let Some(v) = pdf_options {
            config.pdf_options = Some(v.clone());
        }
        if let Some(v) = spreadsheet_options {
            config.spreadsheet_options = Some(v.clone());
        }
        if let Some(v) = token_reduction {
            config.token_reduction = Some(v.clone());
        }
        if let Some(v) = language_detection {
            config.language_detection = Some(v.clone());
        }
        if let Some(v) = pages {
            config.pages = Some(v.clone());
        }
        if let Some(v) = keywords {
            config.keywords = Some(v.clone());
        }
        if let Some(v) = postprocessor {
            config.postprocessor = Some(v.clone());
        }
        #[cfg(feature = "html")]
        if let Some(v) = html_options {
            config.html_options = Some(v.clone());
        }
        if let Some(v) = html_output {
            config.html_output = Some(v.clone());
        }
        if let Some(v) = result_format {
            config.result_format = *v;
        }
        if let Some(v) = output_format {
            config.output_format = v.clone();
        }
        if let Some(v) = include_document_structure {
            config.include_document_structure = *v;
        }
        if let Some(v) = strict_parse {
            config.strict_parse = *v;
        }
        if let Some(v) = layout {
            config.layout = Some(v.clone());
        }
        if let Some(v) = transcription {
            config.transcription = Some(v.clone());
        }
        if let Some(v) = extraction_timeout_secs {
            config.extraction_timeout_secs = *v;
        }
        if let Some(v) = tree_sitter {
            config.tree_sitter = Some(v.clone());
        }
        if let Some(v) = structured_extraction {
            config.structured_extraction = Some(v.clone());
        }
        if let Some(v) = url {
            config.url = v.clone();
        }
        if let Some(v) = ner {
            config.ner = Some(v.clone());
        }
        if let Some(v) = redaction {
            config.redaction = Some(v.clone());
        }
        if let Some(v) = summarization {
            config.summarization = Some(v.clone());
        }
        if let Some(v) = translation {
            config.translation = Some(v.clone());
        }
        if let Some(v) = page_classification {
            config.page_classification = Some(v.clone());
        }
        if let Some(v) = chunk_classification {
            config.chunk_classification = Some(v.clone());
        }
        if let Some(v) = captioning {
            config.captioning = Some(v.clone());
        }
        if let Some(v) = qr_codes {
            config.qr_codes = Some(*v);
        }
        if let Some(v) = image_classification {
            config.image_classification = Some(v.clone());
        }
        if let Some(v) = ocr_near_empty_fallback {
            config.ocr_near_empty_fallback = Some(*v);
        }
        if let Some(v) = ocr_scanned_page_quality_gate {
            config.ocr_scanned_page_quality_gate = Some(*v);
        }
        if let Some(v) = ocr_embedded_images {
            config.ocr_embedded_images = Some(*v);
        }
        if let Some(v) = escape_markdown {
            config.escape_markdown = *v;
        }
        if let Some(v) = table_anchors {
            config.table_anchors = *v;
        }
        if let Some(v) = jupyter_cell_rendering {
            config.jupyter_cell_rendering = *v;
        }
        if let Some(v) = apply_notebook_cell_tags {
            config.apply_notebook_cell_tags = *v;
        }
        if let Some(v) = email {
            config.email = Some(v.clone());
        }
        if let Some(v) = csv {
            config.csv = Some(v.clone());
        }
        if let Some(v) = geojson {
            config.geojson = Some(v.clone());
        }

        config
    }

    /// Whether the pipeline reads the tables an extractor attaches to its pages: the result
    /// carries the pages, a redaction pass counts its findings on them before they are dropped,
    /// or a custom (user-registered) post-processor may inspect `pages[].tables` before unrequested
    /// pages are dropped. The built-in post-processors are always registered and never read page
    /// tables, so only processors registered through the public API count: gating on the whole
    /// registry would keep every table copy for every run. Otherwise an extractor keeps one copy
    /// of each table, in the document.
    #[cfg(any(feature = "excel", feature = "excel-wasm", feature = "office"))]
    pub(crate) fn needs_page_tables(&self) -> bool {
        self.page_tables_needed(self.plugins().processors().read().has_custom())
    }

    #[cfg(any(feature = "excel", feature = "excel-wasm", feature = "office"))]
    fn page_tables_needed(&self, custom_post_processor: bool) -> bool {
        self.normalized()
            .pages
            .as_ref()
            .is_some_and(|pages| pages.extract_pages)
            || self.redaction_runs()
            || custom_post_processor
    }

    #[cfg(all(
        feature = "redaction",
        any(feature = "excel", feature = "excel-wasm", feature = "office")
    ))]
    fn redaction_runs(&self) -> bool {
        self.redaction.is_some() || crate::text::redaction::external::external_redaction_is_scoped()
    }

    #[cfg(all(
        not(feature = "redaction"),
        any(feature = "excel", feature = "excel-wasm", feature = "office")
    ))]
    fn redaction_runs(&self) -> bool {
        false
    }

    /// Normalize configuration for implicit requirements.
    ///
    /// Currently handles:
    /// - Auto-enabling `extract_pages` when `result_format` is `ElementBased`, because
    ///   the element transformation requires per-page data to assign correct page numbers.
    ///   Without this, all elements would incorrectly get `page_number=1`.
    /// - Auto-enabling `extract_pages` when chunking is configured, because the chunker
    ///   needs page boundaries to assign correct page numbers to chunks.
    /// - Auto-enabling `extract_pages` when a PDF option asks for per-page data (the heading
    ///   hierarchy, vector geometry or plan regions), which is returned on the pages.
    pub(crate) fn normalized(&self) -> std::borrow::Cow<'_, Self> {
        let needs_pages = |cfg: &Self| -> bool {
            match &cfg.pages {
                Some(page_config) => !page_config.extract_pages,
                None => true,
            }
        };

        let needs_pages_for_elements =
            self.result_format == crate::types::ResultFormat::ElementBased && needs_pages(self);
        let needs_pages_for_chunking = self.chunking.is_some() && needs_pages(self);
        let needs_pages_for_pdf_page_data = needs_pages(self) && self.requests_pdf_page_data();

        if needs_pages_for_elements || needs_pages_for_chunking || needs_pages_for_pdf_page_data {
            let mut config = self.clone();
            let page_config = config.pages.get_or_insert_with(super::super::page::PageConfig::default);
            page_config.extract_pages = true;
            return std::borrow::Cow::Owned(config);
        }
        std::borrow::Cow::Borrowed(self)
    }

    /// Whether a PDF option asks for data that is returned on `PageContent`: the heading
    /// hierarchy, vector geometry or plan regions. Each of them already turns on per-page
    /// tracking in the PDF extractor, so the pages that carry it must be returned.
    #[cfg(feature = "pdf")]
    fn requests_pdf_page_data(&self) -> bool {
        self.pdf_options.as_ref().is_some_and(|options| {
            options.hierarchy.as_ref().is_some_and(|hierarchy| hierarchy.enabled)
                || options.extract_vector_geometry
                || options.plan_regions.as_ref().is_some_and(|regions| regions.enabled)
        })
    }

    #[cfg(not(feature = "pdf"))]
    fn requests_pdf_page_data(&self) -> bool {
        false
    }

    fn validate_nested_llm_configs(&self, validate: fn(&LlmConfig) -> crate::Result<()>) -> crate::Result<()> {
        self.validate_ocr_llm_configs(validate)?;
        self.validate_chunking_llm_config(validate)?;
        self.validate_direct_llm_configs(validate)
    }

    fn validate_ocr_llm_configs(&self, validate: fn(&LlmConfig) -> crate::Result<()>) -> crate::Result<()> {
        let Some(ocr) = self.ocr.as_ref() else {
            return Ok(());
        };
        if let Some(llm) = ocr.vlm_config.as_ref() {
            validate_nested_llm("ocr.vlm_config", llm, validate)?;
        }
        if let Some(pipeline) = ocr.pipeline.as_ref() {
            for stage in &pipeline.stages {
                if let Some(llm) = stage.vlm_config.as_ref() {
                    validate_nested_llm("ocr.pipeline[].vlm_config", llm, validate)?;
                }
            }
        }
        Ok(())
    }

    fn validate_chunking_llm_config(&self, validate: fn(&LlmConfig) -> crate::Result<()>) -> crate::Result<()> {
        let llm = self
            .chunking
            .as_ref()
            .and_then(|chunking| chunking.embedding.as_ref())
            .and_then(|embedding| match &embedding.model {
                super::super::processing::EmbeddingModelType::Llm { llm } => Some(llm.as_ref()),
                _ => None,
            });
        if let Some(llm) = llm {
            validate_nested_llm("chunking.embedding.model.llm", llm, validate)?;
        }
        Ok(())
    }

    fn validate_direct_llm_configs(&self, validate: fn(&LlmConfig) -> crate::Result<()>) -> crate::Result<()> {
        let configs = [
            (
                "structured_extraction.llm",
                self.structured_extraction.as_ref().map(|config| &config.llm),
            ),
            ("ner.llm", self.ner.as_ref().and_then(|config| config.llm.as_ref())),
            (
                "summarization.llm",
                self.summarization.as_ref().and_then(|config| config.llm.as_ref()),
            ),
            ("translation.llm", self.translation.as_ref().map(|config| &config.llm)),
            (
                "page_classification.llm",
                self.page_classification.as_ref().map(|config| &config.llm),
            ),
            (
                "chunk_classification.llm",
                self.chunk_classification.as_ref().map(|config| &config.llm),
            ),
            ("captioning.llm", self.captioning.as_ref().map(|config| &config.llm)),
            (
                "image_classification.llm",
                self.image_classification.as_ref().map(|config| &config.llm),
            ),
        ];
        for (path, llm) in configs {
            if let Some(llm) = llm {
                validate_nested_llm(path, llm, validate)?;
            }
        }
        Ok(())
    }

    /// A custom prompt is the whole user message, so it has to place the document itself.
    #[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
    fn reject_prompts_without_the_document(&self) -> Result<(), crate::XbergError> {
        if let Some(prompt) = self
            .structured_extraction
            .as_ref()
            .and_then(|config| config.prompt.as_deref())
        {
            crate::llm::structured::require_content_placeholder(prompt)?;
        }
        #[cfg(feature = "classification")]
        {
            if let Some(template) = self
                .page_classification
                .as_ref()
                .and_then(|config| config.prompt_template.as_deref())
            {
                crate::classification::llm::require_page_text_placeholder(template)?;
            }
            if let Some(template) = self
                .chunk_classification
                .as_ref()
                .and_then(|config| config.prompt_template.as_deref())
            {
                crate::classification::llm::require_chunks_placeholder(template)?;
            }
        }
        Ok(())
    }

    /// Every config section deserializes in every build, so a section whose code this build
    /// lacks is refused here instead of being ignored.
    fn reject_sections_without_their_feature(&self) -> Result<(), crate::XbergError> {
        let sections = [
            (
                "redaction",
                "`redaction`",
                cfg!(feature = "redaction"),
                self.redaction.is_some(),
            ),
            (
                "pdf_options",
                "`pdf`",
                cfg!(feature = "pdf"),
                self.pdf_options.is_some(),
            ),
            (
                "html_output",
                "`html`",
                cfg!(feature = "html"),
                self.html_output.is_some(),
            ),
            (
                "layout",
                "`layout-detection`",
                cfg!(feature = "layout-types"),
                self.layout.is_some(),
            ),
            (
                "transcription",
                "`transcription`",
                cfg!(feature = "transcription-types"),
                self.transcription.is_some(),
            ),
            (
                "tree_sitter",
                "`tree-sitter`",
                cfg!(feature = "tree-sitter"),
                self.tree_sitter.is_some(),
            ),
            (
                "keywords",
                "`keywords-yake` or `keywords-rake`",
                cfg!(any(feature = "keywords-yake", feature = "keywords-rake")),
                self.keywords.is_some(),
            ),
            #[cfg(any(feature = "url-ingestion", feature = "url-config-types"))]
            (
                "url.crawl.browser.endpoint",
                "`url-ingestion-browser`",
                cfg!(feature = "url-ingestion-browser"),
                self.url.crawl.browser.endpoint.is_some(),
            ),
        ];
        match sections.into_iter().find(|&(_, _, built, set)| set && !built) {
            Some((section, feature, ..)) => Err(crate::XbergError::validation(format!(
                "`{section}` requires a build with the {feature} feature"
            ))),
            None => Ok(()),
        }
    }

    /// Validate the configuration, returning an error if any settings are invalid.
    ///
    /// Checks:
    /// - `ocr`: backend name, VLM backend/model requirements, language codes, and the
    ///   `vlm_fallback` quality threshold.
    /// - `chunking`: `max_size` is non-zero and `overlap` is smaller than it.
    ///   `topic_threshold`, when set, is a finite `[0.0, 1.0]` value.
    ///   `preset`, in a build with `embedding-presets`, names a known preset. The `batch_size` of
    ///   `embedding`, `sparse_embedding` and `late_interaction` is non-zero, and so is
    ///   `embedding.dimensions` when set.
    /// - `max_concurrent_extractions`, when set, is non-zero.
    /// - `page_classification.max_pages` and `captioning.max_images`, when set, and
    ///   `translation.max_segment_chars` are non-zero.
    /// - time limits (extraction, embedding, transcription and LLM) are at most seven days.
    /// - `images`: `target_dpi`, `min_dpi`, and `max_dpi` are all positive and within the
    ///   supported range; `min_dpi` is not above `max_dpi` when both are set;
    ///   `max_image_dimension` and `text_layer_max_image_dimension`, when set, are greater than
    ///   zero.
    /// - `language_detection`: `min_confidence` is a `[0.0, 1.0]` value.
    /// - `csv`: `delimiter`, when set, is exactly one ASCII character.
    /// - `keywords`: the n-gram range contains positive, ordered bounds and `min_score` is a
    ///   finite `[0.0, 1.0]` value.
    /// - `layout`: `confidence_threshold`, when set, is a finite `[0.0, 1.0]` value, and the
    ///   selected `model` can run in this build (PP-DocLayout-V3 needs `layout-detection`).
    /// - `redaction`: custom terms, patterns, and external findings are valid, `ner` has its
    ///   feature, and no name category is selected without `ner`.
    /// - `url.document_url_pattern`, when set, is a valid regular expression.
    /// - `cache_namespace`, when set, is 1 to 128 ASCII letters, digits, `-`, `_` or `.`, and does
    ///   not start with `.`.
    /// - `html_output`: inline `css` holds no `<`.
    /// - `pdf_options`: hierarchy cluster counts and margin fractions are in their supported ranges.
    /// - every nested LLM config: sampling ranges and target-specific authentication support.
    /// - `structured_extraction.prompt`, `page_classification.prompt_template` and
    ///   `chunk_classification.prompt_template`, when set in a build that runs them, use the
    ///   variable that holds the document.
    ///
    /// Called automatically when a config is loaded from a file or built from a JSON override,
    /// and by every `Engine` extraction entry point (`extract`, `extract_batch` and their
    /// variants), including the free functions, the API server and the CLI. Per-input
    /// `FileExtractionConfig` overrides are checked separately by the engine. Call this method
    /// explicitly before passing a typed config to lower-level processing APIs.
    ///
    /// A custom `output_format` name is not checked here, because a config can be loaded before
    /// its renderer is registered. The `Engine` entry points reject an unregistered name.
    ///
    /// # Errors
    ///
    /// Returns `XbergError::Validation` describing the first invalid setting found.
    pub fn validate(&self) -> Result<(), crate::XbergError> {
        use crate::core::config_validation::{
            validate_chunking_params, validate_confidence, validate_csv_delimiter, validate_dpi, validate_timeout_secs,
        };

        self.reject_sections_without_their_feature()?;

        if let Some(ref ocr) = self.ocr {
            ocr.validate_in(self.plugins())?;
        }
        self.ocr_mode.validate()?;
        self.requested_strategy_mode().validate()?;

        if let Some(ref pdf_options) = self.pdf_options {
            pdf_options.validate()?;
        }

        if let Some(ref pages) = self.pages {
            pages.validate()?;
        }

        self.validate_nested_llm_configs(LlmConfig::validate)?;

        #[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
        self.reject_prompts_without_the_document()?;

        if let Some(ref image_classification) = self.image_classification {
            validate_unit_interval(
                "image_classification.classify_below_confidence",
                image_classification.classify_below_confidence,
            )?;
        }

        if let Some(ref keywords) = self.keywords {
            keywords.validate()?;
        }

        validate_nonzero("max_concurrent_extractions", self.max_concurrent_extractions)?;
        validate_nonzero(
            "page_classification.max_pages",
            self.page_classification.as_ref().and_then(|config| config.max_pages),
        )?;
        validate_nonzero(
            "captioning.max_images",
            self.captioning.as_ref().and_then(|config| config.max_images),
        )?;
        validate_nonzero(
            "translation.max_segment_chars",
            self.translation.as_ref().map(|config| config.max_segment_chars),
        )?;

        validate_timeout_secs("extraction_timeout_secs", self.extraction_timeout_secs)?;
        if let Some(ref transcription) = self.transcription {
            validate_timeout_secs(
                "transcription.transcription_timeout_secs",
                transcription.transcription_timeout_secs,
            )?;
        }

        if let Some(ref chunking) = self.chunking {
            validate_nonzero(
                "chunking.embedding.batch_size",
                chunking.embedding.as_ref().map(|config| config.batch_size),
            )?;
            validate_nonzero(
                "chunking.embedding.dimensions",
                chunking.embedding.as_ref().and_then(|config| config.dimensions),
            )?;
            validate_nonzero(
                "chunking.sparse_embedding.batch_size",
                chunking.sparse_embedding.as_ref().map(|config| config.batch_size),
            )?;
            validate_nonzero(
                "chunking.late_interaction.batch_size",
                chunking.late_interaction.as_ref().map(|config| config.batch_size),
            )?;
            if let Some(ref embedding) = chunking.embedding {
                validate_timeout_secs("chunking.embedding.embed_timeout_secs", embedding.embed_timeout_secs)?;
            }
            if let Some(ref sparse) = chunking.sparse_embedding {
                validate_timeout_secs(
                    "chunking.sparse_embedding.embed_timeout_secs",
                    sparse.embed_timeout_secs,
                )?;
            }
            if let Some(ref late) = chunking.late_interaction {
                validate_timeout_secs("chunking.late_interaction.embed_timeout_secs", late.embed_timeout_secs)?;
            }

            #[cfg(feature = "embedding-presets")]
            if let Some(preset) = chunking.preset.as_deref()
                && crate::embeddings::get_preset(preset).is_none()
            {
                return Err(crate::XbergError::validation(format!(
                    "chunking.preset must be one of {}, got `{preset}`",
                    crate::embeddings::list_presets().join(", ")
                )));
            }

            if let Some(topic_threshold) = chunking.topic_threshold {
                validate_unit_interval("chunking.topic_threshold", topic_threshold)?;
            }

            // Only meaningful when the raw fields are the ones that will be used. A `preset`
            // replaces both `max_size` and `overlap` in `ChunkingConfig::resolve_preset`,
            // and both fields carry serde defaults, so validating them alongside a preset would
            // reject a config on values the preset discards before anything reads them. ~keep
            if chunking.preset.is_none() {
                validate_chunking_params(chunking.max_size, chunking.overlap)?;
            }
        }

        if let Some(ref images) = self.images {
            super::types::normalize_archive_image_ocr_rules(&images.archive_member_image_ocr)?;
            for dpi in [images.target_dpi, images.min_dpi, images.max_dpi]
                .into_iter()
                .flatten()
            {
                validate_dpi(dpi)?;
            }
            if let (Some(min_dpi), Some(max_dpi)) = (images.min_dpi, images.max_dpi)
                && min_dpi > max_dpi
            {
                return Err(crate::XbergError::validation(format!(
                    "images.min_dpi ({min_dpi}) must not be greater than images.max_dpi ({max_dpi})"
                )));
            }
            if images.max_image_dimension == Some(0) {
                return Err(crate::XbergError::validation(
                    "images.max_image_dimension must be greater than zero",
                ));
            }
            if images.text_layer_max_image_dimension == Some(0) {
                return Err(crate::XbergError::validation(
                    "images.text_layer_max_image_dimension must be greater than zero",
                ));
            }
        }

        if let Some(ref language_detection) = self.language_detection {
            validate_confidence(language_detection.min_confidence)?;
        }

        #[cfg(feature = "layout-types")]
        if let Some(ref layout) = self.layout
            && let Some(confidence_threshold) = layout.confidence_threshold
        {
            validate_unit_interval("layout.confidence_threshold", confidence_threshold)?;
        }

        #[cfg(feature = "layout-types")]
        if let Some(ref layout) = self.layout {
            layout.validate_backend()?;
        }

        // Layout detection produces headings, lists and table structure, and plaintext rendering
        // discards all of it. Reject the combination up front instead of paying for layout work
        // whose result cannot reach the output.
        #[cfg(feature = "layout-types")]
        if self.layout.is_some() && self.output_format == OutputFormat::Plain {
            return Err(crate::XbergError::Validation {
                message: "layout detection cannot produce plaintext output: plaintext discards the \
                          headings, lists and tables layout detection produces. Use markdown or json \
                          output, or remove `layout`."
                    .to_string(),
                source: None,
            });
        }

        if let Some(css) = self.html_output.as_ref().and_then(|html| html.css.as_deref())
            && css.contains('<')
        {
            return Err(crate::XbergError::validation("html_output.css must not contain `<`"));
        }

        if let Some(ref redaction) = self.redaction {
            redaction.validate()?;
            redaction.require_ner_for_name_categories()?;
        }

        if let Some(ref csv) = self.csv
            && let Some(ref delimiter) = csv.delimiter
        {
            validate_csv_delimiter(delimiter)?;
        }

        if let Some(ref namespace) = self.cache_namespace {
            crate::cache::validate_namespace(namespace)?;
        }

        if let Some(ref pattern) = self.url.document_url_pattern {
            regex::Regex::new(pattern).map_err(|error| {
                crate::XbergError::validation(format!("invalid document_url_pattern regex: {error}"))
            })?;
        }

        Ok(())
    }

    /// Prevent an input's PDF page limit from reaching PDFs embedded in a different input format.
    pub(crate) fn without_pdf_limit_for_other_formats(&self, mime: &str) -> Option<Box<Self>> {
        if mime == "application/pdf" || self.runtime.cancel_token.as_ref()?.pdf_page_limit.is_none() {
            return None;
        }
        let mut config = Box::new(self.clone());
        config.runtime.cancel_token.as_mut()?.pdf_page_limit = None;
        Some(config)
    }

    /// Whether the output depends on external input that the cache keys do not cover: a findings
    /// file, and the stylesheet of HTML output, are keyed by their paths, not by their contents.
    /// Every extraction cache must be bypassed.
    pub(crate) fn reads_uncached_external_input(&self) -> bool {
        let reads_findings = self
            .redaction
            .as_ref()
            .is_some_and(|redaction| redaction.findings_path.is_some());
        let reads_stylesheet = self.output_format == OutputFormat::Html
            && self.html_output.as_ref().is_some_and(|html| html.css_file.is_some());
        reads_findings || reads_stylesheet
    }

    /// Returns the effective disable-OCR value, accounting for both
    /// [`OcrMode::Disabled`] and the `ocr.enabled` shorthand on [`OcrConfig`].
    ///
    /// Setting `ocr.enabled = false` in configuration is treated as equivalent to
    /// [`OcrMode::Disabled`]. This method is the single source of truth for whether
    /// OCR should be skipped.
    pub(crate) fn effective_disable_ocr(&self) -> bool {
        self.ocr_mode.is_disabled() || self.ocr.as_ref().is_some_and(|o| !o.enabled)
    }

    /// Check if image processing is needed by examining OCR and image extraction settings.
    ///
    /// Returns `true` if either OCR is enabled or image extraction is configured,
    /// indicating that image decompression and processing should occur.
    /// Returns `false` if both are disabled, allowing optimization to skip unnecessary
    /// image decompression for text-only extraction workflows.
    ///
    /// # Optimization Impact
    /// For text-only extractions (no OCR, no image extraction), skipping image
    /// decompression can improve CPU utilization by 5-10% by avoiding wasteful
    /// image I/O and processing when results won't be used.
    /// Returns `true` when a CONTAINER document (DOCX, PPT, PPTX, HTML, ...) needs
    /// to read an embedded image's binary data out of its archive or source.
    ///
    /// True when `config.images.extract_images` is set, captioning or model-backed image
    /// classification is configured, QR-code detection is enabled, or embedded images get
    /// OCR'd. All five consume the bytes: captioning, image classification and QR-code
    /// detection regardless of whether the caller also requested
    /// image extraction, and embedded-image OCR because the OCR path reads the same bytes
    /// the container would otherwise skip (GH#1662): before the OCR disjunct existed, a
    /// container asked this question, was told no, and attached an image with an empty
    /// buffer, which OCR then ran on and reported `Could not determine image format`.
    ///
    /// This governs whether a CONTAINER reads bytes it does not otherwise have. A
    /// standalone image extractor already holds the whole file's bytes regardless of this
    /// answer, so it must not use this method to decide whether to put its OWN bytes in the
    /// result's `images` array; that is [`wants_own_bytes_in_result`](Self::wants_own_bytes_in_result).
    pub fn needs_image_data(&self) -> bool {
        self.images.as_ref().is_some_and(|i| i.extract_images)
            || self.runs_ocr_on_embedded_images()
            || self.captioning.is_some()
            || self.image_classification.is_some()
            || self.qr_codes == Some(true)
    }

    /// Whether embedded images get OCR'd.
    ///
    /// This is THE condition -- `core/pipeline/mod.rs` and
    /// `extraction::image_ocr::process_images_with_ocr` both call this method rather than
    /// re-deriving it, because when two copies of it drifted apart a container extractor
    /// asked `needs_image_data` and was told no, so it attached an image with an empty
    /// buffer, and the OCR path then ran on those zero bytes and reported `Could not
    /// determine image format` (GH#1662). A re-derived copy anywhere reopens that defect;
    /// `embedded_image_ocr_gate_has_no_second_copy` in `core/pipeline/tests.rs` fails if
    /// one appears. ~keep
    ///
    /// [`Self::ocr_embedded_images`] is the caller's explicit answer to the OCR half;
    /// `None` derives it from whether an `ocr` block is present, which is what this
    /// condition was before GH#1752 gave the behaviour a setting of its own.
    ///
    /// [`OcrMode::Disabled`] still wins regardless: it is documented as skipping OCR "for all
    /// document types", and `ocr_embedded_images` (like the plain presence of an `ocr`
    /// block before it) is an AUTOMATIC trigger, not an explicit request like [`OcrMode::Force`] --
    /// see [`Self::effective_disable_ocr`]'s callers elsewhere (`needs_image_processing`,
    /// `extractors/image.rs`, `engine/extract_impl.rs`) for the same precedent.
    pub fn runs_ocr_on_embedded_images(&self) -> bool {
        let run_ocr_on_images = self.runtime.archive_member_image_ocr_override.unwrap_or_else(|| {
            self.images
                .as_ref()
                .map(|images| images.run_ocr_on_images)
                .unwrap_or(true)
        });
        self.embedded_image_ocr_enabled(run_ocr_on_images)
    }

    /// Whether the request configuration enables embedded-image OCR, before an archive member
    /// selects its own read behavior. Page-level OCR admission uses this so a member rule cannot
    /// change whether the surrounding PDF page is considered for OCR.
    #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
    pub(crate) fn runs_ocr_on_configured_embedded_images(&self) -> bool {
        self.embedded_image_ocr_enabled(
            self.images
                .as_ref()
                .map(|images| images.run_ocr_on_images)
                .unwrap_or(true),
        )
    }

    fn embedded_image_ocr_enabled(&self, run_ocr_on_images: bool) -> bool {
        !self.effective_disable_ocr() && self.ocr_embedded_images.unwrap_or(self.ocr.is_some()) && run_ocr_on_images
    }

    /// Returns `true` when a standalone image extraction (the whole input document IS
    /// the image, not a container's embedded picture) should attach its own already-read
    /// bytes to the result's `images` array.
    ///
    /// Deliberately narrower than [`needs_image_data`](Self::needs_image_data): a standalone
    /// image's content is read in full before this question is ever asked, whether or not OCR
    /// runs, so OCR being configured is not by itself a reason to echo those bytes back in the
    /// public output. Using `needs_image_data` here (as `needs_image_data`'s own OCR disjunct
    /// briefly did) would silently start returning every OCR'd standalone image's raw bytes in
    /// `images`, a public output contract change with nothing asking for it. Same three
    /// conditions as before that disjunct existed: explicit image extraction, captioning, or
    /// QR-code detection, plus model-backed image classification, which reads the same bytes.
    pub fn wants_own_bytes_in_result(&self) -> bool {
        self.images.as_ref().is_some_and(|i| i.extract_images)
            || self.captioning.is_some()
            || self.image_classification.is_some()
            || self.qr_codes == Some(true)
    }

    /// Returns `true` when any image processing is needed during extraction.
    ///
    /// # Optimization Impact
    ///
    /// For text-only extractions (no OCR, no image extraction, no captioning), skipping
    /// image decompression can improve CPU utilization by 5-10% by avoiding wasteful
    /// image I/O and processing when results won't be used.
    pub fn needs_image_processing(&self) -> bool {
        let ocr_enabled = !self.effective_disable_ocr() && (self.ocr.is_some() || self.ocr_mode.forces_all());

        #[cfg(feature = "layout-detection")]
        let layout_enabled = self.layout.is_some();
        #[cfg(not(feature = "layout-detection"))]
        let layout_enabled = false;

        ocr_enabled || self.needs_image_data() || layout_enabled
    }
}

fn validate_nonzero(field: &str, value: Option<usize>) -> crate::Result<()> {
    if value == Some(0) {
        return Err(crate::XbergError::validation(format!(
            "{field} must be greater than zero"
        )));
    }
    Ok(())
}

fn validate_unit_interval(field: &str, value: f32) -> crate::Result<()> {
    if value.is_finite() && (0.0..=1.0).contains(&value) {
        return Ok(());
    }

    Err(crate::XbergError::validation(format!(
        "{field} must be a finite value between 0.0 and 1.0, got {value}"
    )))
}

fn validate_nested_llm(
    path: &str,
    llm: &LlmConfig,
    validate: fn(&LlmConfig) -> crate::Result<()>,
) -> crate::Result<()> {
    validate(llm).map_err(|error| match error {
        crate::XbergError::Validation { message, source } => crate::XbergError::Validation {
            message: format!("{path}: {message}"),
            source,
        },
        other => other,
    })
}

pub(super) fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::super::super::ocr::TessdataModel;

    fn pages_requested(config: &ExtractionConfig) -> bool {
        config
            .normalized()
            .pages
            .as_ref()
            .is_some_and(|pages| pages.extract_pages)
    }

    #[test]
    fn an_output_format_name_with_no_renderer_is_rejected_at_extraction_not_by_validate() {
        let config = ExtractionConfig {
            output_format: OutputFormat::Custom("markdwon".to_string()),
            ..Default::default()
        };

        config.validate().expect("the renderer may be registered later");
        let error = config
            .output_format
            .require_renderer(crate::plugins::set::default_plugin_set())
            .expect_err("no renderer is named `markdwon`");

        assert!(
            matches!(error, crate::XbergError::Validation { ref message, .. }
                if message.starts_with("unknown output format `markdwon`; ") && message.contains("markdown")),
            "{error}"
        );
    }

    #[test]
    fn require_renderer_accepts_every_built_in_renderer_name() {
        for name in ["markdown", "html", "djot", "doctags", "json", "dot", "plain"] {
            let config = ExtractionConfig {
                output_format: OutputFormat::Custom(name.to_string()),
                ..Default::default()
            };

            config
                .output_format
                .require_renderer(crate::plugins::set::default_plugin_set())
                .expect(name);
        }
    }

    #[test]
    #[cfg(any(feature = "excel", feature = "excel-wasm", feature = "office"))]
    fn page_tables_are_kept_for_a_custom_post_processor_only() {
        let config = ExtractionConfig::default();
        assert!(
            !config.page_tables_needed(false),
            "built-ins only: one copy of each table"
        );
        assert!(
            config.page_tables_needed(true),
            "a custom post-processor sees pages[].tables"
        );
    }

    #[cfg(any(feature = "excel", feature = "excel-wasm", feature = "office"))]
    const PAGE_TABLES_REGISTRY_CHILD_ROOT: &str = "XBERG_CONFIG_PAGE_TABLES_REGISTRY_CHILD";

    #[test]
    #[cfg(any(feature = "excel", feature = "excel-wasm", feature = "office"))]
    fn needs_page_tables_reads_custom_post_processors_from_the_registry() {
        let module = module_path!().split_once("::").expect("crate module prefix").1;
        let child = format!("{module}::needs_page_tables_reads_custom_post_processors_from_the_registry_child");
        crate::utils::test_support::run_child_test(&child, PAGE_TABLES_REGISTRY_CHILD_ROOT, "registry", |_| {});
    }

    #[test]
    #[ignore = "run in an isolated subprocess by needs_page_tables_reads_custom_post_processors_from_the_registry"]
    #[cfg(any(feature = "excel", feature = "excel-wasm", feature = "office"))]
    fn needs_page_tables_reads_custom_post_processors_from_the_registry_child() {
        if crate::utils::test_support::child_test_root(PAGE_TABLES_REGISTRY_CHILD_ROOT).is_none() {
            return;
        }
        use crate::plugins::{
            Plugin, PostProcessor, ProcessingStage, register_post_processor, unregister_post_processor,
        };
        use std::sync::Arc;

        struct Probe;
        impl Plugin for Probe {
            fn name(&self) -> &str {
                "needs-page-tables-probe"
            }
            fn version(&self) -> String {
                "0".to_string()
            }
            fn initialize(&self) -> crate::Result<()> {
                Ok(())
            }
            fn shutdown(&self) -> crate::Result<()> {
                Ok(())
            }
        }
        #[async_trait::async_trait]
        impl PostProcessor for Probe {
            async fn process(
                &self,
                _result: &mut crate::types::ExtractedDocument,
                _config: &ExtractionConfig,
            ) -> crate::Result<()> {
                Ok(())
            }
            fn processing_stage(&self) -> ProcessingStage {
                ProcessingStage::Late
            }
        }

        let config = ExtractionConfig::default();
        assert!(!config.needs_page_tables(), "built-ins only: one copy of each table");
        register_post_processor(Arc::new(Probe)).expect("register the public probe post-processor");
        let result = config.needs_page_tables();
        unregister_post_processor("needs-page-tables-probe").expect("remove the probe post-processor");
        assert!(
            result,
            "a post-processor registered through the public API must make needs_page_tables keep pages[].tables"
        );
    }

    #[test]
    fn pages_are_requested_only_by_the_flag_or_an_option_that_needs_them() {
        assert!(!pages_requested(&ExtractionConfig::default()));
        assert!(pages_requested(&ExtractionConfig {
            pages: Some(crate::core::config::PageConfig {
                extract_pages: true,
                ..Default::default()
            }),
            ..Default::default()
        }));
        assert!(pages_requested(&ExtractionConfig {
            chunking: Some(Default::default()),
            ..Default::default()
        }));
        assert!(pages_requested(&ExtractionConfig {
            result_format: crate::types::ResultFormat::ElementBased,
            ..Default::default()
        }));
    }

    #[test]
    #[cfg(feature = "pdf")]
    fn pdf_hierarchy_and_geometry_request_the_pages_that_carry_them() {
        use crate::core::config::{HierarchyConfig, PdfConfig};

        let with_options = |options: PdfConfig| ExtractionConfig {
            pdf_options: Some(options),
            ..Default::default()
        };
        assert!(pages_requested(&with_options(PdfConfig {
            hierarchy: Some(HierarchyConfig::default()),
            ..Default::default()
        })));
        assert!(pages_requested(&with_options(PdfConfig {
            extract_vector_geometry: true,
            ..Default::default()
        })));
        assert!(!pages_requested(&with_options(PdfConfig {
            hierarchy: Some(HierarchyConfig {
                enabled: false,
                ..Default::default()
            }),
            ..Default::default()
        })));
        assert!(!pages_requested(&with_options(PdfConfig::default())));
    }

    #[test]
    fn the_top_level_model_set_reaches_ocr_without_creating_a_section() {
        let config = ExtractionConfig {
            tessdata_model: Some(TessdataModel::Best),
            ..Default::default()
        };

        assert!(config.ocr.is_none());
        assert_eq!(config.effective_tessdata_model(), TessdataModel::Best);
        assert_eq!(config.ocr_or_default().tessdata_model, Some(TessdataModel::Best));
        assert!(!config.has_unresolved_tessdata_model());
        assert_eq!(
            ExtractionConfig::default().effective_tessdata_model(),
            TessdataModel::Fast
        );
    }

    #[test]
    fn an_ocr_section_inherits_the_top_level_set_unless_it_names_one() {
        let mut config = ExtractionConfig {
            tessdata_model: Some(TessdataModel::Best),
            ocr: Some(OcrConfig::default()),
            ..Default::default()
        };
        assert!(config.has_unresolved_tessdata_model());
        config.resolve_tessdata_model();
        assert_eq!(config.ocr.as_ref().unwrap().tessdata_model, Some(TessdataModel::Best));

        let own = ExtractionConfig {
            tessdata_model: Some(TessdataModel::Best),
            ocr: Some(OcrConfig {
                tessdata_model: Some(TessdataModel::Fast),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(own.effective_tessdata_model(), TessdataModel::Fast);
        assert!(matches!(own.ocr_or_default(), std::borrow::Cow::Borrowed(_)));
    }

    #[test]
    fn entry_resolution_fills_only_an_ocr_section_without_a_set() {
        let no_section = ExtractionConfig {
            tessdata_model: Some(TessdataModel::Best),
            ..Default::default()
        };
        assert!(no_section.resolved_for_extraction().is_none(), "no section is created");
        assert_eq!(no_section.effective_tessdata_model(), TessdataModel::Best);

        let unset = ExtractionConfig {
            tessdata_model: Some(TessdataModel::Best),
            ocr: Some(OcrConfig::default()),
            ..Default::default()
        };
        let resolved = unset.resolved_for_extraction().expect("the section inherits");
        // Read exactly as `pdf_gap` reads it before `build_pending_ocr_tasks`.
        let ocr = resolved.ocr.as_ref().expect("eligible explicit OCR configuration");
        assert_eq!(ocr.tessdata_model, Some(TessdataModel::Best));
        assert_eq!(ocr.effective_tessdata_model(), TessdataModel::Best);

        let own = ExtractionConfig {
            tessdata_model: Some(TessdataModel::Best),
            ocr: Some(OcrConfig {
                tessdata_model: Some(TessdataModel::Fast),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(own.resolved_for_extraction().is_none(), "a section's own set is kept");
        assert_eq!(own.effective_tessdata_model(), TessdataModel::Fast);
        assert!(ExtractionConfig::default().resolved_for_extraction().is_none());
    }

    #[test]
    fn a_per_file_ocr_section_inherits_the_base_model_set() {
        let file = FileExtractionConfig {
            ocr: Some(OcrConfig {
                language: vec!["deu".to_string()],
                ..Default::default()
            }),
            ..Default::default()
        };
        let base_section = ExtractionConfig {
            ocr: Some(OcrConfig {
                tessdata_model: Some(TessdataModel::Best),
                ..Default::default()
            }),
            ..Default::default()
        };
        let base_top_level = ExtractionConfig {
            tessdata_model: Some(TessdataModel::Best),
            ..Default::default()
        };
        let own = FileExtractionConfig {
            ocr: Some(OcrConfig {
                tessdata_model: Some(TessdataModel::Fast),
                ..Default::default()
            }),
            ..Default::default()
        };

        assert_eq!(
            base_section.with_file_overrides(&file).effective_tessdata_model(),
            TessdataModel::Best
        );
        assert_eq!(
            base_top_level.with_file_overrides(&file).effective_tessdata_model(),
            TessdataModel::Best
        );
        assert_eq!(
            base_section.with_file_overrides(&own).effective_tessdata_model(),
            TessdataModel::Fast
        );
    }

    #[cfg(all(feature = "layout-types", not(feature = "layout-detection")))]
    #[test]
    fn pp_doclayout_v3_selection_is_rejected_without_the_ort_engine() {
        use crate::core::config::layout::{LayoutDetectionConfig, LayoutDetectionModel};

        let config = ExtractionConfig {
            layout: Some(LayoutDetectionConfig {
                model: LayoutDetectionModel::PpDocLayoutV3,
                ..LayoutDetectionConfig::default()
            }),
            ..ExtractionConfig::default()
        };
        let error = config
            .validate()
            .expect_err("V3 must not silently fall back to RT-DETR");
        assert!(error.to_string().contains("pp_doc_layout_v3"), "{error}");

        let v4_config = ExtractionConfig {
            layout: Some(LayoutDetectionConfig {
                model: LayoutDetectionModel::PpDocLayoutV4,
                ..LayoutDetectionConfig::default()
            }),
            ..ExtractionConfig::default()
        };
        let error = v4_config
            .validate()
            .expect_err("V4 must not silently fall back to RT-DETR");
        assert!(error.to_string().contains("pp_doc_layout_v4"), "{error}");

        let default_layout = ExtractionConfig {
            layout: Some(LayoutDetectionConfig::default()),
            ..ExtractionConfig::default()
        };
        default_layout.validate().expect("RT-DETR stays valid on tract builds");
    }

    /// Polyglot bindings serialize a zero-valued mirror struct with every field
    /// present, so `ocr_mode` arrives as an explicit `null`. `#[serde(default)]`
    /// only covers a *missing* key; an internally-tagged enum rejects `null`.
    /// Caught by the Go e2e suite: "invalid type: null, expected internally tagged
    /// enum OcrMode".
    #[test]
    fn ocr_mode_accepts_an_explicit_null() {
        let config: ExtractionConfig = serde_json::from_str(r#"{"ocr_mode": null}"#).expect("null must deserialize");
        assert_eq!(config.ocr_mode, OcrMode::Auto);
    }

    #[test]
    fn ocr_mode_accepts_a_missing_key() {
        let config: ExtractionConfig = serde_json::from_str("{}").expect("missing key must deserialize");
        assert_eq!(config.ocr_mode, OcrMode::Auto);
    }

    #[test]
    fn ocr_mode_round_trips_its_payload_variant() {
        let json = r#"{"ocr_mode": {"mode": "scanned_pages", "min_confidence": 0.7}}"#;
        let config: ExtractionConfig = serde_json::from_str(json).expect("payload variant must deserialize");
        assert_eq!(config.ocr_mode, OcrMode::ScannedPages { min_confidence: 0.7 });
    }

    /// Regression test for task #709: without an internal fallback token, the
    /// `token.cancel()` calls at every `extraction_timeout_secs` call site
    /// (`core/extractor/{file,bytes,batch}.rs`, `engine/extract_impl.rs`) have nothing
    /// to signal on calls that do not explicitly supply a token. A Rust caller or the
    /// REST job store may provide one; other paths still require the internal fallback.
    #[test]
    fn ensure_cancel_token_installs_a_token_when_a_timeout_is_configured_and_none_was_supplied() {
        let mut config = ExtractionConfig {
            extraction_timeout_secs: 30,
            ..Default::default()
        };
        config.ensure_cancel_token();
        assert!(
            config.runtime.cancel_token.is_some(),
            "a timeout without a caller-supplied token must get an internal fallback"
        );
    }

    #[test]
    fn validate_rejects_an_invalid_document_url_pattern() {
        let mut config = ExtractionConfig::default();
        config.url.document_url_pattern = Some("(".to_string());

        let error = config.validate().expect_err("an unclosed group must be rejected");

        assert!(
            matches!(error, crate::XbergError::Validation { ref message, .. }
                if message.starts_with("invalid document_url_pattern regex: ")),
            "{error}"
        );
    }

    #[test]
    fn validate_rejects_a_cache_namespace_the_disk_cache_would_refuse() {
        for namespace in ["", "../x", ".hidden", &"a".repeat(129)] {
            let config = ExtractionConfig {
                cache_namespace: Some(namespace.to_string()),
                ..Default::default()
            };

            let error = config.validate().expect_err(namespace);

            assert!(
                matches!(error, crate::XbergError::Validation { ref message, .. }
                    if message.starts_with("Cache namespace ")),
                "{namespace:?}: {error}"
            );
        }
    }

    #[test]
    fn validate_accepts_a_cache_namespace_at_the_length_limit() {
        let config = ExtractionConfig {
            cache_namespace: Some(format!("acme.{}", "a".repeat(123))),
            ..Default::default()
        };

        config
            .validate()
            .expect("128 bytes with a dot inside is a valid namespace");
    }

    /// A caller-supplied token, whether retained by a Rust caller or the REST job
    /// cancellation path, must survive unchanged. `ensure_cancel_token` must never
    /// replace it with a different token or the retained handle would stop observing
    /// the token extractors poll.
    #[test]
    fn ensure_cancel_token_preserves_a_caller_supplied_token() {
        let supplied = crate::cancellation::CancellationToken::new();
        let mut config = ExtractionConfig {
            extraction_timeout_secs: 30,
            runtime: crate::core::config::ExtractionRuntime::with_token(supplied.clone()),
            ..Default::default()
        };
        config.ensure_cancel_token();

        supplied.cancel();
        assert!(
            config
                .runtime
                .cancel_token
                .expect("token must still be present")
                .is_cancelled(),
            "ensure_cancel_token must keep the SAME token (a clone of the same Arc), not \
             install an unrelated one that never observes the caller's cancel() call"
        );
    }

    /// The per-input PDF page limit travels on the token, so installing or keeping a token
    /// for a timeout must not drop it.
    #[test]
    fn ensure_cancel_token_keeps_the_pdf_page_limit_of_a_supplied_token() {
        let mut token = crate::cancellation::CancellationToken::new();
        token.pdf_page_limit = Some(2);
        let mut config = ExtractionConfig {
            extraction_timeout_secs: 30,
            runtime: crate::core::config::ExtractionRuntime::with_token(token),
            ..Default::default()
        };
        config.ensure_cancel_token();
        assert_eq!(
            config.runtime.cancel_token.as_ref().and_then(|t| t.pdf_page_limit),
            Some(2)
        );
    }

    #[test]
    fn without_pdf_limit_for_other_formats_clears_only_for_non_pdf() {
        let mut token = crate::cancellation::CancellationToken::new();
        token.pdf_page_limit = Some(2);
        let config = ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime::with_token(token),
            ..Default::default()
        };
        assert!(config.without_pdf_limit_for_other_formats("application/pdf").is_none());
        let scoped = config.without_pdf_limit_for_other_formats("application/zip").unwrap();
        assert_eq!(
            scoped.runtime.cancel_token.as_ref().and_then(|t| t.pdf_page_limit),
            None
        );
        assert_eq!(
            config.runtime.cancel_token.as_ref().and_then(|t| t.pdf_page_limit),
            Some(2)
        );
    }

    /// Without a configured timeout, no internal timeout path needs an automatically
    /// installed token. A caller may still supply its own explicit cancellation token.
    #[test]
    fn ensure_cancel_token_is_a_noop_without_a_configured_timeout() {
        let mut config = ExtractionConfig {
            extraction_timeout_secs: 0,
            ..Default::default()
        };
        config.ensure_cancel_token();
        assert!(
            config.runtime.cancel_token.is_none(),
            "no timeout means no internal fallback token is needed"
        );
    }

    use super::*;
    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    use crate::core::config::{AccelerationConfig, ExecutionProviderType, LayoutDetectionConfig};
    use crate::core::config::{
        CaptioningConfig, LlmConfig, NerConfig, OcrConfig, PageClassificationConfig, RedactionConfig,
        SummarizationConfig, TranslationConfig,
    };

    fn wasm_managed_llm_json() -> serde_json::Value {
        serde_json::json!({
            "model": "test/model",
            "credential_provider": { "type": "vertex_adc" }
        })
    }

    fn wasm_ocr_and_embedding_cases(llm: &serde_json::Value) -> Vec<(&'static str, serde_json::Value)> {
        vec![
            (
                "ocr.vlm_config",
                serde_json::json!({ "ocr": { "vlm_config": llm.clone() } }),
            ),
            (
                "ocr.pipeline[].vlm_config",
                serde_json::json!({
                    "ocr": { "pipeline": { "stages": [{ "backend": "vlm", "vlm_config": llm.clone() }] } }
                }),
            ),
            (
                "chunking.embedding.model.llm",
                serde_json::json!({
                    "chunking": { "embedding": { "model": { "type": "llm", "llm": llm.clone() } } }
                }),
            ),
        ]
    }

    fn wasm_direct_llm_cases(llm: &serde_json::Value) -> Vec<(&'static str, serde_json::Value)> {
        vec![
            (
                "structured_extraction.llm",
                serde_json::json!({ "structured_extraction": { "schema": {}, "llm": llm.clone() } }),
            ),
            (
                "ner.llm",
                serde_json::json!({ "ner": { "backend": "llm", "llm": llm.clone() } }),
            ),
            (
                "summarization.llm",
                serde_json::json!({ "summarization": { "llm": llm.clone() } }),
            ),
            (
                "translation.llm",
                serde_json::json!({ "translation": { "target_lang": "de", "llm": llm.clone() } }),
            ),
            (
                "page_classification.llm",
                serde_json::json!({ "page_classification": { "labels": ["invoice"], "llm": llm.clone() } }),
            ),
            (
                "chunk_classification.llm",
                serde_json::json!({
                    "chunk_classification": {
                        "definitions": [{ "label": "invoice", "description": "An invoice" }],
                        "llm": llm.clone()
                    }
                }),
            ),
            (
                "captioning.llm",
                serde_json::json!({ "captioning": { "llm": llm.clone() } }),
            ),
        ]
    }

    #[test]
    fn should_reject_wasm_credential_provider_in_every_nested_llm_config() {
        let llm = wasm_managed_llm_json();
        let cases = wasm_ocr_and_embedding_cases(&llm)
            .into_iter()
            .chain(wasm_direct_llm_cases(&llm));

        for (path, json) in cases {
            let config: ExtractionConfig = serde_json::from_value(json).expect("nested config must deserialize");
            let error = config
                .validate_nested_llm_configs(LlmConfig::validate_for_wasm_target)
                .expect_err("managed credential provider must be rejected for wasm");
            assert!(error.to_string().contains(path), "missing path `{path}` in {error}");
        }
    }

    #[test]
    fn should_validate_nested_llm_configs_through_public_extraction_validation() {
        let config: ExtractionConfig = serde_json::from_value(serde_json::json!({
            "structured_extraction": {
                "schema": {},
                "llm": { "model": "test/model", "top_p": 2.0 }
            }
        }))
        .expect("nested config must deserialize");

        let error = config
            .validate()
            .expect_err("nested invalid LLM config must be rejected");
        assert!(
            error.to_string().contains("structured_extraction.llm"),
            "nested validation error must identify its config path: {error}"
        );
    }

    #[test]
    fn should_reject_invalid_ocr_element_confidence_through_public_validation() {
        for min_confidence in [-0.1, 1.1, f64::NAN, f64::INFINITY] {
            let config = ExtractionConfig {
                ocr: Some(crate::core::config::OcrConfig {
                    element_config: Some(crate::types::OcrElementConfig {
                        min_confidence,
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            };

            let error = config
                .validate()
                .expect_err("top-level validation must reject invalid OCR element confidence");
            assert!(
                error.to_string().contains("ocr.element_config.min_confidence"),
                "validation error must identify the invalid field: {error}"
            );
        }
    }

    #[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
    #[test]
    fn should_reject_direct_invalid_nested_keyword_range() {
        let config = ExtractionConfig {
            keywords: Some(crate::keywords::KeywordConfig {
                ngram_range: crate::keywords::NgramRange { min: 0, max: 3 },
                ..Default::default()
            }),
            ..Default::default()
        };

        let error = config
            .validate()
            .expect_err("top-level validation must reject an invalid nested keyword range");
        assert_eq!(
            error.to_string(),
            "Validation error: ngram range minimum must be at least 1, got 0"
        );
    }

    #[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
    #[test]
    fn should_reject_direct_invalid_nested_keyword_score() {
        for min_score in [-0.1, 1.1, f32::NAN] {
            let config = ExtractionConfig {
                keywords: Some(crate::keywords::KeywordConfig {
                    min_score,
                    ..Default::default()
                }),
                ..Default::default()
            };

            let error = config
                .validate()
                .expect_err("top-level validation must reject an invalid nested keyword score");
            assert!(
                error.to_string().contains("keywords.min_score"),
                "validation error must identify the invalid field: {error}"
            );
        }
    }

    #[test]
    fn should_reject_invalid_semantic_topic_threshold() {
        for topic_threshold in [-0.1, 1.1, f32::NAN] {
            let config = ExtractionConfig {
                chunking: Some(crate::core::config::ChunkingConfig {
                    topic_threshold: Some(topic_threshold),
                    ..Default::default()
                }),
                ..Default::default()
            };

            let error = config
                .validate()
                .expect_err("top-level validation must reject an invalid semantic threshold");
            assert!(
                error.to_string().contains("chunking.topic_threshold"),
                "validation error must identify the invalid field: {error}"
            );
        }
    }

    #[cfg(feature = "layout-types")]
    #[test]
    fn should_reject_invalid_layout_confidence_threshold() {
        for confidence_threshold in [-0.1, 1.1, f32::NAN] {
            let config = ExtractionConfig {
                layout: Some(crate::core::config::LayoutDetectionConfig {
                    confidence_threshold: Some(confidence_threshold),
                    ..Default::default()
                }),
                ..Default::default()
            };

            let error = config
                .validate()
                .expect_err("top-level validation must reject an invalid layout threshold");
            assert!(
                error.to_string().contains("layout.confidence_threshold"),
                "validation error must identify the invalid field: {error}"
            );
        }
    }

    /// Plaintext rendering cannot carry headings, lists or tables, so a layout run would be
    /// discarded work. The combination is rejected before extraction starts.
    #[cfg(feature = "layout-types")]
    #[test]
    fn should_reject_layout_with_plaintext_output() {
        let config = ExtractionConfig {
            layout: Some(crate::core::config::LayoutDetectionConfig::default()),
            output_format: OutputFormat::Plain,
            ..Default::default()
        };

        let error = config
            .validate()
            .expect_err("plaintext cannot carry the structure layout detection produces");
        assert!(error.to_string().contains("plaintext"), "unexpected message: {error}");
        assert!(error.to_string().contains("layout"), "unexpected message: {error}");
    }

    #[cfg(feature = "layout-types")]
    #[test]
    fn should_accept_layout_with_markdown_output() {
        let config = ExtractionConfig {
            layout: Some(crate::core::config::LayoutDetectionConfig::default()),
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };

        config.validate().expect("markdown keeps the layout structure");
    }

    #[cfg(any(feature = "url-ingestion", feature = "url-config-types"))]
    #[test]
    fn a_browser_endpoint_is_accepted_only_with_the_browser_feature() {
        let mut config = ExtractionConfig::default();
        config.url.crawl.browser.endpoint = Some("ws://browser.internal/?token=s3cret".to_string());

        let result = config.validate();

        if cfg!(feature = "url-ingestion-browser") {
            result.expect("the feature is compiled in");
        } else {
            match result {
                // The whole message is compared: the endpoint can hold a token and must not appear. ~keep
                Err(crate::XbergError::Validation { message, .. }) => assert_eq!(
                    message,
                    "`url.crawl.browser.endpoint` requires a build with the `url-ingestion-browser` feature"
                ),
                other => panic!("expected a validation error, got {other:?}"),
            }
        }
    }

    #[cfg(not(feature = "redaction"))]
    #[test]
    fn redaction_feature_missing_fails_validation() {
        let config = ExtractionConfig {
            redaction: Some(RedactionConfig::default()),
            ..Default::default()
        };

        match config.validate() {
            Err(crate::XbergError::Validation { message, .. }) => {
                assert_eq!(message, "`redaction` requires a build with the `redaction` feature");
            }
            other => panic!("expected a validation error, got {other:?}"),
        }
    }

    #[cfg(feature = "redaction")]
    #[test]
    fn should_reject_invalid_nested_redaction_pattern() {
        let config = ExtractionConfig {
            redaction: Some(RedactionConfig {
                custom_patterns: vec![crate::core::config::RedactionPattern::labeled("broken", "(")],
                ..Default::default()
            }),
            ..Default::default()
        };

        let error = config
            .validate()
            .expect_err("top-level validation must reject an invalid redaction pattern");
        assert_eq!(
            error.to_string(),
            "Validation error: RedactionConfig.custom_patterns[0]: invalid regex"
        );
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn should_reject_invalid_nested_pdf_options() {
        let config = ExtractionConfig {
            pdf_options: Some(crate::core::config::PdfConfig {
                top_margin_fraction: Some(f32::NAN),
                ..Default::default()
            }),
            ..Default::default()
        };

        let error = config
            .validate()
            .expect_err("top-level validation must reject invalid PDF options");
        assert!(
            error.to_string().contains("pdf_options.top_margin_fraction"),
            "validation error must identify the invalid field: {error}"
        );
    }

    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    #[test]
    fn resolved_layout_config_uses_global_acceleration_as_fallback() {
        let config = ExtractionConfig {
            layout: Some(Default::default()),
            acceleration: Some(AccelerationConfig {
                provider: ExecutionProviderType::Cpu,
                ..Default::default()
            }),
            ..Default::default()
        };

        let resolved = config.resolved_layout_config().expect("layout must be enabled");
        assert_eq!(
            config
                .resolved_layout_acceleration()
                .map(|acceleration| &acceleration.provider),
            Some(&ExecutionProviderType::Cpu)
        );
        assert_eq!(
            resolved
                .acceleration
                .as_ref()
                .map(|acceleration| &acceleration.provider),
            Some(&ExecutionProviderType::Cpu)
        );
    }

    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    #[test]
    fn resolved_layout_config_prefers_explicit_nested_auto_acceleration() {
        let config = ExtractionConfig {
            layout: Some(LayoutDetectionConfig {
                acceleration: Some(AccelerationConfig {
                    provider: ExecutionProviderType::Auto,
                    ..Default::default()
                }),
                ..Default::default()
            }),
            acceleration: Some(AccelerationConfig {
                provider: ExecutionProviderType::Cpu,
                ..Default::default()
            }),
            ..Default::default()
        };

        let resolved = config.resolved_layout_config().expect("layout must be enabled");
        assert_eq!(
            config
                .resolved_layout_acceleration()
                .map(|acceleration| &acceleration.provider),
            Some(&ExecutionProviderType::Auto)
        );
        assert_eq!(
            resolved
                .acceleration
                .as_ref()
                .map(|acceleration| &acceleration.provider),
            Some(&ExecutionProviderType::Auto)
        );
    }

    #[test]
    fn test_effective_disable_ocr_from_top_level_flag() {
        let config = ExtractionConfig {
            ocr_mode: crate::OcrMode::Disabled,
            ..Default::default()
        };
        assert!(config.effective_disable_ocr());
    }

    #[test]
    fn test_effective_disable_ocr_from_ocr_enabled_false() {
        let config = ExtractionConfig {
            ocr: Some(OcrConfig {
                enabled: false,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(
            config.effective_disable_ocr(),
            "ocr.enabled = false should be treated as disable_ocr = true"
        );
    }

    #[test]
    fn test_effective_disable_ocr_default_is_false() {
        let config = ExtractionConfig::default();
        assert!(!config.effective_disable_ocr());
    }

    #[test]
    fn test_effective_disable_ocr_ocr_enabled_true_does_not_disable() {
        let config = ExtractionConfig {
            ocr: Some(OcrConfig {
                enabled: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(!config.effective_disable_ocr());
    }

    #[test]
    fn test_ocr_enabled_false_deserialized_from_json() {
        let json = r#"{"ocr": {"enabled": false}}"#;
        let config: ExtractionConfig = serde_json::from_str(json).unwrap();
        assert!(
            config.effective_disable_ocr(),
            "JSON ocr.enabled=false should disable OCR"
        );
    }

    #[test]
    fn test_ocr_enabled_defaults_to_true() {
        let json = r#"{"ocr": {"backend": "tesseract"}}"#;
        let config: ExtractionConfig = serde_json::from_str(json).unwrap();
        assert!(!config.effective_disable_ocr(), "OCR should be enabled by default");
    }

    #[test]
    fn output_format_defaults_to_markdown() {
        assert_eq!(
            ExtractionConfig::default().output_format,
            OutputFormat::Markdown,
            "the v2 default output format is Markdown"
        );
        let parsed: ExtractionConfig = serde_json::from_str("{}").expect("an empty config must deserialize");
        assert_eq!(parsed.output_format, OutputFormat::Markdown);
    }

    #[cfg(feature = "layout-detection")]
    #[test]
    fn test_use_layout_for_markdown_defaults_to_false() {
        let config = ExtractionConfig::default();
        assert!(!config.use_layout_for_markdown);
    }

    #[cfg(feature = "layout-detection")]
    #[test]
    fn test_use_layout_for_markdown_can_be_set_true() {
        let config = ExtractionConfig {
            use_layout_for_markdown: true,
            ..Default::default()
        };
        assert!(config.use_layout_for_markdown);
    }

    #[cfg(feature = "layout-detection")]
    #[test]
    fn test_use_layout_for_markdown_serde_round_trip() {
        let config = ExtractionConfig {
            use_layout_for_markdown: true,
            ..Default::default()
        };
        let json = serde_json::to_string(&config).unwrap();
        let deserialized: ExtractionConfig = serde_json::from_str(&json).unwrap();
        assert!(deserialized.use_layout_for_markdown);
    }

    #[cfg(feature = "layout-detection")]
    #[test]
    fn test_use_layout_for_markdown_serde_default_false() {
        let json = r#"{}"#;
        let config: ExtractionConfig = serde_json::from_str(json).unwrap();
        assert!(!config.use_layout_for_markdown);
    }

    #[test]
    fn test_default_extraction_timeout_is_six_hundred_seconds() {
        let config = ExtractionConfig::default();
        assert_eq!(
            config.extraction_timeout_secs, 600,
            "default timeout must be 600 to bound unbounded extraction while leaving headroom for slow (VLM) paths"
        );
    }

    #[test]
    fn test_extraction_timeout_can_be_disabled_by_setting_zero() {
        let config = ExtractionConfig {
            extraction_timeout_secs: 0,
            ..Default::default()
        };
        assert_eq!(config.extraction_timeout_secs, 0);
    }

    #[test]
    fn test_extraction_timeout_serde_round_trip() {
        let config = ExtractionConfig {
            extraction_timeout_secs: 120,
            ..Default::default()
        };
        let json = serde_json::to_string(&config).unwrap();
        let deserialized: ExtractionConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.extraction_timeout_secs, 120);
    }

    #[test]
    fn test_extraction_timeout_serde_absent_field_defaults_to_six_hundred() {
        let json = r#"{}"#;
        let config: ExtractionConfig = serde_json::from_str(json).unwrap();
        assert_eq!(
            config.extraction_timeout_secs, 600,
            "absent field must use default_extraction_timeout()"
        );
    }

    /// Embedded-image OCR reads the image bytes, so a configuration that runs it
    /// has to report that it needs them. A container extractor asks this question
    /// to decide whether to read the image out of its archive; when the answer was
    /// no, the image still reached the OCR path, with an empty buffer (GH#1662).
    #[test]
    fn a_config_that_ocrs_embedded_images_needs_the_image_data() {
        let config = ExtractionConfig {
            ocr: Some(OcrConfig::default()),
            ..Default::default()
        };
        assert!(
            config.needs_image_data(),
            "OCR of embedded images consumes the bytes, so they must be read"
        );
    }

    /// Turning embedded-image OCR off leaves the answer where it was, so a
    /// text-only extraction still skips reading images out of the container.
    #[test]
    fn a_config_that_does_not_ocr_embedded_images_still_skips_the_data() {
        let config = ExtractionConfig {
            ocr: Some(OcrConfig::default()),
            images: Some(ImageExtractionConfig {
                extract_images: false,
                run_ocr_on_images: false,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(!config.needs_image_data());
    }

    #[test]
    fn test_needs_image_data_includes_qr_codes() {
        let config = ExtractionConfig {
            qr_codes: Some(true),
            ..Default::default()
        };
        assert!(config.needs_image_data());

        let config = ExtractionConfig {
            qr_codes: Some(false),
            ..Default::default()
        };
        assert!(!config.needs_image_data());
    }

    #[test]
    fn validate_rejects_zero_llm_caps() {
        let llm = serde_json::json!({ "model": "openai/m" });
        for (field, json) in [
            (
                "page_classification.max_pages",
                serde_json::json!({ "page_classification": { "labels": ["a"], "max_pages": 0, "llm": llm } }),
            ),
            (
                "captioning.max_images",
                serde_json::json!({ "captioning": { "max_images": 0, "llm": llm } }),
            ),
            (
                "translation.max_segment_chars",
                serde_json::json!({ "translation": { "target_lang": "de", "max_segment_chars": 0, "llm": llm } }),
            ),
        ] {
            let config: ExtractionConfig = serde_json::from_value(json).expect("config");
            let error = config.validate().expect_err(field).to_string();
            assert!(error.contains(&format!("{field} must be greater than zero")), "{error}");
        }
    }

    #[test]
    fn test_with_file_overrides_applies_enrichment_fields() {
        let llm = LlmConfig {
            model: "test/model".to_string(),
            ..Default::default()
        };
        let url = super::UrlExtractionConfig {
            max_total_urls: Some(7),
            ..Default::default()
        };

        let overrides = FileExtractionConfig {
            url: Some(url),
            ner: Some(NerConfig::default()),
            redaction: Some(RedactionConfig::default()),
            summarization: Some(SummarizationConfig {
                max_tokens: Some(32),
                ..Default::default()
            }),
            translation: Some(TranslationConfig {
                max_segment_chars: 16_000,
                target_lang: "de".to_string(),
                source_lang: Some("en".to_string()),
                preserve_markup: true,
                llm: llm.clone(),
            }),
            page_classification: Some(PageClassificationConfig {
                max_pages: None,
                prompt_template: None,
                labels: vec!["invoice".to_string()],
                multi_label: false,
                llm: llm.clone(),
            }),
            captioning: Some(CaptioningConfig {
                max_images: None,
                llm,
                prompt: Some("caption".to_string()),
                min_image_area: 42,
                alt_text: Default::default(),
            }),
            qr_codes: Some(true),
            ..Default::default()
        };

        let resolved = ExtractionConfig::default().with_file_overrides(&overrides);
        assert_eq!(resolved.url.max_total_urls, Some(7));
        assert!(resolved.ner.is_some());
        assert!(resolved.redaction.is_some());
        assert_eq!(resolved.summarization.as_ref().and_then(|c| c.max_tokens), Some(32));
        assert_eq!(
            resolved
                .translation
                .as_ref()
                .map(|c| (c.target_lang.as_str(), c.preserve_markup)),
            Some(("de", true))
        );
        assert_eq!(
            resolved.page_classification.as_ref().map(|c| c.labels.as_slice()),
            Some(&["invoice".to_string()][..])
        );
        assert_eq!(
            resolved
                .captioning
                .as_ref()
                .map(|c| (c.prompt.as_deref(), c.min_image_area)),
            Some((Some("caption"), 42))
        );
        assert_eq!(resolved.qr_codes, Some(true));
    }

    #[cfg(feature = "html")]
    #[test]
    fn should_reject_inline_css_holding_an_angle_bracket() {
        let config = ExtractionConfig {
            html_output: Some(crate::core::config::html_output::HtmlOutputConfig {
                css: Some("p {} </STYLE>".to_string()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let error = config.validate().expect_err("CSS with `<` must be rejected");
        assert!(
            matches!(&error, crate::XbergError::Validation { message, .. }
                if message == "html_output.css must not contain `<`"),
            "{error:?}"
        );
    }

    #[cfg(feature = "html")]
    #[test]
    fn test_with_file_overrides_applies_html_output() {
        let overrides = FileExtractionConfig {
            html_output: Some(crate::core::config::html_output::HtmlOutputConfig {
                css: Some(".kb-p { color: red; }".to_string()),
                embed_css: false,
                ..Default::default()
            }),
            ..Default::default()
        };

        let resolved = ExtractionConfig::default().with_file_overrides(&overrides);
        let html_output = resolved.html_output.expect("html output override should apply");
        assert_eq!(html_output.css.as_deref(), Some(".kb-p { color: red; }"));
        assert!(!html_output.embed_css);
    }

    #[test]
    fn validate_accepts_a_single_ascii_char_csv_delimiter() {
        let config = ExtractionConfig {
            csv: Some(crate::core::config::CsvConfig {
                delimiter: Some(";".to_string()),
                comment_prefixes: vec![],
            }),
            ..Default::default()
        };
        assert!(config.validate().is_ok());
    }

    #[test]
    fn should_deserialize_every_config_section_in_every_build() {
        let config: ExtractionConfig = serde_json::from_value(serde_json::json!({
            "pdf_options": {}, "keywords": {}, "html_output": {}, "layout": {},
            "transcription": {}, "tree_sitter": {}
        }))
        .expect("every section deserializes");

        assert!(config.pdf_options.is_some() && config.keywords.is_some() && config.html_output.is_some());
        assert!(config.layout.is_some() && config.transcription.is_some() && config.tree_sitter.is_some());
    }

    #[cfg(not(feature = "pdf"))]
    #[test]
    fn should_reject_the_pdf_options_section_without_its_feature() {
        let config: ExtractionConfig =
            serde_json::from_value(serde_json::json!({ "pdf_options": {} })).expect("the section deserializes");

        let error = config.validate().expect_err("the build cannot run the section");

        assert!(
            error
                .to_string()
                .contains("`pdf_options` requires a build with the `pdf` feature"),
            "{error}"
        );
    }

    #[cfg(not(feature = "html"))]
    #[test]
    fn should_reject_the_html_output_section_without_its_feature() {
        let config: ExtractionConfig =
            serde_json::from_value(serde_json::json!({ "html_output": {} })).expect("the section deserializes");

        let error = config.validate().expect_err("the build cannot run the section");

        assert!(
            error
                .to_string()
                .contains("`html_output` requires a build with the `html` feature"),
            "{error}"
        );
    }

    #[cfg(not(feature = "layout-types"))]
    #[test]
    fn should_reject_the_layout_section_without_its_feature() {
        let config: ExtractionConfig =
            serde_json::from_value(serde_json::json!({ "layout": {} })).expect("the section deserializes");

        let error = config.validate().expect_err("the build cannot run the section");

        assert!(
            error
                .to_string()
                .contains("`layout` requires a build with the `layout-detection` feature"),
            "{error}"
        );
    }

    #[cfg(not(feature = "transcription-types"))]
    #[test]
    fn should_reject_the_transcription_section_without_its_feature() {
        let config: ExtractionConfig =
            serde_json::from_value(serde_json::json!({ "transcription": {} })).expect("the section deserializes");

        let error = config.validate().expect_err("the build cannot run the section");

        assert!(
            error
                .to_string()
                .contains("`transcription` requires a build with the `transcription` feature"),
            "{error}"
        );
    }

    #[cfg(not(feature = "tree-sitter"))]
    #[test]
    fn should_reject_the_tree_sitter_section_without_its_feature() {
        let config: ExtractionConfig =
            serde_json::from_value(serde_json::json!({ "tree_sitter": {} })).expect("the section deserializes");

        let error = config.validate().expect_err("the build cannot run the section");

        assert!(
            error
                .to_string()
                .contains("`tree_sitter` requires a build with the `tree-sitter` feature"),
            "{error}"
        );
    }

    #[cfg(not(any(feature = "keywords-yake", feature = "keywords-rake")))]
    #[test]
    fn should_reject_the_keywords_section_without_its_feature() {
        let config: ExtractionConfig =
            serde_json::from_value(serde_json::json!({ "keywords": {} })).expect("the section deserializes");

        let error = config.validate().expect_err("the build cannot run the section");

        assert!(
            error
                .to_string()
                .contains("`keywords` requires a build with the `keywords-yake` or `keywords-rake` feature"),
            "{error}"
        );
    }

    #[test]
    fn validate_rejects_nonpositive_image_dimension_bounds() {
        for (images, field) in [
            (
                ImageExtractionConfig {
                    max_image_dimension: Some(0),
                    ..Default::default()
                },
                "max_image_dimension",
            ),
            (
                ImageExtractionConfig {
                    text_layer_max_image_dimension: Some(0),
                    ..Default::default()
                },
                "text_layer_max_image_dimension",
            ),
        ] {
            let config = ExtractionConfig {
                images: Some(images),
                ..Default::default()
            };
            let error = config.validate().expect_err("non-positive dimension must be rejected");
            assert!(error.to_string().contains(field), "{error}");
        }
    }

    #[test]
    fn validate_accepts_positive_image_dimension_bounds() {
        let config = ExtractionConfig {
            images: Some(ImageExtractionConfig {
                max_image_dimension: Some(4096),
                text_layer_max_image_dimension: Some(1),
                ..Default::default()
            }),
            ..Default::default()
        };
        config.validate().expect("positive dimension bounds must pass");
    }

    #[test]
    fn validate_rejects_a_min_dpi_above_the_max_dpi() {
        let config = |min_dpi, max_dpi| ExtractionConfig {
            images: Some(ImageExtractionConfig {
                min_dpi: Some(min_dpi),
                max_dpi: Some(max_dpi),
                ..Default::default()
            }),
            ..Default::default()
        };
        let error = config(400, 100).validate().expect_err("bounds in the wrong order");
        assert!(
            error
                .to_string()
                .contains("images.min_dpi (400) must not be greater than images.max_dpi (100)"),
            "{error}"
        );
        config(150, 150).validate().expect("equal bounds pin the DPI");
    }

    #[test]
    fn validate_rejects_an_empty_csv_delimiter_with_a_helpful_message() {
        let config = ExtractionConfig {
            csv: Some(crate::core::config::CsvConfig {
                delimiter: Some(String::new()),
                comment_prefixes: vec![],
            }),
            ..Default::default()
        };
        let err = config.validate().expect_err("empty delimiter must be rejected");
        assert_eq!(
            err.to_string(),
            "Validation error: Invalid CSV delimiter ''. Must be exactly one ASCII character (e.g. ',', ';', '\\t', '|')."
        );
    }

    /// GH#1752. The load-bearing property of all three new settings: leaving one unset must
    /// reproduce the derived answer bit-for-bit, for every shape of `ocr` block. Written as a
    /// comparison against the pre-#1752 expression rather than against hard-coded booleans so
    /// it fails if the *derivation* drifts, not merely if a literal was mistyped.
    #[test]
    fn ocr_behaviour_settings_left_unset_reproduce_the_derived_answer() {
        for ocr in [None, Some(OcrConfig::default())] {
            for images in [
                None,
                Some(ImageExtractionConfig::default()),
                Some(ImageExtractionConfig {
                    run_ocr_on_images: false,
                    ..Default::default()
                }),
            ] {
                let config = ExtractionConfig {
                    ocr: ocr.clone(),
                    images: images.clone(),
                    ..Default::default()
                };

                assert_eq!(
                    config.ocr_near_empty_fallback, None,
                    "ocr_near_empty_fallback must default to None"
                );
                assert_eq!(
                    config.ocr_scanned_page_quality_gate, None,
                    "ocr_scanned_page_quality_gate must default to None"
                );
                assert_eq!(
                    config.ocr_embedded_images, None,
                    "ocr_embedded_images must default to None"
                );

                let pre_1752 =
                    config.ocr.is_some() && config.images.as_ref().map(|i| i.run_ocr_on_images).unwrap_or(true);
                assert_eq!(
                    config.runs_ocr_on_embedded_images(),
                    pre_1752,
                    "with ocr_embedded_images unset the answer must stay `ocr.is_some() && run_ocr_on_images`, \
                     for ocr={:?} images={:?}",
                    config.ocr.is_some(),
                    config.images.as_ref().map(|i| i.run_ocr_on_images),
                );
            }
        }
    }

    /// `Some(_)` decides the OCR half outright, in both directions, and neither direction can
    /// override `run_ocr_on_images: false` -- the two settings are orthogonal, not a fallback
    /// chain.
    #[test]
    fn ocr_embedded_images_overrides_the_presence_of_an_ocr_block_in_both_directions() {
        let on_without_block = ExtractionConfig {
            ocr: None,
            ocr_embedded_images: Some(true),
            ..Default::default()
        };
        assert!(
            on_without_block.runs_ocr_on_embedded_images(),
            "Some(true) must recognise picture text with no `ocr` block"
        );
        assert!(
            on_without_block.needs_image_data(),
            "and the container must therefore still read the bytes (GH#1662)"
        );

        let off_with_block = ExtractionConfig {
            ocr: Some(OcrConfig::default()),
            ocr_embedded_images: Some(false),
            ..Default::default()
        };
        assert!(
            !off_with_block.runs_ocr_on_embedded_images(),
            "Some(false) must suppress embedded-image OCR even with an `ocr` block"
        );
        assert!(
            !off_with_block.needs_image_data(),
            "and nothing else is asking for the bytes, so they must not be read"
        );

        let on_but_images_opted_out = ExtractionConfig {
            ocr: None,
            ocr_embedded_images: Some(true),
            images: Some(ImageExtractionConfig {
                run_ocr_on_images: false,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(
            !on_but_images_opted_out.runs_ocr_on_embedded_images(),
            "`images.run_ocr_on_images: false` still wins: the two settings are independent"
        );
    }

    /// `disable_ocr: true` is documented as skipping OCR "for all document types" and must
    /// win over `ocr_embedded_images: Some(true)`, the same way it already wins over a plain
    /// `ocr` block elsewhere (`needs_image_processing`'s `ocr_enabled`, `extractors/image.rs`,
    /// `engine/extract_impl.rs`).
    #[test]
    fn disable_ocr_suppresses_embedded_image_ocr_even_when_opted_in() {
        let config = ExtractionConfig {
            ocr: None,
            ocr_embedded_images: Some(true),
            ocr_mode: crate::OcrMode::Disabled,
            ..Default::default()
        };
        assert!(
            !config.runs_ocr_on_embedded_images(),
            "disable_ocr must suppress embedded-image OCR even when explicitly opted in"
        );
        assert!(
            !config.needs_image_data(),
            "and the container must not pay for reading bytes only embedded-image OCR wanted"
        );
    }

    #[test]
    fn classify_below_confidence_outside_the_unit_interval_is_rejected() {
        let build = |threshold: f32| ExtractionConfig {
            image_classification: Some(crate::core::config::ImageClassificationConfig {
                llm: crate::core::config::LlmConfig {
                    model: "openai/gpt-4o-mini".to_string(),
                    ..Default::default()
                },
                labels: crate::core::config::ImageClassificationConfig::default_labels(),
                prompt: None,
                min_image_area: 1_000,
                classify_below_confidence: threshold,
            }),
            ..Default::default()
        };

        for valid in [0.0, 0.7, 1.0] {
            assert!(
                build(valid).validate().is_ok(),
                "{valid} is a valid confidence threshold"
            );
        }

        // A percentage-style mistake must be caught before any image reaches a provider.
        let error = build(70.0)
            .validate()
            .expect_err("70 is not a confidence in [0.0, 1.0]");
        assert!(
            error
                .to_string()
                .contains("image_classification.classify_below_confidence"),
            "the error names the offending field: {error}"
        );
        assert!(
            build(f32::NAN).validate().is_err(),
            "a non-finite threshold is rejected"
        );
    }

    #[test]
    fn image_classification_requests_image_bytes_and_keeps_them_in_the_result() {
        let config = ExtractionConfig {
            image_classification: Some(crate::core::config::ImageClassificationConfig {
                llm: crate::core::config::LlmConfig {
                    model: "openai/gpt-4o-mini".to_string(),
                    ..Default::default()
                },
                labels: crate::core::config::ImageClassificationConfig::default_labels(),
                prompt: None,
                min_image_area: 1_000,
                classify_below_confidence: 0.7,
            }),
            ..Default::default()
        };
        assert!(config.needs_image_data());
        assert!(config.wants_own_bytes_in_result());
    }

    /// `wants_own_bytes_in_result` is deliberately narrower and must not start echoing a
    /// standalone image's bytes back just because the new opt-in turned embedded-image OCR on.
    #[test]
    fn ocr_embedded_images_does_not_widen_wants_own_bytes_in_result() {
        let config = ExtractionConfig {
            ocr: None,
            ocr_embedded_images: Some(true),
            ..Default::default()
        };
        assert!(config.runs_ocr_on_embedded_images());
        assert!(
            !config.wants_own_bytes_in_result(),
            "the narrower predicate must keep its three conditions (extract_images, captioning, qr_codes)"
        );
    }

    /// `deny_unknown_fields` is on, so a config file written before these fields existed must
    /// still deserialize -- and land on the derived behaviour.
    #[test]
    fn a_config_without_the_new_ocr_fields_deserializes_to_the_derived_behaviour() {
        let config: ExtractionConfig =
            serde_json::from_str(r#"{"ocr":{"backend":"tesseract"}}"#).expect("older config must still parse");
        assert_eq!(config.ocr_near_empty_fallback, None);
        assert_eq!(config.ocr_scanned_page_quality_gate, None);
        assert_eq!(config.ocr_embedded_images, None);
        assert!(config.runs_ocr_on_embedded_images());
    }

    /// All three round-trip through the wire format, so a binding can actually set them.
    #[test]
    fn the_new_ocr_fields_round_trip_through_json() {
        let config = ExtractionConfig {
            ocr_near_empty_fallback: Some(true),
            ocr_scanned_page_quality_gate: Some(false),
            ocr_embedded_images: Some(true),
            ..Default::default()
        };
        let json = serde_json::to_string(&config).expect("serialize");
        let round_tripped: ExtractionConfig = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(round_tripped.ocr_near_empty_fallback, Some(true));
        assert_eq!(round_tripped.ocr_scanned_page_quality_gate, Some(false));
        assert_eq!(round_tripped.ocr_embedded_images, Some(true));
    }

    #[test]
    fn validate_rejects_a_multi_byte_csv_delimiter_with_a_helpful_message() {
        let config = ExtractionConfig {
            csv: Some(crate::core::config::CsvConfig {
                delimiter: Some("::".to_string()),
                comment_prefixes: vec![],
            }),
            ..Default::default()
        };
        let err = config
            .validate()
            .expect_err("multi-character delimiter must be rejected");
        assert_eq!(
            err.to_string(),
            "Validation error: Invalid CSV delimiter '::'. Must be exactly one ASCII character (e.g. ',', ';', '\\t', '|')."
        );
    }
}

#[cfg(test)]
mod removed_concurrency_field_tests {
    use super::ExtractionConfig;

    #[test]
    fn a_concurrency_section_is_an_unknown_field() {
        let error = serde_json::from_str::<ExtractionConfig>(r#"{"concurrency":{}}"#)
            .expect_err("thread limits are not part of the extraction configuration");

        assert!(error.to_string().contains("unknown field `concurrency`"), "{error}");
    }
}

#[cfg(test)]
mod child_for_container_tests {
    use super::ExtractionConfig;

    #[test]
    fn should_take_one_nesting_level_from_each_child() {
        let config = ExtractionConfig {
            max_archive_depth: 2,
            ..Default::default()
        };
        let child = config.child_for_container();
        let grandchild = child.child_for_container();

        assert_eq!((child.max_archive_depth, grandchild.max_archive_depth), (1, 0));
        assert_eq!(grandchild.child_for_container().max_archive_depth, 0);
    }

    #[test]
    fn should_share_one_archive_budget_with_every_deeper_level() {
        let child = ExtractionConfig::default().child_for_container();
        let grandchild = child.child_for_container();

        let budget = child.runtime.archive_budget.expect("a container installs a budget");
        let inherited = grandchild.runtime.archive_budget.expect("a nested container keeps it");
        assert!(std::sync::Arc::ptr_eq(&budget, &inherited));
    }
}

#[cfg(all(test, feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
mod archive_image_ocr_override_tests {
    use super::*;

    #[test]
    fn archive_image_ocr_override_preserves_raw_image_options() {
        let mut config = ExtractionConfig {
            ocr: Some(OcrConfig::default()),
            images: Some(ImageExtractionConfig::default()),
            ..Default::default()
        };
        let raw_block = crate::image::dpi::images_block_is_set(config.images.as_ref());
        assert!(config.runs_ocr_on_embedded_images());
        assert!(config.runs_ocr_on_configured_embedded_images());
        config.runtime.archive_member_image_ocr_override = Some(false);
        assert!(!config.runs_ocr_on_embedded_images());
        assert!(config.runs_ocr_on_configured_embedded_images());
        assert!(config.images.as_ref().unwrap().run_ocr_on_images);
        assert_eq!(
            crate::image::dpi::images_block_is_set(config.images.as_ref()),
            raw_block
        );
        config.images.as_mut().unwrap().run_ocr_on_images = false;
        let raw_block = crate::image::dpi::images_block_is_set(config.images.as_ref());
        config.runtime.archive_member_image_ocr_override = Some(true);
        assert!(config.runs_ocr_on_embedded_images());
        assert!(!config.runs_ocr_on_configured_embedded_images());
        assert!(!config.images.as_ref().unwrap().run_ocr_on_images);
        assert_eq!(
            crate::image::dpi::images_block_is_set(config.images.as_ref()),
            raw_block
        );
        assert!(!config.child_for_container().runs_ocr_on_embedded_images());
        config.ocr_embedded_images = Some(false);
        assert!(!config.runs_ocr_on_embedded_images());

        let globally_disabled = ExtractionConfig {
            ocr: Some(OcrConfig::default()),
            ocr_mode: crate::OcrMode::Disabled,
            runtime: crate::core::config::ExtractionRuntime {
                archive_member_image_ocr_override: Some(true),
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(!globally_disabled.runs_ocr_on_embedded_images());
    }
}
