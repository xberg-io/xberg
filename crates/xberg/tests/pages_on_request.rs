//! #3868: `result.pages` is returned only when `pages.extract_pages` is requested, while page
//! counts, confidence, quality and metadata page boundaries do not depend on it.

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test/bench binaries print by design; org logging policy exempts tests
#![cfg(all(feature = "pdf", feature = "office", feature = "chunking", feature = "heuristics"))]

mod helpers;

use helpers::{extract_uri_document_blocking, get_test_file_path, skip_if_missing};
use xberg::core::config::{ChunkingConfig, ExtractionConfig, PageConfig};

const FIXTURES: [&str; 4] = [
    "pdf/10075815.pdf",
    "xlsx/stanley_cups.xlsx",
    "docx/docx_tables.docx",
    "pptx/simple.pptx",
];

fn with_pages() -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn without_pages() -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        ..Default::default()
    }
}

fn chunked(mut config: ExtractionConfig) -> ExtractionConfig {
    config.chunking = Some(ChunkingConfig::default());
    config
}

#[test]
fn pages_are_returned_only_when_requested() {
    let mut boundaries_seen = 0;
    let mut checked = 0;
    for fixture in FIXTURES {
        if skip_if_missing(fixture) {
            continue;
        }
        checked += 1;
        let path = get_test_file_path(fixture);
        let requested = extract_uri_document_blocking(&path, None, &with_pages()).expect(fixture);
        let default = extract_uri_document_blocking(&path, None, &without_pages()).expect(fixture);

        assert!(
            requested.pages.as_ref().is_some_and(|pages| !pages.is_empty()),
            "{fixture}: pages must be returned when extract_pages is true"
        );
        assert!(
            default.pages.is_none(),
            "{fixture}: default config must not return pages"
        );
        assert!(default.counts.pages > 0, "{fixture}: counts.pages must survive");
        assert_eq!(default.counts.pages, requested.counts.pages, "{fixture}: counts.pages");
        assert_eq!(
            default.quality_score, requested.quality_score,
            "{fixture}: quality_score"
        );
        assert_eq!(
            serde_json::to_value(default.extraction_confidence).unwrap(),
            serde_json::to_value(requested.extraction_confidence).unwrap(),
            "{fixture}: extraction_confidence"
        );
        // The PDF extractor records page boundaries only when pages are requested, with or
        // without this gate; the gate itself never touches `metadata.pages`.
        if default.metadata.pages.is_some() {
            boundaries_seen += 1;
            assert_eq!(
                serde_json::to_value(&default.metadata.pages).unwrap(),
                serde_json::to_value(&requested.metadata.pages).unwrap(),
                "{fixture}: metadata.pages"
            );
        }
    }
    if checked > 0 {
        assert!(
            boundaries_seen > 0,
            "no fixture reported metadata.pages under the default config"
        );
    }
}

#[test]
fn chunk_page_ranges_survive_when_pages_are_not_requested() {
    for fixture in FIXTURES {
        if skip_if_missing(fixture) {
            continue;
        }
        let path = get_test_file_path(fixture);
        let result = extract_uri_document_blocking(&path, None, &chunked(without_pages())).expect(fixture);

        // Chunking forces extract_pages through normalization, so pages are returned here.
        assert!(result.pages.is_some(), "{fixture}: chunking requests pages");
        let chunks = result.chunks.as_ref().expect("chunks");
        assert!(!chunks.is_empty(), "{fixture}: chunks");
        for chunk in chunks {
            assert!(
                chunk.metadata.first_page.is_some() && chunk.metadata.last_page.is_some(),
                "{fixture}: chunk page range must be set"
            );
        }
    }
}
