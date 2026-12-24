#![cfg(all(
    feature = "ocr",
    feature = "pdf",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

use std::sync::Mutex;

use xberg::{ExtractInput, ExtractedDocument, ExtractionConfig, ExtractionMethod, extract as extract_public};

const COLOR: &[u8] = include_bytes!("../../../fixtures/repros/large-scan-4991/scan.pdf");
const GRAY: &[u8] = include_bytes!("../../../fixtures/repros/large-scan-4991/scan-gray.pdf");
const STRIP_WARNING: &str = "source-image strips.";

fn acquire_ocr_slot() -> std::sync::MutexGuard<'static, ()> {
    static OCR_SLOT: Mutex<()> = Mutex::new(());
    OCR_SLOT.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn extract(bytes: &[u8], config: &ExtractionConfig) -> xberg::Result<ExtractedDocument> {
    let _slot = acquire_ocr_slot();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("integration runtime");
    let mut result = runtime.block_on(extract_public(
        ExtractInput::from_bytes(bytes.to_vec(), "application/pdf", None),
        config,
    ))?;
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.results.len(), 1);
    Ok(result.results.pop().expect("one extracted document"))
}

fn words(text: &str) -> Vec<&str> {
    text.split_whitespace()
        .map(|word| word.trim_matches(|character: char| !character.is_ascii_alphanumeric()))
        .filter(|word| !word.is_empty())
        .collect()
}

fn assert_large_scan_read(document: &ExtractedDocument) {
    assert_eq!(document.extraction_method, Some(ExtractionMethod::Ocr));
    assert!(document.metadata.ocr_used);
    assert!(
        document
            .processing_warnings
            .iter()
            .any(|warning| warning.message.contains(STRIP_WARNING)),
        "{:?}",
        document.processing_warnings
    );
    assert_eq!(words(&document.content).len(), 480, "{}", document.content);
    let pages = document
        .pages
        .as_ref()
        .expect("the extracted document must include per-page results");
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].page_number, 1);
    assert_eq!(words(&pages[0].content).len(), 480, "{}", pages[0].content);
}

#[test]
fn default_settings_read_large_colour_and_gray_scans_without_configuration() {
    for (bytes, value) in [
        (
            COLOR,
            serde_json::json!({ "use_cache": false, "output_format": "plain", "pages": { "extract_pages": true } }),
        ),
        (
            GRAY,
            serde_json::json!({ "use_cache": false, "output_format": "plain", "pages": { "extract_pages": true } }),
        ),
        (
            COLOR,
            serde_json::json!({ "use_cache": false, "pages": { "extract_pages": true } }),
        ),
        (
            GRAY,
            serde_json::json!({
                "use_cache": false,
                "output_format": "plain",
                "ocr": { "backend": "tesseract" },
                "pages": { "extract_pages": true },
            }),
        ),
    ] {
        let config: ExtractionConfig = serde_json::from_value(value).expect("supported extraction configuration");
        let document = extract(bytes, &config).expect("the default limits must read the scan");
        assert_large_scan_read(&document);
    }
}

#[test]
fn a_budget_below_the_source_strips_names_the_setting() {
    let mut config: ExtractionConfig =
        serde_json::from_value(serde_json::json!({ "use_cache": false, "output_format": "plain" })).unwrap();
    config
        .security_limits
        .get_or_insert_with(Default::default)
        .max_content_size = 16 * 1024 * 1024;
    let error = extract(COLOR, &config).expect_err("a 16 MiB budget cannot admit the source strips");
    let message = error.to_string();
    assert!(
        message.contains("security_limits.max_content_size"),
        "the refusal must name the setting: {message}"
    );
}
