use crate::common;

use common::build_pdf_from_objects;
use std::collections::HashSet;
use xberg_native_pdf::document::PdfDocument;
use xberg_native_pdf::optional_content::compute_default_off_ocgs;

fn document(default_config: &str, properties: &str) -> PdfDocument {
    let content = "BT /F1 12 Tf 10 100 Td /OC /MC0 BDC (Secret) Tj EMC 0 -20 Td (Plain) Tj ET";
    let mut objects = vec![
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
        (9, "[6 0 R]".to_string()),
        (10, "<< /Type /OCG /Name 11 0 R >>".to_string()),
        (11, "(Indirect)".to_string()),
        (12, "/OCMD".to_string()),
        (13, "/AllOn".to_string()),
        (14, "<< /Type /OCG /Name (Shown) >>".to_string()),
        (15, format!("[/And{}]", " 15 0 R".repeat(10))),
    ];
    // Sixteen different arrays, each naming the next one ten times: no cycle, the same growth.
    for number in 16..32 {
        let next = format!(" {} 0 R", number + 1);
        objects.push((number, format!("[/And{}]", next.repeat(10))));
    }
    objects.push((32, "[/Or 14 0 R]".to_string()));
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

#[test]
fn a_membership_array_given_by_reference_is_followed() {
    let doc = document("<< /OFF [6 0 R] >>", "<< /Type /OCMD /Name (Member) /OCGs 9 0 R >>");
    let text = text_without(&doc, compute_default_off_ocgs(&doc));
    assert!(!text.contains("Secret"), "{text:?}");
}

#[test]
fn a_group_name_given_by_reference_is_read() {
    for properties in [
        "<< /Type /OCG /Name 11 0 R >>",
        "<< /Type /OCMD /OCGs [10 0 R] >>",
        "<< /Type /OCMD /VE [/And 10 0 R] >>",
    ] {
        let doc = document("<< /OFF [10 0 R] >>", properties);
        let excluded = compute_default_off_ocgs(&doc);
        assert_eq!(excluded, HashSet::from(["Indirect".to_string()]), "{properties}");
        let text = text_without(&doc, excluded);
        assert!(!text.contains("Secret"), "{properties}: {text:?}");
    }
}

#[test]
fn a_membership_type_and_policy_given_by_reference_are_read() {
    let doc = document(
        "<< /OFF [6 0 R] >>",
        "<< /Type 12 0 R /P 13 0 R /OCGs [6 0 R 14 0 R] >>",
    );
    let text = text_without(&doc, compute_default_off_ocgs(&doc));
    assert!(!text.contains("Secret"), "{text:?}");
}

#[test]
fn an_exponential_visibility_expression_ends() {
    for expression in ["15 0 R", "[/Not 15 0 R]", "16 0 R", "[/Not 16 0 R]"] {
        let doc = document("<< /OFF [6 0 R] >>", &format!("<< /Type /OCMD /VE {expression} >>"));
        let text = text_without(&doc, compute_default_off_ocgs(&doc));
        assert!(text.contains("Secret"), "{expression}: {text:?}");
    }
}
