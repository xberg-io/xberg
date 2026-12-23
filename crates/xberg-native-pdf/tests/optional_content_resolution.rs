mod common;

use common::build_pdf_from_objects;
use std::collections::HashSet;
use xberg_native_pdf::document::PdfDocument;
use xberg_native_pdf::optional_content::compute_default_off_ocgs;

fn document(default_config: &str, properties: &str) -> PdfDocument {
    let content = "BT /F1 12 Tf 10 100 Td /OC /MC0 BDC (Secret) Tj EMC 0 -20 Td (Plain) Tj ET";
    let objects = [
        (
            1,
            format!("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [6 0 R] /D {default_config} >> >>"),
        ),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> /Properties << /MC0 7 0 R >> >> >>"
                .to_string(),
        ),
        (
            4,
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        ),
        (5, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string()),
        (6, "<< /Type /OCG /Name (Hidden) >>".to_string()),
        (7, properties.to_string()),
        (8, "/OFF".to_string()),
    ];
    PdfDocument::from_bytes(build_pdf_from_objects(&objects)).expect("open PDF")
}

fn text_without(doc: &PdfDocument, excluded: HashSet<String>) -> String {
    doc.extract_text_filtered(0, excluded, HashSet::new()).expect("extract")
}

#[test]
fn a_named_membership_dictionary_follows_its_groups() {
    let doc = document("<< /OFF [6 0 R] >>", "<< /Type /OCMD /Name (Member) /OCGs [6 0 R] >>");
    let text = text_without(&doc, compute_default_off_ocgs(&doc));
    assert!(text.contains("Plain"), "{text:?}");
    assert!(!text.contains("Secret"), "{text:?}");
}

#[test]
fn a_base_state_given_by_reference_is_read() {
    let doc = document("<< /BaseState 8 0 R >>", "6 0 R");
    assert_eq!(compute_default_off_ocgs(&doc), HashSet::from(["Hidden".to_string()]));
}
