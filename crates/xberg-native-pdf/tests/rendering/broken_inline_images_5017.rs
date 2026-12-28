//! A page of repeated broken inline image dictionaries stays bounded and keeps the text after them (#5017).

use std::time::{Duration, Instant};
use xberg_native_pdf::document::PdfDocument;

fn broken_inline_image_pdf(images: usize) -> Vec<u8> {
    let mut content = b"BI /X < EI ".repeat(images);
    content.extend_from_slice(b"BT /F1 12 Tf 72 700 Td (ok) Tj ET");
    let objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
          /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_vec(),
        [
            format!("<< /Length {} >>\nstream\n", content.len()).as_bytes(),
            &content,
            b"\nendstream",
        ]
        .concat(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
    ];
    let mut data = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (number, body) in objects.iter().enumerate() {
        offsets.push(data.len());
        data.extend_from_slice(format!("{} 0 obj\n", number + 1).as_bytes());
        data.extend_from_slice(body);
        data.extend_from_slice(b"\nendobj\n");
    }
    let xref = data.len();
    data.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        data.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    data.extend_from_slice(
        format!(
            "trailer << /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    data
}

#[test]
fn repeated_broken_inline_images_extract_ok_quickly() {
    let pdf = broken_inline_image_pdf(60_000);
    let document = PdfDocument::from_bytes(pdf).expect("open synthetic PDF");
    let started = Instant::now();
    let text = document.extract_text(0).expect("extract page text");
    let elapsed = started.elapsed();
    assert_eq!(text.trim(), "ok");
    assert!(
        elapsed < Duration::from_secs(10),
        "extracting 60,000 broken inline images took {elapsed:?}"
    );
}
