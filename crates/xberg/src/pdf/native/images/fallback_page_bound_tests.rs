use super::*;
use lopdf::{Document, Object, Stream, dictionary};

/// One page that paints `paints` of the given one-row gray images, in that order.
fn painted_document(images: &[&[u8]], paints: &[usize]) -> xberg_native_pdf::PdfDocument {
    let mut pdf = Document::with_version("1.7");
    let pages = pdf.new_object_id();
    let mut xobjects = lopdf::Dictionary::new();
    for (index, samples) in images.iter().enumerate() {
        let image = pdf.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image", "Width" => samples.len() as i64, "Height" => 1,
                "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8,
            },
            samples.to_vec(),
        ));
        xobjects.set(format!("Im{index}"), image);
    }
    let commands: String = paints
        .iter()
        .map(|index| format!("q 72 0 0 72 0 0 cm /Im{index} Do Q\n"))
        .collect();
    let content = pdf.add_object(Stream::new(dictionary! {}, commands.into_bytes()));
    let page = pdf.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages,
        "MediaBox" => vec![Object::Integer(0), Object::Integer(0), Object::Integer(72), Object::Integer(72)],
        "Contents" => content, "Resources" => dictionary! { "XObject" => xobjects },
    });
    pdf.objects.insert(
        pages,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1,
        }),
    );
    let catalog = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    pdf.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    xberg_native_pdf::PdfDocument::from_bytes(bytes).unwrap()
}

#[test]
fn a_page_yields_at_most_the_fallback_image_limit() {
    let doc = painted_document(&[&[0, 255]], &vec![0; MAX_FALLBACK_IMAGES_PER_PAGE + 1]);
    let (images, _, left_out) = page_ocr_fallback_image_bytes_bounded(&doc, 0, None, None, image_byte_budget(None));
    assert_eq!(images.len(), MAX_FALLBACK_IMAGES_PER_PAGE);
    assert_eq!(left_out, Some(MAX_FALLBACK_IMAGES_PER_PAGE));
    assert_eq!(
        images[0].bytes.as_ptr(),
        images[MAX_FALLBACK_IMAGES_PER_PAGE - 1].bytes.as_ptr()
    );
}

#[test]
fn a_page_stops_at_the_first_image_over_its_byte_budget() {
    let doc = painted_document(&[&[0, 255], &[255, 0, 255, 0]], &[0, 0, 1, 0]);
    let (all, _, left_out) = page_ocr_fallback_image_bytes_bounded(&doc, 0, None, None, image_byte_budget(None));
    assert_eq!((all.len(), left_out), (4, None));

    let (images, _, left_out) = page_ocr_fallback_image_bytes_bounded(&doc, 0, None, None, all[0].bytes.len());
    assert_eq!((images.len(), left_out), (2, Some(2)));
}
