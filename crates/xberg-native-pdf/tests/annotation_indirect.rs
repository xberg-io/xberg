mod common;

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
    assert_eq!(highlight.quad_points.as_ref().map(Vec::len), Some(1));
    let link = &annotations[1];
    assert!(matches!(&link.action, Some(LinkAction::Uri(uri)) if uri == "https://example.com/"));
}
