//! A scanned page whose invisible junk text layer is displaced between the printed lines (#4961).
//! The picture's confident OCR read must replace the junk layer in Markdown and plain output,
//! whether the layer sits on the printed words (`on.pdf`) or 9 points below them (`beside.pdf`).
#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "ocr-tesseract-bundled-eng"
))]
use sha2::{Digest, Sha256};
use xberg::ExtractedDocument;
use xberg::core::config::{ExtractInput, ExtractionConfig, OcrConfig, OutputFormat};

const ON_SHA256: &str = "8b5657a2000bf6a28bcebf12d0f06721809684972f561438ccb8474a1c67b5ce";
const BESIDE_SHA256: &str = "b45f72785674c2b80bc2595124e1d7d7a776581563be0c0c179d93b4733ccfaf";
const ON: &[u8] = include_bytes!("fixtures/ocr/hidden_layer_4961/on.pdf");
const BESIDE: &[u8] = include_bytes!("fixtures/ocr/hidden_layer_4961/beside.pdf");
const LINES: [&str; 4] = [
    "The lighthouse keeper recorded every vessel",
    "that crossed the northern channel today",
    "Volunteers carried the maps into the town hall",
    "and labeled each drawer beside the register",
];

fn printed_words() -> Vec<&'static str> {
    LINES.into_iter().flat_map(str::split_whitespace).collect()
}

async fn read(bytes: &[u8], output_format: OutputFormat) -> ExtractedDocument {
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig::default()),
        output_format,
        ..Default::default()
    };
    let output = xberg::extract(
        ExtractInput::from_bytes(bytes.to_vec(), "application/pdf", None),
        &config,
    )
    .await
    .expect("extract the repro scan");
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    output.results.into_iter().next().expect("one document")
}

async fn assert_printed_words_survive(bytes: &[u8], expected_sha: &str, output_format: OutputFormat) {
    assert_eq!(
        hex::encode(Sha256::digest(bytes)),
        expected_sha,
        "regenerate with the fixture README"
    );
    let document = read(bytes, output_format).await;
    assert!(document.metadata.ocr_used);
    assert_eq!(
        document.content.split_whitespace().collect::<Vec<_>>(),
        printed_words(),
        "printed words were lost to the junk layer: {:?}",
        document.content
    );
}

#[tokio::test]
async fn markdown_replaces_a_displaced_junk_layer_with_the_printed_words() {
    for (bytes, sha) in [(ON, ON_SHA256), (BESIDE, BESIDE_SHA256)] {
        assert_printed_words_survive(bytes, sha, OutputFormat::Markdown).await;
    }
}

#[tokio::test]
async fn plain_replaces_a_displaced_junk_layer_with_the_printed_words() {
    for (bytes, sha) in [(ON, ON_SHA256), (BESIDE, BESIDE_SHA256)] {
        assert_printed_words_survive(bytes, sha, OutputFormat::Plain).await;
    }
}
