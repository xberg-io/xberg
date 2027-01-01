#![cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]

mod helpers;

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};
use xberg::core::config::{ExtractionConfig, OcrMode, OutputFormat};
use xberg::types::ExtractionMethod;

const CURVED: &str = "f347be839ac1b24f5b97e17df3b96a269ca35a05d50cd75c9449851fa07edb1c";
const STRAIGHT: &str = "2bda8e6e43ac0d0e22c9a2fdccb308e2faa1cc842eaa02d74548612931a596af";
const LABELS: [&str; 12] = [
    "Riverside Avenue",
    "Meadow Street",
    "Harbor Road",
    "Chestnut Lane",
    "Orchard Drive",
    "Mill Bridge",
    "Station Plaza",
    "Willow Court",
    "Garden Terrace",
    "Market Square",
    "Riverside Avenue",
    "Meadow Street",
];

fn words(text: &str) -> BTreeMap<&str, usize> {
    let mut counts = BTreeMap::new();
    for word in text
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|word| !word.is_empty())
    {
        *counts.entry(word).or_default() += 1;
    }
    counts
}

fn read(var: &str, digest: &str, format: OutputFormat) -> (usize, usize, usize) {
    let path = std::env::var_os(var).expect("supply the pinned synthetic layout fixture");
    let pdf = std::fs::read(path).expect("the fixture must exist");
    assert_eq!(hex::encode(Sha256::digest(&pdf)), digest);
    let config = ExtractionConfig {
        use_cache: false,
        output_format: format,
        ocr_mode: OcrMode::Disabled,
        ..Default::default()
    };
    let result = helpers::extract_bytes_document_blocking(&pdf, "application/pdf", &config)
        .unwrap_or_else(|_| panic!("synthetic native label extraction failed"));
    assert_eq!(result.extraction_method, Some(ExtractionMethod::Native));
    let expected_text = LABELS.join(" ");
    let expected = words(&expected_text);
    let actual = words(&result.content);
    let whole = expected
        .iter()
        .map(|(word, count)| (*count).min(actual.get(word).copied().unwrap_or_default()))
        .sum();
    let single = result
        .content
        .lines()
        .filter(|line| matches!(line.trim().as_bytes(), [letter] if letter.is_ascii_alphabetic()))
        .count();
    let unexpected = actual
        .iter()
        .map(|(word, count)| count.saturating_sub(expected.get(word).copied().unwrap_or_default()))
        .sum();
    (whole, single, unexpected)
}

#[test]
#[ignore = "requires the reporter's pinned synthetic curved and straight PDF pair"]
fn native_curved_labels_keep_every_word_in_plain_and_markdown() {
    let straight = |format| read("XBERG_PROOF_6145_STRAIGHT", STRAIGHT, format);
    let curved = |format| read("XBERG_PROOF_6145_CURVED", CURVED, format);
    assert_eq!(straight(OutputFormat::Plain), (24, 0, 0), "straight Plain baseline");
    assert_eq!(
        straight(OutputFormat::Markdown),
        (23, 0, 2),
        "straight Markdown baseline"
    );
    let actual = [curved(OutputFormat::Plain), curved(OutputFormat::Markdown)];
    assert_eq!(
        actual,
        [(24, 0, 0); 2],
        "curved label occurrence and fragmentation counts"
    );
}
