//! Streams whose `/Length` is an indirect reference.

use super::super::*;
use super::common::*;

/// The payload read for the stream object 3, whose `/Length` is object 4.
fn stream_payload(payload: &str, declared: usize) -> Vec<u8> {
    let pdf = pdf_from_objects(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [] /Count 0 >>".to_string(),
        format!("<< /Length 4 0 R >>\nstream\n{payload}\nendstream"),
        declared.to_string(),
    ]);
    let doc = PdfDocument::from_bytes(pdf).expect("open");
    match doc.load_object(ObjectRef::new(3, 0)).expect("load") {
        Object::Stream { data, .. } => data.to_vec(),
        other => panic!("object 3 must be a stream, got {other:?}"),
    }
}

#[test]
fn an_indirect_length_covers_end_keywords_inside_the_payload() {
    let payload = "first\nendstream\nendobj\nlast";

    assert_eq!(stream_payload(payload, payload.len()), payload.as_bytes());
}

#[test]
fn an_indirect_length_reads_a_stream_past_the_end_keyword_scan_window() {
    let payload = "x".repeat(17 * 1024 * 1024);

    assert_eq!(stream_payload(&payload, payload.len()).len(), payload.len());
}

#[test]
fn a_wrong_indirect_length_falls_back_to_the_end_keyword() {
    assert_eq!(stream_payload("payload", 3), b"payload");
}
