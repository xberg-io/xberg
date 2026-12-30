//! A page whose `/Contents` is a member of an object stream: a null that the stream holds is a blank page, and
//! a member it does not hold is lost content. The first read of the stream decides.

use super::super::*;
use super::open::rc4_encrypted_page;
use crate::objstm::DECODED_STREAMS;
use crate::xref::XRefEntry;

/// Two pages with object 5 as their contents, and an object stream 10 whose one member is `member`.
fn body(member: u32) -> Vec<u8> {
    let index = format!("{member} 0 ");
    let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R >>";
    format!(
        "%PDF-1.5\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
         2 0 obj\n<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>\nendobj\n\
         3 0 obj\n{page}\nendobj\n4 0 obj\n{page}\nendobj\n\
         10 0 obj\n<< /Type /ObjStm /N 1 /First {} /Length {} >>\nstream\n{index}null\nendstream\nendobj\n",
        index.len(),
        index.len() + 4
    )
    .into_bytes()
}

fn offset_of(pdf: &[u8], number: u32) -> usize {
    let header = format!("\n{number} 0 obj");
    memchr::memmem::rfind(pdf, header.as_bytes()).expect("object") + 1
}

/// The file with a cross-reference table that places object 5 in the stream.
fn with_table(member: u32) -> PdfDocument {
    let mut pdf = body(member);
    let xref = pdf.len();
    let mut table = "xref\n0 11\n0000000000 65535 f \n".to_string();
    for number in 1..=10 {
        table += &match number {
            1..=4 | 10 => format!("{:010} 00000 n \n", offset_of(&pdf, number)),
            _ => "0000000000 00000 f \n".to_string(),
        };
    }
    table += &format!("trailer\n<< /Size 11 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n");
    pdf.extend_from_slice(table.as_bytes());
    let mut doc = PdfDocument::from_bytes(pdf).expect("open");
    doc.xref.add_entry(5, XRefEntry::compressed(10, 0));
    doc
}

/// The file without a table, which the reader rebuilds.
fn repaired(member: u32) -> PdfDocument {
    let mut pdf = body(member);
    pdf.extend_from_slice(b"trailer\n<< /Size 11 /Root 1 0 R >>\nstartxref\n0\n%%EOF\n");
    PdfDocument::from_bytes(pdf).expect("open")
}

/// An encrypted page after the password was given, with object 5 of its contents in the stream.
fn encrypted(member: u32) -> PdfDocument {
    let mut pdf = rc4_encrypted_page(b"BT ET");
    let start = pdf.len();
    let body = body(member);
    pdf.extend_from_slice(&body[offset_of(&body, 10)..]);
    let mut doc = PdfDocument::from_bytes(pdf).expect("open");
    assert!(doc.authenticate(b"secret").expect("authenticate"));
    doc.xref.add_entry(10, XRefEntry::uncompressed(start as u64, 0));
    doc.xref.add_entry(5, XRefEntry::compressed(10, 0));
    doc
}

/// Reads every page twice, with no room to keep the stream, and gives the unreadable pages and how often an
/// object stream was inflated.
fn read(mut doc: PdfDocument) -> (Vec<usize>, usize) {
    doc.object_stream_cache = Mutex::new(BoundedObjectStreamCache::new(1));
    let before = DECODED_STREAMS.get();
    let pages = doc.page_count().expect("pages");
    for page in (0..pages).chain(0..pages) {
        doc.get_page_content_shared(page).ok();
    }
    (doc.unreadable_content_pages(), DECODED_STREAMS.get() - before)
}

#[test]
fn a_member_missing_from_its_object_stream_is_lost_content() {
    assert_eq!(read(with_table(6)), (vec![0, 1], 1));
    assert_eq!(read(encrypted(6)), (vec![0], 1));
    assert_eq!(read(repaired(6)), (vec![0, 1], 0), "opening read the stream");
}

#[test]
fn a_null_in_an_object_stream_is_a_blank_page() {
    assert_eq!(read(with_table(5)), (vec![], 1));
    assert_eq!(read(encrypted(5)), (vec![], 1));
    assert_eq!(read(repaired(5)), (vec![], 0), "opening read the stream");
}
