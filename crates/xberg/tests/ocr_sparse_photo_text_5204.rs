//! A photo whose second, enlarged OCR read holds the printed words beside marks misread from the
//! background must not fall back to the first read, which holds next to none of them (#5204).
#![cfg(all(
    feature = "ocr",
    feature = "bundle-tessdata-eng",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

mod helpers;

use helpers::{extract_bytes_document_blocking, get_test_file_path, skip_if_missing};
use xberg::{ExtractionConfig, OcrConfig};

/// Photos without a resolution, and words printed on them that only the second read holds. The first is
/// TextOCR `76f940b2603a49e7`, the receipt is from CORD; both are CC-BY-4.0.
const PHOTOS: [(&str, &[&str]); 2] = [
    (
        "images/textocr_scene_02.jpg",
        &["ORGANIC", "FAIR", "TRADE", "DARK", "CHOCOLATE"],
    ),
    ("images/cord_receipt_16.jpg", &["TOTAL", "CASH"]),
];

#[test]
fn printed_words_of_a_photo_survive_noise_in_the_second_read() {
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    };
    for (photo, words) in PHOTOS {
        if skip_if_missing(photo) {
            continue;
        }
        let bytes = std::fs::read(get_test_file_path(photo)).unwrap();
        let content = extract_bytes_document_blocking(&bytes, "image/jpeg", &config)
            .unwrap_or_else(|error| panic!("{photo}: {error}"))
            .content;
        for word in words {
            assert!(
                content.split_whitespace().any(|read| read == *word),
                "{photo}: {word} is missing from {content:?}"
            );
        }
    }
}
