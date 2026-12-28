//! The repeated labels of a schematic, read by the real engine (#4502).
//!
//! The picture on page 2 of `pdfa_029.pdf` shows "START / STOP" and "48V 50A" twice each, once in
//! large and once in small letters. The engine reads the small ones with a confidence under 0.5.

#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

mod helpers;

use xberg::core::config::{ExtractionConfig, OcrConfig, PageConfig};

#[test]
fn a_schematic_keeps_both_copies_of_each_repeated_label() {
    let path = helpers::get_test_documents_dir().join("pdf/pdfa_029.pdf");
    let bytes = std::fs::read(&path).unwrap_or_else(|error| panic!("required source {}: {error}", path.display()));
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "tesseract".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };
    let result = helpers::extract_bytes_document_blocking(&bytes, "application/pdf", &config).expect("extraction");
    let pages = result.pages;
    let words: Vec<&str> = pages[1].content.split(|c: char| !c.is_alphanumeric()).collect();
    for label in ["START", "STOP", "48V", "50A"] {
        let copies = words.iter().filter(|word| **word == label).count();
        assert_eq!(copies, 2, "{label} on page 2:\n{}", pages[1].content);
    }
    assert_eq!(
        words.iter().filter(|word| **word == "CONTROL").count(),
        1,
        "CONTROL on page 2:\n{}",
        pages[1].content
    );
    for label in ["SET", "SELECT"] {
        assert!(
            words.contains(&label),
            "{label} from the newer read on page 2:\n{}",
            pages[1].content
        );
    }
}
