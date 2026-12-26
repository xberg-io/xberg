//! The bounds on one read of a page's images.

use super::super::*;
use super::common::*;

/// A page that paints a Form `page_paints` times; the Form paints an 8 x 8 gray image
/// `form_paints` times.
fn pdf_with_repeated_form(page_paints: usize, form_paints: usize) -> Vec<u8> {
    let stream = |dict: &str, data: &str| format!("<< {dict} /Length {} >>\nstream\n{data}\nendstream", data.len());
    pdf_from_objects(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R \
         /Resources << /XObject << /Fm 5 0 R >> >> >>"
            .to_string(),
        stream("", &"/Fm Do ".repeat(page_paints)),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 200 200] /Resources << /XObject << /Im 6 0 R >> >>",
            &"/Im Do ".repeat(form_paints),
        ),
        stream(
            "/Type /XObject /Subtype /Image /Width 8 /Height 8 /ColorSpace /DeviceGray /BitsPerComponent 8",
            &"x".repeat(64),
        ),
    ])
}

fn counts(doc: &PdfDocument) -> (usize, usize) {
    let handles = doc.page_image_handles(0).expect("handles").len();
    let images = doc.extract_images(0).expect("images").len();
    (handles, images)
}

fn reports_omission(doc: &PdfDocument) -> bool {
    doc.structured_warnings()
        .iter()
        .any(|warning| warning.message.ends_with("further images are omitted"))
}

#[test]
fn one_page_read_enters_a_bounded_number_of_forms() {
    let doc = PdfDocument::from_bytes(pdf_with_repeated_form(16_389, 1)).expect("open");

    assert_eq!(counts(&doc), (16_384, 16_384));
    assert!(reports_omission(&doc));
}

#[test]
fn one_page_read_returns_a_bounded_number_of_images() {
    let doc = PdfDocument::from_bytes(pdf_with_repeated_form(300, 300)).expect("open");

    assert_eq!(counts(&doc), (65_536, 65_536));
    assert!(reports_omission(&doc));
}

#[test]
fn one_page_read_holds_a_bounded_number_of_image_bytes() {
    let limits = crate::ResourceLimits::default().with_max_image_bytes(80);
    let doc = PdfDocument::from_bytes_with_limits(pdf_with_repeated_form(10, 1), limits).expect("open");

    // Four times 80 bytes holds five images of 64 bytes. ~keep
    assert_eq!(doc.extract_images(0).expect("images").len(), 5);
    assert!(reports_omission(&doc));
}

#[test]
fn one_page_read_parses_a_bounded_number_of_form_bytes() {
    let form_len = "/Im Do ".len();
    let limits = crate::ResourceLimits::default().with_max_form_content_bytes(3 * form_len);
    let doc = PdfDocument::from_bytes_with_limits(pdf_with_repeated_form(10, 1), limits).expect("open");

    assert_eq!(doc.page_image_handles(0).expect("handles").len(), 3);
    assert!(reports_omission(&doc));
}

#[test]
fn a_cancelled_read_enters_no_further_form() {
    let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = std::sync::Arc::clone(&cancelled);
    let limits =
        crate::ResourceLimits::default().with_interrupt(move || flag.load(std::sync::atomic::Ordering::Relaxed));
    let document = PdfDocument::from_bytes_with_limits(pdf_with_repeated_form(1, 1), limits).expect("open");
    let form = ObjectRef::new(5, 0);
    let mut walk = super::super::images::ImageWalk::new(document.limits());
    assert!(walk.enter_form(&document, form));
    let visits_left = walk.visits_left;

    cancelled.store(true, std::sync::atomic::Ordering::Relaxed);

    assert!(!walk.enter_form(&document, form));
    assert!(walk.stopped);
    assert_eq!(walk.visits_left, visits_left);
}
