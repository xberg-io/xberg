#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "layout-detection",
    feature = "bundle-tessdata-eng"
))]

mod helpers;

use helpers::{extract_uri_document_blocking, get_test_documents_dir};
use sha2::{Digest, Sha256};
use std::path::Path;
use unicode_normalization::UnicodeNormalization as _;
use xberg::types::ExtractionMethod;
use xberg::{ExtractionConfig, OcrConfig, OcrMode, OutputFormat, PageConfig};

fn layout_config() -> ExtractionConfig {
    let base = ExtractionConfig {
        use_cache: false,
        enable_quality_processing: false,
        output_format: OutputFormat::Markdown,
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "tesseract".to_string(),
            language: vec!["eng".to_string()],
            pipeline: Some(
                serde_json::from_value(serde_json::json!({
                    "stages": [{"backend": "tesseract", "priority": 100}]
                }))
                .expect("a one-stage Tesseract pipeline"),
            ),
            ..Default::default()
        }),
        layout: Some(xberg::core::config::layout::LayoutDetectionConfig::default()),
        ..base
    }
}

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[allow(clippy::print_stderr)]
fn verify(page: &str, pdf_sha: &str, snapshot_sha: &str) {
    let source = get_test_documents_dir()
        .join("pdf/regression_pages")
        .join(format!("{page}.pdf"));
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pdf");
    let native = std::fs::read(fixtures.join("regression_pages").join(format!("{page}.md")))
        .expect("tracked native snapshot");
    let candidate = std::fs::read(
        fixtures
            .join("regression_pages_ocr")
            .join(format!("{page}.md")),
    )
    .expect("tracked OCR snapshot");
    assert_eq!(
        sha256(&native),
        snapshot_sha,
        "independent native snapshot pin: {page}"
    );
    assert!(
        native == candidate,
        "OCR candidate snapshot bytes differ: {page}"
    );
    assert_eq!(
        sha256(&std::fs::read(&source).expect("pinned PDF")),
        pdf_sha,
        "source pin: {page}"
    );

    let disabled = ExtractionConfig {
        use_cache: false,
        enable_quality_processing: false,
        output_format: OutputFormat::Markdown,
        ocr_mode: OcrMode::Disabled,
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    for (configuration, config) in [("disabled", disabled), ("ocr_layout", layout_config())] {
        let doc = extract_uri_document_blocking(&source, Some("application/pdf"), &config)
            .unwrap_or_else(|_| panic!("extraction failed: {page} {configuration}"));
        let method = doc
            .extraction_method
            .map_or("unrecorded", ExtractionMethod::as_str);
        let raw_match = u8::from(doc.content.as_bytes() == native.as_slice());
        let nfc_match =
            u8::from(doc.content.nfc().collect::<String>().as_bytes() == native.as_slice());
        let page_count = doc.pages.len();
        let page_raw_match = u8::from(matches!(
            doc.pages.as_slice(),
            [page] if page.content.as_bytes() == native.as_slice()
        ));
        let page_suffix_match = u8::from(matches!(
            doc.pages.as_slice(),
            [page] if doc.content.ends_with(&page.content)
        ));
        let words = doc.content.split_whitespace().count();
        eprintln!(
            "proof5996_parity page={page} configuration={configuration} method={method} words={words} raw_match={raw_match} nfc_match={nfc_match} page_count={page_count} page_raw_match={page_raw_match} page_suffix_match={page_suffix_match}"
        );
        assert_eq!(
            doc.extraction_method,
            Some(ExtractionMethod::Native),
            "actual method: {page} {configuration}"
        );
        assert!(
            words > 0
                && raw_match == 1
                && page_count == 1
                && page_raw_match == 1
                && page_suffix_match == 1,
            "direct and page-suffix snapshot parity: {page} {configuration}"
        );
    }
}

#[test]
fn parity_gsa_sf1449_p2() {
    verify(
        "gsa-sf1449-p2",
        "d0215541132aa27ca81242dd2872ddeeff6a4627944f709c7dd21cca2f3b6d39",
        "3c57f5a859cc573f9e4f7bc1a324d1d43dcd1a90afed37099173e9caa6abd821",
    );
}

#[test]
fn parity_gutenberg_38769_p281() {
    verify(
        "gutenberg-38769-p281",
        "f1eec65c83ef463e4f28424a4e82b38e0e83be577dbc58337995cabba1c4e393",
        "5ab882e31cf803b106c0db387819b1b9e447381b764ae987ae86380acaa1a849",
    );
}

#[test]
fn parity_irs_p946_2024_p4() {
    verify(
        "irs-p946--2024-p4",
        "fab06dc4b3478e30e6978c00da0e69afd83b8a41a1b65d401ea3a44437e945e3",
        "a44fc02ac71d6978dc04b91074ad5160675eb54ed2c093e87cfb9b84d93c4195",
    );
}

#[test]
fn parity_usgs_ofr20221090_p26() {
    verify(
        "usgs-ofr20221090-p26",
        "c3d70969dab0e73621ffdd9e7b770d64e250840a5bd49fbd00c6d70da0b0947e",
        "e39e32fc784a88a5d43e2196b7d6b448702da7a8671b5e520f18e6a2e7beb8af",
    );
}
