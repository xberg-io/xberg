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
    fn confidence_semantics(&self) -> ConfidenceSemantics {
        ConfidenceSemantics::Legibility { scale_max: 100.0 }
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
            native_layers: None,
            hidden_layer_backend: None,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            single_native_type0_page: None,
            raster_dpis: None,
        },
        REFUSED_SCAN,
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
        assert!(failures.iter().all(|failure| failure.recovered), "{failures:?}");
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
