//! Cross-reference and trailer reading: one-line `trailer<<...>>` (ISO 32000-1 §7.5.5) and the
//! trailer entries of a reconstructed xref-stream file (§7.5.8.2).

use std::io::Cursor;
use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::xref::parse_xref;
use xberg_native_pdf::xref_reconstruction::reconstruct_xref;

fn push_object(pdf: &mut Vec<u8>, number: u32, body: &str) -> usize {
    let offset = pdf.len();
    pdf.extend_from_slice(format!("{number} 0 obj\n{body}\nendobj\n").as_bytes());
    offset
}

fn content_stream(text: &str) -> String {
    let content = format!("BT /F1 12 Tf 72 700 Td ({text}) Tj ET");
    format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len())
}

/// Two revisions of a one-page file. The second rewrites the content stream and ends in
/// `trailer<<...>>` on one line; `extra` is added to that trailer.
fn incremental_pdf(extra: &str) -> (Vec<u8>, u64) {
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let offsets = [
        push_object(&mut pdf, 1, "<< /Type /Catalog /Pages 2 0 R >>"),
        push_object(&mut pdf, 2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>"),
        push_object(
            &mut pdf,
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 \
             << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> >>",
        ),
        push_object(&mut pdf, 4, &content_stream("OldRevision")),
    ];
    let first_xref = pdf.len();
    pdf.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{first_xref}\n%%EOF\n").as_bytes());

    let updated = push_object(&mut pdf, 4, &content_stream("NewRevision"));
    let second_xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n4 1\n{updated:010} 00000 n \n").as_bytes());
    pdf.extend_from_slice(
        format!("trailer<</Size 5/Root 1 0 R{extra}/Prev {first_xref}>>\nstartxref\n{second_xref}\n%%EOF\n").as_bytes(),
    );
    (pdf, second_xref as u64)
}

#[test]
fn one_line_trailer_keeps_prev() {
    // The second case closes a nested dictionary well before the trailer's own `>>`.
    let nested = format!("/Info<<>>/ID[<{0}><{0}>]", "ab".repeat(40));
    for extra in ["", nested.as_str()] {
        let (pdf, xref_offset) = incremental_pdf(extra);

        let xref = parse_xref(&mut Cursor::new(&pdf), xref_offset).unwrap();

        assert!(xref.trailer().is_some_and(|t| t.contains_key("Prev")), "extra: {extra}");
        assert!(
            xref.get(1).is_some(),
            "object 1 lives only in revision 1, extra: {extra}"
        );
        let text = PdfDocument::from_bytes(pdf).unwrap().extract_text(0).unwrap();
        assert!(text.contains("NewRevision"), "extra: {extra}, text: {text:?}");
    }
}

#[test]
fn reconstruction_keeps_xref_stream_dictionary_entries() {
    let mut pdf = b"%PDF-1.5\n".to_vec();
    push_object(&mut pdf, 1, "<< /Type /Catalog /Pages 2 0 R >>");
    push_object(&mut pdf, 2, "<< /Type /Pages /Kids [] /Count 0 >>");
    push_object(&mut pdf, 3, "<< /Filter /Standard /V 1 /R 2 >>");
    push_object(&mut pdf, 4, "<< /Title (Kept) >>");
    push_object(
        &mut pdf,
        5,
        "<< /Type /XRef /Size 6 /W [1 4 2] /Root 1 0 R /Info 4 0 R /Encrypt 3 0 R /ID [<0102> <0304>] \
         /Length 7 >>\nstream\n\0\0\0\0\0\0\0\nendstream",
    );
    pdf.extend_from_slice(b"startxref\n999999\n%%EOF\n");

    let (_, trailer, _) = reconstruct_xref(&mut Cursor::new(&pdf)).unwrap();

    let trailer = trailer.as_dict().unwrap();
    for key in ["Root", "Info", "Encrypt", "ID"] {
        assert!(trailer.contains_key(key), "missing /{key}: {trailer:?}");
    }
    for key in ["W", "Length", "Type"] {
        assert!(!trailer.contains_key(key), "stream-only /{key} leaked: {trailer:?}");
    }
}
