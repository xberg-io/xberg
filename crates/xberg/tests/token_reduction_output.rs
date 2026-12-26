//! Regression for xberg-io/xberg#1223: token reduction must take effect for
//! non-plain output formats, not be computed and then discarded when
//! `formatted_content` is swapped in.

#![cfg(feature = "quality")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use xberg::core::config::ExtractionConfig;
use xberg::{OutputFormat, TokenReductionOptions};

const TEXT: &[u8] = b"The quick brown fox jumps over the lazy dog. It was really actually very quite \
extremely just simply the most incredibly fast fox that anyone had ever seen in the entire history of \
foxes and dogs together. Furthermore, in addition to that, it should be noted that the fox was also \
remarkably agile and nimble in its movements across the wide open field.";

fn extract_len(output_format: OutputFormat) -> usize {
    let cfg = ExtractionConfig {
        output_format,
        token_reduction: Some(TokenReductionOptions {
            mode: xberg::ReductionLevel::Aggressive,
            ..Default::default()
        }),
        ..Default::default()
    };
    extract_bytes_document_blocking(TEXT, "text/plain", &cfg)
        .expect("extraction must succeed")
        .content
        .len()
}

#[test]
fn token_reduction_applies_to_markdown_output() {
    let original = TEXT.len();
    let plain = extract_len(OutputFormat::Plain);
    let markdown = extract_len(OutputFormat::Markdown);

    assert!(plain < original, "plain output must be reduced: {plain} vs {original}");
    assert!(
        markdown < original,
        "markdown output must be reduced too, got {markdown} vs original {original}"
    );
}

/// A rendering made only of structural lines comes out of token reduction unchanged while the
/// plain text shrinks, and must not be mistaken for a stale one.
#[test]
fn should_keep_a_markdown_rendering_that_token_reduction_leaves_unchanged() {
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        enable_quality_processing: false,
        token_reduction: Some(TokenReductionOptions {
            mode: xberg::ReductionLevel::Moderate,
            ..Default::default()
        }),
        ..Default::default()
    };

    let result = extract_bytes_document_blocking(b"- the first item\n- the second item", "text/markdown", &config)
        .expect("extraction must succeed");

    assert_eq!(result.content, "- the first item\n- the second item\n");
    assert!(
        result
            .processing_warnings
            .iter()
            .all(|warning| warning.source != "output_format"),
        "{:?}",
        result.processing_warnings
    );
}

#[test]
fn should_report_plain_output_when_token_reduction_discards_the_html_rendering() {
    let config = ExtractionConfig {
        output_format: OutputFormat::Html,
        token_reduction: Some(TokenReductionOptions {
            mode: xberg::ReductionLevel::Moderate,
            ..Default::default()
        }),
        ..Default::default()
    };

    let result = extract_bytes_document_blocking(TEXT, "text/plain", &config).expect("extraction must succeed");

    assert_eq!(result.metadata.output_format.as_deref(), Some("plain"));
    assert!(!result.content.contains("<p>"), "{}", result.content);
    let downgrades = result
        .processing_warnings
        .iter()
        .filter(|warning| warning.source == "output_format")
        .count();
    assert_eq!(downgrades, 1, "{:?}", result.processing_warnings);
}
