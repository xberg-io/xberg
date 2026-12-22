//! The OCR pipeline's document page count authenticates with the configured passwords so a
//! user-password PDF's object-stream page tree is counted for the VLM escalation budget (#4574).

use super::{PipelineStageInputs, stage_run_pages};
use crate::core::config::{ExtractionConfig, PdfConfig};

const OBJECT_STREAM_PDF: &[u8] = include_bytes!("../../../../../tests/fixtures/pdf/encrypted_objstm_three_pages.pdf");

fn config(passwords: Option<Vec<String>>) -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        pdf_options: Some(PdfConfig {
            passwords,
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn stage_pages(content: &bytes::Bytes, config: &ExtractionConfig) -> Option<std::ops::Range<usize>> {
    let inputs = PipelineStageInputs {
        content: Some(content),
        images: None,
        #[cfg(feature = "layout-detection")]
        layout_detections: None,
        path: None,
        page_rotation_degrees: 0,
        skip_document_global_heuristic: false,
        points_per_pixel_override: None,
        page_ocr_hints: None,
        page_index_offset: 0,
        detached_page: None,
    };
    stage_run_pages(&inputs, config)
}

#[test]
fn the_vlm_budget_page_count_authenticates_with_the_configured_passwords() {
    let content = bytes::Bytes::from_static(OBJECT_STREAM_PDF);
    assert_eq!(
        stage_pages(&content, &config(Some(vec!["wrong".to_string(), "secret".to_string()]))),
        Some(0..3)
    );
    assert_eq!(stage_pages(&content, &config(None)), None);
}
