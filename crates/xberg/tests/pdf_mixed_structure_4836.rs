//! A page that OCR does not replace prints the same text whether or not OCR reads another page (#4836).
#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

use xberg::{ExtractInput, ExtractionConfig, OutputFormat, PageConfig};

/// The structure of the typed pages holds a little less than the least share of their words, so the native text prints.
const UNDER: &[u8] = include_bytes!("fixtures/ocr/mixed_structure_4836/under.pdf");
/// The structure holds a little more than that share, so it prints.
const OVER: &[u8] = include_bytes!("fixtures/ocr/mixed_structure_4836/over.pdf");
/// Less than that share, and a typed table on page 3.
const TABLE: &[u8] = include_bytes!("fixtures/ocr/mixed_structure_4836/table.pdf");
/// As `TABLE`, with smaller letters on the last page.
const SMALL_LETTERS: &[u8] = include_bytes!("fixtures/ocr/mixed_structure_4836/small_letters.pdf");
/// As `SMALL_LETTERS`, with the drawn letters of `TABLE` on one more page.
const BOTH_CHECKS: &[u8] = include_bytes!("fixtures/ocr/mixed_structure_4836/both_checks.pdf");
/// The pages after these hold the drawn letters.
const TYPED_PAGES: usize = 8;

/// The text of each page. `reads_pages` is false for a run that sends no page to OCR by its text.
async fn pages(pdf: &[u8], output_format: OutputFormat, reads_pages: bool) -> Vec<String> {
    let config = ExtractionConfig {
        use_cache: false,
        output_format,
        ocr_near_empty_fallback: (!reads_pages).then_some(false),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None);
    let mut output = xberg::extract(input, &config).await.expect("extract the file");
    let pages = output.results.remove(0).pages;
    pages.into_iter().map(|page| page.content).collect()
}

fn holds_line(text: &str, wanted: &str) -> bool {
    text.lines().any(|line| line.trim() == wanted)
}

#[tokio::test]
async fn a_page_that_is_not_read_keeps_its_text_when_another_page_is_read() {
    for (case, pdf, prints_numbers) in [
        ("under the share", UNDER, true),
        ("over the share", OVER, false),
        ("a typed table", TABLE, true),
    ] {
        for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
            let plain = output_format == OutputFormat::Plain;
            let case = format!("{case}, {output_format:?}");
            let read = pages(pdf, output_format.clone(), true).await;
            let unread = pages(pdf, output_format, false).await;
            assert!(
                read[TYPED_PAGES].contains("pump house"),
                "{case}: {}",
                read[TYPED_PAGES]
            );
            assert!(!unread[TYPED_PAGES].contains("pump house"), "{case}");
            assert_eq!(read[..TYPED_PAGES], unread[..TYPED_PAGES], "{case}");
            for (index, text) in read[..TYPED_PAGES].iter().enumerate() {
                let number = (index + 1).to_string();
                assert_eq!(holds_line(text, &number), plain || prints_numbers, "{case}: {text}");
            }
        }
    }
}

/// The check of drawn letters without a render finds page 9, so the document is mixed whatever else is read. Its typed
/// pages print their structure, also when the check for unread text adds page 10: a typed table stays a table.
#[tokio::test]
async fn a_document_that_is_mixed_without_an_added_page_prints_its_structure() {
    for (case, pdf, drawn_pages) in [
        ("one drawn page", SMALL_LETTERS, 1),
        ("a page of each check", BOTH_CHECKS, 2),
    ] {
        let read = pages(pdf, OutputFormat::Markdown, true).await;
        assert_eq!(read.len(), TYPED_PAGES + drawn_pages, "{case}");
        for text in &read[TYPED_PAGES..] {
            assert!(text.contains("pump house"), "{case}: {text}");
        }
        let is_row =
            |line: &str| line.starts_with('|') && ["Valve", "316", "9,635"].iter().all(|cell| line.contains(cell));
        assert_eq!(
            read[2].lines().filter(|line| is_row(line)).count(),
            1,
            "{case}: {}",
            read[2]
        );
    }
}
