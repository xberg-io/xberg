//! Issue #4518: a CMYK ICC profile whose A2B0 table is an `mAB ` lookup table made qcms hit
//! `debug_assert!(false, "unexpected colorspace")`, so extracting the document panicked in
//! builds with debug assertions.

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use xberg::core::config::{ExtractionConfig, ImageExtractionConfig};

const PDF: &[u8] = include_bytes!("fixtures/cmyk_mab_profile_4518.pdf");

#[test]
fn cmyk_mab_profile_extracts_images_without_panicking() {
    let config = ExtractionConfig {
        use_cache: false,
        images: Some(ImageExtractionConfig {
            extract_images: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let result = extract_bytes_document_blocking(PDF, "application/pdf", &config)
        .expect("the document must extract without error");
    assert!(result.content.contains("CMYK profile"), "got {:?}", result.content);
    let images = result.images.expect("extract_images=true must populate result.images");
    assert_eq!(images.len(), 1, "the soft-masked CMYK image must be extracted");
}
