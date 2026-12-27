//! A page whose read takes the native lines back keeps its node boxes in page points (#4836).
//!
//! The read of a pipeline stage is in the frame of the image that the backend processed. Tesseract
//! resamples a 150 dpi render to 300 dpi, so that frame is twice the render. The boxes of such a
//! page were converted with the size of the render: twice the size of the page.
#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

use xberg::types::{BoundingBox, ExtractedDocument, ExtractionMethod};
use xberg::{ExtractInput, ExtractionConfig, OcrConfig, OcrPipelineConfig, OcrPipelineStage, OutputFormat};

/// An OCR block with one Tesseract pipeline stage, or the default OCR block.
fn ocr_block(with_pipeline: bool) -> OcrConfig {
    let pipeline = with_pipeline.then(|| OcrPipelineConfig {
        stages: vec![OcrPipelineStage {
            backend: "tesseract".to_string(),
            priority: 100,
            language: None,
            tesseract_config: None,
            paddle_ocr_settings: None,
            vlm_config: None,
            backend_options: None,
            preprocessing: None,
        }],
        quality_thresholds: Default::default(),
    });
    OcrConfig {
        pipeline,
        ..Default::default()
    }
}

/// An automatic read of the page that is a scan between two typed lines.
async fn read(with_pipeline: bool, output_format: OutputFormat) -> ExtractedDocument {
    let pdf = include_bytes!("fixtures/ocr/drawn_letters_4790/issue_scan.pdf");
    let config = ExtractionConfig {
        use_cache: false,
        include_document_structure: true,
        ocr: Some(ocr_block(with_pipeline)),
        output_format,
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None);
    let mut output = xberg::extract(input, &config).await.expect("extract the page");
    output.results.remove(0)
}

fn node_boxes(document: &ExtractedDocument) -> Vec<BoundingBox> {
    let structure = document.document.as_ref().expect("document structure");
    structure.nodes.iter().filter_map(|node| node.bbox).collect()
}

#[tokio::test]
async fn the_boxes_of_a_read_joined_with_native_lines_are_in_page_points() {
    // The page is US Letter. The lines of the scan start 72 points from the left edge and the
    // longest is about 300 points wide.
    let (width, height) = (612.0, 792.0);
    for with_pipeline in [true, false] {
        for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
            let case = format!("pipeline {with_pipeline}, {output_format:?}");
            let document = read(with_pipeline, output_format).await;
            assert_eq!(
                document.extraction_method,
                Some(ExtractionMethod::Mixed),
                "{case}: OCR must read the page"
            );
            let boxes = node_boxes(&document);
            assert!(!boxes.is_empty(), "{case}: the read must carry boxes");
            for bbox in &boxes {
                assert!(
                    bbox.x0 >= 0.0 && bbox.x0 < bbox.x1 && bbox.x1 <= width,
                    "{case}: {bbox:?} must lie inside the page"
                );
                assert!(
                    bbox.y0 >= 0.0 && bbox.y0 < bbox.y1 && bbox.y1 <= height,
                    "{case}: {bbox:?} must lie inside the page"
                );
            }
            // A box that is converted with the wrong frame, or twice, is at the wrong place: it is
            // twice or half the size.
            let left = boxes.iter().map(|bbox| bbox.x0).fold(f64::MAX, f64::min);
            let widest = boxes.iter().map(|bbox| bbox.x1 - bbox.x0).fold(0.0, f64::max);
            assert!(
                (66.0..=78.0).contains(&left),
                "{case}: the lines start at {left}, not near 72"
            );
            assert!(
                (285.0..=315.0).contains(&widest),
                "{case}: the longest line is {widest} wide, not near 300"
            );
        }
    }
}
