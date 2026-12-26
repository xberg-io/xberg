use crate::common;

use common::build_pdf_from_objects;
use xberg_native_pdf::annotations::LinkAction;
use xberg_native_pdf::document::PdfDocument;

/// A highlight and a link whose every entry is an indirect reference.
fn document() -> PdfDocument {
    let mut objects = vec![
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [4 0 R 5 0 R] >>".to_string(),
        ),
        (
            4,
            "<< /Type /Annot /Subtype /Highlight /Contents 6 0 R /Rect [7 0 R 8 0 R 9 0 R 10 0 R] /F 11 0 R \
             /C 12 0 R /CA 13 0 R /QuadPoints 14 0 R >>"
                .to_string(),
        ),
        (
            5,
            "<< /Type /Annot /Subtype /Link /Rect 15 0 R /A << /S /URI /URI 16 0 R >> >>".to_string(),
        ),
    ];
    let values = [
        "(Note)",
        "10",
        "20",
        "110",
        "40",
        "2",
        "[1 0 0]",
        "0.5",
        "[10 40 110 40 10 20 110 20]",
        "[10 20 110 40]",
        "(https://example.com/)",
    ];
    objects.extend(values.iter().enumerate().map(|(i, v)| (6 + i as u32, (*v).to_string())));
    PdfDocument::from_bytes(build_pdf_from_objects(&objects)).expect("open PDF")
}

#[test]
fn annotation_entries_given_by_reference_are_read() {
    let annotations = document().get_annotations(0).expect("annotations");
    let highlight = &annotations[0];
    assert_eq!(highlight.contents.as_deref(), Some("Note"));
    assert_eq!(highlight.rect, Some([10.0, 20.0, 110.0, 40.0]));
    assert!(highlight.flags.is_hidden());
    assert_eq!(highlight.color, Some(vec![1.0, 0.0, 0.0]));
    assert_eq!(highlight.opacity, Some(0.5));
    assert_eq!(
        highlight.quad_points,
        Some(vec![[10.0, 40.0, 110.0, 40.0, 10.0, 20.0, 110.0, 20.0]])
    );
    let link = &annotations[1];
    assert!(matches!(&link.action, Some(LinkAction::Uri(uri)) if uri == "https://example.com/"));
}

/// A page without body text whose annotations are objects 4 onwards, followed by `values`.
fn page_of(annotations: &[String], values: &[String]) -> PdfDocument {
    let annots: String = (0..annotations.len()).map(|i| format!("{} 0 R ", 4 + i)).collect();
    let mut objects = vec![
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (
            3,
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [{annots}] >>"),
        ),
    ];
    objects.extend(
        annotations
            .iter()
            .chain(values)
            .enumerate()
            .map(|(i, v)| (4 + i as u32, v.clone())),
    );
    PdfDocument::from_bytes(build_pdf_from_objects(&objects)).expect("open PDF")
}

#[test]
fn text_extraction_reads_referenced_flags_and_contents() {
    let annotations = [
        "<< /Type /Annot /Subtype /FreeText /Rect [10 700 200 720] /F 6 0 R /Contents (Secret) >>",
        "<< /Type /Annot /Subtype /FreeText /Rect [10 600 200 620] /Contents 7 0 R >>",
    ]
    .map(str::to_string);
    let doc = page_of(&annotations, &["2".to_string(), "(Shown)".to_string()]);
    let text = doc.extract_text(0).expect("text");
    assert!(text.contains("Shown"), "{text:?}");
    assert!(!text.contains("Secret"), "{text:?}");
}

#[test]
fn one_large_value_named_by_many_annotations_is_copied_a_bounded_number_of_times() {
    let annotation = "<< /Type /Annot /Subtype /Square /Rect [10 10 20 20] /Contents 21 0 R /C [22 0 R 22 0 R] >>";
    let annotations = vec![annotation.to_string(); 17];
    let large = format!("({})", "a".repeat((1 << 20) - 1024));
    let doc = page_of(&annotations, &[large, "[1 0 0]".to_string()]);
    let parsed = doc.get_annotations(0).expect("annotations");
    assert_eq!(parsed.len(), 17);
    assert_eq!(parsed.iter().filter(|a| a.contents.is_some()).count(), 16);
    assert!(parsed.iter().all(|a| a.color.is_none()));
}

#[test]
fn a_referenced_array_keeps_its_numbers_and_drops_composites() {
    let annotations = ["<< /Type /Annot /Subtype /Square /Rect [10 10 20 20] /C 5 0 R >>".to_string()];
    let values = ["[6 0 R 7 0 R 8 0 R]", "1", "[1 0 0]", "0.5"].map(str::to_string);
    let doc = page_of(&annotations, &values);
    let parsed = doc.get_annotations(0).expect("annotations");
    assert_eq!(parsed[0].color, Some(vec![1.0, 0.5]));
}

/// A string just under 1 MiB, so the 16 MiB page budget holds 16 copies and not 17.
fn large_string() -> String {
    format!("({})", "a".repeat((1 << 20) - 1024))
}

#[test]
fn a_large_address_reached_by_reference_is_copied_a_bounded_number_of_times() {
    let cases: [(&str, Vec<String>); 7] = [
        ("/A << /S /URI /URI 21 0 R >>", vec![large_string()]),
        ("/A 21 0 R", vec![format!("<< /S /URI /URI {} >>", large_string())]),
        ("/A 21 0 R", vec![format!("<< /S /GoToR /F {} >>", large_string())]),
        ("/A 21 0 R", vec![format!("<< /S /GoTo /D {} >>", large_string())]),
        ("/Dest 21 0 R", vec![large_string()]),
        ("/Dest 21 0 R", vec![format!("[0 /{}]", "a".repeat((1 << 20) - 1024))]),
        (
            "/Dest 21 0 R",
            vec![format!("[0 /XYZ {}]", "1 ".repeat((1 << 18) - 256))],
        ),
    ];
    for (entry, values) in cases {
        let annotation = format!("<< /Type /Annot /Subtype /Link /Rect [10 10 20 20] {entry} >>");
        let parsed = page_of(&vec![annotation; 17], &values)
            .get_annotations(0)
            .expect("annotations");
        let copied = parsed
            .iter()
            .filter(|a| {
                matches!(
                    a.action,
                    Some(LinkAction::Uri(_) | LinkAction::GoToRemote { .. } | LinkAction::GoTo(_))
                ) || a.destination.is_some()
            })
            .count();
        assert_eq!(copied, 16, "{entry}");
    }
}

#[test]
fn a_field_value_inherited_from_one_parent_is_copied_a_bounded_number_of_times() {
    let annotation = "<< /Type /Annot /Subtype /Widget /Rect [10 10 20 20] /Parent 21 0 R >>".to_string();
    let parent = format!("<< /FT /Tx /V {} /Parent 22 0 R >>", large_string());
    let grandparent = "<< /V (Stale) >>".to_string();
    let parsed = page_of(&vec![annotation; 17], &[parent, grandparent])
        .get_annotations(0)
        .expect("annotations");
    assert_eq!(parsed.iter().filter(|a| a.field_value.is_some()).count(), 16);
}

#[test]
fn contents_inherited_from_one_popup_parent_are_copied_a_bounded_number_of_times() {
    let annotation =
        "<< /Type /Annot /Subtype /Popup /Rect [10 10 20 20] /Parent 21 0 R /Contents (Fallback) >>".to_string();
    let parent = format!("<< /Contents {} >>", large_string());
    let doc = page_of(&vec![annotation; 17], &[parent]);
    let text = doc.extract_text(0).expect("text");
    let copies = text.len() / ((1 << 20) - 1024);
    assert_eq!(copies, 16);
    assert!(!text.contains("Fallback"));
}

#[test]
fn a_referenced_rectangle_with_an_unreadable_corner_is_dropped() {
    let annotations = ["<< /Type /Annot /Subtype /FreeText /Rect [5 0 R 600 300 640] /Contents (Note) >>".to_string()];
    let parsed = page_of(&annotations, &["(x)".to_string()])
        .get_annotations(0)
        .expect("annotations");
    assert_eq!(parsed[0].rect, None);
}

#[test]
fn referenced_flags_hide_field_values_and_link_descriptions() {
    let annotations = [
        "<< /Type /Annot /Subtype /Widget /FT /Tx /Rect [10 700 200 720] /F 7 0 R /V (HiddenField) >>",
        "<< /Type /Annot /Subtype /Link /Rect [10 600 200 620] /F 7 0 R /Contents (HiddenLink) >>",
        "<< /Type /Annot /Subtype /Link /Rect [10 500 200 520] /Contents (ShownLink) >>",
    ]
    .map(str::to_string);
    let text = page_of(&annotations, &["2".to_string()]).extract_text(0).expect("text");
    assert!(text.contains("ShownLink"), "{text:?}");
    assert!(!text.contains("HiddenField"), "{text:?}");
    assert!(!text.contains("HiddenLink"), "{text:?}");
}

#[test]
fn one_annotation_listed_many_times_is_copied_a_bounded_number_of_times() {
    let annots = "4 0 R ".repeat(40);
    let objects = [
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (
            3,
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [{annots}] >>"),
        ),
        (
            4,
            format!(
                "<< /Type /Annot /Subtype /Square /Rect [10 10 20 20] /Contents {} >>",
                large_string()
            ),
        ),
    ];
    let doc = PdfDocument::from_bytes(build_pdf_from_objects(&objects)).expect("open PDF");
    // The first listing is free and 16 repeats fit the budget. ~keep
    assert_eq!(doc.get_annotations(0).expect("annotations").len(), 17);
}
