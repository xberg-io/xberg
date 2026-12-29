//! A `/PlacedPDF` region whose string operands hold no ASCII word is judged by the text its codes decode to
//! (#3921). The page scan reads raw operands, so one-byte codes above 127 and two-byte Identity-H codes give it no
//! word to compare: a unique region must stay. A region that copies the column beside it in the same codes is printed
//! where the page shows it, and a copy that lies on the text it copies is emitted once.

#![cfg(feature = "pdf")]

mod helpers;

use flate2::read::GzDecoder;
use helpers::extract_bytes_document_blocking;
use std::io::Read;
use xberg::ExtractionConfig;

const ONE_BYTE_CODES: &[u8] = include_bytes!("fixtures/pdf_placed_encoded_region_3921/one-byte-codes.pdf.gz");
const TWO_BYTE_CODES: &[u8] = include_bytes!("fixtures/pdf_placed_encoded_region_3921/two-byte-codes.pdf.gz");
const ENCODED_COPY: &[u8] = include_bytes!("fixtures/pdf_placed_encoded_region_3921/encoded-copy.pdf.gz");
const COPY_IN_PLACE: &[u8] = include_bytes!("fixtures/pdf_placed_encoded_region_3921/copy-in-place.pdf.gz");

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

/// The text the default configuration extracts.
fn content(fixture: &[u8]) -> String {
    let mut pdf = Vec::new();
    GzDecoder::new(fixture).read_to_end(&mut pdf).unwrap();
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    extract_bytes_document_blocking(&pdf, "application/pdf", &config)
        .unwrap()
        .content
}

/// Tokens of `words` in the extracted text.
fn count_tokens(fixture: &[u8], words: &[&str]) -> usize {
    content(fixture)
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

/// The words of line `i` of the left column, as the generator writes them.
fn left_line(i: usize) -> String {
    let words: Vec<&str> = (0..6).map(|k| LEFT_WORDS[(i * 5 + k) % LEFT_WORDS.len()]).collect();
    words.join(" ")
}

#[test]
fn encoded_copy_in_a_second_column_is_printed_as_often_as_the_page_shows_it() {
    let text = content(ENCODED_COPY).split_whitespace().collect::<Vec<_>>().join(" ");

    assert_eq!(count_tokens(ENCODED_COPY, LEFT_WORDS), LEFT_TOKENS + REGION_TOKENS);
    for line in (0..40).map(left_line) {
        let shown = (0..40).map(left_line).chain((0..24).map(left_line));
        let shown = shown.filter(|other| *other == line).count();
        assert_eq!(text.matches(&line).count(), shown, "{line}");
    }
}

#[test]
fn encoded_copy_on_the_text_it_copies_is_emitted_once() {
    assert_eq!(count_tokens(COPY_IN_PLACE, LEFT_WORDS), LEFT_TOKENS);
}
