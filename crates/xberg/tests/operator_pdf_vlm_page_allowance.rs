//! Provider-boundary regressions for the operator-owned PDF VLM page allowance.
#![cfg(all(feature = "pdf", feature = "ocr", feature = "liter-llm", not(target_arch = "wasm32")))]

mod helpers;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use lopdf::{Document, Object, Stream, dictionary};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};
use xberg::core::config::{ExtractionConfig, LlmConfig, OcrConfig, PageConfig, VlmFallbackPolicy};
use xberg::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};
use xberg::types::ExtractedDocument;

const PAGE_WIDTHS: [i64; 3] = [135, 205, 295];
const PAGE_HEIGHT: i64 = 200;
const LOCAL_BACKEND: &str = "operator-pdf-vlm-local-fixture";
const LOCAL_TEXT: &str = "Local fallback.";
const PROVIDER_TEXT: &str = "The provider transcribed this document page.";

fn build_distinguishable_pdf() -> Vec<u8> {
    let mut document = Document::with_version("1.4");
    let pages = document.new_object_id();
    let font = document.add_object(dictionary! {"Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica"});
    let resources = document.add_object(dictionary! {"Font" => dictionary! {"F1" => font}});
    let children: Vec<Object> = PAGE_WIDTHS
        .iter()
        .enumerate()
        .map(|(index, &width)| {
            let text = format!("BT /F1 14 Tf 10 100 Td (Native source page {}) Tj ET", index + 1);
            let stream = document.add_object(Stream::new(dictionary! {}, text.into_bytes()));
            document
                .add_object(dictionary! {
                    "Type" => "Page", "Parent" => pages, "Contents" => stream, "Resources" => resources,
                    "MediaBox" => vec![0.into(), 0.into(), width.into(), PAGE_HEIGHT.into()],
                })
                .into()
        })
        .collect();
    document.objects.insert(
        pages,
        dictionary! {"Type" => "Pages", "Kids" => children, "Count" => PAGE_WIDTHS.len() as i64}.into(),
    );
    let root = document.add_object(dictionary! {"Type" => "Catalog", "Pages" => pages});
    document.trailer.set("Root", root);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("write three-page PDF");
    bytes
}

struct LocalOcr {
    fail: bool,
}

impl Plugin for LocalOcr {
    fn name(&self) -> &str {
        LOCAL_BACKEND
    }

    fn version(&self) -> String {
        "1".into()
    }

    fn initialize(&self) -> xberg::Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> xberg::Result<()> {
        Ok(())
    }
}

#[async_trait]
impl OcrBackend for LocalOcr {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }

    fn supports_language(&self, _: &str) -> bool {
        true
    }

    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> xberg::Result<ExtractedDocument> {
        if self.fail {
            return Err(xberg::XbergError::Ocr {
                message: "deterministic local OCR failure".into(),
                source: None,
            });
        }
        let mut document = ExtractedDocument::default();
        document.content = LOCAL_TEXT.into();
        Ok(document)
    }
}

struct LocalBackendGuard;

impl LocalBackendGuard {
    fn register() -> Self {
        Self::register_backend(false)
    }

    fn register_backend(fail: bool) -> Self {
        register_ocr_backend(Arc::new(LocalOcr { fail })).expect("register deterministic local OCR fixture");
        Self
    }
}

impl Drop for LocalBackendGuard {
    fn drop(&mut self) {
        let _ = unregister_ocr_backend(LOCAL_BACKEND);
    }
}

async fn start_provider() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "chatcmpl-page-allowance",
            "object": "chat.completion",
            "created": 0,
            "model": "page-allowance",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": "The provider transcribed this document page. The committee reviewed the complete report and checked every item before the next meeting."
                },
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 10, "completion_tokens": 25, "total_tokens": 35}
        })))
        .mount(&server)
        .await;
    server
}

async fn provider_pages(server: &MockServer) -> BTreeSet<usize> {
    server
        .received_requests()
        .await
        .expect("capture provider requests")
        .iter()
        .map(|request| {
            let body: serde_json::Value = request.body_json().expect("provider JSON");
            let parts = body["messages"][0]["content"].as_array().expect("multimodal content");
            let mut images = parts.iter().filter(|part| part["type"] == "image_url");
            let data = images.next().expect("provider has a raster")["image_url"]["url"]
                .as_str()
                .expect("image data URL");
            assert!(images.next().is_none(), "each request identifies one physical page");
            let (_, encoded) = data.split_once(";base64,").expect("inline image");
            let pixels = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .expect("provider image bytes");
            let raster = image::load_from_memory(&pixels).expect("provider image decodes");
            let ratio = f64::from(raster.width()) / f64::from(raster.height());
            PAGE_WIDTHS
                .iter()
                .position(|width| (ratio - *width as f64 / PAGE_HEIGHT as f64).abs() < 0.02)
                .map(|index| index + 1)
                .expect("raster aspect ratio identifies a source page")
        })
        .collect()
}

fn config(server: &MockServer, max_pages: usize) -> ExtractionConfig {
    xberg::configure_runtime(&xberg::ConcurrencyConfig {
        max_threads: Some(3),
        max_concurrent_ocr: Some(3),
    })
    .expect("size the process before the first extraction");
    ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: LOCAL_BACKEND.into(),
            vlm_escalation_max_pages: Some(max_pages),
            vlm_fallback: VlmFallbackPolicy::OnLowQuality { quality_threshold: 1.0 },
            vlm_config: Some(LlmConfig {
                model: "openai/page-allowance".into(),
                api_key: Some("test-key".into()),
                base_url: Some(server.uri()),
                load_env: Some(false),
                timeout_secs: Some(10),
                max_retries: Some(0),
                ..Default::default()
            }),
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    }
}

async fn extract(config: &ExtractionConfig) -> ExtractedDocument {
    tokio::time::timeout(
        Duration::from_secs(30),
        helpers::extract_bytes_document(&build_distinguishable_pdf(), "application/pdf", config),
    )
    .await
    .expect("PDF extraction deadline")
    .expect("extract three-page PDF")
}

fn assert_unselected_pages_retained(result: &ExtractedDocument, sent: &BTreeSet<usize>) {
    let pages = result.pages.as_ref().expect("page output requested");
    assert_eq!(pages.len(), PAGE_WIDTHS.len());
    for (index, page) in pages.iter().enumerate() {
        let number = index + 1;
        assert_eq!(page.page_number as usize, number);
        if !sent.contains(&number) {
            assert!(
                page.content.contains(LOCAL_TEXT) || page.content.contains(&format!("Native source page {number}")),
                "page {number} lost local and native text: {:?}",
                page.content
            );
        }
    }
}

#[tokio::test]
#[serial_test::serial]
async fn managed_whole_document_ocr_never_sends_pages_outside_the_allowance() {
    let _local = LocalBackendGuard::register();
    for maximum in [0, 1] {
        let server = start_provider().await;
        let result = extract(&ExtractionConfig {
            ocr_mode: xberg::OcrMode::Force,
            ..config(&server, maximum)
        })
        .await;
        let sent = provider_pages(&server).await;
        assert!(
            sent.is_empty(),
            "whole OCR sent pages {sent:?} with allowance {maximum}"
        );
        assert!(
            result.processing_warnings.iter().any(|warning| {
                warning.source == "ocr_pipeline"
                    && warning.message.starts_with("VLM escalation skipped for pages 1-3:")
                    && warning.message.contains(&format!("limit of {maximum} pages"))
            }),
            "missing whole-run refusal for cap {maximum}: {:?}",
            result.processing_warnings
        );
        assert!(result.content.contains(LOCAL_TEXT), "whole OCR lost its local result");
        assert_unselected_pages_retained(&result, &sent);
    }
}

#[tokio::test]
#[serial_test::serial]
async fn forced_ocr_keeps_native_text_when_escalation_is_refused_and_local_ocr_fails() {
    let _local = LocalBackendGuard::register_backend(true);
    let server = start_provider().await;
    let result = extract(&ExtractionConfig {
        ocr_mode: xberg::OcrMode::Force,
        ..config(&server, 0)
    })
    .await;
    let sent = provider_pages(&server).await;
    assert!(sent.is_empty());
    assert!(!result.content.contains(LOCAL_TEXT));
    assert_unselected_pages_retained(&result, &sent);
    assert!(result.ocr_page_failures.is_empty(), "native text covers every page");
    assert!(result.processing_warnings.iter().any(|warning| {
        warning.source == "ocr_pipeline" && warning.message.starts_with("VLM escalation skipped for pages 1-3:")
    }));
}

#[tokio::test]
#[serial_test::serial]
async fn forced_ocr_without_a_refused_escalation_preserves_the_original_failure() {
    let _local = LocalBackendGuard::register_backend(true);
    let server = start_provider().await;
    let mut extraction = config(&server, 0);
    extraction.ocr_mode = xberg::OcrMode::Force;
    let ocr = extraction.ocr.as_mut().expect("fixture OCR config");
    ocr.vlm_fallback = VlmFallbackPolicy::Disabled;
    ocr.pipeline = Some(serde_json::from_value(json!({"stages": [{"backend": LOCAL_BACKEND}]})).unwrap());
    let result = tokio::time::timeout(
        Duration::from_secs(30),
        helpers::extract_bytes_document(&build_distinguishable_pdf(), "application/pdf", &extraction),
    )
    .await
    .expect("PDF extraction deadline");
    assert!(
        result
            .expect_err("unrelated forced OCR failures must still surface")
            .to_string()
            .contains("All OCR pipeline backends failed")
    );
    assert!(provider_pages(&server).await.is_empty());
}

#[tokio::test]
#[serial_test::serial]
async fn managed_whole_document_ocr_sends_all_physical_pages_when_they_fit() {
    let _local = LocalBackendGuard::register();
    let server = start_provider().await;
    let result = extract(&ExtractionConfig {
        ocr_mode: xberg::OcrMode::Force,
        ..config(&server, PAGE_WIDTHS.len())
    })
    .await;

    assert_eq!(provider_pages(&server).await, BTreeSet::from([1, 2, 3]));
    assert!(
        result.content.contains(PROVIDER_TEXT),
        "whole OCR did not retain the provider's result"
    );
    assert!(
        result
            .processing_warnings
            .iter()
            .all(|warning| !warning.message.starts_with("VLM escalation skipped")),
        "{:?}",
        result.processing_warnings
    );
}

#[tokio::test]
#[serial_test::serial]
async fn managed_selected_ocr_shares_one_allowance_across_parallel_pages() {
    let _local = LocalBackendGuard::register();
    let server = start_provider().await;
    let result = extract(&ExtractionConfig {
        ocr_mode: xberg::OcrMode::ForcePages { pages: vec![1, 2, 3] },
        ..config(&server, 1)
    })
    .await;
    let sent = provider_pages(&server).await;
    assert_eq!(sent.len(), 1, "selected OCR must spend one page allowance: {sent:?}");
    assert_unselected_pages_retained(&result, &sent);
}

#[tokio::test]
#[serial_test::serial]
async fn direct_and_always_vlm_keep_reading_every_page() {
    let _local = LocalBackendGuard::register();
    for direct in [true, false] {
        let server = start_provider().await;
        let mut extraction = config(&server, 0);
        extraction.ocr_mode = xberg::OcrMode::Force;
        let ocr = extraction.ocr.as_mut().expect("fixture OCR config");
        if direct {
            ocr.backend = "vlm".into();
            ocr.vlm_fallback = VlmFallbackPolicy::Disabled;
        } else {
            ocr.vlm_fallback = VlmFallbackPolicy::Always;
        }
        let result = extract(&extraction).await;
        assert_eq!(provider_pages(&server).await, BTreeSet::from([1, 2, 3]));
        assert_eq!(result.pages.expect("page output requested").len(), 3);
    }
}
