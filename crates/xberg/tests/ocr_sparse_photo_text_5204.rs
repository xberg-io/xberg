//! A photo whose second, enlarged OCR read holds the printed words beside marks misread from the
//! background must not fall back to the first read, which holds next to none of them (#5204).
#![cfg(all(
    feature = "ocr",
    feature = "ocr-tesseract-bundled-eng",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

mod helpers;

use helpers::{extract_bytes_document_blocking, get_test_file_path};
use sha2::{Digest, Sha256};
use xberg::{ExtractionConfig, OcrConfig};

/// Photos without a resolution, the digest of each, and words printed on them that only the second read
/// holds. The first is TextOCR `76f940b2603a49e7`, the receipt is from CORD; both are CC-BY-4.0.
const PHOTOS: [(&str, &str, &[&str]); 2] = [
    (
        "images/textocr_scene_02.jpg",
        "27c84ed9d5405d6b90890d5a9f8dce93e875d94661a87cac0f811865905df954",
        &["ORGANIC", "FAIR", "TRADE", "DARK", "CHOCOLATE"],
    ),
    (
        "images/cord_receipt_16.jpg",
        "57566da33adb2f2eb9d10f73627681a743e9acc1b026415df2b2068b07b3a965",
        &["TOTAL", "CASH"],
    ),
];

/// A missing photo fails the test instead of skipping it: without both there is no check at all.
fn photo(path: &str, sha256: &str) -> Vec<u8> {
    let bytes = std::fs::read(get_test_file_path(path)).unwrap_or_else(|error| {
        panic!("{path}: {error}; run `python3 scripts/fetch_corpus.py --include '{path}'` in test_documents")
    });
    assert_eq!(hex::encode(Sha256::digest(&bytes)), sha256, "{path}");
    bytes
}

#[test]
fn printed_words_of_a_photo_survive_noise_in_the_second_read() {
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    };
    let mut missing = Vec::new();
    for (path, sha256, words) in PHOTOS {
        let content = extract_bytes_document_blocking(&photo(path, sha256), "image/jpeg", &config)
            .unwrap_or_else(|error| panic!("{path}: {error}"))
            .content;
        let lost: Vec<_> = words
            .iter()
            .filter(|word| !content.split_whitespace().any(|read| read == **word))
            .collect();
        if !lost.is_empty() {
            missing.push(format!("{path}: {lost:?} missing from {content:?}"));
        }
    }
    assert!(missing.is_empty(), "{}", missing.join("\n"));
}
