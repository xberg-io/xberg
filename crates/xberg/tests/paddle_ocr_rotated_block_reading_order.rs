//! Route-level coverage for #658 / #4511: PaddleOCR on `/Rotate 90` PDF pages through the public
//! `extract()` API.
//!
//! `PaddleOcrBackend` declares `PageOrientationHandling::RequiresUpright`, so the PDF OCR
//! pipeline renders a `/Rotate`d page upright via `upright_raster_for_backend` before calling
//! `PaddleOcrBackend::process_image` and maps the returned boxes back to MediaBox space. The
//! backend no longer reorders its own blocks.
//!
//! Because this test drives real detector inference through `extract()`, it needs ONNX Runtime
//! (or tract) and downloaded PaddleOCR models, like every other model-driven test in
//! `paddle_ocr_integration.rs`, and is `#[ignore]`d for the same reason.
//!
//! # Why this discriminates on ORDER, not presence
//!
//! A synthetic single-page PDF has a `/Rotate 90` page entry and three words authored so that
//! they read upright, one under the other, once the page is displayed rotated: each run is
//! drawn with a text matrix that advances toward +y in MediaBox space (turned a quarter turn
//! counter-clockwise), and "FIRST", "SECOND" and "THIRD" sit at increasing MediaBox x, which
//! the 90 degree clockwise display rotation turns into increasing distance from the top. An
//! upright raster therefore reads "FIRST SECOND THIRD"; the unrotated MediaBox raster shows the
//! same words sideways, which PaddleOCR cannot recognise. A test that only checked that the
//! words were present would not prove the page was rotated before recognition; this one needs
//! all three words, once each, in display order. `OcrConfig::auto_rotate` stays `None`, so
//! nothing but the `/Rotate` handling can turn the raster upright.

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test/bench binaries print by design; org logging policy exempts tests
#![cfg(all(feature = "pdf", paddle_ocr))]

use xberg::core::config::{ExtractInput, OcrConfig};
use xberg::{ExtractionConfig, extract};

/// Text matrix for a run turned a quarter turn counter-clockwise: it advances toward +y in
/// MediaBox space, so a `/Rotate 90` page displays it left to right.
const MATRIX_READS_UPRIGHT_AFTER_ROTATE_90: &str = "0 1 -1 0";

/// One `Tm` + `Tj` pair: place `word` at (`x`, `y`) under the given text matrix.
fn show_text(matrix: &str, x: u32, y: u32, word: &str) -> String {
    format!("{matrix} {x} {y} Tm\n({word}) Tj\n")
}

/// A single-page PDF with a `/Rotate 90` page entry, holding three words that read upright once
/// the page is displayed: "FIRST" at MediaBox x=90, "SECOND" at x=150 and "THIRD" at x=210, all
/// starting at y=100. The 90 degree clockwise display rotation turns increasing MediaBox x into
/// increasing distance from the top of the displayed page (see the module doc comment).
///
/// Deliberately uncompressed with a classic cross-reference table, mirroring
/// `tests/rotated_text_repair.rs::single_page_pdf`, so the bytes stay readable in a failure
/// dump. The layout is fixed: 1 catalog, 2 pages, 3 page, 4 contents, 5 font.
fn rotate_90_pdf() -> Vec<u8> {
    let mut operators = String::new();
    for (word, x) in [("FIRST", 90_u32), ("SECOND", 150), ("THIRD", 210)] {
        operators.push_str(&show_text(MATRIX_READS_UPRIGHT_AFTER_ROTATE_90, x, 100, word));
    }
    let content = format!("BT\n/F1 24 Tf\n{operators}ET\n");

    let objects: [String; 5] = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 450] /Rotate 90 \
         /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];

    let mut bytes: Vec<u8> = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }

    let xref_offset = bytes.len();
    let size = objects.len() + 1;
    bytes.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in &offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(
        format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n").as_bytes(),
    );
    bytes
}

/// Collapse whitespace so the assertion pins word order without pinning line breaking.
fn normalize_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Force PaddleOCR over the synthetic `/Rotate 90` PDF with no auto-rotation and return the
/// extracted text.
async fn extract_via_forced_paddle_ocr(bytes: Vec<u8>) -> String {
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: xberg::OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: "paddle-ocr".to_string(),
            language: vec!["en".to_string()],
            auto_rotate: None,
            ..Default::default()
        }),
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(bytes, "application/pdf", None);
    let result = extract(input, &config)
        .await
        .expect("forced PaddleOCR extraction of the rotated-column fixture must succeed");
    result
        .results
        .first()
        .expect("one input must yield exactly one result")
        .content
        .clone()
}

/// Assert `words` appear in `text` in exactly this order, each exactly once — mirrors
/// `tests/rotated_text_repair.rs::assert_words_in_order`.
fn assert_words_in_order(text: &str, words: &[&str]) {
    let mut previous_index: Option<usize> = None;
    for word in words {
        let occurrences = text.matches(word).count();
        assert_eq!(
            occurrences, 1,
            "expected {word:?} exactly once, found it {occurrences} times in {text:?}"
        );
        let index = text
            .find(word)
            .unwrap_or_else(|| panic!("{word:?} is missing entirely from the extracted text {text:?}"));
        if let Some(previous) = previous_index {
            assert!(
                previous < index,
                "{word:?} must follow the previous word in display order but appeared before it \
                 (byte {index} vs {previous}) in {text:?} — the `/Rotate 90` page was not \
                 recognised upright"
            );
        }
        previous_index = Some(index);
    }
}

#[tokio::test]
#[ignore = "requires ONNX Runtime and downloaded PaddleOCR models"]
async fn should_recognise_text_on_a_rotate_90_page_without_auto_rotate() {
    let text = normalize_whitespace(&extract_via_forced_paddle_ocr(rotate_90_pdf()).await);

    assert_words_in_order(&text, &["FIRST", "SECOND", "THIRD"]);
}
