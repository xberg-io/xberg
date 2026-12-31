//! Known-text receipts for corpus formats with small, original fixtures.

mod helpers;

#[cfg(all(feature = "formats", feature = "ocr"))]
#[path = "known_text_corpus_formats/samples.rs"]
mod samples;

use std::path::Path;

use helpers::extract_uri_document;
use xberg::ExtractionConfig;
use xberg::core::config::OutputFormat;

#[tokio::test]
async fn subrip_preserves_all_cue_words_in_source_order() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/subtitles/community-garden.srt");
    let config = ExtractionConfig {
        output_format: OutputFormat::Plain,
        use_cache: false,
        ..Default::default()
    };

    let result = extract_uri_document(&path, None, &config)
        .await
        .expect("extract the SubRip fixture by file extension");
    assert_eq!(result.mime_type, "application/x-subrip");

    let words: Vec<_> = result.content.split_whitespace().collect();
    let expected = "The garden opens early. Bring a watering can and meet by the garden gate.";
    assert_eq!(words, expected.split_whitespace().collect::<Vec<_>>());
}
