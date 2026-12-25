#![cfg(all(
    feature = "ocr",
    feature = "pdf",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

//! A scan whose retry read has a low confidence stays readable under the default policy on the
//! page-level OCR route. The pipeline and single-backend routes are tested in `pipeline`.

use async_trait::async_trait;
use xberg::plugins::{
    ConfidenceSemantics, OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend,
};
use xberg::{ExtractInput, ExtractedDocument, ExtractionConfig, OcrConfig, extract as extract_public};

const RENDERING_SCAN: &[u8] = include_bytes!("../../../fixtures/repros/label-scan-over-image-budget/label-scan.pdf");
const PROSE: &str = "The river runs past the old mill and into the lake below the town where the farmers \
wait for the fields to dry each spring before the planting begins again";

/// Reads nothing from a page raster and PROSE at a confidence of 40 from an embedded JPEG.
struct LowConfidenceBackend {
    name: String,
}

impl Plugin for LowConfidenceBackend {
    fn name(&self) -> &str {
        &self.name
    }
    fn version(&self) -> String {
        "1".to_owned()
    }
    fn initialize(&self) -> xberg::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> xberg::Result<()> {
        Ok(())
    }
}

#[async_trait]
impl OcrBackend for LowConfidenceBackend {
    async fn process_image(&self, bytes: &[u8], _: &OcrConfig) -> xberg::Result<ExtractedDocument> {
        let mut result = ExtractedDocument::default();
        if bytes.starts_with(&[0xff, 0xd8]) {
            result.content = PROSE.to_owned();
            result
                .metadata
                .additional
                .insert("mean_text_conf".into(), serde_json::json!(40.0));
        }
        Ok(result)
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn capabilities(&self) -> xberg::plugins::OcrCapabilities {
        xberg::plugins::OcrCapabilities {
            confidence_semantics: ConfidenceSemantics::Legibility { scale_max: 100.0 },
            ..Default::default()
        }
    }
}

struct Registered(String);
impl Drop for Registered {
    fn drop(&mut self) {
        let _ = unregister_ocr_backend(&self.0);
    }
}

fn config(backend: &str, discard: bool, explicit_pipeline: bool, budget: usize) -> ExtractionConfig {
    xberg::configure_runtime(&xberg::ConcurrencyConfig {
        max_threads: Some(1),
        max_concurrent_ocr: None,
    })
    .expect("size the process before the first extraction");
    let mut ocr = serde_json::json!({
        "backend": backend,
        "language": ["eng"],
        "quality_thresholds": {"discard_suspected_ocr_noise": discard},
    });
    if explicit_pipeline {
        ocr["pipeline"] = serde_json::json!({"stages": [{"backend": backend}]});
    }
    let mut config: ExtractionConfig = serde_json::from_value(serde_json::json!({
        "use_cache": false,
        "ocr": ocr,
        "pages": {"extract_pages": true},
    }))
    .expect("scripted-backend configuration");
    config
        .security_limits
        .get_or_insert_with(Default::default)
        .max_content_size = budget;
    config
}

fn extract(name: &str, pdf: &[u8], config: &ExtractionConfig) -> xberg::Result<ExtractedDocument> {
    let _registered = {
        register_ocr_backend(std::sync::Arc::new(LowConfidenceBackend { name: name.to_owned() })).unwrap();
        Registered(name.to_owned())
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("integration runtime");
    let mut result = runtime.block_on(extract_public(
        ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None),
        config,
    ))?;
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    Ok(result.results.pop().expect("one extracted document"))
}

fn assert_kept(document: &ExtractedDocument) {
    assert!(document.content.contains("river runs past"), "{:?}", document.content);
    assert!(
        document
            .ocr_page_failures
            .as_deref()
            .unwrap_or_default()
            .iter()
            .all(|failure| failure.recovered),
        "{:?}",
        document.ocr_page_failures
    );
}

#[test]
fn a_low_confidence_retry_read_is_kept_on_the_page_ocr_route() {
    let name = "low-confidence-3667-page";
    let kept = extract(name, RENDERING_SCAN, &config(name, false, false, 512 * 1024 * 1024)).expect("kept");
    assert_kept(&kept);
}

/// With the default policy the page-level OCR route keeps the read; with `discard_suspected_ocr_noise`
/// the same read is refused and the page is left empty, as an unread page is.
#[test]
fn the_page_ocr_route_follows_the_callers_policy_for_a_low_confidence_retry_read() {
    let name = "low-confidence-3667-page-discard";
    let document = extract(name, RENDERING_SCAN, &config(name, true, false, 512 * 1024 * 1024)).expect("extracts");
    assert!(!document.content.contains("river runs past"), "{:?}", document.content);
}
