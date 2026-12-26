use super::extract_images_with_data;
use crate::pdf::native::NativeDocument;
use crate::pdf::native::hierarchy::FIGURE_WALK_BUDGET;

/// A one-page PDF whose structure tree is a single figure.
fn tagged_figure_pdf() -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 4 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >>",
        "<< /Type /StructTreeRoot /K 5 0 R >>",
        "<< /S /Figure /Pg 3 0 R /Alt (a figure) >>",
    ];
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = bytes.len();
    let size = objects.len() + 1;
    bytes.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    bytes
}

fn warnings(walk_budget: Option<usize>) -> Vec<(String, String)> {
    let mut doc = NativeDocument::open_bytes(&tagged_figure_pdf()).expect("open fixture");
    FIGURE_WALK_BUDGET.set(walk_budget);
    let extracted = extract_images_with_data(&mut doc, false, None, None, &Default::default());
    FIGURE_WALK_BUDGET.set(None);
    let (_, warnings) = extracted.expect("extract images");
    warnings
        .into_iter()
        .map(|warning| (warning.source.into_owned(), warning.message.into_owned()))
        .collect()
}

#[test]
fn a_truncated_alt_text_walk_is_reported_by_image_extraction() {
    assert!(warnings(None).is_empty(), "control: the whole tree is read");

    assert_eq!(
        warnings(Some(0)),
        vec![(
            "pdf_images".to_string(),
            "the structure tree is too large to read in full; some images have no alt text".to_string()
        )]
    );
}
