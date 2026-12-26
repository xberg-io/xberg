//! Deserialization shapes for [`OcrConfig`] and [`OcrPipelineStage`].
//!
//! The 1.x keys `paddle_ocr_config` and `tesseract_config.preprocessing` fold into
//! `paddle_ocr_settings` and `preprocessing`, which serde's field attributes cannot express, so
//! both types deserialize through these mirrors. Adding a field
//! to either type without adding it here fails to compile: the conversions name every field.

use std::path::PathBuf;

use serde::Deserialize;
use serde_json::Value;

use super::super::formats::OutputFormat;
use super::super::llm::LlmConfig;
use super::{
    OcrConfig, OcrPipelineConfig, OcrPipelineStage, OcrQualityThresholds, TessdataModel, VlmFallbackPolicy,
    default_eng, default_image_paddle_fallback, default_ocr_enabled, default_priority, default_tesseract_backend,
    deserialize_languages, deserialize_optional_languages,
};
use crate::error::XbergError;
use crate::paddle_ocr::PaddleOcrConfig;
use crate::plugins::registry::{TESSERACT, canonical_builtin_name};
use crate::types::{ImagePreprocessingConfig, OcrElementConfig, TesseractConfig};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OcrPipelineStageWire {
    backend: String,
    #[serde(default = "default_priority")]
    priority: u32,
    #[serde(default, deserialize_with = "deserialize_optional_languages")]
    language: Option<Vec<String>>,
    tesseract_config: Option<Value>,
    preprocessing: Option<ImagePreprocessingConfig>,
    paddle_ocr_settings: Option<PaddleOcrConfig>,
    paddle_ocr_config: Option<Value>,
    vlm_config: Option<LlmConfig>,
    backend_options: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OcrConfigWire {
    #[serde(default = "default_ocr_enabled")]
    enabled: bool,
    #[serde(default = "default_tesseract_backend")]
    backend: String,
    #[serde(default = "default_eng", deserialize_with = "deserialize_languages")]
    language: Vec<String>,
    tesseract_config: Option<Value>,
    preprocessing: Option<ImagePreprocessingConfig>,
    output_format: Option<OutputFormat>,
    paddle_ocr_settings: Option<PaddleOcrConfig>,
    paddle_ocr_config: Option<Value>,
    backend_options: Option<Value>,
    element_config: Option<OcrElementConfig>,
    quality_thresholds: Option<OcrQualityThresholds>,
    pipeline: Option<OcrPipelineConfig>,
    auto_rotate: Option<bool>,
    #[serde(default)]
    vlm_fallback: VlmFallbackPolicy,
    vlm_escalation_max_pages: Option<usize>,
    vlm_config: Option<LlmConfig>,
    vlm_prompt: Option<String>,
    tessdata_path: Option<PathBuf>,
    tessdata_model: Option<TessdataModel>,
    #[serde(default)]
    numeric_repair: bool,
    #[serde(default = "default_image_paddle_fallback")]
    image_paddle_fallback: bool,
}

/// `paddle_ocr_settings`, or the 1.x `paddle_ocr_config` value when the new key is absent.
///
/// As in 1.x, the old value is not even parsed when the new key is set, and it accepts camelCase
/// and unknown keys, which the new key rejects.
fn paddle_settings(
    settings: Option<PaddleOcrConfig>,
    legacy: Option<Value>,
) -> Result<Option<PaddleOcrConfig>, XbergError> {
    match (settings, legacy) {
        (None, Some(legacy)) => PaddleOcrConfig::from_legacy_value(&legacy)
            .map(Some)
            .map_err(|error| XbergError::validation(format!("Failed to deserialize paddle_ocr_config: {error}"))),
        (settings, _) => Ok(settings),
    }
}

/// The `tesseract_config` and `preprocessing` of one OCR section, with the 1.x
/// `tesseract_config.preprocessing` block folded in.
struct TesseractSection {
    tesseract_config: Option<TesseractConfig>,
    preprocessing: Option<ImagePreprocessingConfig>,
    /// The 1.x block asked for rotation, which is `OcrConfig::auto_rotate` now.
    legacy_auto_rotate: bool,
}

/// `preprocessing`, or the 1.x `tesseract_config.preprocessing` block when the new key is absent.
/// As with the other 1.x keys, the old block is not even parsed when the new key is set.
fn tesseract_section(
    tesseract_config: Option<Value>,
    preprocessing: Option<ImagePreprocessingConfig>,
) -> Result<TesseractSection, XbergError> {
    let invalid = |error: serde_json::Error| XbergError::validation(format!("Invalid tesseract_config: {error}"));
    let mut tesseract_config = tesseract_config;
    let legacy = tesseract_config
        .as_mut()
        .and_then(Value::as_object_mut)
        .and_then(|fields| fields.remove("preprocessing"));
    let mut legacy_auto_rotate = false;
    let preprocessing = match (preprocessing, legacy) {
        (None, Some(mut legacy)) => {
            if let Some(rotate) = legacy.as_object_mut().and_then(|fields| fields.remove("auto_rotate")) {
                legacy_auto_rotate = serde_json::from_value(rotate).map_err(invalid)?;
            }
            serde_json::from_value(legacy).map_err(invalid)?
        }
        (preprocessing, _) => preprocessing,
    };
    Ok(TesseractSection {
        tesseract_config: tesseract_config
            .map(serde_json::from_value)
            .transpose()
            .map_err(invalid)?,
        preprocessing,
        legacy_auto_rotate,
    })
}

/// A built-in backend is stored under its canonical name; any other name is kept as written.
fn canonical_backend(backend: String) -> String {
    canonical_builtin_name(&backend).map_or(backend, str::to_string)
}

impl TryFrom<OcrPipelineStageWire> for OcrPipelineStage {
    type Error = XbergError;

    fn try_from(w: OcrPipelineStageWire) -> Result<Self, XbergError> {
        let backend = canonical_backend(w.backend);
        let section = tesseract_section(w.tesseract_config, w.preprocessing)?;
        // ~keep Rotation is a document-wide policy, so a stage cannot carry it: refusing is
        // better than silently reading the page as it is.
        if section.legacy_auto_rotate && backend == TESSERACT {
            return Err(XbergError::validation(
                "tesseract_config.preprocessing.auto_rotate is not read on a pipeline stage; set ocr.auto_rotate",
            ));
        }
        Ok(Self {
            backend,
            priority: w.priority,
            language: w.language,
            tesseract_config: section.tesseract_config,
            preprocessing: section.preprocessing,
            paddle_ocr_settings: paddle_settings(w.paddle_ocr_settings, w.paddle_ocr_config)?,
            vlm_config: w.vlm_config,
            backend_options: w.backend_options,
        })
    }
}

impl TryFrom<OcrConfigWire> for OcrConfig {
    type Error = XbergError;

    fn try_from(w: OcrConfigWire) -> Result<Self, XbergError> {
        let backend = canonical_backend(w.backend);
        let section = tesseract_section(w.tesseract_config, w.preprocessing)?;
        // ~keep Only Tesseract ever read the 1.x flag: as the backend, or as a pipeline stage that
        // inherits the section because it has no `tesseract_config`. An explicit `auto_rotate` wins.
        let read_by_tesseract = backend == TESSERACT
            || w.pipeline.as_ref().is_some_and(|pipeline| {
                pipeline
                    .stages
                    .iter()
                    .any(|stage| stage.backend == TESSERACT && stage.tesseract_config.is_none())
            });
        let auto_rotate = w
            .auto_rotate
            .or_else(|| (section.legacy_auto_rotate && read_by_tesseract).then_some(true));
        Ok(Self {
            enabled: w.enabled,
            backend,
            language: w.language,
            tesseract_config: section.tesseract_config,
            preprocessing: section.preprocessing,
            output_format: w.output_format,
            paddle_ocr_settings: paddle_settings(w.paddle_ocr_settings, w.paddle_ocr_config)?,
            backend_options: w.backend_options,
            element_config: w.element_config,
            quality_thresholds: w.quality_thresholds,
            pipeline: w.pipeline,
            auto_rotate,
            vlm_fallback: w.vlm_fallback,
            vlm_escalation_max_pages: w.vlm_escalation_max_pages,
            vlm_config: w.vlm_config,
            vlm_prompt: w.vlm_prompt,
            acceleration: None,
            security_limits: None,
            tessdata_bytes: None,
            tessdata_path: w.tessdata_path,
            tessdata_model: w.tessdata_model,
            numeric_repair: w.numeric_repair,
            image_paddle_fallback: w.image_paddle_fallback,
            call_context: Default::default(),
            read_runtime: Default::default(),
        })
    }
}
