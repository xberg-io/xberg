//! A scan whose invisible OCR layer shows each word at the bottom of its box, in a size fitted to
//! the box, reads its native text in printed order without invented headings or superscripts.
//!
//! Fixture (relative to `test_documents/`): `pdf/evalmatch/austin_planning_458517.pdf`, a City of
//! Austin scan with a RecoStar layer whose words on one printed line differ by up to 2.9 pt in
//! baseline and run from 7.6 pt to 15.3 pt in size.

#![cfg(feature = "pdf")]

mod helpers;

use helpers::{extract_uri_document_blocking, get_test_file_path, skip_if_missing};
use xberg::core::config::{ExtractionConfig, OutputFormat};

const FIXTURE: &str = "pdf/evalmatch/austin_planning_458517.pdf";

const PASSAGE: &str = "(C) Pursuant to ordinances adopted by the council, exercise control over platting and \
     subdividing land within the corporate limits of city areas that are: (i) covered by or in the process of \
     developing Neighborhood Plans; the former Robert Mueller Airport site; and";

const PASSAGE_MARKERS: [&str; 7] = [
    "Pursuant",
    "subdividing",
    "Neighborhood",
    "Plans;",
    "Mueller",
    "Airport",
    "(C)",
];

#[test]
fn ocr_layer_words_sized_by_their_boxes_read_as_printed_lines() {
    if skip_if_missing(FIXTURE) {
        return;
    }
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        use_cache: false,
        ..Default::default()
    };
    let result = extract_uri_document_blocking(get_test_file_path(FIXTURE), Some("application/pdf"), &config)
        .expect("the scan's native text layer must extract");
    assert!(!result.metadata.ocr_used, "the native text layer is the one under test");

    let flowing = result.content.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flowing.contains(PASSAGE),
        "the passage must read intact and in order:\n{}",
        result.content
    );

    let headings: Vec<&str> = result
        .content
        .lines()
        .filter(|line| line.trim_start().starts_with('#'))
        .filter(|line| PASSAGE_MARKERS.iter().any(|marker| line.contains(marker)))
        .collect();
    assert!(
        headings.is_empty(),
        "no heading may come from the passage: {headings:?}"
    );
}
