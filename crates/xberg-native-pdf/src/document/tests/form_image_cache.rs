//! What the images of a Form XObject may be replayed from.

use super::super::*;
use super::common::*;

fn stream(dict: &str, data: &str) -> String {
    format!("<< {dict} /Length {} >>\nstream\n{data}\nendstream", data.len())
}

fn form(resources: &str, content: &str) -> String {
    stream(
        &format!("/Type /XObject /Subtype /Form /BBox [0 0 200 200] {resources}"),
        content,
    )
}

/// An 8 pixel high gray image `width` pixels wide.
fn image(width: usize) -> String {
    stream(
        &format!("/Type /XObject /Subtype /Image /Width {width} /Height 8 /ColorSpace /DeviceGray /BitsPerComponent 8"),
        &"x".repeat(width * 8),
    )
}

fn page(xobjects: &str, contents: usize) -> String {
    format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents {contents} 0 R \
         /Resources << /XObject << {xobjects} >> >> >>"
    )
}

fn two_page_document(first: &str, second: &str, shared: [String; 3], limits: crate::ResourceLimits) -> PdfDocument {
    let [a, b, c] = shared;
    let pdf = pdf_from_objects(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_string(),
        page(first, 4),
        stream("", "/Fm Do"),
        page(second, 6),
        stream("", "/Fm Do"),
        a,
        b,
        c,
    ]);
    PdfDocument::from_bytes_with_limits(pdf, limits).expect("open")
}

fn widths(doc: &PdfDocument, page: usize) -> Vec<u32> {
    let images = doc.extract_images(page).expect("images");
    images.iter().map(crate::extractors::PdfImage::width).collect()
}

#[test]
fn a_form_without_resources_takes_the_images_of_the_page_that_paints_it() {
    let doc = two_page_document(
        "/Fm 7 0 R /Im0 8 0 R",
        "/Fm 7 0 R /Im0 9 0 R",
        [form("", "/Im0 Do"), image(8), image(9)],
        crate::ResourceLimits::default(),
    );

    assert_eq!(widths(&doc, 0), [8]);
    assert_eq!(widths(&doc, 1), [9]);
}

#[test]
fn a_form_cut_short_by_the_depth_limit_is_read_again() {
    // Page 1 paints 7 -> 8 -> 9, page 2 paints 8 -> 9; only two Forms may be inside one another. ~keep
    let doc = two_page_document(
        "/Fm 7 0 R",
        "/Fm 8 0 R",
        [
            form("/Resources << /XObject << /Fm 8 0 R >> >>", "/Fm Do"),
            form("/Resources << /XObject << /Fm 9 0 R >> >>", "/Fm Do"),
            form(
                "/Resources << >>",
                "q 8 0 0 8 0 0 cm BI /W 8 /H 8 /CS /G /BPC 8 ID \
                 xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx EI Q",
            ),
        ],
        crate::ResourceLimits::default().with_max_form_depth(2),
    );

    assert!(widths(&doc, 0).is_empty());
    assert_eq!(widths(&doc, 1), [8]);
}

#[test]
fn an_image_in_a_form_reports_where_the_page_paints_it() {
    let pdf = pdf_from_objects(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        page("/Fm 5 0 R", 4),
        stream("", "0 612 -792 0 792 0 cm /Fm Do"),
        form("/Resources << /XObject << /Im0 6 0 R >> >>", "/Im0 Do"),
        image(8),
    ]);
    let doc = PdfDocument::from_bytes(pdf).expect("open");

    // The second read replays the cached Form. ~keep
    for _ in 0..2 {
        let images = doc.extract_images(0).expect("images");

        assert_eq!(images.len(), 1);
        assert_eq!(images[0].matrix(), [0.0, 612.0, -792.0, 0.0, 792.0, 0.0]);
        assert_eq!(images[0].rotation_degrees(), 90);
        assert_eq!(
            images[0].bbox(),
            Some(&crate::geometry::Rect::new(0.0, 0.0, 792.0, 612.0))
        );
    }
}
