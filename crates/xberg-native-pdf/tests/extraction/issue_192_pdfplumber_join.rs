use sha2::{Digest, Sha256};
use xberg_native_pdf::PdfDocument;

const FIXTURE_SHA256: &str = "705af4b4e52a68d4d574216618a7d037001d9fbd1b7fa5a75aba25c903e230d9";
const EXPECTED_WORDS: [&str; 2] = ["Aaaabmaab", "Aaaabmaaba"];

fn fixture_bytes() -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../test_documents/vendored/pdfplumber/pdf/issue-192-example.pdf");
    let bytes = std::fs::read(&path)
        .unwrap_or_else(|error| panic!("read issue-192 public fixture {}: {error}", path.display()));
    let actual_sha256 = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    assert_eq!(actual_sha256, FIXTURE_SHA256, "issue-192 fixture identity");
    bytes
}

#[test]
fn issue_192_public_pdf_keeps_overlapping_same_font_word_fragments_joined() {
    let document = PdfDocument::from_bytes(fixture_bytes()).expect("parse issue-192 fixture");
    let page_count = document.page_count().expect("count issue-192 pages");
    let text = (0..page_count)
        .map(|page| document.extract_text(page).expect("extract issue-192 page"))
        .collect::<Vec<_>>()
        .join("\n");
    let words = text
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>();

    for expected in EXPECTED_WORDS {
        assert!(words.contains(&expected), "public issue-192 word was split");
    }
}
