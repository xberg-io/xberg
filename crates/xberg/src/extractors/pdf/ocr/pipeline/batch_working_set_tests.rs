use super::*;
use lopdf::{Document, Object, dictionary};

/// A small first page, then a large one.
fn small_then_large_document() -> xberg_native_pdf::PdfDocument {
    let mut pdf = Document::with_version("1.7");
    let pages = pdf.new_object_id();
    let kids: Vec<Object> = [(72, 72), (2000, 3000)]
        .into_iter()
        .map(|(width, height)| {
            Object::Reference(pdf.add_object(dictionary! {
                "Type" => "Page", "Parent" => pages,
                "MediaBox" => vec![0.into(), 0.into(), width.into(), height.into()],
            }))
        })
        .collect();
    pdf.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 2 }),
    );
    let catalog = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    pdf.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    xberg_native_pdf::PdfDocument::from_bytes(bytes).unwrap()
}

#[test]
fn the_batch_is_sized_for_the_largest_selected_page() {
    let doc = small_then_large_document();
    assert_eq!(
        largest_page_working_set(&[0, 1], &doc, None),
        Some(ocr_page_working_set_bytes(2000.0, 3000.0, None))
    );
    assert_eq!(
        largest_page_working_set(&[0], &doc, None),
        Some(ocr_page_working_set_bytes(72.0, 72.0, None))
    );
    assert_eq!(largest_page_working_set(&[], &doc, None), None);
}
