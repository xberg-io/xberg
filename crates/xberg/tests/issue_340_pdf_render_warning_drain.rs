//! Regression test for #340: the warnings of the pages an extraction renders must reach the
//! returned document's `processing_warnings`.
//!
//! `issue_291_dropped_glyph_warning.rs` covers the report of one render. This test goes through
//! the public extraction entry point (`xberg::extract`) end to end, forcing OCR so a page is
//! rendered by `crate::extractors::pdf::ocr`, and asserts that
//! `ExtractedDocument::processing_warnings` carries the warning with its expected `source` and
//! message content.

#![cfg(all(feature = "pdf", feature = "ocr"))]

mod helpers;

use helpers::extract_bytes_document;
use xberg::core::config::{ExtractionConfig, OcrConfig};

/// Build a minimal one-page PDF whose `/Resources /Font /F1` entry points at
/// object 5, a PDF string (`(NotAFontDict)`) rather than a font dictionary.
///
/// Duplicated from `build_pdf_with_malformed_font_resource` in
/// `issue_291_dropped_glyph_warning.rs` (see that file for the detailed
/// `xberg_native_pdf` failure-path explanation of why this is the deterministic,
/// installed-font-independent repro) rather than shared, because each
/// `tests/*.rs` file compiles to its own separate integration-test binary.
fn build_pdf_with_malformed_font_resource() -> Vec<u8> {
    let content_stream = b"BT /F1 24 Tf 72 700 Td (Hello) Tj 0 -40 Td (World) Tj ET";

    let mut pdf: Vec<u8> = Vec::new();
    macro_rules! push_bytes {
        ($s:expr) => {
            pdf.extend_from_slice($s)
        };
    }
    macro_rules! push_str {
        ($s:expr) => {
            pdf.extend_from_slice($s.as_bytes())
        };
    }

    push_bytes!(b"%PDF-1.5\n");

    let off1 = pdf.len();
    push_bytes!(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    let off2 = pdf.len();
    push_bytes!(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");

    let off4 = pdf.len();
    push_str!(format!("4 0 obj\n<< /Length {} >>\nstream\n", content_stream.len()));
    push_bytes!(content_stream);
    push_bytes!(b"\nendstream\nendobj\n");

    let off3 = pdf.len();
    push_bytes!(
        b"3 0 obj\n\
         << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 792]\n\
            /Resources << /Font << /F1 5 0 R >> >>\n\
            /Contents 4 0 R >>\n\
         endobj\n"
    );

    let off5 = pdf.len();
    push_bytes!(b"5 0 obj\n(NotAFontDict)\nendobj\n");

    let xref_off = pdf.len();
    push_str!(format!(
        "xref\n0 6\n\
         0000000000 65535 f \r\n\
         {off1:010} 00000 n \r\n\
         {off2:010} 00000 n \r\n\
         {off3:010} 00000 n \r\n\
         {off4:010} 00000 n \r\n\
         {off5:010} 00000 n \r\n"
    ));
    push_str!(format!(
        "trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref_off}\n%%EOF\n"
    ));

    pdf
}

/// End-to-end: extracting a PDF whose only font resource is structurally
/// invalid must surface a `"pdf-render"`-sourced glyph-drop warning on the
/// returned document.
#[tokio::test]
async fn extract_surfaces_glyph_drop_warning_through_public_api() {
    let pdf = build_pdf_with_malformed_font_resource();

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "tesseract".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        ocr_mode: xberg::OcrMode::Force,
        ..Default::default()
    };

    let doc = extract_bytes_document(&pdf, "application/pdf", &config)
        .await
        .expect("a page with a structurally invalid font resource must still extract successfully");

    let glyph_drop_warning = doc
        .processing_warnings
        .iter()
        .find(|warning| warning.source == "pdf-render")
        .unwrap_or_else(|| {
            panic!(
                "expected a \"pdf-render\"-sourced glyph-drop warning in processing_warnings, got: {:?}",
                doc.processing_warnings
            )
        });

    assert_eq!(
        glyph_drop_warning.source, "pdf-render",
        "glyph-drop warnings of a page render must be sourced \"pdf-render\""
    );
    assert!(
        glyph_drop_warning.message.contains("Page 1"),
        "warning must name the affected page, got: {}",
        glyph_drop_warning.message
    );
    assert!(
        glyph_drop_warning
            .message
            .contains("rendering text with fallback font data"),
        "warning must carry xberg_native_pdf's sanitized static message; the actual \
         diagnosis now lives in structured tracing fields, not the message, got: {}",
        glyph_drop_warning.message
    );
}
