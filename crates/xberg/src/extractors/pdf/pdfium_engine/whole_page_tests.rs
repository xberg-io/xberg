//! Whole-page text of small inline documents, extracted with a real pdfium library.

use crate::core::config::{ExtractionConfig, OutputFormat, PdfConfig};

/// A one-page Helvetica document. The cross-reference table is omitted; pdfium rebuilds it by
/// scanning the objects. `page_boxes` and `content` go into the page as written, and `bfchar`
/// remaps glyph codes through a ToUnicode CMap.
fn pdf(page_boxes: &str, content: &str, bfchar: &[(&str, &str)]) -> Vec<u8> {
    let (to_unicode, cmap) = if bfchar.is_empty() {
        ("", String::new())
    } else {
        let entries: String = bfchar
            .iter()
            .map(|(code, value)| format!("<{code}> <{value}>\n"))
            .collect();
        let stream = format!(
            "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
             1 begincodespacerange <00> <FF> endcodespacerange\n\
             {} beginbfchar\n{entries}endbfchar\nendcmap end end",
            bfchar.len()
        );
        let object = format!(
            "6 0 obj << /Length {} >> stream\n{stream}\nendstream endobj\n",
            stream.len()
        );
        ("/ToUnicode 6 0 R", object)
    };
    format!(
        "%PDF-1.4\n\
         1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
         2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
         3 0 obj << /Type /Page /Parent 2 0 R {page_boxes} /Contents 4 0 R\n\
         /Resources << /Font << /F1 5 0 R >> >> >> endobj\n\
         4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n\
         5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica {to_unicode} >> endobj\n\
         {cmap}trailer << /Root 1 0 R >>\n%%EOF\n",
        content.len()
    )
    .into_bytes()
}

/// The extracted text, or `None` when no pdfium library is available and none is required.
async fn extract_text(bytes: &[u8], config: &ExtractionConfig) -> Option<String> {
    match super::extract(bytes, "application/pdf", config).await {
        Ok(document) => {
            let result = crate::extraction::derive::derive_extraction_result(document, true, OutputFormat::Plain);
            Some(result.content.trim().to_string())
        }
        Err(crate::XbergError::MissingDependency(message)) => {
            let required = matches!(
                std::env::var("XBERG_REQUIRE_PDFIUM").as_deref(),
                Ok("1" | "true" | "yes")
            );
            assert!(!required, "XBERG_REQUIRE_PDFIUM is set: {message}");
            None
        }
        Err(error) => panic!("extraction failed: {error}"),
    }
}

const LETTER: &str = "/MediaBox [0 0 612 792]";

#[tokio::test]
async fn should_keep_supplementary_plane_characters_in_whole_page_text() {
    let bytes = pdf(
        LETTER,
        "BT /F1 24 Tf 50 700 Td (AB) Tj ET",
        &[("41", "D840DC00"), ("42", "0042")],
    );
    let Some(text) = extract_text(&bytes, &ExtractionConfig::default()).await else {
        return;
    };
    assert_eq!(text, "\u{20000}B");
}

#[tokio::test]
async fn should_leave_skipped_control_codes_out_of_whole_page_text() {
    let bytes = pdf(
        LETTER,
        "BT /F1 24 Tf 50 700 Td (AXBYC) Tj ET",
        &[
            ("41", "0041"),
            ("42", "0042"),
            ("43", "0043"),
            ("58", "0093"),
            ("59", "0003"),
        ],
    );
    let Some(text) = extract_text(&bytes, &ExtractionConfig::default()).await else {
        return;
    };
    assert_eq!(text, "ABC");
}

/// A glyph mapped to U+FFFE must not read as the line-end hyphen marker under margins.
#[tokio::test]
async fn should_leave_a_glyph_mapped_to_u_fffe_out_of_margin_filtered_text() {
    let bytes = pdf(
        LETTER,
        "BT /F1 24 Tf 50 400 Td (AXB) Tj ET",
        &[("41", "0041"), ("42", "0042"), ("58", "FFFE")],
    );
    let config = ExtractionConfig {
        pdf_options: Some(PdfConfig {
            top_margin_fraction: Some(0.05),
            bottom_margin_fraction: Some(0.05),
            ..Default::default()
        }),
        ..Default::default()
    };
    let Some(text) = extract_text(&bytes, &config).await else {
        return;
    };
    assert_eq!(text, "AB");
}

/// Two lines of one paragraph, the first ending in a hyphen pdfium marks as a line-end hyphen.
fn wrapped(first: &str, second: &str) -> Vec<u8> {
    pdf(
        LETTER,
        &format!("BT /F1 12 Tf 50 700 Td ({first}) Tj 0 -14 Td ({second}) Tj ET"),
        &[],
    )
}

#[tokio::test]
async fn should_join_a_word_split_at_a_line_end_hyphen() {
    let Some(text) = extract_text(&wrapped("an exam-", "ple of it"), &ExtractionConfig::default()).await else {
        return;
    };
    assert_eq!(text, "an example of it");
}

#[tokio::test]
async fn should_keep_the_hyphen_of_a_compound_broken_at_its_hyphen() {
    let Some(text) = extract_text(&wrapped("a well-", "known result"), &ExtractionConfig::default()).await else {
        return;
    };
    assert_eq!(text, "a well-known result");
}

/// The margin filter reads characters one by one, where the line-end hyphen is U+0002.
#[tokio::test]
async fn should_treat_a_line_end_hyphen_alike_when_margins_apply() {
    let config = ExtractionConfig {
        pdf_options: Some(PdfConfig {
            top_margin_fraction: Some(0.05),
            bottom_margin_fraction: Some(0.05),
            ..Default::default()
        }),
        ..Default::default()
    };
    for (first, second, expected) in [
        ("an exam-", "ple of it", "an example of it"),
        ("a well-", "known result", "a well-known result"),
    ] {
        let Some(text) = extract_text(&wrapped(first, second), &config).await else {
            return;
        };
        assert_eq!(text, expected);
    }
}

const OFFSET_CROP: &str = "/MediaBox [0 0 612 792] /CropBox [300 400 612 792]";
/// Lines near the top edge, in the middle and near the bottom edge of [`OFFSET_CROP`]. All lie
/// outside the 312 by 392 rectangle at the origin.
const OFFSET_LINES: &str = "BT /F1 12 Tf 320 775 Td (Header) Tj 0 -175 Td (Body) Tj 0 -195 Td (Footer) Tj ET";

#[tokio::test]
async fn should_keep_all_text_of_a_page_with_an_offset_crop_box() {
    let Some(text) = extract_text(&pdf(OFFSET_CROP, OFFSET_LINES, &[]), &ExtractionConfig::default()).await else {
        return;
    };
    assert_eq!(
        text.split_whitespace().collect::<Vec<_>>(),
        ["Header", "Body", "Footer"]
    );
}

#[tokio::test]
async fn should_place_margins_relative_to_an_offset_crop_box() {
    let config = ExtractionConfig {
        pdf_options: Some(PdfConfig {
            top_margin_fraction: Some(0.1),
            bottom_margin_fraction: Some(0.1),
            ..Default::default()
        }),
        ..Default::default()
    };
    let Some(text) = extract_text(&pdf(OFFSET_CROP, OFFSET_LINES, &[]), &config).await else {
        return;
    };
    assert_eq!(text, "Body");
}

/// The two documents embed no font for their Japanese text, so on a host without a CJK font the
/// text depends on the pdfium build alone: 7763 drops most of it there, the pinned build does not.
#[tokio::test]
async fn should_keep_unembedded_cjk_text_without_a_host_cjk_font() {
    let fixtures =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../xberg-native-pdf/tests/fixtures/vertical_cjk");
    let config = ExtractionConfig::default();
    for (name, expected) in [("kampo.pdf", 2373), ("jo.pdf", 865)] {
        let bytes = std::fs::read(fixtures.join(name)).expect("committed fixture");
        let Some(text) = extract_text(&bytes, &config).await else {
            return;
        };
        let cjk = text
            .chars()
            .filter(|ch| matches!(ch, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'))
            .count();
        assert_eq!(cjk, expected, "{name}");
    }
}
