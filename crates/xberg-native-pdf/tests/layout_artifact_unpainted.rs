//! Text under a `/Layout` artifact tag that the page does not paint stays in a raw read, typed as background, so that a
//! caller who filters on the artifact type leaves it out and the span and character reads hold the same text.

use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::extractors::text::ArtifactType;

const HIDDEN: &str = "Hidden marigold";
const CLIP_ONLY: &str = "Clipmode zinnia";
const SHOWN: &str = "Shown aster";

/// A one-page PDF with one `/Layout` line for each render mode: invisible, clip only and filled.
fn pdf() -> Vec<u8> {
    let content: String = [(3, 700, HIDDEN), (7, 660, CLIP_ONLY), (0, 620, SHOWN)]
        .iter()
        .map(|(mode, y, text)| {
            format!("/Artifact << /Type /Layout >> BDC\nq BT {mode} Tr /F1 11 Tf 72 {y} Td ({text}) Tj ET Q\nEMC\n")
        })
        .collect();
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut out = String::from("%PDF-1.6\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let xref = out.len();
    out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for offset in offsets {
        out.push_str(&format!("{offset:010} 00000 n \n"));
    }
    out.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    out.into_bytes()
}

#[test]
fn a_raw_read_holds_unpainted_layout_text_as_background() {
    let document = PdfDocument::from_bytes(pdf()).expect("the fixture opens");
    let spans = document.extract_spans(0).expect("page 0 reads");
    let tag_of = |text: &str| {
        spans
            .iter()
            .find(|span| span.text == text)
            .unwrap_or_else(|| panic!("{text:?} is in the raw read: {spans:?}"))
            .artifact_type
            .clone()
    };
    assert_eq!(tag_of(HIDDEN), Some(ArtifactType::Background));
    assert_eq!(tag_of(CLIP_ONLY), Some(ArtifactType::Background));
    assert_eq!(tag_of(SHOWN), Some(ArtifactType::Layout));
}

#[test]
fn the_span_read_and_the_character_read_hold_the_same_text() {
    let document = PdfDocument::from_bytes(pdf()).expect("the fixture opens");
    let letters = |text: String| {
        let mut letters: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
        letters.sort_unstable();
        letters
    };
    let spans: String = document
        .extract_spans(0)
        .expect("page 0 reads")
        .iter()
        .map(|span| span.text.as_str())
        .collect();
    let chars: String = document
        .extract_chars(0)
        .expect("page 0 reads")
        .iter()
        .map(|c| c.char)
        .collect();
    assert_eq!(letters(spans), letters(chars));
}
