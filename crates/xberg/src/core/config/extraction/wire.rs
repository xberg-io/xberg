//! Deserialization shapes for [`ExtractionConfig`], [`FileExtractionConfig`] and
//! [`ImageExtractionConfig`].
//!
//! The four 1.x OCR switches (`force_ocr`, `force_ocr_pages`, `disable_ocr`, `ocr_strategy`)
//! fold into one `ocr_mode`, which serde's field attributes cannot express, so both configs
//! deserialize through these mirrors. Image configs also keep reading the removed 1.x
//! `include_data_base64` switch as an ignored key. Adding a field to a config without adding
//! it here fails to compile: the conversions below name every field.

use serde::Deserialize;

use super::super::acceleration::AccelerationConfig;
use super::super::content_filter::ContentFilterConfig;
use super::super::formats::{JupyterCellRendering, OutputFormat};
#[allow(deprecated)]
use super::super::ocr::OcrStrategy;
use super::super::ocr::{OcrConfig, OcrMode};
use super::super::page::PageConfig;
use super::super::processing::{ChunkingConfig, PostProcessorConfig};
use super::core::{ExtractionConfig, default_true};
use super::file_config::{FileExtractionConfig, LegacyOcrSwitches};
use super::ocr_switches::OcrSwitches;
#[cfg(feature = "svg")]
use super::types::SvgOptions;
use super::types::{
    ImageExtractionConfig, ImageOutputFormat, LanguageDetectionConfig, MimeDetectionPolicy, TextLayerImagePolicy,
    TokenReductionOptions, UrlExtractionConfig,
};
use crate::{Result, XbergError};

/// Deserialization shape for [`ImageExtractionConfig`].
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ImageExtractionConfigWire {
    #[serde(default = "default_true")]
    extract_images: bool,
    #[serde(default)]
    target_dpi: Option<i32>,
    #[serde(default)]
    max_image_dimension: Option<u32>,
    #[serde(default = "default_true")]
    inject_placeholders: bool,
    #[serde(default)]
    auto_adjust_dpi: Option<bool>,
    #[serde(default)]
    min_dpi: Option<i32>,
    #[serde(default)]
    max_dpi: Option<i32>,
    #[serde(default)]
    max_images_per_page: Option<u32>,
    #[serde(default)]
    classify: bool,
    #[serde(default)]
    include_page_rasters: bool,
    #[serde(default = "default_true")]
    run_ocr_on_images: bool,
    #[serde(default)]
    ocr_text_only: bool,
    #[serde(default = "default_true")]
    append_ocr_text: bool,
    #[serde(default)]
    output_format: ImageOutputFormat,
    #[cfg(feature = "svg")]
    #[serde(default)]
    svg: SvgOptions,
    #[serde(default)]
    text_layer_image_policy: TextLayerImagePolicy,
    #[serde(default)]
    text_layer_max_image_dimension: Option<u32>,
    #[serde(default)]
    archive_member_image_ocr: std::collections::HashMap<String, bool>,
    #[serde(default, rename = "include_data_base64")]
    _legacy_include_data_base64: Option<bool>,
}

impl TryFrom<ImageExtractionConfigWire> for ImageExtractionConfig {
    type Error = XbergError;

    fn try_from(wire: ImageExtractionConfigWire) -> Result<Self> {
        Ok(Self {
            extract_images: wire.extract_images,
            target_dpi: wire.target_dpi,
            max_image_dimension: wire.max_image_dimension,
            inject_placeholders: wire.inject_placeholders,
            auto_adjust_dpi: wire.auto_adjust_dpi,
            min_dpi: wire.min_dpi,
            max_dpi: wire.max_dpi,
            max_images_per_page: wire.max_images_per_page,
            classify: wire.classify,
            include_page_rasters: wire.include_page_rasters,
            run_ocr_on_images: wire.run_ocr_on_images,
            ocr_text_only: wire.ocr_text_only,
            append_ocr_text: wire.append_ocr_text,
            output_format: wire.output_format,
            #[cfg(feature = "svg")]
            svg: wire.svg,
            text_layer_image_policy: wire.text_layer_image_policy,
            text_layer_max_image_dimension: wire.text_layer_max_image_dimension,
            archive_member_image_ocr: super::types::normalize_archive_image_ocr_rules(&wire.archive_member_image_ocr)?,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ExtractionConfigWire {
    #[serde(default)]
    pub(super) mime_detection_policy: MimeDetectionPolicy,
    #[serde(default)]
    pub(super) use_cache: bool,
    #[serde(default = "default_true")]
    pub(super) enable_quality_processing: bool,
    #[serde(default)]
    pub(super) ocr: Option<OcrConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) tessdata_model: Option<super::super::ocr::TessdataModel>,
    #[serde(default)]
    pub(super) ocr_near_empty_fallback: Option<bool>,
    #[serde(default)]
    pub(super) ocr_scanned_page_quality_gate: Option<bool>,
    #[serde(default)]
    pub(super) ocr_embedded_images: Option<bool>,
    #[serde(default)]
    pub(super) chunking: Option<ChunkingConfig>,
    #[serde(default)]
    pub(super) content_filter: Option<ContentFilterConfig>,
    #[serde(default)]
    pub(super) images: Option<ImageExtractionConfig>,
    #[serde(default)]
    pub(super) pdf_options: Option<super::super::pdf::PdfConfig>,
    #[serde(default)]
    pub(super) token_reduction: Option<TokenReductionOptions>,
    #[serde(default)]
    pub(super) language_detection: Option<LanguageDetectionConfig>,
    #[serde(default)]
    pub(super) pages: Option<PageConfig>,
    #[serde(default)]
    pub(super) keywords: Option<crate::core::config::KeywordConfig>,
    #[serde(default)]
    pub(super) postprocessor: Option<PostProcessorConfig>,
    #[cfg(feature = "html")]
    #[serde(default)]
    pub(super) html_options: Option<html_to_markdown_rs::ConversionOptions>,
    #[serde(default)]
    pub(super) html_output: Option<crate::core::config::html_output::HtmlOutputConfig>,
    #[serde(
        default = "ExtractionConfig::default_extraction_timeout",
        deserialize_with = "crate::core::config::timeout::null_as::<600, _>"
    )]
    pub(super) extraction_timeout_secs: u64,
    #[serde(default)]
    pub(super) max_concurrent_extractions: Option<usize>,
    #[serde(default)]
    pub(super) result_format: crate::types::ResultFormat,
    #[serde(default)]
    pub(super) security_limits: Option<crate::security::SecurityLimits>,
    #[serde(default = "ExtractionConfig::default_max_embedded_file_bytes")]
    pub(super) max_embedded_file_bytes: Option<u64>,
    #[serde(default)]
    pub(super) output_format: OutputFormat,
    #[serde(default = "default_true")]
    pub(super) escape_markdown: bool,
    #[serde(default)]
    pub(super) table_anchors: bool,
    #[serde(default)]
    pub(super) jupyter_cell_rendering: JupyterCellRendering,
    #[serde(default = "default_true")]
    pub(super) apply_notebook_cell_tags: bool,
    #[serde(default)]
    pub(super) layout: Option<super::super::layout::LayoutDetectionConfig>,
    #[serde(default)]
    pub(super) transcription: Option<super::super::transcription::TranscriptionConfig>,
    #[serde(default)]
    pub(super) use_layout_for_markdown: bool,
    #[serde(default)]
    pub(super) include_document_structure: bool,
    #[serde(default)]
    pub(super) strict_parse: bool,
    #[serde(default)]
    pub(super) acceleration: Option<AccelerationConfig>,
    #[serde(default)]
    pub(super) cache_namespace: Option<String>,
    #[serde(default)]
    pub(super) cache_ttl_secs: Option<u64>,
    #[serde(default)]
    pub(super) email: Option<super::super::email::EmailConfig>,
    #[serde(default)]
    pub(super) csv: Option<super::super::csv::CsvConfig>,
    #[serde(default)]
    pub(super) geojson: Option<super::super::geojson::GeoJsonExtractionConfig>,
    #[serde(default)]
    pub(super) url: UrlExtractionConfig,
    #[serde(default = "ExtractionConfig::default_archive_depth")]
    pub(super) max_archive_depth: usize,
    #[serde(default)]
    pub(super) tree_sitter: Option<super::super::tree_sitter::TreeSitterConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) structured_extraction: Option<super::super::llm::StructuredExtractionConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) ner: Option<super::super::ner::NerConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) redaction: Option<super::super::redaction::RedactionConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) summarization: Option<super::super::summarization::SummarizationConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) translation: Option<super::super::translation::TranslationConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) page_classification: Option<super::super::classification::PageClassificationConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) chunk_classification: Option<super::super::chunk_classification::ChunkClassificationConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) captioning: Option<super::super::captioning::CaptioningConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) image_classification: Option<super::super::image_classification::ImageClassificationConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) qr_codes: Option<bool>,
    #[serde(default)]
    pub(super) spreadsheet_options: Option<super::types::SpreadsheetConfig>,
    #[serde(default)]
    pub(super) allow_raw_html: bool,
    #[serde(default)]
    pub(super) ocr_mode: Option<OcrMode>,
    #[serde(default)]
    pub(super) force_ocr: Option<bool>,
    #[serde(default)]
    pub(super) ocr_strategy: Option<OcrStrategy>,
    #[serde(default)]
    pub(super) force_ocr_pages: Option<Vec<u32>>,
    #[serde(default)]
    pub(super) disable_ocr: Option<bool>,
    #[serde(default)]
    pub(super) ocr_switches: Option<OcrSwitches>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FileExtractionConfigWire {
    pub(super) mime_detection_policy: Option<MimeDetectionPolicy>,
    pub(super) enable_quality_processing: Option<bool>,
    pub(super) ocr: Option<OcrConfig>,
    pub(super) chunking: Option<ChunkingConfig>,
    pub(super) content_filter: Option<super::super::content_filter::ContentFilterConfig>,
    pub(super) images: Option<ImageExtractionConfig>,
    pub(super) pdf_options: Option<super::super::pdf::PdfConfig>,
    pub(super) token_reduction: Option<TokenReductionOptions>,
    pub(super) language_detection: Option<LanguageDetectionConfig>,
    pub(super) pages: Option<PageConfig>,
    pub(super) keywords: Option<crate::core::config::KeywordConfig>,
    pub(super) postprocessor: Option<PostProcessorConfig>,
    #[cfg(feature = "html")]
    pub(super) html_options: Option<html_to_markdown_rs::ConversionOptions>,
    pub(super) html_output: Option<super::super::html_output::HtmlOutputConfig>,
    pub(super) result_format: Option<crate::types::ResultFormat>,
    pub(super) output_format: Option<OutputFormat>,
    pub(super) include_document_structure: Option<bool>,
    pub(super) strict_parse: Option<bool>,
    pub(super) layout: Option<super::super::layout::LayoutDetectionConfig>,
    pub(super) transcription: Option<super::super::transcription::TranscriptionConfig>,
    pub(super) extraction_timeout_secs: Option<u64>,
    pub(super) tree_sitter: Option<super::super::tree_sitter::TreeSitterConfig>,
    pub(super) structured_extraction: Option<super::super::llm::StructuredExtractionConfig>,
    pub(super) url: Option<UrlExtractionConfig>,
    pub(super) ner: Option<super::super::ner::NerConfig>,
    pub(super) redaction: Option<super::super::redaction::RedactionConfig>,
    pub(super) summarization: Option<super::super::summarization::SummarizationConfig>,
    pub(super) translation: Option<super::super::translation::TranslationConfig>,
    pub(super) page_classification: Option<super::super::classification::PageClassificationConfig>,
    pub(super) chunk_classification: Option<super::super::chunk_classification::ChunkClassificationConfig>,
    pub(super) captioning: Option<super::super::captioning::CaptioningConfig>,
    pub(super) qr_codes: Option<bool>,
    pub(super) spreadsheet_options: Option<super::types::SpreadsheetConfig>,
    pub(super) image_classification: Option<super::super::image_classification::ImageClassificationConfig>,
    pub(super) ocr_near_empty_fallback: Option<bool>,
    pub(super) ocr_scanned_page_quality_gate: Option<bool>,
    pub(super) ocr_embedded_images: Option<bool>,
    pub(super) escape_markdown: Option<bool>,
    pub(super) table_anchors: Option<bool>,
    pub(super) jupyter_cell_rendering: Option<JupyterCellRendering>,
    pub(super) apply_notebook_cell_tags: Option<bool>,
    pub(super) email: Option<super::super::email::EmailConfig>,
    pub(super) csv: Option<super::super::csv::CsvConfig>,
    pub(super) geojson: Option<super::super::geojson::GeoJsonExtractionConfig>,
    #[serde(default)]
    pub(super) ocr_mode: Option<OcrMode>,
    #[serde(default)]
    pub(super) force_ocr: Option<bool>,
    #[serde(default)]
    pub(super) ocr_strategy: Option<OcrStrategy>,
    #[serde(default)]
    pub(super) force_ocr_pages: Option<Vec<u32>>,
    #[serde(default)]
    pub(super) disable_ocr: Option<bool>,
}

/// Fold an explicit `ocr_mode` or the 1.x switches into one mode; naming both is an error.
#[allow(deprecated)]
fn resolve_ocr_mode(mode: Option<OcrMode>, legacy: LegacyOcrSwitches) -> Result<(OcrMode, Option<OcrSwitches>)> {
    let keys = legacy_keys(
        legacy.force_ocr.is_some(),
        legacy.ocr_strategy.is_some(),
        legacy.force_ocr_pages.is_some(),
        legacy.disable_ocr.is_some(),
    );
    match mode {
        Some(mode) if keys.is_empty() => Ok((mode, None)),
        Some(_) => Err(both_named(&keys)),
        None => {
            legacy.validate()?;
            let mut config = ExtractionConfig::default();
            config.set_ocr_switches(legacy.overlay_onto(OcrSwitches::default()));
            Ok((config.ocr_mode, config.ocr_switches))
        }
    }
}

fn legacy_keys(force_ocr: bool, ocr_strategy: bool, force_ocr_pages: bool, disable_ocr: bool) -> Vec<&'static str> {
    [
        (force_ocr, "force_ocr"),
        (ocr_strategy, "ocr_strategy"),
        (force_ocr_pages, "force_ocr_pages"),
        (disable_ocr, "disable_ocr"),
    ]
    .into_iter()
    .filter_map(|(present, key)| present.then_some(key))
    .collect()
}

fn both_named(legacy: &[&str]) -> XbergError {
    XbergError::validation(format!(
        "`ocr_mode` cannot be combined with the 1.x OCR switches ({}); use `ocr_mode` alone",
        legacy.join(", ")
    ))
}

/// The switches to keep: those derived from 1.x keys, else stored ones that still select `mode`.
fn checked_switches(
    derived: Option<OcrSwitches>,
    stored: Option<OcrSwitches>,
    mode: &OcrMode,
) -> Result<Option<OcrSwitches>> {
    match (derived, stored) {
        (Some(derived), _) => Ok(Some(derived)),
        (None, Some(stored)) if stored.mode() == *mode => Ok(Some(stored)),
        (None, Some(_)) => Err(XbergError::validation(
            "`ocr_switches` is internal state and must select the same mode as `ocr_mode`; use `ocr_mode` alone",
        )),
        (None, None) => Ok(None),
    }
}

impl TryFrom<ExtractionConfigWire> for ExtractionConfig {
    type Error = XbergError;

    #[allow(deprecated)]
    fn try_from(w: ExtractionConfigWire) -> Result<Self> {
        let (ocr_mode, ocr_switches) = resolve_ocr_mode(
            w.ocr_mode,
            LegacyOcrSwitches {
                force_ocr: w.force_ocr,
                ocr_strategy: w.ocr_strategy,
                force_ocr_pages: w.force_ocr_pages,
                disable_ocr: w.disable_ocr,
            },
        )?;
        let ocr_switches = checked_switches(ocr_switches, w.ocr_switches, &ocr_mode)?;
        Ok(Self {
            mime_detection_policy: w.mime_detection_policy,
            use_cache: w.use_cache,
            enable_quality_processing: w.enable_quality_processing,
            ocr: w.ocr,
            tessdata_model: w.tessdata_model,
            ocr_near_empty_fallback: w.ocr_near_empty_fallback,
            ocr_scanned_page_quality_gate: w.ocr_scanned_page_quality_gate,
            ocr_embedded_images: w.ocr_embedded_images,
            chunking: w.chunking,
            content_filter: w.content_filter,
            images: w.images,
            pdf_options: w.pdf_options,
            token_reduction: w.token_reduction,
            language_detection: w.language_detection,
            pages: w.pages,
            keywords: w.keywords,
            postprocessor: w.postprocessor,
            #[cfg(feature = "html")]
            html_options: w.html_options,
            html_output: w.html_output,
            extraction_timeout_secs: w.extraction_timeout_secs,
            max_concurrent_extractions: w.max_concurrent_extractions,
            result_format: w.result_format,
            security_limits: w.security_limits,
            max_embedded_file_bytes: w.max_embedded_file_bytes,
            output_format: w.output_format,
            escape_markdown: w.escape_markdown,
            table_anchors: w.table_anchors,
            jupyter_cell_rendering: w.jupyter_cell_rendering,
            apply_notebook_cell_tags: w.apply_notebook_cell_tags,
            layout: w.layout,
            transcription: w.transcription,
            use_layout_for_markdown: w.use_layout_for_markdown,
            include_document_structure: w.include_document_structure,
            strict_parse: w.strict_parse,
            acceleration: w.acceleration,
            cache_namespace: w.cache_namespace,
            cache_ttl_secs: w.cache_ttl_secs,
            email: w.email,
            csv: w.csv,
            geojson: w.geojson,
            url: w.url,
            max_archive_depth: w.max_archive_depth,
            tree_sitter: w.tree_sitter,
            structured_extraction: w.structured_extraction,
            ner: w.ner,
            redaction: w.redaction,
            summarization: w.summarization,
            translation: w.translation,
            page_classification: w.page_classification,
            chunk_classification: w.chunk_classification,
            captioning: w.captioning,
            image_classification: w.image_classification,
            qr_codes: w.qr_codes,
            spreadsheet_options: w.spreadsheet_options,
            allow_raw_html: w.allow_raw_html,
            ocr_mode,
            ocr_switches,
            runtime: super::runtime::ExtractionRuntime::default(),
        })
    }
}

impl TryFrom<FileExtractionConfigWire> for FileExtractionConfig {
    type Error = XbergError;

    #[allow(deprecated)]
    fn try_from(w: FileExtractionConfigWire) -> Result<Self> {
        let legacy = legacy_keys(
            w.force_ocr.is_some(),
            w.ocr_strategy.is_some(),
            w.force_ocr_pages.is_some(),
            w.disable_ocr.is_some(),
        );
        if w.ocr_mode.is_some() && !legacy.is_empty() {
            return Err(both_named(&legacy));
        }
        let legacy_ocr_switches = (!legacy.is_empty()).then(|| LegacyOcrSwitches {
            force_ocr: w.force_ocr,
            ocr_strategy: w.ocr_strategy.clone(),
            force_ocr_pages: w.force_ocr_pages.clone(),
            disable_ocr: w.disable_ocr,
        });
        if let Some(switches) = &legacy_ocr_switches {
            switches.validate()?;
        }
        let ocr_mode = w.ocr_mode;
        Ok(Self {
            mime_detection_policy: w.mime_detection_policy,
            enable_quality_processing: w.enable_quality_processing,
            ocr: w.ocr,
            chunking: w.chunking,
            content_filter: w.content_filter,
            images: w.images,
            pdf_options: w.pdf_options,
            token_reduction: w.token_reduction,
            language_detection: w.language_detection,
            pages: w.pages,
            keywords: w.keywords,
            postprocessor: w.postprocessor,
            #[cfg(feature = "html")]
            html_options: w.html_options,
            html_output: w.html_output,
            result_format: w.result_format,
            output_format: w.output_format,
            include_document_structure: w.include_document_structure,
            strict_parse: w.strict_parse,
            layout: w.layout,
            transcription: w.transcription,
            extraction_timeout_secs: w.extraction_timeout_secs,
            tree_sitter: w.tree_sitter,
            structured_extraction: w.structured_extraction,
            url: w.url,
            ner: w.ner,
            redaction: w.redaction,
            summarization: w.summarization,
            translation: w.translation,
            page_classification: w.page_classification,
            chunk_classification: w.chunk_classification,
            captioning: w.captioning,
            qr_codes: w.qr_codes,
            spreadsheet_options: w.spreadsheet_options,
            image_classification: w.image_classification,
            ocr_near_empty_fallback: w.ocr_near_empty_fallback,
            ocr_scanned_page_quality_gate: w.ocr_scanned_page_quality_gate,
            ocr_embedded_images: w.ocr_embedded_images,
            escape_markdown: w.escape_markdown,
            table_anchors: w.table_anchors,
            jupyter_cell_rendering: w.jupyter_cell_rendering,
            apply_notebook_cell_tags: w.apply_notebook_cell_tags,
            email: w.email,
            csv: w.csv,
            geojson: w.geojson,
            ocr_mode,
            legacy_ocr_switches,
        })
    }
}
