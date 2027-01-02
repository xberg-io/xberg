//! NACA Report 1135 p25 (#2425): a junk invisible text layer sits over a full-page 300 dpi CCITT
//! scan. Automatic OCR must read the scan instead of keeping the layer.
#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "bundle-tessdata-eng"
))]
#![allow(clippy::print_stderr)]
// ~keep: test binaries print the p25 confidence margin by design; org logging policy exempts tests
mod helpers;
use helpers::get_test_documents_dir;
use sha2::{Digest, Sha256};
use xberg::{ExtractInput, ExtractionConfig, OcrConfig};

const PAGE: &str = "pdf/regression_pages/nasa-naca-report-1135-p25.pdf";
const PAGE_SHA256: &str = "1696465613177c9059fea2edd8a109c753c649fdfb80cf33712d9d890f0a3ed0";
/// Words of the junk layer in the native output. The rebuild of a scan's text layer writes spaces
/// between its strings (#4803) and between table entries of neighbouring rows that cover each other (#6187).
/// The layer draws `3 26` and `3 48` with no point between, and none is added. ~keep
const NATIVE_WORDS: usize = 2493;
const FETCH_HINT: &str = "The corpus is fetched with: python3 test_documents/scripts/fetch_corpus.py";

fn page_bytes() -> Vec<u8> {
    let path = get_test_documents_dir().join(PAGE);
    let bytes = std::fs::read(&path)
        .unwrap_or_else(|e| panic!("NACA 1135 p25 fixture {path:?} is missing ({e}). {FETCH_HINT}"));
    assert_eq!(
        hex::encode(Sha256::digest(&bytes)),
        PAGE_SHA256,
        "NACA 1135 p25 fixture {path:?} changed. {FETCH_HINT}"
    );
    bytes
}

async fn read(config: ExtractionConfig) -> xberg::ExtractedDocument {
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig::default()),
        ..config
    };
    let output = xberg::extract(ExtractInput::from_bytes(page_bytes(), "application/pdf", None), &config)
        .await
        .expect("extract NACA 1135 p25");
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    <[_; 1]>::try_from(output.results)
        .expect("one document")
        .into_iter()
        .next()
        .unwrap()
}

fn words(document: &xberg::ExtractedDocument) -> Vec<&str> {
    document.content.split_whitespace().collect()
}

/// The words of `left` that `right` does not hold as often, in order of their last places.
fn words_without<'a>(left: &[&'a str], right: &[&str]) -> Vec<&'a str> {
    let mut counts = std::collections::HashMap::new();
    for word in right {
        *counts.entry(*word).or_insert(0usize) += 1;
    }
    left.iter()
        .filter(|word| match counts.get_mut(**word) {
            Some(count) if *count > 0 => {
                *count -= 1;
                false
            }
            _ => true,
        })
        .copied()
        .collect()
}

#[tokio::test]
async fn automatic_ocr_replaces_the_junk_invisible_layer_over_the_ccitt_scan() {
    let native = read(ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        ..Default::default()
    })
    .await;
    assert_eq!(words(&native).len(), NATIVE_WORDS);
    assert!(
        native.content.contains("COMMI2\"rEE"),
        "the junk layer spells the heading wrongly"
    );

    let forced = read(ExtractionConfig {
        ocr_mode: xberg::OcrMode::Force,
        ..Default::default()
    })
    .await;
    let automatic = read(ExtractionConfig {
        pages: Some(xberg::core::config::PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    })
    .await;
    assert!(automatic.metadata.ocr_used);
    assert!(words(&automatic).contains(&"COMMITTEE"));
    assert!(!automatic.content.contains("COMMI2\"rEE"));
    let missing = words_without(&words(&forced), &words(&automatic));
    assert!(missing.is_empty(), "automatic OCR lacks words of the read: {missing:?}");
    // The table lost the `2.` of `2.12900`. Automatic OCR joins it to the line behind it and keeps that
    // line beside the table; a forced read judges the two apart and finds each in the table.
    let extra = words_without(&words(&automatic), &words(&forced));
    assert_eq!(
        extra,
        ["2.", "GA.", "48"],
        "automatic OCR adds no word of the junk layer"
    );
    assert!(words(&automatic).len() > 2000, "{}", words(&automatic).len());
    // The replacement needs a calibrated score of at least the default 0.75 gate. Record the
    // margin so CI on each architecture shows it.
    let score = automatic.pages[0].ocr_confidence.as_ref().and_then(|c| c.score);
    eprintln!("NACA 1135 p25 OCR mean confidence score: {score:?}");
    assert!(score.is_some_and(|score| score >= 0.75), "{score:?}");
}

#[tokio::test]
async fn a_tight_preview_budget_keeps_the_native_layer_of_the_ccitt_scan() {
    let automatic = read(ExtractionConfig {
        security_limits: Some(xberg::extractors::security::SecurityLimits {
            max_iterations: 500_000,
            ..Default::default()
        }),
        ..Default::default()
    })
    .await;
    assert!(!automatic.metadata.ocr_used);
    assert_eq!(words(&automatic).len(), NATIVE_WORDS);
    // The fractions that the corpus check missed while neighbouring table rows were joined (#6187).
    let numbers: std::collections::HashSet<_> = automatic.content.split(|c: char| !c.is_alphanumeric()).collect();
    for fraction in ["313", "323", "343", "463", "573", "583", "823", "853", "863"] {
        assert!(numbers.contains(fraction), "{fraction} is not a number of its own");
    }
}

#[tokio::test]
async fn the_other_audited_naca_1135_layers_keep_their_native_text() {
    for page in [4, 5, 8, 12, 23, 32, 40, 53] {
        let path = get_test_documents_dir().join(format!("pdf/regression_pages/nasa-naca-report-1135-p{page}.pdf"));
        let bytes = std::fs::read(&path)
            .unwrap_or_else(|e| panic!("NACA 1135 p{page} fixture {path:?} is missing ({e}). {FETCH_HINT}"));
        let extract = |disable_ocr| {
            let config = ExtractionConfig {
                ocr_mode: if disable_ocr {
                    xberg::OcrMode::Disabled
                } else {
                    xberg::OcrMode::Auto
                },
                use_cache: false,
                ocr: Some(OcrConfig::default()),
                ..Default::default()
            };
            let input = ExtractInput::from_bytes(bytes.clone(), "application/pdf", None);
            async move {
                xberg::extract(input, &config)
                    .await
                    .expect("extract NACA 1135 page")
                    .results
                    .remove(0)
            }
        };
        let native = extract(true).await;
        let automatic = extract(false).await;
        assert!(!automatic.metadata.ocr_used, "p{page}");
        assert_eq!(automatic.content, native.content, "p{page}");
    }
}
