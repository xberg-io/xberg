//! #6149: a noisy page whose automatic second segmentation found no line goes to PaddleOCR.

use super::{DetachedOcrPage, PageOcrHints, accepted_single_page_first_pass, run_ocr_pipeline_for_page};
use crate::core::config::{ExtractionConfig, OcrConfig, OcrPipelineConfig};
use crate::extractors::pdf::ocr::scoring::{compute_quality_score, pipeline_stage_score};
use crate::plugins::set::PluginSet;
use crate::plugins::{ConfidenceSemantics, OcrBackend, OcrBackendType, Plugin};
use crate::security::SecurityLimits;
use crate::types::ExtractedDocument;
use std::sync::Arc;

const SCAN: &[u8] = include_bytes!("../../../../tests/fixtures/ocr/detached_heading_frame_2497/heading-table-0.pdf");
/// Reads as good prose, so it clears the quality gate whatever the confidence.
const FIRST_READ: &str = "The river runs past the old mill and into the lake below the town where the farmers \
wait for the fields to dry each spring before the planting begins again";
/// Reads as nothing but broken characters, so it scores under the quality gate.
const GARBAGE: &str = "\u{fffd}\u{fffd} ~ \u{fffd} =| \u{fffd}\u{fffd} ^ \u{fffd} || \u{fffd}\u{fffd}";
/// Scores above `FIRST_READ`: a stage score of these stand-ins comes from the text, and longer words raise it.
const PADDLE_READ: &str = "Another engine transcribed everything printed across scanned document pages correctly";
const BELOW_GATE: &str = "scored below the configured quality threshold";

struct StandIn {
    name: &'static str,
    /// None: the engine fails.
    text: Option<&'static str>,
    confidence: f64,
    blank_second_read: bool,
}

impl Plugin for StandIn {
    fn name(&self) -> &str {
        self.name
    }
    fn version(&self) -> String {
        "1".to_owned()
    }
    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl OcrBackend for StandIn {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    fn capabilities(&self) -> crate::plugins::OcrCapabilities {
        crate::plugins::OcrCapabilities {
            confidence_semantics: ConfidenceSemantics::Legibility { scale_max: 100.0 },
            ..Default::default()
        }
    }
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
        let Some(text) = self.text else {
            return Err(crate::XbergError::Ocr {
                message: "the stand-in engine cannot start".to_owned(),
                source: None,
            });
        };
        let mut result = ExtractedDocument {
            content: text.to_owned(),
            ocr_read_receipt: Some(crate::ocr_receipt::OcrReadReceipt {
                blank_second_read: self.blank_second_read,
                ..Default::default()
            }),
            ..Default::default()
        };
        // As a render cut to fit the content budget reports itself; only the one-page gate asks. ~keep
        result.metadata.image_preprocessing = Some(crate::types::ImagePreprocessingMetadata {
            original_dimensions: Default::default(),
            original_dpi: Default::default(),
            target_dpi: 300,
            scale_factor: 0.5,
            auto_adjusted: false,
            final_dpi: 150,
            new_dimensions: None,
            resample_method: "none".to_owned(),
            dimension_clamped: false,
            calculated_dpi: None,
            skipped_resize: false,
            resize_error: None,
        });
        result
            .metadata
            .additional
            .insert("mean_text_conf".into(), serde_json::json!(self.confidence));
        Ok(result)
    }
}

/// The two engines of the automatic pipeline: a first read at `confidence`, and a second engine.
fn engines(first: &'static str, confidence: f64, blank: bool, second: Option<&'static str>) -> Arc<PluginSet> {
    engines_with_second_confidence(first, confidence, blank, second, 99.0)
}

fn engines_with_second_confidence(
    first: &'static str,
    confidence: f64,
    blank: bool,
    second: Option<&'static str>,
    second_confidence: f64,
) -> Arc<PluginSet> {
    let plugins = PluginSet::without_ocr_backends();
    for backend in [
        StandIn {
            name: "tesseract",
            text: Some(first),
            confidence,
            blank_second_read: blank,
        },
        StandIn {
            name: "paddle-ocr",
            text: second,
            confidence: second_confidence,
            blank_second_read: false,
        },
    ] {
        plugins
            .register_ocr_backend(Arc::new(backend))
            .expect("the stand-in registers");
    }
    plugins
}

fn config(plugins: &Arc<PluginSet>) -> ExtractionConfig {
    let limits = SecurityLimits {
        max_content_size: 16 * 1024 * 1024,
        ..Default::default()
    };
    ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig {
            security_limits: Some(limits.clone()),
            ..Default::default()
        }),
        security_limits: Some(limits),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone())
}

/// One page of a PDF through the pipeline: its text and its warnings.
async fn read_page(plugins: Arc<PluginSet>, explicit_pipeline: bool) -> (String, Vec<String>) {
    read_page_with(
        plugins,
        explicit_pipeline.then_some("paddle-ocr"),
        PageOcrHints::default(),
    )
    .await
}

/// `own_second_stage` names the second stage of a pipeline that the caller lists.
async fn read_page_with(
    plugins: Arc<PluginSet>,
    own_second_stage: Option<&str>,
    hints: PageOcrHints,
) -> (String, Vec<String>) {
    let mut config = config(&plugins);
    let ocr = config.ocr.as_mut().unwrap();
    let pipeline: OcrPipelineConfig = ocr.effective_pipeline().expect("the automatic pipeline");
    assert_eq!(pipeline.stages.len(), 2);
    let mut pipeline = pipeline;
    if let Some(second) = own_second_stage {
        pipeline.stages[1].backend = second.to_owned();
        ocr.pipeline = Some(pipeline.clone());
    }
    let document = xberg_native_pdf::PdfDocument::from_bytes(SCAN).expect("the scan opens");
    let images = [image::DynamicImage::new_rgb8(200, 200)];
    let output = run_ocr_pipeline_for_page(
        None,
        Some(&images),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        &pipeline,
        None,
        0,
        false,
        None,
        Some(hints),
        0,
        Some(DetachedOcrPage {
            document: &document,
            stored_scan: None,
            #[cfg(ocr_native)]
            orientation_retry: None,
        }),
    )
    .await
    .expect("the pipeline returns a read");
    let warnings = output.3.map_or_else(Vec::new, |document| {
        document
            .processing_warnings
            .iter()
            .map(|warning| warning.message.to_string())
            .collect()
    });
    (output.0, warnings)
}

#[tokio::test]
async fn a_noisy_page_with_a_blank_second_read_goes_to_the_second_engine() {
    let (text, _) = read_page(engines(FIRST_READ, 40.0, true, Some(PADDLE_READ)), false).await;
    assert_eq!(text.trim(), PADDLE_READ);

    let (second_read_found_lines, _) = read_page(engines(FIRST_READ, 40.0, false, Some(PADDLE_READ)), false).await;
    assert_eq!(second_read_found_lines.trim(), FIRST_READ);
    let (not_noisy, _) = read_page(engines(FIRST_READ, 95.0, true, Some(PADDLE_READ)), false).await;
    assert_eq!(not_noisy.trim(), FIRST_READ);
    let (own_pipeline, _) = read_page(engines(FIRST_READ, 40.0, true, Some(PADDLE_READ)), true).await;
    assert_eq!(own_pipeline.trim(), FIRST_READ);
}

#[tokio::test]
async fn the_first_read_returns_without_a_false_warning_when_the_second_engine_cannot_start() {
    let (text, warnings) = read_page(engines(FIRST_READ, 40.0, true, None), false).await;
    assert_eq!(text.trim(), FIRST_READ);
    assert!(
        warnings.iter().all(|warning| !warning.contains(BELOW_GATE)),
        "{warnings:?}"
    );

    let (_, warnings) = read_page(engines(GARBAGE, 5.0, true, None), false).await;
    assert!(
        warnings.iter().any(|warning| warning.contains(BELOW_GATE)),
        "the control scores under the gate: {warnings:?}"
    );
}

#[tokio::test]
async fn the_one_page_first_pass_does_not_accept_a_page_with_a_blank_second_read() {
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let first_pass = async |blank: bool| {
        let plugins = engines(FIRST_READ, 40.0, blank, Some(PADDLE_READ));
        accepted_single_page_first_pass(
            &bytes::Bytes::from_static(SCAN),
            &config(&plugins),
            None,
            None,
            &thresholds,
        )
        .await
    };

    let accepted = first_pass(false).await.expect("the control is accepted");
    assert_eq!(accepted.0.0.trim(), FIRST_READ);
    assert!(first_pass(true).await.is_none());
}

#[tokio::test]
async fn the_second_engine_read_is_printed_only_when_it_scores_higher() {
    // One word scores under a full sentence. ~keep
    let (lower, warnings) = read_page(engines(FIRST_READ, 40.0, true, Some("Total")), false).await;
    assert_eq!(lower.trim(), FIRST_READ);
    assert!(
        warnings.iter().all(|warning| !warning.contains(BELOW_GATE)),
        "{warnings:?}"
    );

    let (higher, _) = read_page(engines(FIRST_READ, 40.0, true, Some(PADDLE_READ)), false).await;
    assert_eq!(higher.trim(), PADDLE_READ);
}

#[tokio::test]
async fn an_equal_score_keeps_the_first_read() {
    // The words of `FIRST_READ` with two of them in each other's place. ~keep
    const SAME_SCORE: &str = "The lake runs past the old mill and into the river below the town where the \
farmers wait for the fields to dry each spring before the planting begins again";
    // Neither stage has a confidence on this route, so a stage score is the score of the text. ~keep
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let score = |text| pipeline_stage_score(compute_quality_score(text, &thresholds), None);
    assert_eq!(score(FIRST_READ), score(SAME_SCORE), "the reads tie");

    // Both orders, so a pipeline that scores the two apart fails one of them. ~keep
    for (first, second) in [(FIRST_READ, SAME_SCORE), (SAME_SCORE, FIRST_READ)] {
        let plugins = engines_with_second_confidence(first, 40.0, true, Some(second), 40.0);
        let (text, _) = read_page(plugins, false).await;
        assert_eq!(text.trim(), first);
    }
}

/// A standalone picture defers a poor local read to a listed VLM stage, whatever the two scores.
#[tokio::test]
async fn a_listed_later_stage_is_printed_though_it_scores_lower() {
    let plugins = engines(FIRST_READ, 40.0, true, None);
    plugins
        .register_ocr_backend(Arc::new(StandIn {
            name: "vlm",
            text: Some("Total"),
            confidence: 5.0,
            blank_second_read: false,
        }))
        .expect("the stand-in registers");
    let hints = PageOcrHints {
        standalone_image: true,
        ..Default::default()
    };

    let (text, _) = read_page_with(plugins, Some("vlm"), hints).await;
    assert_eq!(text.trim(), "Total");
}

/// A trial has no later stage, so a deferred trial read would be declined. A sparse-glyph trial sets
/// its own preprocessing, and such a read never asks for the second segmentation, also on a
/// whole-page scan. The accept step thus needs no exception for a trial.
#[cfg(paddle_ocr)]
#[test]
fn a_sparse_glyph_trial_asks_for_no_second_read() {
    let extraction = ExtractionConfig::default();
    let asks = |trial: bool| {
        let ocr = super::sparse_glyph_read::ocr_config(OcrConfig::default(), trial);
        super::ocr_config_with_page_rotation_hint(extraction.plugins(), &ocr, 0, Some(120.0), true, false, false)
            .call_context
            .automatic_segmentation_retry
    };
    assert!(asks(false), "a whole-page scan under the default config asks");
    assert!(!asks(true));
}
