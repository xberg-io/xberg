//! A scanned table with one typed line above it and one below it: automatic OCR reads the table, and the
//! typed lines stay around it (#4790).
#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

use lopdf::{Document, Object, dictionary};
use xberg::{ExtractInput, ExtractionConfig, OcrConfig, core::config::OutputFormat};

const SCAN: &[u8] = include_bytes!("fixtures/ocr/shaded_table_scan.pdf");
const ABOVE: &str = "Quarterly report introduction";
const BELOW: &str = "End of quarterly report";

/// [`SCAN`] on a taller page, with a typed line above the picture and one below it.
fn scan_between_typed_lines() -> Vec<u8> {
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
    let lines = format!("BT /F1 18 Tf 48 816 Td ({ABOVE}) Tj ET\nBT /F1 18 Tf 48 -28 Td ({BELOW}) Tj ET");
    doc.add_page_contents(page_id, lines.into_bytes())
        .expect("add the typed lines");
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).expect("save the page");
    bytes
}

#[tokio::test]
async fn automatic_ocr_reads_a_scanned_table_between_two_typed_lines() {
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(scan_between_typed_lines(), "application/pdf", None);
    let output = xberg::extract(input, &config).await.expect("extract the page");
    let body = &output.results[0].content;
    let places: Vec<usize> = [ABOVE, "48,210", "102,228", BELOW]
        .iter()
        .map(|text| body.find(text).unwrap_or_else(|| panic!("{text:?} is missing: {body}")))
        .collect();
    assert!(places.is_sorted(), "{body}");
}
