//! The automatic route keeps the usage of every billed OCR request, also of a read whose text it
//! does not use.

use super::*;
use crate::pdf::metadata::{PdfExtractionMetadata, PdfMetadata};
use crate::types::{LlmUsage, OcrPageFailure};

fn usage(source: &str) -> LlmUsage {
    LlmUsage {
        source: source.to_string(),
        ..Default::default()
    }
}

fn sources(routing: &OcrRoutingState) -> Vec<&str> {
    routing.llm_usage.iter().map(|usage| usage.source.as_str()).collect()
}

fn whole_read(discarded_visible_native_page: bool) -> WholePageOcrOutput {
    (
        "whole read".to_string(),
        Vec::new(),
        Vec::new(),
        None,
        vec![usage("vlm_ocr"), usage("vlm_formula")],
        vec!["whole read".to_string()],
        None,
        Vec::new(),
        Default::default(),
        Default::default(),
        (None, None),
        None,
        Vec::new(),
        discarded_visible_native_page,
    )
}

fn retry_run(failures: Vec<OcrPageFailure>) -> ocr::MixedOcrRun {
    ocr::MixedOcrRun {
        output: (
            "retry".to_string(),
            Default::default(),
            Default::default(),
            vec![usage("vlm_region")],
            None,
            Vec::new(),
            Default::default(),
            Default::default(),
            Vec::new(),
            failures,
        ),
        #[cfg(feature = "formula-recognition")]
        formula_layout_inputs: None,
        #[cfg(feature = "layout-detection")]
        layout_inputs: None,
    }
}

#[test]
fn a_discarded_whole_read_keeps_its_usage() {
    let gate = AutoGate {
        failing_pages: Vec::new(),
        fallback: true,
        native_script_pages: Vec::new(),
        total_chars: 0,
        alnum_ws_chars: 0,
        alnum_ws_ratio: 0.0,
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        probe_reads: None,
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        picture_candidates: Vec::new(),
    };
    let mut routing = OcrRoutingState::default();

    let routed = discard_whole_read(&mut routing, None, "native".to_string(), &gate, whole_read(false));

    assert_eq!(routed, ("native".to_string(), ExtractionMethod::Native));
    assert_eq!(sources(&routing), ["vlm_ocr", "vlm_formula"]);
}

#[test]
fn a_whole_read_that_keeps_the_native_text_keeps_its_usage() {
    let metadata = PdfExtractionMetadata {
        title: None,
        subject: None,
        authors: None,
        keywords: None,
        created_at: None,
        modified_at: None,
        created_by: None,
        pdf_specific: PdfMetadata {
            fabricated_text_pages: Some(Vec::new()),
            implausible_text_pages: Some(Vec::new()),
            ..Default::default()
        },
        page_structure: None,
    };
    let mut routing = OcrRoutingState::default();

    let routed = adopt_whole_read(&mut routing, &metadata, "native words".to_string(), whole_read(true));

    assert_eq!(routed, ("native words".to_string(), ExtractionMethod::Native));
    assert_eq!(sources(&routing), ["vlm_ocr", "vlm_formula"]);
}

#[test]
fn an_adopted_targeted_retry_keeps_the_usage_of_the_whole_read() {
    let mut routing = OcrRoutingState::default();

    let adopted = settle_targeted_retry(&mut routing, retry_run(Vec::new()), &Ok(whole_read(false)), &[1], &[1]);

    assert_eq!(adopted.map(|(text, _)| text).as_deref(), Some("retry"));
    assert_eq!(sources(&routing), ["vlm_region", "vlm_ocr", "vlm_formula"]);
}

#[test]
fn a_rejected_targeted_retry_keeps_its_usage() {
    let failure = OcrPageFailure {
        page: 1,
        error: "unread".to_string(),
        recovered: false,
    };
    let mut routing = OcrRoutingState::default();

    let adopted = settle_targeted_retry(
        &mut routing,
        retry_run(vec![failure]),
        &Ok(whole_read(false)),
        &[],
        &[1],
    );

    assert_eq!(adopted, None);
    assert_eq!(sources(&routing), ["vlm_region"]);
}
