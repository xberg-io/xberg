//! The hints of the whole-document OCR fallback carry the margin-only pages that keep their native band
//! lines, and the band text of each: the whole read prints a band once only with both.

use super::whole_document_ocr_hints;
use crate::core::config::ExtractionConfig;
use crate::pdf::metadata::{PdfExtractionMetadata, PdfMetadata};
use crate::types::PageBoundary;

const NATIVE_TEXT: &str = "Quarterly Review 2025\n\nPage 2";

fn metadata() -> PdfExtractionMetadata {
    PdfExtractionMetadata {
        title: None,
        subject: None,
        authors: None,
        keywords: None,
        created_at: None,
        modified_at: None,
        created_by: None,
        pdf_specific: PdfMetadata::default(),
        page_structure: None,
    }
}

fn boundaries() -> Vec<PageBoundary> {
    vec![PageBoundary {
        byte_start: 0,
        byte_end: NATIVE_TEXT.len(),
        page_number: 2,
    }]
}

#[test]
fn the_whole_document_hints_name_the_pages_that_keep_their_band() {
    let hints = whole_document_ocr_hints(
        &metadata(),
        NATIVE_TEXT,
        Some(&boundaries()),
        &ExtractionConfig::default(),
        &[2],
    )
    .expect("a kept band gives hints");
    assert_eq!(hints.band_kept, vec![2]);
}

#[test]
fn the_whole_document_hints_hold_the_band_text_of_a_kept_page() {
    let hints = whole_document_ocr_hints(
        &metadata(),
        NATIVE_TEXT,
        Some(&boundaries()),
        &ExtractionConfig::default(),
        &[2],
    )
    .expect("a kept band gives hints");
    let layers = hints.native_page_layers.expect("the kept band has a layer");
    assert_eq!(layers.get(&2).map(String::as_str), Some(NATIVE_TEXT));
}

#[test]
fn the_whole_document_hints_keep_no_band_when_no_page_keeps_one() {
    let hints = whole_document_ocr_hints(
        &metadata(),
        NATIVE_TEXT,
        Some(&boundaries()),
        &ExtractionConfig::default(),
        &[],
    );
    assert!(hints.is_none_or(|hints| hints.band_kept.is_empty()));
}

#[test]
fn the_whole_document_hints_hold_a_band_layer_that_the_clean_layer_rule_refuses() {
    let text = "***** *****";
    let boundaries = vec![PageBoundary {
        byte_start: 0,
        byte_end: text.len(),
        page_number: 2,
    }];
    let kept = whole_document_ocr_hints(&metadata(), text, Some(&boundaries), &ExtractionConfig::default(), &[2])
        .and_then(|hints| hints.native_page_layers)
        .expect("a kept band has a layer");
    assert_eq!(kept.get(&2).map(String::as_str), Some(text));
    let unkept = whole_document_ocr_hints(&metadata(), text, Some(&boundaries), &ExtractionConfig::default(), &[]);
    assert!(
        unkept.is_none_or(|hints| hints.native_page_layers.is_none_or(|layers| layers.is_empty())),
        "a page that keeps no band gets no layer from a text the clean rule refuses"
    );
}
