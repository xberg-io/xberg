//! Where an indirect object ends.

use super::super::*;
use super::common::*;

fn loaded(object: &str) -> Object {
    let pdf = pdf_from_objects(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [] /Count 0 >>",
        object,
    ]);
    let doc = PdfDocument::from_bytes(pdf).expect("open");
    doc.load_object(ObjectRef::new(3, 0)).expect("load")
}

fn contents(object: &Object) -> Option<&[u8]> {
    object.as_dict()?.get("Contents")?.as_string()
}

#[test]
fn the_keyword_inside_a_string_does_not_end_the_object() {
    let object = loaded("<< /Contents (the endobj keyword (and \\) endobj)\nendobj) /Count 1 >>");

    assert_eq!(
        contents(&object),
        Some(&b"the endobj keyword (and ) endobj)\nendobj"[..])
    );
    assert_eq!(
        object.as_dict().and_then(|dict| dict.get("Count")),
        Some(&Object::Integer(1))
    );
}

#[test]
fn the_keyword_inside_a_comment_does_not_end_the_object() {
    let object = loaded("<< % endobj (\n/Contents (kept) >>");

    assert_eq!(contents(&object), Some(&b"kept"[..]));
}

#[test]
fn a_string_that_never_closes_ends_at_the_first_keyword() {
    let mut scanner = crate::parser::EndobjScanner::default();

    assert_eq!(scanner.scan(b"(open endobj\n", 100), None);
    assert_eq!(scanner.skipped, Some(106));
    assert_eq!(scanner.scan(&vec![b'x'; 64 * 1024], 113), Some(106));
}
