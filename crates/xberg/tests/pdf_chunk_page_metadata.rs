//! Integration tests verifying that chunk `first_page`/`last_page` are populated
//! for all chunks when extracting single-page and multi-page PDFs with chunking enabled.
//!
//! Fixtures required (relative to `test_documents/`):
//! - `pdf/multi_page.pdf`  — any native-text PDF with ≥ 2 pages
//! - `pdf/searchable.pdf` — a single-page PDF with native text

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test/bench binaries print by design; org logging policy exempts tests
#![cfg(all(feature = "pdf", feature = "chunking"))]

mod helpers;
use helpers::{extract_bytes_document_blocking, extract_uri_document_blocking};

use helpers::*;
use xberg::core::config::{ChunkingConfig, ExtractionConfig, OutputFormat};

/// All chunks produced from a multi-page PDF must have non-null page metadata.
///
/// Verifies that `recompute_boundaries_from_pages` successfully locates every
/// page's content inside `result.content` so the chunker receives valid byte
/// offsets and can populate `first_page`/`last_page` on every chunk.
#[test]
fn chunks_from_multi_page_pdf_all_have_page_metadata() {
    if skip_if_missing("pdf/multi_page.pdf") {
        return;
    }

    let config = ExtractionConfig {
        chunking: Some(ChunkingConfig {
            max_size: 500,
            overlap: 50,
            ..Default::default()
        }),
        ..Default::default()
    };

    let result = extract_uri_document_blocking(get_test_file_path("pdf/multi_page.pdf"), None, &config)
        .expect("multi_page.pdf extraction should succeed");

    let chunks = result.chunks.expect("chunking was configured — chunks must be present");

    assert!(!chunks.is_empty(), "multi-page PDF should produce at least one chunk");

    let null_page_chunks: Vec<_> = chunks
        .iter()
        .filter(|c| c.metadata.first_page.is_none() || c.metadata.last_page.is_none())
        .collect();

    assert!(
        null_page_chunks.is_empty(),
        "{} of {} chunks have null page metadata (first_page or last_page is None). \
         Chunk indices with null metadata: {:?}",
        null_page_chunks.len(),
        chunks.len(),
        null_page_chunks
            .iter()
            .map(|c| c.metadata.chunk_index)
            .collect::<Vec<_>>()
    );
}

/// Chunks from a multi-page PDF must have monotonically non-decreasing page numbers.
///
/// Verifies that page boundaries are contiguous and in order — a secondary property
/// that would be violated if `recompute_boundaries_from_pages` miscalculated
/// `search_offset` for any page.
#[test]
fn chunks_from_multi_page_pdf_have_monotonic_page_numbers() {
    if skip_if_missing("pdf/multi_page.pdf") {
        return;
    }

    let config = ExtractionConfig {
        chunking: Some(ChunkingConfig {
            max_size: 500,
            overlap: 50,
            ..Default::default()
        }),
        ..Default::default()
    };

    let result = extract_uri_document_blocking(get_test_file_path("pdf/multi_page.pdf"), None, &config)
        .expect("multi_page.pdf extraction should succeed");

    let chunks = result.chunks.expect("chunking was configured — chunks must be present");

    assert!(
        chunks.iter().all(|c| c.metadata.first_page.is_some()),
        "all chunks must have first_page before checking order"
    );

    let mut prev_first_page = 0u32;
    for chunk in &chunks {
        if let Some(first) = chunk.metadata.first_page {
            assert!(
                first >= prev_first_page,
                "chunk {} first_page ({}) must be >= previous first_page ({})",
                chunk.metadata.chunk_index,
                first,
                prev_first_page
            );
            prev_first_page = first;
        }
    }
}

/// Single-page PDFs must produce `chunks: Some([...])`, never `chunks: null`.
///
/// Regression test for issue #1105 (Problem 2): a one-page PDF with extracted text
/// returned `chunks: null` instead of a populated chunk list when chunking was
/// configured. An empty recomputed boundary list could shadow the metadata fallback.
#[test]
fn chunks_from_single_page_pdf_are_not_null() {
    const FIXTURE: &str = "pdf/searchable.pdf";
    if skip_if_missing(FIXTURE) {
        return;
    }

    let config = ExtractionConfig {
        chunking: Some(ChunkingConfig {
            max_size: 500,
            overlap: 50,
            ..Default::default()
        }),
        ..Default::default()
    };

    let result = extract_uri_document_blocking(get_test_file_path(FIXTURE), None, &config)
        .expect("single-page fixture extraction should succeed");

    let chunks = result
        .chunks
        .expect("chunks must be Some([...]) for a single-page PDF with chunking configured, not null");

    assert!(
        !chunks.is_empty(),
        "single-page PDF with extracted text must produce at least one chunk"
    );

    for chunk in &chunks {
        assert_eq!(
            chunk.metadata.first_page,
            Some(1),
            "all chunks from a single-page PDF must have first_page = Some(1)"
        );
        assert_eq!(
            chunk.metadata.last_page,
            Some(1),
            "all chunks from a single-page PDF must have last_page = Some(1)"
        );
    }
}

/// Two Helvetica pages whose lines are given as `(bold, regular)` text, 16 points apart.
fn list_pdf(pages: &[Vec<(&str, String)>]) -> Vec<u8> {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        String::new(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>".to_string(),
    ];
    let mut kids = Vec::new();
    for lines in pages {
        let stream = lines
            .iter()
            .enumerate()
            .map(|(index, (bold, rest))| {
                let y = 740 - 16 * index;
                format!("BT 1 0 0 1 72 {y} Tm /B 11 Tf ({bold}) Tj /F 11 Tf ({rest}) Tj ET")
            })
            .collect::<Vec<_>>()
            .join("\n");
        objects.push(format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()));
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R \
             /Resources << /Font << /F 3 0 R /B 4 0 R >> >> >>",
            objects.len()
        ));
        kids.push(format!("{} 0 R", objects.len()));
    }
    objects[1] = format!("<< /Type /Pages /Count {} /Kids [{}] >>", kids.len(), kids.join(" "));
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let start = pdf.len();
    let size = objects.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n").as_bytes());
    pdf
}

/// #5122: a page that opens with a list item took the chunk pages of the page before it.
#[test]
fn chunks_of_a_page_that_opens_with_a_list_item_report_their_own_page() {
    const BULLET: &str = "\\225";
    let sentences = |range: std::ops::RangeInclusive<u32>, rest: &'static str| {
        range.map(move |index| ("", format!("Sentence {index} of page {rest}")))
    };
    let one = "one tells a well-known fact about the harbour.";
    let mut first = vec![("", "A short guide for new sailors".to_string())];
    first.extend(sentences(1..=15, one));
    first.push(("", BULLET.to_string()));
    first.push(("Anchor", ": this entry explains the anchor in a few words.".to_string()));
    first.extend(sentences(16..=30, one));
    let mut second = vec![
        ("", BULLET.to_string()),
        (
            "Compass",
            ": this entry explains the compass in a few words.".to_string(),
        ),
    ];
    second.extend(sentences(1..=30, "two speaks about the weather at sea."));
    let pdf = list_pdf(&[first, second]);

    let page_one = ["page one", "harbour", "Anchor", "sailors"];
    let page_two = ["page two", "weather at sea", "Compass"];
    for format in [OutputFormat::Markdown, OutputFormat::Djot] {
        let config = ExtractionConfig {
            output_format: format.clone(),
            use_cache: false,
            chunking: Some(ChunkingConfig {
                max_size: 500,
                overlap: 50,
                ..Default::default()
            }),
            ..Default::default()
        };
        let result = extract_bytes_document_blocking(&pdf, "application/pdf", &config).expect("extraction");
        let chunks = result.chunks.expect("chunking was configured");
        assert!(chunks.len() > 2, "{format}: {}", chunks.len());
        for chunk in &chunks {
            let holds = |markers: &[&str]| markers.iter().any(|marker| chunk.content.contains(marker));
            let first_page = if holds(&page_one) { 1 } else { 2 };
            let last_page = if holds(&page_two) { 2 } else { 1 };
            assert_eq!(
                (chunk.metadata.first_page, chunk.metadata.last_page),
                (Some(first_page), Some(last_page)),
                "{format}: {:?}",
                chunk.content
            );
        }
    }
}
