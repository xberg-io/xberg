//! Regression test for https://github.com/xberg-io/xberg/issues/4347
//!
//! On a PDF with no text layer, `document.nodes[].bbox` was left in pixels of the OCR raster.

#![cfg(all(feature = "pdf", feature = "ocr"))]

use xberg::core::config::{ExtractInput, ExtractionConfig, OcrConfig, OutputFormat};
use xberg::types::{BoundingBox, ExtractedDocument};

async fn extract_scanned_hello(output_format: OutputFormat) -> ExtractedDocument {
    let bytes = std::fs::read(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ocr/scanned_hello.pdf"),
    )
    .expect("fixture must exist");
    let config = ExtractionConfig {
        output_format,
        include_document_structure: true,
        use_cache: false,
        ocr: Some(OcrConfig {
            backend: "tesseract".into(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        ..Default::default()
    };
    let result = xberg::extract(
        ExtractInput::from_bytes(bytes, "application/pdf", Some("scanned_hello.pdf".to_string())),
        &config,
    )
    .await
    .expect("scanned_hello.pdf must extract");
    result.results.into_iter().next().expect("one document")
}

fn node_boxes(document: &ExtractedDocument) -> Vec<BoundingBox> {
    let structure = document.document.as_ref().expect("document structure");
    structure.nodes.iter().filter_map(|node| node.bbox).collect()
}

#[tokio::test]
async fn node_boxes_of_a_fully_scanned_pdf_are_in_page_points() {
    for output_format in [OutputFormat::Markdown, OutputFormat::Plain] {
        let document = extract_scanned_hello(output_format.clone()).await;
        let page = document
            .metadata
            .pages
            .as_ref()
            .and_then(|pages| pages.pages.as_ref())
            .and_then(|pages| pages.first())
            .and_then(|page| page.dimensions)
            .expect("page dimensions");
        let boxes = node_boxes(&document);

        assert!(!boxes.is_empty(), "{output_format:?}: the OCR read must carry boxes");
        for bbox in &boxes {
            assert!(
                bbox.x0 >= 0.0 && bbox.x0 < bbox.x1 && bbox.x1 <= page.width,
                "{output_format:?}: {bbox:?} must lie inside the {page:?} page"
            );
            assert!(
                bbox.y0 >= 0.0 && bbox.y0 < bbox.y1 && bbox.y1 <= page.height,
                "{output_format:?}: {bbox:?} must lie inside the {page:?} page"
            );
            // The fixture's text is in the top half, which a bottom-left origin puts above the middle.
            assert!(
                bbox.y0 > page.height / 2.0,
                "{output_format:?}: {bbox:?} is upside down"
            );
        }
    }
}

/// The Letter fixture's own size drives the scale: the Markdown route's boxes must agree with the
/// Plain route's, which are already in points, within a point.
#[tokio::test]
async fn markdown_node_boxes_match_the_plain_boxes_on_a_letter_page() {
    let plain = node_boxes(&extract_scanned_hello(OutputFormat::Plain).await);
    let markdown = node_boxes(&extract_scanned_hello(OutputFormat::Markdown).await);

    let union = |boxes: &[BoundingBox]| {
        boxes.iter().fold((f64::MAX, f64::MAX, f64::MIN, f64::MIN), |acc, b| {
            (acc.0.min(b.x0), acc.1.min(b.y0), acc.2.max(b.x1), acc.3.max(b.y1))
        })
    };
    assert!(
        !plain.is_empty() && !markdown.is_empty(),
        "both routes must carry boxes"
    );
    let (plain, markdown) = (union(&plain), union(&markdown));
    for (name, a, b) in [
        ("x0", plain.0, markdown.0),
        ("y0", plain.1, markdown.1),
        ("x1", plain.2, markdown.2),
        ("y1", plain.3, markdown.3),
    ] {
        assert!((a - b).abs() <= 1.0, "{name}: plain {plain:?} vs markdown {markdown:?}");
    }
}
