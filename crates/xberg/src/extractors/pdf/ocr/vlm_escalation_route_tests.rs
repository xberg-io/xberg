//! The document escalation budget at the provider boundary: a counting stand-in registered under
//! its own name records every page the pipeline sends, so the tests never replace the built-in
//! `vlm` backend.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::pipeline::{run_ocr_pipeline, run_ocr_pipeline_for_page};
use super::tests::tests::build_minimal_two_page_pdf_with_sizes;
use super::vlm_escalation::{TEST_VLM_BACKEND, with_document_vlm_escalation_budget};
use crate::core::config::{ExtractionConfig, OcrConfig, OcrPipelineConfig, OcrQualityThresholds};
use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
use crate::types::ExtractedDocument;

const LOCAL_BACKEND: &str = "vlm-escalation-test-local";
/// Short words keep the local read's quality score under the pipeline's threshold of 1.0, so
/// every page reaches the provider stage.
const LOCAL_TEXT: &str = "Local read: a b c d e f g h.";
const PROVIDER_TEXT: &str = "Provider transcript of the page with ordinary readable sentences.";

struct LocalReader;

#[async_trait::async_trait]
impl OcrBackend for LocalReader {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
        Ok(ExtractedDocument {
            content: LOCAL_TEXT.to_string(),
            ..Default::default()
        })
    }
}

impl Plugin for LocalReader {
    fn name(&self) -> &str {
        LOCAL_BACKEND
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

/// What reached the provider: every request, and the distinct pages by raster size.
#[derive(Default)]
struct ProviderLog {
    requests: AtomicUsize,
    pages: Mutex<HashSet<(u32, u32)>>,
}

impl ProviderLog {
    fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
    fn pages(&self) -> usize {
        self.pages.lock().unwrap().len()
    }
}

struct CountingProvider(Arc<ProviderLog>);

#[async_trait::async_trait]
impl OcrBackend for CountingProvider {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, data: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
        let image = image::load_from_memory(data).expect("the pipeline sends a decodable raster");
        self.0.requests.fetch_add(1, Ordering::SeqCst);
        self.0.pages.lock().unwrap().insert((image.width(), image.height()));
        Ok(ExtractedDocument {
            content: PROVIDER_TEXT.to_string(),
            ..Default::default()
        })
    }
}

impl Plugin for CountingProvider {
    fn name(&self) -> &str {
        TEST_VLM_BACKEND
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

/// Both test backends, registered for the life of the value.
struct Backends(Arc<ProviderLog>);

impl Backends {
    fn register() -> Self {
        let log = Arc::new(ProviderLog::default());
        let _ = crate::plugins::unregister_ocr_backend(LOCAL_BACKEND);
        let _ = crate::plugins::unregister_ocr_backend(TEST_VLM_BACKEND);
        crate::plugins::register_ocr_backend(Arc::new(LocalReader)).unwrap();
        crate::plugins::register_ocr_backend(Arc::new(CountingProvider(Arc::clone(&log)))).unwrap();
        Self(log)
    }
}

impl Drop for Backends {
    fn drop(&mut self) {
        let _ = crate::plugins::unregister_ocr_backend(LOCAL_BACKEND);
        let _ = crate::plugins::unregister_ocr_backend(TEST_VLM_BACKEND);
    }
}

fn pipeline(stages: &[&str]) -> OcrPipelineConfig {
    OcrPipelineConfig {
        stages: stages
            .iter()
            .enumerate()
            .map(|(position, backend)| {
                serde_json::from_value(serde_json::json!({"backend": backend, "priority": 100 - position as i32}))
                    .unwrap()
            })
            .collect(),
        quality_thresholds: OcrQualityThresholds {
            pipeline_min_quality: 1.0,
            ..Default::default()
        },
    }
}

/// The config of one document read with `stages`, its escalation budget installed as the PDF and
/// image extractors install it.
fn document_config(limit: Option<usize>, stages: &[&str]) -> ExtractionConfig {
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig {
            backend: stages[0].to_string(),
            pipeline: Some(pipeline(stages)),
            vlm_escalation_max_pages: limit,
            ..Default::default()
        }),
        ..Default::default()
    };
    with_document_vlm_escalation_budget(&config).into_owned()
}

/// A raster per page, each a distinct size so the provider log tells the pages apart.
fn page_raster(page: usize) -> image::DynamicImage {
    let width = 400 + 10 * page as u32;
    let mut raster = image::RgbImage::from_pixel(width, 300, image::Rgb([255, 255, 255]));
    for x in 40..width - 40 {
        for y in 140..160 {
            raster.put_pixel(x, y, image::Rgb([0, 0, 0]));
        }
    }
    image::DynamicImage::ImageRgb8(raster)
}

fn warnings(doc: Option<&crate::types::internal::InternalDocument>) -> Vec<String> {
    doc.map(|doc| {
        doc.processing_warnings
            .iter()
            .filter(|warning| warning.message.starts_with("VLM escalation skipped"))
            .map(|warning| warning.message.to_string())
            .collect()
    })
    .unwrap_or_default()
}

/// One page read through the per-page route; returns the text and the escalation warnings.
async fn read_page(config: &ExtractionConfig, page: usize) -> (String, Vec<String>) {
    let raster = [page_raster(page)];
    let pipeline = config.ocr.as_ref().and_then(|ocr| ocr.pipeline.clone()).unwrap();
    let output = Box::pin(run_ocr_pipeline_for_page(
        None,
        Some(&raster),
        #[cfg(feature = "layout-detection")]
        None,
        config,
        &pipeline,
        None,
        0,
        false,
        None,
        None,
        page,
        None,
    ))
    .await
    .expect("the page read succeeds");
    let skipped = warnings(output.3.as_ref());
    (output.0, skipped)
}

/// The whole two-page document read in one pipeline call; returns the text and the escalation
/// warnings.
async fn read_document(config: &ExtractionConfig) -> (String, Vec<String>) {
    let pdf = build_minimal_two_page_pdf_with_sizes((612.0, 792.0), (504.0, 504.0));
    let pipeline = config.ocr.as_ref().and_then(|ocr| ocr.pipeline.clone()).unwrap();
    let output = Box::pin(run_ocr_pipeline(
        Some(&bytes::Bytes::copy_from_slice(&pdf)),
        None,
        #[cfg(feature = "layout-detection")]
        None,
        config,
        &pipeline,
        None,
        None,
    ))
    .await
    .expect("the document read succeeds");
    let skipped = warnings(output.3.as_ref());
    (output.0, skipped)
}

#[tokio::test]
#[serial_test::serial]
async fn a_zero_budget_sends_no_page_and_keeps_the_local_read() {
    let backends = Backends::register();
    let config = document_config(Some(0), &[LOCAL_BACKEND, TEST_VLM_BACKEND]);

    let (text, skipped) = read_page(&config, 0).await;

    assert_eq!(backends.0.requests(), 0);
    assert!(text.contains("Local read"), "{text}");
    assert_eq!(
        skipped,
        ["VLM escalation skipped for page 1: the per-document limit of 0 pages was reached."]
    );
}

#[tokio::test]
#[serial_test::serial]
async fn a_partial_budget_sends_its_pages_and_a_reread_page_counts_once() {
    let backends = Backends::register();
    let config = document_config(Some(1), &[LOCAL_BACKEND, TEST_VLM_BACKEND]);

    let (_, first) = read_page(&config, 3).await;
    let (_, reread) = read_page(&config, 3).await;
    let (refused_text, refused) = read_page(&config, 4).await;

    assert!(first.is_empty() && reread.is_empty(), "{first:?} {reread:?}");
    assert_eq!(backends.0.requests(), 2, "the re-read sends the admitted page again");
    assert_eq!(backends.0.pages(), 1);
    assert_eq!(
        refused,
        ["VLM escalation skipped for page 5: the per-document limit of 1 pages was reached."]
    );
    assert!(refused_text.contains("Local read"), "{refused_text}");
    assert_eq!(
        config.runtime.vlm_escalation_budget.as_ref().unwrap().admitted_pages(),
        1
    );
}

#[tokio::test]
#[serial_test::serial]
async fn pages_read_in_parallel_never_exceed_the_budget() {
    let backends = Backends::register();
    let config = document_config(Some(2), &[LOCAL_BACKEND, TEST_VLM_BACKEND]);

    let reads = futures::future::join_all((0..6).map(|page| read_page(&config, page))).await;

    let refused: usize = reads.iter().map(|(_, skipped)| skipped.len()).sum();
    assert_eq!(backends.0.pages(), 2);
    assert_eq!(backends.0.requests(), 2);
    assert_eq!(refused, 4);
}

#[tokio::test]
#[serial_test::serial]
async fn a_whole_document_call_is_sent_only_when_every_page_fits() {
    let backends = Backends::register();
    let config = document_config(Some(1), &[LOCAL_BACKEND, TEST_VLM_BACKEND]);

    let (text, skipped) = read_document(&config).await;

    assert_eq!(backends.0.requests(), 0, "one slot cannot cover a two-page call");
    assert!(text.contains("Local read"), "{text}");
    assert_eq!(
        skipped,
        [
            "VLM escalation skipped for pages 1-2: reading them in one call would exceed the per-document limit \
          of 1 pages."
        ]
    );
    assert_eq!(
        config.runtime.vlm_escalation_budget.as_ref().unwrap().admitted_pages(),
        0
    );
}

#[tokio::test]
#[serial_test::serial]
async fn a_second_pass_shares_the_document_budget() {
    let backends = Backends::register();
    let config = document_config(Some(2), &[LOCAL_BACKEND, TEST_VLM_BACKEND]);

    let (_, first_pass) = read_document(&config).await;
    let (_, second_pass) = read_document(&config).await;
    let (_, third_page) = read_page(&config, 2).await;

    assert!(
        first_pass.is_empty() && second_pass.is_empty(),
        "{first_pass:?} {second_pass:?}"
    );
    assert_eq!(backends.0.requests(), 4, "both passes send the two admitted pages");
    assert_eq!(backends.0.pages(), 2);
    assert_eq!(
        third_page,
        ["VLM escalation skipped for page 3: the per-document limit of 2 pages was reached."]
    );
}

#[tokio::test]
#[serial_test::serial]
async fn an_explicit_first_vlm_stage_is_independent_of_the_budget() {
    let backends = Backends::register();
    let config = document_config(Some(0), &[TEST_VLM_BACKEND]);

    let (text, skipped) = read_page(&config, 0).await;
    let (_, document_skipped) = read_document(&config).await;

    assert!(skipped.is_empty() && document_skipped.is_empty());
    assert!(text.contains("Provider transcript"), "{text}");
    assert_eq!(backends.0.requests(), 3);
}

#[tokio::test]
#[serial_test::serial]
async fn the_pdf_extractor_shares_one_budget_across_its_page_routes() {
    let backends = Backends::register();
    let pdf = build_minimal_two_page_pdf_with_sizes((612.0, 792.0), (504.0, 504.0));
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: crate::OcrMode::ForcePages { pages: vec![1, 2] },
        ocr: Some(OcrConfig {
            backend: LOCAL_BACKEND.to_string(),
            pipeline: Some(pipeline(&[LOCAL_BACKEND, TEST_VLM_BACKEND])),
            vlm_escalation_max_pages: Some(1),
            ..Default::default()
        }),
        ..Default::default()
    };

    let result = crate::core::extractor::extract_bytes(&pdf, "application/pdf", &config)
        .await
        .expect("the extraction succeeds");

    let skipped: HashSet<&str> = result
        .processing_warnings
        .iter()
        .map(|warning| &*warning.message)
        .filter(|message| message.starts_with("VLM escalation skipped for page "))
        .collect();
    assert_eq!(backends.0.pages(), 1, "{:?}", result.processing_warnings);
    assert_eq!(skipped.len(), 1, "{:?}", result.processing_warnings);
}

#[tokio::test]
#[serial_test::serial]
async fn the_pdf_extractor_skips_a_whole_document_call_over_the_budget() {
    let backends = Backends::register();
    let pdf = build_minimal_two_page_pdf_with_sizes((612.0, 792.0), (504.0, 504.0));
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: crate::OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: LOCAL_BACKEND.to_string(),
            pipeline: Some(pipeline(&[LOCAL_BACKEND, TEST_VLM_BACKEND])),
            vlm_escalation_max_pages: Some(1),
            ..Default::default()
        }),
        ..Default::default()
    };

    let result = crate::core::extractor::extract_bytes(&pdf, "application/pdf", &config)
        .await
        .expect("the extraction succeeds");

    assert_eq!(backends.0.requests(), 0, "{:?}", result.processing_warnings);
    assert!(result.content.contains("Local read"), "{}", result.content);
    assert!(
        result
            .processing_warnings
            .iter()
            .any(|warning| warning.message.starts_with("VLM escalation skipped for pages 1-2")),
        "{:?}",
        result.processing_warnings
    );
}
