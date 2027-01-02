//! A standalone JBIG2 file is read as an image file (#5849).

#![cfg(feature = "ocr")]

mod helpers;

use xberg::core::config::ExtractionConfig;
use xberg::types::{ExtractedDocument, FormatMetadata};

const TWO_LINES: &[u8] = include_bytes!("fixtures/jbig2/two-lines.jb2");

fn assert_jbig2_metadata(document: &ExtractedDocument) {
    let Some(FormatMetadata::Image(image)) = &document.metadata.format else {
        panic!("expected image metadata, got {:?}", document.metadata.format);
    };
    assert_eq!((image.width, image.height, image.format.as_str()), (900, 300, "JBIG2"));
}

#[cfg(feature = "ocr-tesseract-bundled-eng")]
#[test]
fn a_jbig2_file_is_read_by_ocr() {
    let directory = tempfile::tempdir().expect("temporary directory");
    for extension in ["jb2", "jbig2"] {
        let path = directory.path().join(format!("page.{extension}"));
        std::fs::write(&path, TWO_LINES).expect("write the JBIG2 page");
        let config = ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };

        let document = helpers::extract_uri_document_blocking(&path, None, &config).expect("extract the JBIG2 page");

        assert_eq!(
            document.content.split_whitespace().collect::<Vec<_>>().join(" "),
            "The quiet crew measured 3.75 metres at the harbour before sunrise.",
            "{extension}"
        );
        assert_eq!(document.mime_type, "image/x-jbig2");
        assert_jbig2_metadata(&document);
    }
}

#[test]
fn a_jbig2_file_reports_its_size_without_ocr() {
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: xberg::OcrMode::Disabled,
        ..Default::default()
    };

    let document =
        helpers::extract_bytes_document_blocking(TWO_LINES, "image/x-jbig2", &config).expect("read the JBIG2 metadata");

    assert_jbig2_metadata(&document);
}

#[test]
fn unread_jbig2_pages_are_reported() {
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: xberg::OcrMode::Disabled,
        ..Default::default()
    };
    let page_warnings = |content: &[u8]| {
        helpers::extract_bytes_document_blocking(content, "image/x-jbig2", &config)
            .expect("read the JBIG2 metadata")
            .processing_warnings
            .into_iter()
            .filter(|warning| warning.source == "image")
            .map(|warning| warning.message.into_owned())
            .collect::<Vec<_>>()
    };

    assert_eq!(
        page_warnings(include_bytes!("fixtures/jbig2/two-pages.jb2")),
        ["The JBIG2 file has 2 pages; only the first page was read"]
    );
    assert!(page_warnings(TWO_LINES).is_empty());
}
