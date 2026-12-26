use super::*;
use crate::core::config::{OcrConfig, OcrQualityThresholds};
use crate::extractors::security::SecurityLimits;
use crate::plugins::{
    ConfidenceSemantics, OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend,
};
use std::sync::Arc;

const BACKEND: &str = "low-confidence-retry-backend";
const REFUSED_SCAN: &[u8] =
    include_bytes!("../../../../../../../fixtures/repros/label-scan-over-image-budget/label-scan-progressive.pdf");
const PROSE: &str = "The river runs past the old mill and into the lake below the town where the farmers \
wait for the fields to dry each spring before the planting begins again";
const REFUSING_BUDGET: usize = 80 * 1024 * 1024;

/// Reads nothing from a page raster and PROSE at a mean confidence of 40 from an embedded image.
struct LowConfidenceBackend;

impl Plugin for LowConfidenceBackend {
    fn name(&self) -> &str {
        BACKEND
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
impl OcrBackend for LowConfidenceBackend {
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
    async fn process_image(&self, bytes: &[u8], _: &OcrConfig) -> crate::Result<crate::ExtractedDocument> {
        let mut result = crate::ExtractedDocument::default();
        if bytes.starts_with(&[0xff, 0xd8]) {
            result.content = PROSE.to_owned();
            result
                .metadata
                .additional
                .insert("mean_text_conf".into(), serde_json::json!(40.0));
        }
        Ok(result)
    }
}

struct BackendGuard;
impl Drop for BackendGuard {
    fn drop(&mut self) {
        let _ = unregister_ocr_backend(BACKEND);
    }
}

async fn read_refused_scan(with_pipeline: bool, discard: bool) -> OcrRunResult<MixedOcrRun> {
    register_ocr_backend(Arc::new(LowConfidenceBackend)).unwrap();
    let _guard = BackendGuard;
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND.to_owned(),
            pipeline: with_pipeline.then(|| {
                serde_json::from_value(serde_json::json!({ "stages": [{"backend": BACKEND, "priority": 100}] }))
                    .unwrap()
            }),
            quality_thresholds: Some(OcrQualityThresholds {
                discard_suspected_ocr_noise: discard,
                ..Default::default()
            }),
            ..Default::default()
        }),
        security_limits: Some(SecurityLimits {
            max_content_size: REFUSING_BUDGET,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };
    let boundaries = [crate::types::PageBoundary {
        byte_start: 0,
        byte_end: 0,
        page_number: 1,
    }];
    extract_mixed_ocr_native_with_layout_inputs(
        "",
        &boundaries,
        MixedOcrPageSelection {
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            probe_reads: None,
            ocr: &[1],
            single_block: &[],
            preserve_native: &[],
            native_script: &[],
            band_kept: &[],
            textless: &[],
            native_layers: None,
            hidden_layer_backend: None,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            single_native_type0_page: None,
            raster_dpis: None,
        },
        &bytes::Bytes::copy_from_slice(REFUSED_SCAN),
        &config,
        AllPagesFailedPolicy::ReturnError,
        #[cfg(feature = "layout-detection")]
        MixedLayoutInputs::Resolve(None),
    )
    .await
}

#[tokio::test]
#[serial_test::serial]
async fn a_low_confidence_retry_read_keeps_the_only_page_on_both_routes() {
    for with_pipeline in [false, true] {
        let run = read_refused_scan(with_pipeline, false)
            .await
            .unwrap_or_else(|failed| panic!("pipeline={with_pipeline}: {:?}", failed.error));
        let (_, pages, .., failures) = run.output;
        assert_eq!(
            pages.get(&1).map(String::as_str),
            Some(PROSE),
            "pipeline={with_pipeline}"
        );
        assert_eq!(
            failures
                .iter()
                .map(|failure| (failure.page, failure.recovered))
                .collect::<Vec<_>>(),
            vec![(1, true)],
            "pipeline={with_pipeline}"
        );
    }
}

#[tokio::test]
#[serial_test::serial]
async fn a_caller_who_discards_noise_loses_the_low_confidence_retry_read_on_both_routes() {
    for with_pipeline in [false, true] {
        let Err(failed) = read_refused_scan(with_pipeline, true).await else {
            panic!("pipeline={with_pipeline}: a discarded read left the page read");
        };
        assert!(
            failed
                .error
                .to_string()
                .contains("the retry read was rejected as noise"),
            "pipeline={with_pipeline}: {:?}",
            failed.error
        );
    }
}

fn page_retry_config(discard: bool) -> ExtractionConfig {
    ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND.to_owned(),
            quality_thresholds: Some(OcrQualityThresholds {
                discard_suspected_ocr_noise: discard,
                ..Default::default()
            }),
            ..Default::default()
        }),
        security_limits: Some(SecurityLimits {
            max_content_size: REFUSING_BUDGET,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    }
}

/// The detached-page recovery of an all-stages-failed pipeline judges its read by the caller's
/// thresholds: kept with the low-confidence warning by default, refused when noise is discarded.
#[tokio::test]
#[serial_test::serial]
async fn the_detached_page_recovery_follows_the_callers_policy_for_a_low_confidence_read() {
    register_ocr_backend(Arc::new(LowConfidenceBackend)).unwrap();
    let _guard = BackendGuard;
    let doc = xberg_native_pdf::PdfDocument::from_bytes(REFUSED_SCAN.to_vec()).unwrap();

    let kept =
        recover_pipeline_page_from_image_xobjects(&doc, 0, &page_retry_config(false), &OcrConfig::default(), BACKEND)
            .await
            .unwrap()
            .expect("the default policy keeps the read");
    assert_eq!(kept.page_texts, vec![PROSE.to_owned()]);
    assert!(kept.page_failures.is_empty(), "{:?}", kept.page_failures);
    let noise_warnings = kept
        .warnings
        .iter()
        .filter(|warning| {
            warning
                .message
                .contains("mean confidence 40% of scale is below threshold")
        })
        .collect::<Vec<_>>();
    assert_eq!(noise_warnings.len(), 1, "{:?}", kept.warnings);
    assert!(
        super::super::scoring::is_retained_noise_warning(noise_warnings[0]),
        "{:?}",
        noise_warnings[0]
    );

    let refused =
        recover_pipeline_page_from_image_xobjects(&doc, 0, &page_retry_config(true), &OcrConfig::default(), BACKEND)
            .await
            .unwrap();
    assert!(refused.is_none(), "a discarded read left recovered content");
}

const CLAMPED_BACKEND: &str = "clamped-fragmented-retry-backend";
const FRAGMENTED_WORDS: usize = 20;

/// Reads nothing from a page raster and fragmented words from an embedded image whose
/// preparation record says its render was dimension-clamped.
struct ClampedFragmentedBackend;

impl Plugin for ClampedFragmentedBackend {
    fn name(&self) -> &str {
        CLAMPED_BACKEND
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
impl OcrBackend for ClampedFragmentedBackend {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, bytes: &[u8], _: &OcrConfig) -> crate::Result<crate::ExtractedDocument> {
        let mut result = crate::ExtractedDocument::default();
        if bytes.starts_with(&[0xff, 0xd8]) {
            result.content = fragmented_read();
            result.metadata.image_preprocessing = Some(crate::types::ImagePreprocessingMetadata {
                original_dimensions: (10200, 7200).into(),
                original_dpi: (300.0, 300.0).into(),
                target_dpi: 300,
                scale_factor: 0.34,
                auto_adjusted: true,
                final_dpi: 72,
                new_dimensions: None,
                resample_method: "test".to_owned(),
                dimension_clamped: true,
                calculated_dpi: None,
                skipped_resize: false,
                resize_error: None,
            });
        }
        Ok(result)
    }
}

fn fragmented_read() -> String {
    "ab ".repeat(FRAGMENTED_WORDS).trim().to_owned()
}

struct ClampedBackendGuard;
impl Drop for ClampedBackendGuard {
    fn drop(&mut self) {
        let _ = unregister_ocr_backend(CLAMPED_BACKEND);
    }
}

/// Unlike the stage-level retry, which refuses a noisy read from a dimension-clamped render so the
/// source strips can read the page, this route runs after every stage failed and has nothing left
/// to try. It follows `discard_suspected_ocr_noise` alone: a caller who keeps suspected noise keeps
/// the clamped read, with the retained-noise warning.
#[tokio::test]
#[serial_test::serial]
async fn the_detached_page_recovery_keeps_a_clamped_noise_read_when_noise_is_kept() {
    register_ocr_backend(Arc::new(ClampedFragmentedBackend)).unwrap();
    let _guard = ClampedBackendGuard;
    let doc = xberg_native_pdf::PdfDocument::from_bytes(REFUSED_SCAN.to_vec()).unwrap();
    let mut config = page_retry_config(false);
    config.ocr.as_mut().unwrap().backend = CLAMPED_BACKEND.to_owned();

    let kept = recover_pipeline_page_from_image_xobjects(&doc, 0, &config, &OcrConfig::default(), CLAMPED_BACKEND)
        .await
        .unwrap()
        .expect("a caller who keeps suspected noise keeps the clamped read");
    assert_eq!(kept.page_texts, vec![fragmented_read()]);
    assert_eq!(
        kept.preprocessing.get(&1).map(|metadata| metadata.dimension_clamped),
        Some(true)
    );
    let retained = kept
        .warnings
        .iter()
        .filter(|warning| super::super::scoring::is_retained_noise_warning(warning))
        .collect::<Vec<_>>();
    assert_eq!(retained.len(), 1, "{:?}", kept.warnings);
}
