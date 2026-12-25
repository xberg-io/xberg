//! Which definition of an object is taken when the xref does not lead to it.

use super::super::*;

/// A file whose body is `objects` in order. The xref names objects `1..=size - 1`, at the offset of
/// the body object `entry` selects for each, or free when it selects none.
fn document(objects: &[(u32, String)], size: u32, entry: impl Fn(u32) -> Option<usize>) -> PdfDocument {
    let mut pdf = b"%PDF-1.5\n".to_vec();
    let mut offsets = Vec::new();
    for (number, body) in objects {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{number} 0 obj\n{body}\nendobj\n").as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for number in 1..size {
        let row = match entry(number) {
            Some(index) => format!("{:010} 00000 n \n", offsets[index]),
            None => "0000000000 00000 f \n".to_string(),
        };
        pdf.extend_from_slice(row.as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    PdfDocument::from_bytes(pdf).expect("open")
}

fn catalog_and_pages() -> Vec<(u32, String)> {
    vec![
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, "<< /Type /Pages /Kids [] /Count 0 >>".to_string()),
    ]
}

fn object_stream(member: u32, value: &str) -> String {
    let index = format!("{member} 0 ");
    let data = format!("{index}{value}");
    format!(
        "<< /Type /ObjStm /N 1 /First {} /Length {} >>\nstream\n{data}\nendstream",
        index.len(),
        data.len()
    )
}

fn text(doc: &PdfDocument, number: u32) -> Vec<u8> {
    let object = doc.load_object(ObjectRef::new(number, 0)).expect("load");
    object.as_string().expect("a string").to_vec()
}

#[test]
fn a_wrong_offset_reads_the_last_definition() {
    let mut objects = catalog_and_pages();
    objects.push((3, "(old)".to_string()));
    objects.push((3, "(new)".to_string()));
    // Object 3's row points at object 1. ~keep
    let doc = document(&objects, 4, |number| {
        Some(if number == 3 { 0 } else { number as usize - 1 })
    });

    assert_eq!(text(&doc, 3), b"new");
}

/// Object 3 as two generation-0 bodies the xref does not name and a live generation-1 body, whose
/// row holds `row_offset` in place of the true offset when one is given.
fn two_generations(row_offset: Option<usize>) -> PdfDocument {
    let mut pdf = b"%PDF-1.5\n".to_vec();
    pdf.extend_from_slice(b"3 0 obj\n(older)\nendobj\n3 0 obj\n(old)\nendobj\n");
    let mut offsets = Vec::new();
    for (number, generation, body) in [
        (1, 0, "<< /Type /Catalog /Pages 2 0 R >>"),
        (2, 0, "<< /Type /Pages /Kids [] /Count 0 >>"),
        (3, 1, "(new)"),
    ] {
        let offset = row_offset.filter(|_| number == 3).unwrap_or(pdf.len());
        offsets.push((offset, generation));
        pdf.extend_from_slice(format!("{number} {generation} obj\n{body}\nendobj\n").as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(b"xref\n0 4\n0000000000 65535 f \n");
    for (offset, generation) in offsets {
        pdf.extend_from_slice(format!("{offset:010} {generation:05} n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    PdfDocument::from_bytes(pdf).expect("open")
}

#[test]
fn a_reference_to_an_earlier_generation_reads_that_generation() {
    let doc = two_generations(None);

    let earlier = doc.load_object(ObjectRef::new(3, 0)).expect("load generation 0");

    assert_eq!(earlier.as_string(), Some(&b"old"[..]));
    let live = doc.load_object(ObjectRef::new(3, 1)).expect("load generation 1");
    assert_eq!(live.as_string(), Some(&b"new"[..]));
}

#[test]
fn an_earlier_generation_is_read_when_the_row_points_past_the_end() {
    let doc = two_generations(Some(999_999_999));

    let earlier = doc.load_object(ObjectRef::new(3, 0)).expect("load generation 0");

    assert_eq!(earlier.as_string(), Some(&b"old"[..]));
}

#[test]
fn a_free_row_reads_the_last_definition() {
    let mut objects = catalog_and_pages();
    objects.push((3, "(old)".to_string()));
    objects.push((3, "(new)".to_string()));
    let doc = document(&objects, 4, |number| (number < 3).then(|| number as usize - 1));

    assert_eq!(text(&doc, 3), b"new");
}

#[test]
fn a_header_inside_a_stream_payload_is_not_a_definition() {
    let payload = "\n3 0 obj\n(attached)\nendobj\n";
    let mut objects = catalog_and_pages();
    objects.push((3, "(own)".to_string()));
    objects.push((
        4,
        format!("<< /Length {} >>\nstream\n{payload}\nendstream", payload.len()),
    ));
    let doc = document(&objects, 5, |number| {
        (number != 3).then(|| if number == 4 { 3 } else { number as usize - 1 })
    });

    assert_eq!(text(&doc, 3), b"own");
}

#[test]
fn a_later_object_stream_replaces_an_earlier_one() {
    let mut objects = catalog_and_pages();
    objects.push((3, object_stream(7, "(old)")));
    objects.push((4, object_stream(7, "(new)")));
    let doc = document(&objects, 8, |number| (number < 5).then(|| number as usize - 1));

    assert_eq!(text(&doc, 7), b"new");
}

#[test]
fn an_object_stream_does_not_replace_a_later_definition() {
    let mut objects = catalog_and_pages();
    objects.push((3, object_stream(5, "(old)")));
    objects.push((5, "(new)".to_string()));
    let doc = document(&objects, 6, |number| (number < 4).then(|| number as usize - 1));

    doc.recover_from_object_streams();

    assert_eq!(text(&doc, 5), b"new");
}

#[test]
fn a_header_inside_a_payload_of_indirect_length_is_not_a_definition() {
    let payload = "\n3 0 obj\n(attached)\nendobj\n";
    let mut objects = catalog_and_pages();
    objects.push((3, "(own)".to_string()));
    objects.push((4, format!("<< /Length 5 0 R >>\nstream\n{payload}\nendstream")));
    objects.push((5, payload.len().to_string()));
    let doc = document(&objects, 6, |number| (number != 3).then(|| number as usize - 1));

    assert_eq!(text(&doc, 3), b"own");
}
