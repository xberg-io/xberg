//! ISO 32000-1 Table 21: with `/EncryptMetadata false` the metadata stream is stored in the
//! clear. The entry is meaningful only for `/V` 4 and 5.

#[path = "common/rc4_encrypted_pdf.rs"]
mod rc4_encrypted_pdf;

use rc4_encrypted_pdf::Stream;
use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::extractors::xmp::XmpExtractor;

const XMP: &[u8] = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title><rdf:Alt><rdf:li xml:lang="x-default">Stored In Clear</rdf:li></rdf:Alt></dc:title></rdf:Description></rdf:RDF></x:xmpmeta>"#;

const V4: &str = "/V 4 /Length 128 /CF << /StdCF << /CFM /V2 /Length 16 >> >> /StmF /StdCF /StrF /StdCF";

fn title(encrypt_entries: &str, revision: u32, encrypt_metadata: bool, stored_encrypted: bool) -> Option<String> {
    let pdf = rc4_encrypted_pdf::build(
        encrypt_entries,
        revision,
        16,
        encrypt_metadata,
        &[
            "<< /Type /Catalog /Pages 2 0 R /Metadata 3 0 R >>",
            "<< /Type /Pages /Kids [] /Count 0 >>",
        ],
        &[Stream {
            dictionary: "/Type /Metadata /Subtype /XML",
            data: XMP,
            encrypted: stored_encrypted,
        }],
    );
    let doc = PdfDocument::from_bytes(pdf).expect("open");
    XmpExtractor::extract(&doc).expect("xmp").and_then(|xmp| xmp.dc_title)
}

#[test]
fn clear_metadata_stream_is_not_decrypted() {
    let entries = format!("{V4} /EncryptMetadata false");
    assert_eq!(title(&entries, 4, false, false).as_deref(), Some("Stored In Clear"));
}

/// The key is derived with `/EncryptMetadata true` while the dictionary says `false`, so the empty password
/// does not match `/U` and the document stays locked.
#[test]
fn clear_metadata_stream_is_read_before_authentication() {
    let entries = format!("{V4} /EncryptMetadata false");
    let pdf = rc4_encrypted_pdf::build(
        &entries,
        4,
        16,
        true,
        &[
            "<< /Type /Catalog /Pages 2 0 R /Metadata 3 0 R >>",
            "<< /Type /Pages /Kids [] /Count 0 >>",
        ],
        &[Stream {
            dictionary: "/Type /Metadata /Subtype /XML",
            data: XMP,
            encrypted: false,
        }],
    );
    let doc = PdfDocument::from_bytes(pdf).expect("open");
    assert!(!doc.is_authenticated());

    let xmp = XmpExtractor::extract(&doc).expect("xmp").expect("metadata");

    assert_eq!(xmp.dc_title.as_deref(), Some("Stored In Clear"));
}

#[test]
fn encrypted_metadata_stream_is_still_decrypted() {
    assert_eq!(title(V4, 4, true, true).as_deref(), Some("Stored In Clear"));
}

#[test]
fn encrypt_metadata_is_ignored_before_version_four() {
    let entries = "/V 2 /Length 128 /EncryptMetadata false";
    assert_eq!(title(entries, 3, false, true).as_deref(), Some("Stored In Clear"));
}

#[test]
fn page_content_is_still_decrypted_when_metadata_is_clear() {
    let entries = format!("{V4} /EncryptMetadata false");
    let pdf = rc4_encrypted_pdf::build(
        &entries,
        4,
        16,
        false,
        &[
            "<< /Type /Catalog /Pages 2 0 R /Metadata 5 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R \
             /Resources << /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> >>",
        ],
        &[
            Stream {
                dictionary: "",
                data: b"BT /F1 12 Tf 20 100 Td (Encrypted page) Tj ET",
                encrypted: true,
            },
            Stream {
                dictionary: "/Type /Metadata /Subtype /XML",
                data: XMP,
                encrypted: false,
            },
        ],
    );
    let doc = PdfDocument::from_bytes(pdf).expect("open");
    assert_eq!(doc.extract_text(0).expect("extract").trim(), "Encrypted page");
}
