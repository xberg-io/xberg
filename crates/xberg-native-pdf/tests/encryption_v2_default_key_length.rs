//! ISO 32000-1 Table 20: `/Length` of the encryption dictionary defaults to 40 bits.

#[path = "common/rc4_encrypted_pdf.rs"]
mod rc4_encrypted_pdf;

use rc4_encrypted_pdf::Stream;
use xberg_native_pdf::PdfDocument;

fn open_and_extract(encrypt_entries: &str, key_len: usize, shown: &str) -> String {
    let content = format!("BT /F1 12 Tf 20 100 Td ({shown}) Tj ET");
    let pdf = rc4_encrypted_pdf::build(
        encrypt_entries,
        3,
        key_len,
        true,
        &[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 5 0 R \
             /Resources << /Font << /F1 4 0 R >> >> >>",
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        ],
        &[Stream {
            dictionary: "",
            data: content.as_bytes(),
            encrypted: true,
        }],
    );
    let doc = PdfDocument::from_bytes(pdf).expect("open");
    doc.extract_text(0).expect("extract").trim().to_string()
}

#[test]
fn v2_dictionary_without_length_opens_with_a_forty_bit_key() {
    assert_eq!(open_and_extract("/V 2", 5, "forty bit secret"), "forty bit secret");
}

#[test]
fn v2_dictionary_without_length_also_opens_with_a_128_bit_key() {
    assert_eq!(open_and_extract("/V 2", 16, "long key secret"), "long key secret");
}

#[test]
fn v2_dictionary_with_a_real_length_opens_with_that_key() {
    assert_eq!(open_and_extract("/V 2 /Length 128.0", 16, "real length"), "real length");
}
