//! A scanned table with one typed line above it and one below it: automatic OCR reads the table, and the
//! typed lines stay around it. The same holds when the two lines are a hidden text layer (#4790).
#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

use lopdf::{Document, Object, dictionary};
use xberg::{ExtractInput, ExtractionConfig, OcrConfig, core::config::OutputFormat};

const SCAN: &[u8] = include_bytes!("fixtures/ocr/shaded_table_scan.pdf");
const ABOVE: &str = "Quarterly report introduction";
const BELOW: &str = "End of quarterly report";

/// [`SCAN`] on a taller page, with a line of text above the picture and one below it, both in text render
/// mode `mode`: 0 paints them, 3 makes them a hidden layer over the scan.
fn scan_between_typed_lines(mode: u8) -> Vec<u8> {
    let mut doc = Document::load_mem(SCAN).expect("load the table scan");
    let page_id = *doc.get_pages().values().next().expect("one page");
    let mut page = doc.get_dictionary(page_id).expect("the page").clone();
    let font = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
    let resources = page.get(b"Resources").expect("the page resources");
    let (_, resources) = doc.dereference(resources).expect("the resources object");
    let mut resources = resources.as_dict().expect("the resources dictionary").clone();
    resources.set("Font", dictionary! { "F1" => font });
    page.set("Resources", resources);
    let bounds: Vec<Object> = vec![0.into(), (-55).into(), 612.into(), 847.into()];
    page.set("MediaBox", bounds.clone());
    page.set("CropBox", bounds);
    doc.objects.insert(page_id, Object::Dictionary(page));
    let lines =
        format!("BT {mode} Tr /F1 18 Tf 48 816 Td ({ABOVE}) Tj ET\nBT {mode} Tr /F1 18 Tf 48 -28 Td ({BELOW}) Tj ET");
    doc.add_page_contents(page_id, lines.into_bytes())
        .expect("add the typed lines");
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).expect("save the page");
    bytes
}

/// The Markdown of an automatic read of `pdf`.
async fn markdown_of(pdf: Vec<u8>) -> String {
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(pdf, "application/pdf", None);
    let mut output = xberg::extract(input, &config).await.expect("extract the page");
    output.results.remove(0).content
}

#[tokio::test]
async fn automatic_ocr_reads_a_scanned_table_between_two_typed_lines() {
    let body = markdown_of(scan_between_typed_lines(0)).await;
    let places: Vec<usize> = [ABOVE, "48,210", "102,228", BELOW]
        .iter()
        .map(|text| body.find(text).unwrap_or_else(|| panic!("{text:?} is missing: {body}")))
        .collect();
    assert!(places.is_sorted(), "{body}");
}

/// The hidden-layer probe does not replace a layer of two short lines, so the page must still be read.
#[tokio::test]
async fn automatic_ocr_reads_a_scan_whose_hidden_layer_the_probe_leaves() {
    let body = markdown_of(scan_between_typed_lines(3)).await;
    for text in ["48,210", "102,228"] {
        assert!(body.contains(text), "{text:?} is missing: {body}");
    }
}
