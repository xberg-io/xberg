//! A `/PlacedPDF` region whose string operands hold no ASCII word is judged by the text its codes decode to
//! (#3921). The page scan reads raw operands, so one-byte codes above 127 and two-byte Identity-H codes give it no
//! word to compare: a unique region must stay, and a region that copies the column beside it in the same codes must
//! still be emitted once.

#![cfg(feature = "pdf")]

mod helpers;

use flate2::read::GzDecoder;
use helpers::extract_bytes_document_blocking;
use std::io::Read;
use xberg::ExtractionConfig;

const ONE_BYTE_CODES: &[u8] = include_bytes!("fixtures/pdf_placed_encoded_region_3921/one-byte-codes.pdf.gz");
const TWO_BYTE_CODES: &[u8] = include_bytes!("fixtures/pdf_placed_encoded_region_3921/two-byte-codes.pdf.gz");
const ENCODED_COPY: &[u8] = include_bytes!("fixtures/pdf_placed_encoded_region_3921/encoded-copy.pdf.gz");

const LEFT_WORDS: &[&str] = &[
    "amber", "borough", "cobalt", "delta", "ember", "falcon", "garnet", "harbor", "indigo", "juniper", "kestrel",
    "lagoon",
];
const REGION_WORDS: &[&str] = &[
    "quartz", "ripple", "summit", "thistle", "umber", "velvet", "willow", "yarrow",
];

/// 40 left lines and 24 region lines of six words each.
const LEFT_TOKENS: usize = 240;
const REGION_TOKENS: usize = 144;

/// Tokens of `words` in the text the default configuration extracts.
fn count_tokens(fixture: &[u8], words: &[&str]) -> usize {
    let mut pdf = Vec::new();
    GzDecoder::new(fixture).read_to_end(&mut pdf).unwrap();
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    let document = extract_bytes_document_blocking(&pdf, "application/pdf", &config).unwrap();
    document
        .content
        .split(|c: char| !c.is_alphanumeric())
        .filter(|token| words.contains(token))
        .count()
}

#[test]
fn placed_region_in_one_byte_codes_is_kept() {
    assert_eq!(count_tokens(ONE_BYTE_CODES, REGION_WORDS), REGION_TOKENS);
    assert_eq!(count_tokens(ONE_BYTE_CODES, LEFT_WORDS), LEFT_TOKENS);
}

#[test]
fn placed_region_in_two_byte_codes_is_kept() {
    assert_eq!(count_tokens(TWO_BYTE_CODES, REGION_WORDS), REGION_TOKENS);
    assert_eq!(count_tokens(TWO_BYTE_CODES, LEFT_WORDS), LEFT_TOKENS);
}

#[test]
fn encoded_copy_of_the_left_column_is_emitted_once() {
    assert_eq!(count_tokens(ENCODED_COPY, LEFT_WORDS), LEFT_TOKENS);
}
