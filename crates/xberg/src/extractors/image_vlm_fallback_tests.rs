//! Regression tests for the config-gated VLM fallback on standalone photos (#4254).
//!
//! The default config reads a photo with Tesseract only. When the caller explicitly enables a
//! VLM fallback or a pipeline with a VLM / candle-paddleocr-vl stage, the standalone image route
//! must invoke that stage for a degraded photo and adopt its result. These tests use mock OCR
//! backends so they need no model weights or network access.

use super::*;
use crate::core::config::{
    ExtractionConfig, LlmConfig, OcrConfig, OcrPipelineConfig, OcrPipelineStage, OcrQualityThresholds, OutputFormat,
    VlmFallbackPolicy,
};
use crate::plugins::{ConfidenceSemantics, OcrBackend, OcrBackendType, OcrCapabilities, Plugin};
use crate::types::{ExtractedDocument, Metadata};
use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const DEGRADED_BACKEND: &str = "evalmatch-degraded-photo-test-backend";
const VLM_TRANSCRIPTION: &str =
    "DANFE Comercio Sintetico 004 Ltda 05.430.662/1768-25 2.685,95 2.691,15 CAM-01 CAF-02 CAD-03";

/// A Tesseract-like fragmented read of the degraded DANFE photo: enough long tokens to score
/// above the default 0.5 OnLowQuality threshold, but 37.5% short fragments and 38% mean
/// confidence, so the recognition-noise gate flags it.
const DEGRADED_PHOTO_READ: &str = "Invoice Vendor Description Quantity Amount Total Balance Account Statement Reference Payment Transfer Period Opening Closing Debit Credit Document Customer Address ae oe ee rs ie a e rs ae oe ee rs";

struct DegradedPhotoBackend {
    calls: Arc<AtomicUsize>,
    seen_vlm_configs: Arc<Mutex<Vec<Option<String>>>>,
}

impl Plugin for DegradedPhotoBackend {
    fn name(&self) -> &str {
        DEGRADED_BACKEND
    }

    fn version(&self) -> String {
        "1.0.0".to_string()
    }

    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl OcrBackend for DegradedPhotoBackend {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }

    fn supports_language(&self, _: &str) -> bool {
        true
    }

    fn capabilities(&self) -> OcrCapabilities {
        OcrCapabilities {
            confidence_semantics: ConfidenceSemantics::Legibility { scale_max: 100.0 },
            ..Default::default()
        }
    }

    async fn process_image(&self, _: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.seen_vlm_configs
            .lock()
            .unwrap()
            .push(config.vlm_config.as_ref().map(|llm| llm.model.clone()));
        let mut metadata = Metadata::default();
        metadata
            .additional
            .insert("mean_text_conf".into(), serde_json::json!(38.0));
        Ok(ExtractedDocument {
            content: DEGRADED_PHOTO_READ.to_string(),
            metadata,
            ..Default::default()
        })
    }
}

struct MockVlmBackend {
    calls: Arc<AtomicUsize>,
    seen_vlm_configs: Arc<Mutex<Vec<Option<String>>>>,
}

impl Plugin for MockVlmBackend {
    fn name(&self) -> &str {
        "vlm"
    }

    fn version(&self) -> String {
        "1.0.0".to_string()
    }

    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl OcrBackend for MockVlmBackend {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }

    fn supports_language(&self, _: &str) -> bool {
        true
    }

    async fn process_image(&self, _: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.seen_vlm_configs
            .lock()
            .unwrap()
            .push(config.vlm_config.as_ref().map(|llm| llm.model.clone()));
        Ok(ExtractedDocument {
            content: VLM_TRANSCRIPTION.to_string(),
            detected_languages: Some(config.effective_languages()),
            ..Default::default()
        })
    }
}

struct CustomBackendGuard(&'static str);

impl Drop for CustomBackendGuard {
    fn drop(&mut self) {
        let _ = crate::plugins::unregister_ocr_backend(self.0);
    }
}

struct VlmBackendGuard;

impl Drop for VlmBackendGuard {
    fn drop(&mut self) {
        let _ = crate::plugins::unregister_ocr_backend("vlm");
        let _ = crate::plugins::register_ocr_backend(Arc::new(crate::llm::vlm_ocr::VlmOcrBackend));
    }
}

fn install_mock_vlm() -> (VlmBackendGuard, Arc<AtomicUsize>, Arc<Mutex<Vec<Option<String>>>>) {
    let _ = crate::plugins::unregister_ocr_backend("vlm");
    let calls = Arc::new(AtomicUsize::new(0));
    let seen_vlm_configs = Arc::new(Mutex::new(Vec::new()));
    crate::plugins::register_ocr_backend(Arc::new(MockVlmBackend {
        calls: calls.clone(),
        seen_vlm_configs: seen_vlm_configs.clone(),
    }))
    .unwrap();
    (VlmBackendGuard, calls, seen_vlm_configs)
}

fn degraded_photo_jpeg() -> Vec<u8> {
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(32, 24, image::Rgb([190, 190, 190])))
        .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Jpeg)
        .unwrap();
    bytes
}

fn dummy_vlm_config() -> LlmConfig {
    LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some("test-key".to_string()),
        ..Default::default()
    }
}

#[cfg(feature = "candle-paddleocr-vl")]
fn config_with_pipeline(pipeline: OcrPipelineConfig) -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ocr: Some(OcrConfig {
            pipeline: Some(pipeline),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn default_config_does_not_synthesise_a_vlm_or_vlm_stage_pipeline_for_a_standalone_image() {
    let default = OcrConfig::default();
    assert_eq!(default.vlm_fallback, VlmFallbackPolicy::Disabled);
    assert!(default.pipeline.is_none());
    assert!(
        standalone_image_ocr_pipeline(&default).is_none(),
        "the standalone-image route must not adopt effective_pipeline's implicit classical pipeline or any VLM stage"
    );

    let mut vlm_config_only = OcrConfig {
        vlm_config: Some(dummy_vlm_config()),
        ..Default::default()
    };
    assert!(
        standalone_image_ocr_pipeline(&vlm_config_only).is_none(),
        "vlm_config alone is not a request for a VLM fallback"
    );

    vlm_config_only.vlm_fallback = VlmFallbackPolicy::OnLowQuality { quality_threshold: 0.5 };
    let pipeline = standalone_image_ocr_pipeline(&vlm_config_only).expect("configured fallback selects a pipeline");
    assert_eq!(pipeline.stages.len(), 2);
    assert_eq!(pipeline.stages[0].backend, "tesseract");
    assert_eq!(pipeline.stages[1].backend, "vlm");
}

#[tokio::test]
#[serial_test::serial]
async fn default_config_does_not_call_the_vlm_backend_for_a_standalone_photo() {
    let (_vlm_guard, vlm_calls, seen_vlm_configs) = install_mock_vlm();
    let jpeg = degraded_photo_jpeg();
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    let doc = ImageExtractor::new()
        .extract_with_ocr_pass(&Arc::new(jpeg), "image/jpeg", &config, false)
        .await
        .expect("default standalone image OCR");
    assert_eq!(
        vlm_calls.load(Ordering::SeqCst),
        0,
        "default config must not invoke VLM"
    );
    assert!(
        !crate::rendering::render_markdown(&doc).contains(VLM_TRANSCRIPTION),
        "default config must not adopt a VLM transcription"
    );
    assert!(seen_vlm_configs.lock().unwrap().is_empty());
}

#[tokio::test]
#[serial_test::serial]
async fn configured_low_quality_vlm_fallback_uses_vlm_on_a_degraded_standalone_photo() {
    let (_vlm_guard, vlm_calls, seen_vlm_configs) = install_mock_vlm();
    let primary_calls = Arc::new(AtomicUsize::new(0));
    let primary_vlm_configs = Arc::new(Mutex::new(Vec::new()));
    let _ = crate::plugins::unregister_ocr_backend(DEGRADED_BACKEND);
    crate::plugins::register_ocr_backend(Arc::new(DegradedPhotoBackend {
        calls: primary_calls.clone(),
        seen_vlm_configs: primary_vlm_configs.clone(),
    }))
    .unwrap();
    let _primary_guard = CustomBackendGuard(DEGRADED_BACKEND);

    // Guard the fixture: the classical read clears the configured threshold on its blended score
    // yet is still flagged as recognition noise, which is the degraded-photo shape that used to
    // accept it early and never invoke the configured VLM fallback.
    let thresholds = OcrQualityThresholds::default();
    assert!(
        crate::extractors::pdf::ocr::compute_quality_score(DEGRADED_PHOTO_READ, &thresholds) * 0.7 + 0.38 * 0.3 >= 0.5,
        "fixture must clear the configured threshold without the noise deferral"
    );
    assert!(crate::extractors::pdf::ocr::is_ocr_recognition_noise(
        DEGRADED_PHOTO_READ,
        &thresholds
    ));

    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ocr: Some(OcrConfig {
            backend: DEGRADED_BACKEND.to_string(),
            vlm_fallback: VlmFallbackPolicy::OnLowQuality { quality_threshold: 0.5 },
            vlm_config: Some(dummy_vlm_config()),
            ..Default::default()
        }),
        ..Default::default()
    };
    config.validate().expect("configured VLM fallback config is valid");

    let jpeg = degraded_photo_jpeg();
    let doc = ImageExtractor::new()
        .extract_with_ocr_pass(&Arc::new(jpeg), "image/jpeg", &config, false)
        .await
        .expect("configured VLM fallback extraction");

    assert_eq!(primary_calls.load(Ordering::SeqCst), 1);
    assert_eq!(vlm_calls.load(Ordering::SeqCst), 1, "configured VLM fallback must run");
    assert_eq!(
        seen_vlm_configs.lock().unwrap().as_slice(),
        &[Some("openai/gpt-4o".to_string())],
        "the VLM stage receives the configured LlmConfig"
    );
    assert_eq!(
        primary_vlm_configs.lock().unwrap().as_slice(),
        &[None],
        "the primary classical stage must not receive the VLM config"
    );
    let rendered = crate::rendering::render_markdown(&doc);
    assert!(rendered.contains("Comercio Sintetico 004 Ltda"), "{rendered}");
    assert!(rendered.contains("05.430.662/1768-25"), "{rendered}");
    assert!(rendered.contains("CAM-01 CAF-02 CAD-03"), "{rendered}");
    assert!(
        !rendered.contains("ae oe ee rs"),
        "degraded primary read must not win: {rendered}"
    );
}

#[tokio::test]
#[serial_test::serial]
async fn explicit_vlm_pipeline_stage_inherits_parent_vlm_config_and_runs_on_a_photo() {
    let (_vlm_guard, vlm_calls, seen_vlm_configs) = install_mock_vlm();
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ocr: Some(OcrConfig {
            vlm_config: Some(dummy_vlm_config()),
            pipeline: Some(OcrPipelineConfig {
                stages: vec![OcrPipelineStage {
                    backend: "vlm".to_string(),
                    priority: 100,
                    language: None,
                    tesseract_config: None,
                    paddle_ocr_settings: None,
                    vlm_config: None,
                    backend_options: None,
                }],
                quality_thresholds: OcrQualityThresholds {
                    pipeline_min_quality: 0.0,
                    ..Default::default()
                },
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    config
        .validate()
        .expect("pipeline VLM stage may inherit the parent vlm_config");

    let jpeg = degraded_photo_jpeg();
    let doc = ImageExtractor::new()
        .extract_with_ocr_pass(&Arc::new(jpeg), "image/jpeg", &config, false)
        .await
        .expect("explicit VLM pipeline extraction");

    assert_eq!(vlm_calls.load(Ordering::SeqCst), 1, "explicit VLM stage must run");
    assert_eq!(
        seen_vlm_configs.lock().unwrap().as_slice(),
        &[Some("openai/gpt-4o".to_string())],
        "the inherited parent vlm_config reaches the VLM backend"
    );
    let rendered = crate::rendering::render_markdown(&doc);
    assert!(rendered.contains("Comercio Sintetico 004 Ltda"), "{rendered}");
    assert!(rendered.contains("CAM-01 CAF-02 CAD-03"), "{rendered}");
}

#[tokio::test]
#[serial_test::serial]
async fn explicit_pipeline_with_degraded_primary_and_vlm_stage_defers_to_vlm() {
    let (_vlm_guard, vlm_calls, seen_vlm_configs) = install_mock_vlm();
    let primary_calls = Arc::new(AtomicUsize::new(0));
    let primary_vlm_configs = Arc::new(Mutex::new(Vec::new()));
    let _ = crate::plugins::unregister_ocr_backend(DEGRADED_BACKEND);
    crate::plugins::register_ocr_backend(Arc::new(DegradedPhotoBackend {
        calls: primary_calls.clone(),
        seen_vlm_configs: primary_vlm_configs.clone(),
    }))
    .unwrap();
    let _primary_guard = CustomBackendGuard(DEGRADED_BACKEND);

    let thresholds = OcrQualityThresholds::default();
    assert!(
        crate::extractors::pdf::ocr::compute_quality_score(DEGRADED_PHOTO_READ, &thresholds) * 0.7 + 0.38 * 0.3 >= 0.5,
        "fixture must clear the configured threshold without the noise deferral"
    );
    assert!(crate::extractors::pdf::ocr::is_ocr_recognition_noise(
        DEGRADED_PHOTO_READ,
        &thresholds
    ));

    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ocr: Some(OcrConfig {
            vlm_config: Some(dummy_vlm_config()),
            pipeline: Some(OcrPipelineConfig {
                stages: vec![
                    OcrPipelineStage {
                        backend: DEGRADED_BACKEND.to_string(),
                        priority: 100,
                        language: None,
                        tesseract_config: None,
                        paddle_ocr_settings: None,
                        vlm_config: None,
                        backend_options: None,
                    },
                    OcrPipelineStage {
                        backend: "vlm".to_string(),
                        priority: 50,
                        language: None,
                        tesseract_config: None,
                        paddle_ocr_settings: None,
                        vlm_config: None,
                        backend_options: None,
                    },
                ],
                quality_thresholds: OcrQualityThresholds {
                    pipeline_min_quality: 0.5,
                    ..Default::default()
                },
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    config.validate().expect("explicit pipeline with VLM stage is valid");

    let jpeg = degraded_photo_jpeg();
    let doc = ImageExtractor::new()
        .extract_with_ocr_pass(&Arc::new(jpeg), "image/jpeg", &config, false)
        .await
        .expect("explicit pipeline extraction");

    assert_eq!(primary_calls.load(Ordering::SeqCst), 1);
    assert_eq!(vlm_calls.load(Ordering::SeqCst), 1, "configured VLM stage must run");
    assert_eq!(
        seen_vlm_configs.lock().unwrap().as_slice(),
        &[Some("openai/gpt-4o".to_string())]
    );
    assert_eq!(primary_vlm_configs.lock().unwrap().as_slice(), &[None]);
    let rendered = crate::rendering::render_markdown(&doc);
    assert!(rendered.contains("Comercio Sintetico 004 Ltda"), "{rendered}");
    assert!(rendered.contains("CAM-01 CAF-02 CAD-03"), "{rendered}");
    assert!(!rendered.contains("ae oe ee rs"), "{rendered}");
}

#[tokio::test]
#[serial_test::serial]
async fn explicit_pipeline_with_discarded_noisy_primary_still_defers_to_vlm() {
    let (_vlm_guard, vlm_calls, seen_vlm_configs) = install_mock_vlm();
    let primary_calls = Arc::new(AtomicUsize::new(0));
    let primary_vlm_configs = Arc::new(Mutex::new(Vec::new()));
    let _ = crate::plugins::unregister_ocr_backend(DEGRADED_BACKEND);
    crate::plugins::register_ocr_backend(Arc::new(DegradedPhotoBackend {
        calls: primary_calls.clone(),
        seen_vlm_configs: primary_vlm_configs.clone(),
    }))
    .unwrap();
    let _primary_guard = CustomBackendGuard(DEGRADED_BACKEND);

    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ocr: Some(OcrConfig {
            vlm_config: Some(dummy_vlm_config()),
            pipeline: Some(OcrPipelineConfig {
                stages: vec![
                    OcrPipelineStage {
                        backend: DEGRADED_BACKEND.to_string(),
                        priority: 100,
                        language: None,
                        tesseract_config: None,
                        paddle_ocr_settings: None,
                        vlm_config: None,
                        backend_options: None,
                    },
                    OcrPipelineStage {
                        backend: "vlm".to_string(),
                        priority: 50,
                        language: None,
                        tesseract_config: None,
                        paddle_ocr_settings: None,
                        vlm_config: None,
                        backend_options: None,
                    },
                ],
                // A zero accept threshold would accept the discarded page's empty text if the
                // deferral checked only a non-discarded verdict.
                quality_thresholds: OcrQualityThresholds {
                    pipeline_min_quality: 0.0,
                    discard_suspected_ocr_noise: true,
                    ..Default::default()
                },
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    config.validate().expect("explicit pipeline with VLM stage is valid");

    let jpeg = degraded_photo_jpeg();
    let doc = ImageExtractor::new()
        .extract_with_ocr_pass(&Arc::new(jpeg), "image/jpeg", &config, false)
        .await
        .expect("explicit pipeline extraction");

    assert_eq!(primary_calls.load(Ordering::SeqCst), 1);
    assert_eq!(vlm_calls.load(Ordering::SeqCst), 1, "configured VLM stage must run");
    assert_eq!(
        seen_vlm_configs.lock().unwrap().as_slice(),
        &[Some("openai/gpt-4o".to_string())]
    );
    assert_eq!(primary_vlm_configs.lock().unwrap().as_slice(), &[None]);
    let rendered = crate::rendering::render_markdown(&doc);
    assert!(rendered.contains("Comercio Sintetico 004 Ltda"), "{rendered}");
    assert!(rendered.contains("CAM-01 CAF-02 CAD-03"), "{rendered}");
}

#[cfg(feature = "candle-paddleocr-vl")]
struct CandleBackendGuard;

#[cfg(feature = "candle-paddleocr-vl")]
impl Drop for CandleBackendGuard {
    fn drop(&mut self) {
        let _ = crate::plugins::unregister_ocr_backend("candle-paddleocr-vl");
        #[cfg(feature = "candle-paddleocr-vl")]
        {
            use crate::candle_ocr::PaddleOcrVlBackend;
            use xberg_candle_ocr::models::PaddleOcrVlTask;
            let _ = crate::plugins::register_ocr_backend(Arc::new(PaddleOcrVlBackend::new(PaddleOcrVlTask::default())));
        }
    }
}

#[cfg(feature = "candle-paddleocr-vl")]
#[tokio::test]
#[serial_test::serial]
async fn explicit_candle_paddleocr_vl_pipeline_stage_runs_on_a_standalone_photo() {
    const CANDLE_BACKEND: &str = "candle-paddleocr-vl";
    crate::plugins::ensure_ocr_backends_initialized();
    let _ = crate::plugins::unregister_ocr_backend(CANDLE_BACKEND);
    let calls = Arc::new(AtomicUsize::new(0));
    let seen_vlm_configs = Arc::new(Mutex::new(Vec::new()));
    crate::plugins::register_ocr_backend(Arc::new(MockNamedBackend {
        name: CANDLE_BACKEND,
        calls: calls.clone(),
        seen_vlm_configs: seen_vlm_configs.clone(),
    }))
    .unwrap();
    let _guard = CandleBackendGuard;
    let config = config_with_pipeline(OcrPipelineConfig {
        stages: vec![OcrPipelineStage {
            backend: CANDLE_BACKEND.to_string(),
            priority: 100,
            language: None,
            tesseract_config: None,
            paddle_ocr_settings: None,
            vlm_config: None,
            backend_options: None,
        }],
        quality_thresholds: OcrQualityThresholds {
            pipeline_min_quality: 0.0,
            ..Default::default()
        },
    });
    config.validate().expect("candle-paddleocr-vl pipeline config is valid");
    let jpeg = degraded_photo_jpeg();
    let doc = ImageExtractor::new()
        .extract_with_ocr_pass(&Arc::new(jpeg), "image/jpeg", &config, false)
        .await
        .expect("explicit candle-paddleocr-vl pipeline extraction");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "candle-paddleocr-vl stage must run");
    assert_eq!(
        seen_vlm_configs.lock().unwrap().as_slice(),
        &[None],
        "a non-vlm candle stage must not inherit the parent vlm_config"
    );
    let rendered = crate::rendering::render_markdown(&doc);
    assert!(rendered.contains("Comercio Sintetico 004 Ltda"), "{rendered}");
    assert!(rendered.contains("CAM-01 CAF-02 CAD-03"), "{rendered}");
}

#[cfg(feature = "candle-paddleocr-vl")]
struct MockNamedBackend {
    name: &'static str,
    calls: Arc<AtomicUsize>,
    seen_vlm_configs: Arc<Mutex<Vec<Option<String>>>>,
}

#[cfg(feature = "candle-paddleocr-vl")]
impl Plugin for MockNamedBackend {
    fn name(&self) -> &str {
        self.name
    }

    fn version(&self) -> String {
        "1.4.0".to_string()
    }

    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[cfg(feature = "candle-paddleocr-vl")]
#[async_trait::async_trait]
impl OcrBackend for MockNamedBackend {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }

    fn supports_language(&self, _: &str) -> bool {
        true
    }

    async fn process_image(&self, _: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.seen_vlm_configs
            .lock()
            .unwrap()
            .push(config.vlm_config.as_ref().map(|llm| llm.model.clone()));
        Ok(ExtractedDocument {
            content: VLM_TRANSCRIPTION.to_string(),
            ..Default::default()
        })
    }
}
