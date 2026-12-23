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
    pdf_of(&content)
}

/// The spans of one `/Layout` text object that shows `operators` from one start point.
fn layout_line(operators: &str) -> Vec<(String, Option<ArtifactType>)> {
    let content = format!("/Artifact << /Type /Layout >> BDC\nq BT /F1 11 Tf 72 700 Td {operators} ET Q\nEMC\n");
    let document = PdfDocument::from_bytes(pdf_of(&content)).expect("the fixture opens");
    let spans = document.extract_spans(0).expect("page 0 reads");
    spans
        .into_iter()
        .filter(|span| !span.text.trim().is_empty())
        .map(|span| (span.text.trim().to_string(), span.artifact_type))
        .collect()
}

fn pdf_of(content: &str) -> Vec<u8> {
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

/// A render mode change does not end a run of `Tj` strings by itself, so the invisible space that some producers
/// show before a line would give the line its mode.
#[test]
fn shown_text_after_an_invisible_space_stays_layout_text() {
    let spans = layout_line("3 Tr ( ) Tj 0 Tr (Shown after space) Tj");

    assert_eq!(spans, [("Shown after space".to_string(), Some(ArtifactType::Layout))]);
}

#[test]
fn unpainted_text_after_shown_text_is_background() {
    let spans = layout_line("0 Tr (Shown first ) Tj 3 Tr (hidden tail) Tj");

    assert_eq!(
        spans,
        [
            ("Shown first".to_string(), Some(ArtifactType::Layout)),
            ("hidden tail".to_string(), Some(ArtifactType::Background)),
        ]
    );
}

/// Bold by outline changes between fill and fill-and-stroke inside a word. Both modes paint, so the run goes on.
#[test]
fn a_change_between_painting_modes_keeps_one_word() {
    let spans = layout_line("0 Tr (Out) Tj 2 Tr (lined) Tj 1 Tr (word) Tj");

    assert_eq!(spans, [("Outlinedword".to_string(), Some(ArtifactType::Layout))]);
}

/// Two text arrays are two runs that the span merge would join, and a joined span has one tag.
#[test]
fn unpainted_and_shown_runs_do_not_join() {
    let spans = layout_line("3 Tr [(Hidden head )] TJ 0 Tr [(shown tail)] TJ");

    assert_eq!(
        spans,
        [
            ("Hidden head".to_string(), Some(ArtifactType::Background)),
            ("shown tail".to_string(), Some(ArtifactType::Layout)),
        ]
    );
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
