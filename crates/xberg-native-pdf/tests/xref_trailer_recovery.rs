//! Cross-reference and trailer reading: one-line `trailer<<...>>` (ISO 32000-1 §7.5.5),
//! trailer entries of a reconstructed xref-stream file (§7.5.8.2), an in-use entry whose
//! offset is past the end of the file, and a multi-filter xref stream.

use flate2::Compression;
use flate2::write::ZlibEncoder;
use std::io::{Cursor, Write};
use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::object::ObjectRef;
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

#[test]
fn in_use_offset_past_end_of_file_falls_back_to_header_scan() {
    for past in [0usize, 1000] {
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let catalog = push_object(&mut pdf, 1, "<< /Type /Catalog /Pages 2 0 R >>");
        let pages = push_object(&mut pdf, 2, "<< /Type /Pages /Kids [] /Count 0 >>");
        push_object(&mut pdf, 3, "<< /Marker 42 >>");
        let xref = pdf.len();
        let tail = |bad: usize| {
            format!(
                "xref\n0 4\n0000000000 65535 f \n{catalog:010} 00000 n \n{pages:010} 00000 n \n{bad:010} 00000 n \n\
                 trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
            )
        };
        let file_len = xref + tail(0).len();
        pdf.extend_from_slice(tail(file_len + past).as_bytes());

        let object = PdfDocument::from_bytes(pdf)
            .unwrap()
            .load_object(ObjectRef::new(3, 0))
            .unwrap();

        let marker = object
            .as_dict()
            .and_then(|d| d.get("Marker"))
            .and_then(|m| m.as_integer());
        assert_eq!(marker, Some(42), "offset {past} bytes past EOF gave {object:?}");
    }
}

#[test]
fn xref_stream_applies_the_whole_filter_chain() {
    // Three /W [1 2 1] rows behind the PNG "Up" predictor, then Flate, then ASCIIHex.
    let rows: [[u8; 4]; 3] = [[0, 0, 0, 0], [1, 0, 9, 0], [1, 0, 60, 0]];
    let mut previous = [0u8; 4];
    let mut predicted = Vec::new();
    for row in rows {
        predicted.push(2);
        predicted.extend(row.iter().zip(previous).map(|(byte, up)| byte.wrapping_sub(up)));
        previous = row;
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&predicted).unwrap();
    let mut data: String = encoder.finish().unwrap().iter().map(|b| format!("{b:02X}")).collect();
    data.push('>');

    let mut pdf = b"%PDF-1.5\n".to_vec();
    let offset = push_object(
        &mut pdf,
        5,
        &format!(
            "<< /Type /XRef /Size 3 /W [1 2 1] /Root 1 0 R /Filter [/ASCIIHexDecode /FlateDecode] \
             /DecodeParms [null << /Predictor 12 /Columns 4 >>] /Length {} >>\nstream\n{data}\nendstream",
            data.len()
        ),
    );

    let xref = parse_xref(&mut Cursor::new(&pdf), offset as u64).unwrap();

    assert_eq!(xref.get(1).map(|e| e.offset), Some(9));
    assert_eq!(xref.get(2).map(|e| e.offset), Some(60));
}

#[test]
fn a_comment_before_the_trailer_dictionary_keeps_prev() {
    let (pdf, xref_offset) = incremental_pdf("");
    let keyword = pdf.windows(9).rposition(|w| w == b"trailer<<").unwrap();
    let mut commented = pdf[..keyword].to_vec();
    commented.extend_from_slice(b"trailer % written by a producer\n");
    commented.extend_from_slice(&pdf[keyword + 7..]);

    let xref = parse_xref(&mut Cursor::new(&commented), xref_offset).unwrap();

    assert!(xref.trailer().is_some_and(|t| t.contains_key("Prev")));
    assert!(xref.get(1).is_some(), "object 1 lives only in revision 1");
}

#[test]
fn a_stream_trailer_without_a_usable_root_leaves_catalog_discovery_on() {
    let mut pdf = b"%PDF-1.5\n".to_vec();
    push_object(&mut pdf, 1, "<< /Type /Catalog /Pages 2 0 R >>");
    push_object(&mut pdf, 2, "<< /Type /Pages /Kids [] /Count 0 >>");
    push_object(
        &mut pdf,
        3,
        "<< /Type /XRef /Size 4 /W [1 4 2] /Root null /Length 7 >>\nstream\n\0\0\0\0\0\0\0\nendstream",
    );
    pdf.extend_from_slice(b"startxref\n999999\n%%EOF\n");

    let (_, trailer, _) = reconstruct_xref(&mut Cursor::new(&pdf)).unwrap();

    let root = trailer.as_dict().and_then(|t| t.get("Root"));
    assert!(root.is_some_and(|root| root.as_reference().is_some()), "{trailer:?}");
}

/// An xref-stream-only file with a Catalog at 1 0 and `objects`, whose stream dictionary names `root`.
fn stream_only_pdf(objects: &[(u32, &str)], root: &str) -> Vec<u8> {
    let mut pdf = b"%PDF-1.5\n".to_vec();
    push_object(&mut pdf, 1, "<< /Type /Catalog /Pages 2 0 R >>");
    push_object(&mut pdf, 2, "<< /Type /Pages /Kids [] /Count 0 >>");
    for (number, body) in objects {
        push_object(&mut pdf, *number, body);
    }
    push_object(
        &mut pdf,
        20,
        &format!("<< /Type /XRef /Size 21 /W [1 4 2] /Root {root} /Length 7 >>\nstream\n\0\0\0\0\0\0\0\nendstream"),
    );
    pdf.extend_from_slice(b"startxref\n999999\n%%EOF\n");
    pdf
}

fn root_number(trailer: &xberg_native_pdf::object::Object) -> Option<u32> {
    let root = trailer.as_dict()?.get("Root")?.as_reference()?;
    Some(root.id)
}

#[test]
fn a_stream_trailer_with_a_dangling_root_leaves_catalog_discovery_on() {
    let pdf = stream_only_pdf(&[], "99 0 R");

    let (_, trailer, _) = reconstruct_xref(&mut Cursor::new(&pdf)).unwrap();

    assert_eq!(root_number(&trailer), Some(1), "{trailer:?}");
}

#[test]
fn a_stream_trailer_root_packed_in_an_object_stream_is_kept() {
    let member = "7 0 << /Type /Catalog /Pages 2 0 R >>";
    let container = format!(
        "<< /Type /ObjStm /N 1 /First 4 /Length {} >>\nstream\n{member}\nendstream",
        member.len()
    );
    let pdf = stream_only_pdf(&[(3, &container)], "7 0 R");

    let (_, trailer, injected) = reconstruct_xref(&mut Cursor::new(&pdf)).unwrap();

    assert_eq!(root_number(&trailer), Some(7), "{trailer:?}");
    assert!(injected.iter().any(|(object, _)| object.id == 7));
}

#[test]
fn a_stream_trailer_root_that_is_not_a_catalog_leaves_catalog_discovery_on() {
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";
    let member = "7 0 << /Type /Font /Subtype /Type1 >>";
    let container = format!(
        "<< /Type /ObjStm /N 1 /First 4 /Length {} >>\nstream\n{member}\nendstream",
        member.len()
    );
    for (object, root) in [((5, font), "5 0 R"), ((3, container.as_str()), "7 0 R")] {
        let pdf = stream_only_pdf(&[object], root);

        let (_, trailer, _) = reconstruct_xref(&mut Cursor::new(&pdf)).unwrap();

        assert_eq!(root_number(&trailer), Some(1), "/Root {root}: {trailer:?}");
    }
}
