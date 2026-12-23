//! ISO 32000-1 Table 20: `/Length` of the encryption dictionary defaults to 40 bits.

#[path = "common/rc4_encrypted_pdf.rs"]
mod rc4_encrypted_pdf;

use rc4_encrypted_pdf::Stream;
use xberg_native_pdf::PdfDocument;

#[test]
fn v2_dictionary_without_length_opens_with_a_forty_bit_key() {
    let pdf = rc4_encrypted_pdf::build(
        "/V 2",
        3,
        5,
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
            data: b"BT /F1 12 Tf 20 100 Td (forty bit secret) Tj ET",
            encrypted: true,
        }],
    );
    let doc = PdfDocument::from_bytes(pdf).expect("open");
    assert_eq!(doc.extract_text(0).expect("extract").trim(), "forty bit secret");
}
