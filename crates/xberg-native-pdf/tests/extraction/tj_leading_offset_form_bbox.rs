//! A leading `TJ` offset that moves the pen back places the following word at the moved pen,
//! including when a Form XObject `/BBox` clips the form. From issue #4904.

use xberg_native_pdf::PdfDocument;

fn page(bbox: &str) -> Vec<u8> {
    let body = "BT /F1 10 Tf 72 700 Td (The label in the box reads) Tj ET\nq /Fm0 Do Q";
    let word = "BT /F1 10 Tf 300 600 Td [8000 (HELLO)] TJ ET";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> /XObject << /Fm0 6 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>".to_string(),
        format!(
            "<< /Type /XObject /Subtype /Form /BBox [{bbox}] \
             /Resources << /Font << /F1 5 0 R >> >> /Length {} >>\nstream\n{word}\nendstream",
            word.len()
        ),
    ];
    let mut data = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (number, object) in objects.iter().enumerate() {
        offsets.push(data.len());
        data.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", number + 1).as_bytes());
    }
    let start = data.len();
    data.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        data.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    data.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    data
}

fn text_of(pdf: Vec<u8>) -> String {
    PdfDocument::from_bytes(pdf)
        .expect("parse")
        .extract_text(0)
        .expect("extract")
}

fn chars_of(pdf: Vec<u8>) -> String {
    PdfDocument::from_bytes(pdf)
        .expect("parse")
        .extract_chars(0)
        .expect("extract chars")
        .iter()
        .map(|c| c.char)
        .collect()
}

#[test]
fn word_moved_into_a_form_bbox_is_kept_at_its_drawn_position() {
    let pdf = page("210 590 260 620");
    let doc = PdfDocument::from_bytes(pdf.clone()).expect("parse");
    let spans = doc.extract_spans(0).expect("extract spans");
    let hello = spans
        .iter()
        .find(|span| span.text == "HELLO")
        .expect("HELLO span missing");
    assert!((hello.bbox.x - 220.0).abs() < 0.01, "HELLO x: {}", hello.bbox.x);
    assert!(
        (hello.bbox.width - 30.0).abs() < 0.01,
        "HELLO width: {}",
        hello.bbox.width
    );

    assert!(
        text_of(pdf.clone()).contains("HELLO"),
        "lost.pdf text: {:?}",
        text_of(pdf.clone())
    );
    assert!(chars_of(pdf).contains("HELLO"), "lost.pdf chars");
}

#[test]
fn word_moved_out_of_a_form_bbox_is_dropped() {
    let pdf = page("280 590 340 620");
    assert!(
        !text_of(pdf.clone()).contains("HELLO"),
        "kept.pdf text: {:?}",
        text_of(pdf.clone())
    );
    assert!(!chars_of(pdf).contains("HELLO"), "kept.pdf chars");
}
