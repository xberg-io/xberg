//! The automatic route keeps the usage of every billed OCR request, also of a read whose text it
//! does not use.

use super::*;
use crate::extractors::pdf::page_model::{MixedOcrPages, WholePageOcr, WholeReadDiscard};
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

fn whole_read(discarded_visible_native_page: bool) -> WholePageOcr {
    WholePageOcr {
        text: "whole read".to_string(),
        tables: Vec::new(),
        elements: Vec::new(),
        document: None,
        llm_usage: vec![usage("vlm_ocr"), usage("vlm_formula")],
        page_texts: vec!["whole read".to_string()],
        page_rasters: None,
        formulas: Vec::new(),
        preprocessing_by_page: Default::default(),
        confidence_by_page: Default::default(),
        layout_gate_audit: (None, None),
        layout_warning: None,
        layout_render_warnings: Vec::new(),
        discard: WholeReadDiscard {
            pages: if discarded_visible_native_page {
                vec![1]
            } else {
                Vec::new()
            },
            visible_native_page: discarded_visible_native_page,
        },
    }
}

fn retry_run(failures: Vec<OcrPageFailure>) -> ocr::MixedOcrRun {
    ocr::MixedOcrRun {
        discarded_pipeline_pages: Vec::new(),
        #[cfg(ocr_native)]
        single_tesseract_discard: false,
        pages: MixedOcrPages {
            text: "retry".to_string(),
            results_map: Default::default(),
            structured_pages: Default::default(),
            llm_usage: vec![usage("vlm_region")],
            page_rasters: None,
            formulas: Vec::new(),
            preprocessing_by_page: Default::default(),
            confidence_by_page: Default::default(),
            warnings: Vec::new(),
            page_failures: failures,
        },
        #[cfg(feature = "formula-recognition")]
        formula_layout_inputs: None,
        #[cfg(all(feature = "layout-detection", feature = "ocr", not(target_arch = "wasm32")))]
        layout_inputs: None,
    }
}

#[test]
fn a_discarded_whole_read_keeps_its_usage() {
    let gate = AutoGate {
        failing_pages: Vec::new(),
        fallback: true,
        native_script_pages: Vec::new(),
        refused_layer_pages: Vec::new(),
        total_chars: 0,
        alnum_ws_chars: 0,
        alnum_ws_ratio: 0.0,
        #[cfg(ocr_native)]
        probe_reads: None,
        #[cfg(ocr_native)]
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
    let config = crate::core::config::ExtractionConfig::default();
    let native_sources = NativePageSources {
        config: &config,
        page_contents: None,
        boundaries: None,
    };

    let routed = adopt_whole_read(
        &mut routing,
        native_sources,
        &metadata,
        "native words".to_string(),
        whole_read(true),
        &[],
    );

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

/// A blank page can keep its native text, but an intentional discard or untrusted layer cannot.
#[test]
fn an_empty_page_of_a_whole_read_keeps_its_trusted_native_text() {
    let native = ["page one native", "Signed: Jane Doe", "garbled", "hidden title"];
    let native_text = native.join("\n\n");
    let mut boundaries = Vec::new();
    let mut start = 0;
    for (page, text) in (1u32..).zip(native) {
        boundaries.push(crate::types::PageBoundary {
            page_number: page,
            byte_start: start,
            byte_end: start + text.len(),
        });
        start += text.len() + 2;
    }
    let metadata = PdfExtractionMetadata {
        title: None,
        subject: None,
        authors: None,
        keywords: None,
        created_at: None,
        modified_at: None,
        created_by: None,
        pdf_specific: PdfMetadata {
            implausible_text_pages: Some(vec![3]),
            ..Default::default()
        },
        page_structure: None,
    };
    let config = crate::core::config::ExtractionConfig::default();
    let native_sources = NativePageSources {
        config: &config,
        page_contents: None,
        boundaries: Some(&boundaries),
    };
    let mut read = whole_read(false);
    read.page_texts = vec!["page one read".to_string(), String::new(), String::new(), String::new()];
    read.discard.pages = vec![4];
    read.text = ocr::join_run_pages(&read.page_texts, None, 0);
    let mut routing = OcrRoutingState::default();

    let (text, method) = adopt_whole_read(&mut routing, native_sources, &metadata, native_text.clone(), read, &[]);

    assert_eq!(method, ExtractionMethod::Ocr);
    assert!(
        text.contains("page one read") && text.contains("Signed: Jane Doe"),
        "{text:?}"
    );
    assert!(!text.contains("garbled"), "{text:?}");
    assert!(!text.contains("hidden title"), "{text:?}");
    assert_eq!(
        routing.document_page_texts,
        Some(vec![
            "page one read".to_string(),
            "Signed: Jane Doe".to_string(),
            String::new(),
            String::new(),
        ])
    );
}

#[test]
fn a_blank_read_with_page_rasters_and_checks_off_keeps_the_native_text() {
    let metadata = PdfExtractionMetadata {
        title: None,
        subject: None,
        authors: None,
        keywords: None,
        created_at: None,
        modified_at: None,
        created_by: None,
        pdf_specific: PdfMetadata::default(),
        page_structure: None,
    };
    let config = crate::core::config::ExtractionConfig::default();
    let native_sources = NativePageSources {
        config: &config,
        page_contents: None,
        boundaries: None,
    };
    let mut read = whole_read(false);
    read.text = String::new();
    read.page_texts = vec![String::new()];
    read.page_rasters = Some(Vec::new());
    let mut routing = OcrRoutingState::default();

    let routed = adopt_whole_read(
        &mut routing,
        native_sources,
        &metadata,
        "native words".to_string(),
        read,
        &[],
    );

    assert_eq!(routed, ("native words".to_string(), ExtractionMethod::Native));
    assert!(routing.page_rasters.is_some(), "the requested rasters are kept");
}
