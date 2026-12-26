//! A number or string in `/PageLabels` must not decide how much memory the labels take.

use crate::common;

use common::build_pdf_from_objects;
use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::extractors::page_labels::{PageLabelExtractor, PageLabelRange};

fn labels_of(label_dict: &str) -> Vec<PageLabelRange> {
    let bytes = build_pdf_from_objects(&[
        (
            1,
            format!("<< /Type /Catalog /Pages 2 0 R /PageLabels << /Nums [0 {label_dict}] >> >>"),
        ),
        (2, "<< /Type /Pages /Kids [] /Count 0 >>".to_string()),
    ]);
    let doc = PdfDocument::from_bytes(bytes).expect("open");
    PageLabelExtractor::extract(&doc).expect("labels")
}

#[test]
fn a_start_value_past_32_bits_does_not_wrap_to_a_small_number() {
    assert_eq!(labels_of("<< /S /D /St 4294967297 >>")[0].start_value, u32::MAX);
}

#[test]
fn a_long_prefix_is_cut() {
    let ranges = labels_of(&format!("<< /P ({}) >>", "x".repeat(100_000)));
    assert_eq!(ranges[0].format_label(0).len(), 1024);
}
