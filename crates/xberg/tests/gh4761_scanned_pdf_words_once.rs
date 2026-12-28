//! A scanned PDF read through the unbinarized retry prints every word once, like the same page
//! rendered as a PNG (issue #4761).
#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "ocr-tesseract-bundled-eng"
))]

use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use xberg::{ExtractInput, ExtractionConfig, OcrConfig, OcrMode};

const SCAN_ONLY: &[u8] = include_bytes!("fixtures/pdf_margin_only_scans_3665/scan-only.pdf");
/// The body prose `scan_only.py` paints into every scanned page, repeated six times per page.
const PROSE: [&str; 4] = [
    "The committee reviewed the quarterly figures and agreed to publish the summary tables",
    "in the appendix. Each table lists the account, the period and the amount reported.",
    "Members asked for a short note on each change since the last report was released,",
    "and the treasurer said the notes would be ready before the next regular meeting.",
];
const PROSE_REPEATS_PER_PAGE: usize = 6;
const PDF_PAGES: usize = 3;

fn config(tessdata_path: &std::path::Path) -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        ocr_mode: OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: "tesseract".into(),
            language: vec!["eng".into()],
            tessdata_path: Some(tessdata_path.to_owned()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

async fn extract(input: ExtractInput, config: &ExtractionConfig) -> xberg::ExtractedDocument {
    let output = xberg::extract(input, config).await.expect("OCR extraction");
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    let [document] = <[_; 1]>::try_from(output.results).unwrap();
    document
}

fn words(text: &str) -> Vec<String> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn adjacent_duplicates(words: &[String]) -> Vec<&str> {
    words
        .windows(2)
        .filter(|pair| pair[0] == pair[1])
        .map(|pair| pair[0].as_str())
        .collect()
}

fn prose_vocabulary() -> BTreeSet<String> {
    PROSE
        .iter()
        .flat_map(|line| words(line))
        .filter(|word| word.len() > 1)
        .collect()
}

/// The prose words of `text` in order, ignoring header, footer, page numbers and the
/// single-letter words that also occur in the header.
fn prose_words_in(text: &str) -> Vec<String> {
    let vocabulary = prose_vocabulary();
    words(text)
        .into_iter()
        .filter(|word| word.len() > 1 && vocabulary.contains(word))
        .collect()
}

fn expected_prose_words(pages: usize) -> Vec<String> {
    let mut expected = Vec::new();
    for _ in 0..pages {
        for _ in 0..PROSE_REPEATS_PER_PAGE {
            for line in PROSE {
                expected.extend(words(line).into_iter().filter(|word| word.len() > 1));
            }
        }
    }
    expected
}

#[tokio::test]
async fn scanned_pdf_and_its_png_each_print_every_word_once() {
    let tessdata = tempfile::tempdir().unwrap();
    let model = xberg_tesseract::bundled_eng_traineddata().expect("bundled English model");
    assert_eq!(
        hex::encode(Sha256::digest(model)),
        "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2"
    );
    std::fs::write(tessdata.path().join("eng.traineddata"), model).unwrap();
    let config = config(tessdata.path());

    let pdf = extract(
        ExtractInput::from_bytes(SCAN_ONLY.to_vec(), "application/pdf", None),
        &config,
    )
    .await;
    let pdf_words = words(&pdf.content);
    assert!(
        pdf.content
            .to_lowercase()
            .contains("committee reviewed the quarterly figures"),
        "the scan body is read: {}",
        pdf.content
    );
    assert_eq!(adjacent_duplicates(&pdf_words), Vec::<&str>::new());
    let pdf_prose = prose_words_in(&pdf.content);
    assert_eq!(
        pdf_prose,
        expected_prose_words(PDF_PAGES),
        "every prose word of every scanned page appears once in order: {}",
        pdf.content
    );

    let png = xberg::render_pdf_page_to_png(SCAN_ONLY, 0, Some(200), None).expect("render the scanned page");
    let png = extract(ExtractInput::from_bytes(png, "image/png", None), &config).await;
    let png_words = words(&png.content);
    assert!(
        png.content
            .to_lowercase()
            .contains("committee reviewed the quarterly figures"),
        "the rendered page is read: {}",
        png.content
    );
    assert_eq!(adjacent_duplicates(&png_words), Vec::<&str>::new());
    let png_prose = prose_words_in(&png.content);
    assert_eq!(
        png_prose,
        expected_prose_words(1),
        "the rendered page prints every prose word once in order: {}",
        png.content
    );
    let repeated_png_prose: Vec<String> = (0..PDF_PAGES).flat_map(|_| png_prose.iter().cloned()).collect();
    assert_eq!(
        pdf_prose, repeated_png_prose,
        "the scanned PDF prints the same prose words as the rendered page"
    );
}
