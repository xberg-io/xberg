//! Per-file extraction configuration overrides for batch processing.
//!
//! This module contains [`FileExtractionConfig`], a subset of [`super::ExtractionConfig`]
//! where every field is optional. When used with batch extraction functions, each file
//! can specify overrides that are merged with the batch-level default config.
//!
//! Fields that are batch-level concerns (caching, acceleration, security)
//! are intentionally excluded and can only be set on the batch-level [`super::ExtractionConfig`].

use serde::{Deserialize, Serialize};

use super::super::formats::{JupyterCellRendering, OutputFormat};
#[allow(deprecated)]
use super::super::ocr::OcrStrategy;
use super::super::ocr::{OcrConfig, OcrMode};
use super::super::page::PageConfig;
use super::super::processing::{ChunkingConfig, PostProcessorConfig};
use super::ocr_switches::OcrSwitches;
use super::types::{
    ImageExtractionConfig, LanguageDetectionConfig, MimeDetectionPolicy, TokenReductionOptions, UrlExtractionConfig,
};

/// The 1.x per-file OCR switches, each overriding only itself when applied to a batch mode.
#[doc(hidden)]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[allow(deprecated)]
pub struct LegacyOcrSwitches {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub force_ocr: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ocr_strategy: Option<OcrStrategy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub force_ocr_pages: Option<Vec<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disable_ocr: Option<bool>,
}

#[allow(deprecated)]
impl LegacyOcrSwitches {
    /// Reject switches that contradict each other on their own (1.x rejected the same pairs).
    pub(crate) fn validate(&self) -> crate::Result<()> {
        OcrMode::from_switches(
            self.force_ocr.unwrap_or(false),
            self.force_ocr_pages.clone(),
            self.disable_ocr.unwrap_or(false),
            self.ocr_strategy.clone().unwrap_or_default(),
        )
        .map(drop)
    }

    /// Overlay these switches on the batch switches, field by field as 1.x applied them. A
    /// contradiction across the two layers survives, so extraction rejects it as 1.x did.
    pub(crate) fn overlay_onto(&self, mut switches: OcrSwitches) -> OcrSwitches {
        if let Some(value) = self.force_ocr {
            switches.force_ocr = value;
        }
        if let Some(value) = &self.force_ocr_pages {
            switches.force_ocr_pages = Some(value.clone());
        }
        if let Some(value) = self.disable_ocr {
            switches.disable_ocr = value;
        }
        if let Some(value) = &self.ocr_strategy {
            switches.ocr_strategy = value.clone();
        }
        switches
    }
}

/// Per-file extraction configuration overrides for batch processing.
///
/// All fields are `Option<T>` — `None` means "use the batch-level default."
/// This type is used by [`crate::ExtractInput::config`] and [`crate::extract_batch`]
/// to allow heterogeneous extraction settings within a single batch.
///
/// A section set on this typed value replaces the batch section whole. A per-input override given
/// as JSON (REST API, MCP, CLI `--file-configs`) is merged over the batch section, so it keeps the
/// fields it does not name, and a `null` section inherits the batch one.
///
/// # Excluded Fields
///
/// The following [`super::ExtractionConfig`] fields are intentionally absent and
/// cannot be overridden per file:
/// - `max_concurrent_extractions` — controls batch parallelism
/// - `use_cache` — global caching policy
/// - `cache_namespace`, `cache_ttl_secs` — cache scope
/// - `acceleration` — shared ONNX execution provider
/// - `security_limits` — global archive security policy
/// - `max_embedded_file_bytes`, `max_archive_depth` — resource limits
/// - `tessdata_model` — one Tesseract model set serves the whole request
/// - `use_layout_for_markdown` — set on [`crate::ExtractInput`]
/// - `ocr_switches` and per-call runtime state
///
/// # Example
///
/// ```rust
/// use xberg::FileExtractionConfig;
///
/// // Override just OCR forcing for a specific file
/// let config = FileExtractionConfig {
///     ocr_mode: Some(xberg::OcrMode::Force),
///     ..Default::default()
/// };
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(try_from = "super::wire::FileExtractionConfigWire")]
pub struct FileExtractionConfig {
    /// ~keep: Override MIME inference policy for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "alef-meta", alef(since = "1.1.0"))]
    pub mime_detection_policy: Option<MimeDetectionPolicy>,

    /// Override quality post-processing for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable_quality_processing: Option<bool>,

    /// Override OCR configuration for this file (None in the Option = use batch default).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ocr: Option<OcrConfig>,

    /// Override the OCR mode for this file (`None` inherits the batch mode whole).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ocr_mode: Option<OcrMode>,

    /// The 1.x per-file OCR switches as received, folded onto the batch mode when the
    /// override is applied so each switch still overrides only itself. Internal state; use
    /// [`Self::ocr_mode`].
    #[doc(hidden)]
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(alef, alef(skip))]
    pub legacy_ocr_switches: Option<LegacyOcrSwitches>,

    /// Override chunking configuration for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chunking: Option<ChunkingConfig>,

    /// Override content filtering configuration for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_filter: Option<super::super::content_filter::ContentFilterConfig>,

    /// Override image extraction configuration for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<ImageExtractionConfig>,

    /// Override PDF options for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdf_options: Option<super::super::pdf::PdfConfig>,

    /// Override token reduction for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_reduction: Option<TokenReductionOptions>,

    /// Override language detection for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language_detection: Option<LanguageDetectionConfig>,

    /// Override page extraction for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pages: Option<PageConfig>,

    /// Override keyword extraction for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keywords: Option<crate::core::config::KeywordConfig>,

    /// Override post-processor for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub postprocessor: Option<PostProcessorConfig>,

    /// Override HTML conversion options for this file.
    #[cfg(feature = "html")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub html_options: Option<html_to_markdown_rs::ConversionOptions>,

    /// Override styled HTML output configuration for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub html_output: Option<super::super::html_output::HtmlOutputConfig>,

    /// Override result format for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_format: Option<crate::types::ResultFormat>,

    /// Override output content format for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_format: Option<OutputFormat>,

    /// Override document structure output for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_document_structure: Option<bool>,

    /// Override strict parsing for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strict_parse: Option<bool>,

    /// Override layout detection for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<super::super::layout::LayoutDetectionConfig>,

    /// Transcription configuration (see ExtractionConfig for docs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcription: Option<super::super::transcription::TranscriptionConfig>,

    /// Override per-file extraction timeout in seconds.
    ///
    /// When set, the extraction for this file will be canceled after the
    /// specified duration. A timed-out file produces an error result without
    /// affecting other files in the batch. `0` means no limit; unset keeps the batch value.
    /// A REST or MCP request cannot raise or remove the server's limit this way.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extraction_timeout_secs: Option<u64>,

    /// Override tree-sitter configuration for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tree_sitter: Option<super::super::tree_sitter::TreeSitterConfig>,

    /// Override structured extraction configuration for this file.
    ///
    /// When set, enables LLM-based structured extraction with a JSON schema
    /// for this specific file. The extracted content is sent to a VLM/LLM
    /// and the response is parsed according to the provided schema.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured_extraction: Option<super::super::llm::StructuredExtractionConfig>,

    /// Override URL ingestion and crawl configuration for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<UrlExtractionConfig>,

    /// Override named-entity recognition configuration for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ner: Option<super::super::ner::NerConfig>,

    /// Override redaction configuration for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redaction: Option<super::super::redaction::RedactionConfig>,

    /// Override summarization configuration for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summarization: Option<super::super::summarization::SummarizationConfig>,

    /// Override translation configuration for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translation: Option<super::super::translation::TranslationConfig>,

    /// Override per-page classification configuration for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_classification: Option<super::super::classification::PageClassificationConfig>,

    /// Override per-chunk classification configuration for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chunk_classification: Option<super::super::chunk_classification::ChunkClassificationConfig>,

    /// Override VLM captioning configuration for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub captioning: Option<super::super::captioning::CaptioningConfig>,

    /// Override QR-code detection for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qr_codes: Option<bool>,

    /// Override spreadsheet options for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spreadsheet_options: Option<super::types::SpreadsheetConfig>,

    // Append new fields below: generated bindings build positional constructors in field
    // order, so inserting a field higher up would shift every later argument.
    /// Override model-backed image classification for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_classification: Option<super::super::image_classification::ImageClassificationConfig>,

    /// Override the near-empty native text OCR fallback for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ocr_near_empty_fallback: Option<bool>,

    /// Override the scanned-page text-quality gate for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ocr_scanned_page_quality_gate: Option<bool>,

    /// Override OCR of embedded images for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ocr_embedded_images: Option<bool>,

    /// Override Markdown prose escaping for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub escape_markdown: Option<bool>,

    /// Override table anchor markers for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_anchors: Option<bool>,

    /// Override Jupyter code cell rendering for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jupyter_cell_rendering: Option<JupyterCellRendering>,

    /// Override Jupyter cell visibility tags for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apply_notebook_cell_tags: Option<bool>,

    /// Override email extraction options for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<super::super::email::EmailConfig>,

    /// Override CSV/TSV extraction options for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub csv: Option<super::super::csv::CsvConfig>,

    /// Override GeoJSON extraction options for this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub geojson: Option<super::super::geojson::GeoJsonExtractionConfig>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::ExtractionConfig;

    const EXCLUDED: &[&str] = &[
        "max_concurrent_extractions",
        "use_cache",
        "cache_namespace",
        "cache_ttl_secs",
        "acceleration",
        "security_limits",
        "max_embedded_file_bytes",
        "max_archive_depth",
        "tessdata_model",
        "use_layout_for_markdown",
        "ocr_switches",
        "runtime",
        "allow_raw_html",
    ];

    /// The public field names of `name`, read from the source so that fields compiled out of
    /// this build are still compared.
    fn public_fields<'a>(source: &'a str, name: &str) -> std::collections::BTreeSet<&'a str> {
        let header = format!("pub struct {name} {{");
        source
            .lines()
            .skip_while(|line| *line != header)
            .skip(1)
            .take_while(|line| *line != "}")
            .filter_map(|line| line.strip_prefix("    pub ")?.split_once(':'))
            .map(|(field, _)| field)
            .collect()
    }

    #[test]
    fn every_extraction_field_is_overridable_or_listed_as_excluded() {
        let extraction = public_fields(include_str!("core.rs"), "ExtractionConfig");
        let file = public_fields(include_str!("file_config.rs"), "FileExtractionConfig");
        assert!(extraction.len() > 50, "parsed only {}", extraction.len());

        let missing: Vec<&str> = extraction
            .iter()
            .filter(|field| !file.contains(*field) && !EXCLUDED.contains(*field))
            .copied()
            .collect();
        assert_eq!(missing, Vec::<&str>::new());

        let stale: Vec<&str> = EXCLUDED
            .iter()
            .filter(|field| !extraction.contains(*field) || file.contains(*field))
            .copied()
            .collect();
        assert_eq!(stale, Vec::<&str>::new());
    }

    #[test]
    fn a_json_override_of_each_added_field_reaches_the_merged_config() {
        let overrides: FileExtractionConfig = serde_json::from_value(serde_json::json!({
            "image_classification": {"llm": {"model": "openai/gpt-4o-mini"}},
            "ocr_near_empty_fallback": true,
            "ocr_scanned_page_quality_gate": false,
            "ocr_embedded_images": true,
            "escape_markdown": false,
            "table_anchors": true,
            "jupyter_cell_rendering": "source",
            "apply_notebook_cell_tags": false,
            "email": {"msg_fallback_codepage": 1251},
            "csv": {"delimiter": ";"},
            "geojson": {"include_full_coordinates": true}
        }))
        .unwrap();

        let merged = ExtractionConfig::default().with_file_overrides(&overrides);

        assert_eq!(
            merged.image_classification.map(|config| config.llm.model),
            Some("openai/gpt-4o-mini".to_string())
        );
        assert_eq!(merged.ocr_near_empty_fallback, Some(true));
        assert_eq!(merged.ocr_scanned_page_quality_gate, Some(false));
        assert_eq!(merged.ocr_embedded_images, Some(true));
        assert!(!merged.escape_markdown);
        assert!(merged.table_anchors);
        assert_eq!(merged.jupyter_cell_rendering, JupyterCellRendering::Source);
        assert!(!merged.apply_notebook_cell_tags);
        assert_eq!(merged.email.and_then(|config| config.msg_fallback_codepage), Some(1251));
        assert_eq!(merged.csv.and_then(|config| config.delimiter), Some(";".to_string()));
        assert_eq!(merged.geojson.map(|config| config.include_full_coordinates), Some(true));
    }

    #[test]
    fn an_unset_override_keeps_the_base_value() {
        let base = ExtractionConfig {
            escape_markdown: false,
            ocr_embedded_images: Some(false),
            ..Default::default()
        };

        let merged = base.with_file_overrides(&FileExtractionConfig::default());

        assert!(!merged.escape_markdown);
        assert_eq!(merged.ocr_embedded_images, Some(false));
    }
}
