//! Deserialization shapes for [`OcrConfig`] and [`OcrPipelineStage`].
//!
//! The 1.x key `paddle_ocr_config` folds into `paddle_ocr_settings`, which serde's field
//! attributes cannot express, so both types deserialize through these mirrors. Adding a field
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
use crate::types::{OcrElementConfig, TesseractConfig};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OcrPipelineStageWire {
    backend: String,
    #[serde(default = "default_priority")]
    priority: u32,
    #[serde(default, deserialize_with = "deserialize_optional_languages")]
    language: Option<Vec<String>>,
    tesseract_config: Option<TesseractConfig>,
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
    tesseract_config: Option<TesseractConfig>,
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

impl TryFrom<OcrPipelineStageWire> for OcrPipelineStage {
    type Error = XbergError;

    fn try_from(w: OcrPipelineStageWire) -> Result<Self, XbergError> {
        Ok(Self {
            backend: w.backend,
            priority: w.priority,
            language: w.language,
            tesseract_config: w.tesseract_config,
            paddle_ocr_settings: paddle_settings(w.paddle_ocr_settings, w.paddle_ocr_config)?,
            vlm_config: w.vlm_config,
            backend_options: w.backend_options,
        })
    }
}

impl TryFrom<OcrConfigWire> for OcrConfig {
    type Error = XbergError;

    fn try_from(w: OcrConfigWire) -> Result<Self, XbergError> {
        Ok(Self {
            enabled: w.enabled,
            backend: w.backend,
            language: w.language,
            tesseract_config: w.tesseract_config,
            output_format: w.output_format,
            paddle_ocr_settings: paddle_settings(w.paddle_ocr_settings, w.paddle_ocr_config)?,
            backend_options: w.backend_options,
            element_config: w.element_config,
            quality_thresholds: w.quality_thresholds,
            pipeline: w.pipeline,
            auto_rotate: w.auto_rotate,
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
        })
    }
}
