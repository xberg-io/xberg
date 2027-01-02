//! Native page bodies are preserved when OCR reads other pages, and mixed output retains their page numbers.
#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

use std::collections::HashSet;
use xberg::types::ExtractionMethod;
use xberg::{ContentFilterConfig, ExtractInput, ExtractedDocument, ExtractionConfig, OutputFormat, PageConfig};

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
/// Drawn pages only. Their hidden text layer holds the line at the foot of each page, which the drawing shows too.
const REPEATED_LINE_3: &[u8] = include_bytes!("fixtures/ocr/mixed_structure_4836/repeated_hidden_line_3.pdf");
const REPEATED_LINE_6: &[u8] = include_bytes!("fixtures/ocr/mixed_structure_4836/repeated_hidden_line_6.pdf");
/// Three pages that are a picture of readable prose above the long line held in their hidden text layer.
const LONG_LINE_UNDER_PROSE: &[u8] =
    include_bytes!("fixtures/ocr/mixed_structure_4836/repeated_long_line_under_prose.pdf");
/// As `REPEATED_LINE_6`, with the number of the page in the line.
const NUMBERED_LINE: &[u8] = include_bytes!("fixtures/ocr/mixed_structure_4836/numbered_hidden_line.pdf");
/// Sixteen typed pages and six such drawn pages, all with the same line at the foot.
const LINE_ON_ALL_PAGES: &[u8] = include_bytes!("fixtures/ocr/mixed_structure_4836/hidden_line_beside_typed_pages.pdf");
/// Three typed pages, the least number on which the line at their foot counts as a running footer, and one such drawn
/// page after the first of them.
const RUNNING_LINE: &[u8] = include_bytes!("fixtures/ocr/mixed_structure_4836/running_line_of_typed_pages.pdf");
/// A typed page, a page of drawn letters over covered typed lines, and the drawn letters of `TABLE`.
const COVERED: &[u8] = include_bytes!("fixtures/ocr/mixed_structure_4836/covered_beside_added.pdf");
/// A typed page, a picture of prose painted over a typed header and foot, and the drawn letters of `TABLE`.
const PICTURE_OVER_TEXT: &[u8] = include_bytes!("fixtures/ocr/mixed_structure_4836/picture_over_text_beside_added.pdf");
/// The typed pages of `TABLE`, a page of drawn letters with a typed table under a white box, and the drawn letters of
/// `TABLE`.
const COVERED_TABLE: &[u8] = include_bytes!("fixtures/ocr/mixed_structure_4836/covered_table_beside_added.pdf");
/// Typed pages with a table on pages 1 and 4, and the drawn letters of `TABLE` on page 2.
const TABLES_AROUND: &[u8] = include_bytes!("fixtures/ocr/mixed_structure_4836/tables_around.pdf");
/// The drawn letters of `TABLE`, with a typed label in content that is marked as placed from another PDF.
const PLACED_LABEL: &[u8] = include_bytes!("fixtures/ocr/mixed_structure_4836/placed_label.pdf");
/// Such a label on a page of drawn letters whose text layer is one hidden line.
const PLACED_LABEL_OVER_HIDDEN_LINE: &[u8] =
    include_bytes!("fixtures/ocr/mixed_structure_4836/placed_label_over_hidden_line.pdf");
const LONG: &str =
    "Minutes of the harbour board and its working groups for moorings, dredging, storage and ferry services 4,821";
// Words painted in the fixture bodies by generate.py. The hidden lines contain none of them.
const BODY_WORDS: &[&str] = &[
    "harbor", "meadow", "lantern", "copper", "walnut", "river", "engine", "garden", "pillar", "basket", "orchard",
    "timber", "candle", "marble", "saddle", "wagon", "anchor", "barrel", "ladder", "pepper",
];
/// The pages after these hold the drawn letters.
const TYPED_PAGES: usize = 8;

/// The text of each page. `reads_pages` is false for a run that sends no page to OCR by its text.
async fn pages(pdf: &[u8], output_format: OutputFormat, reads_pages: bool) -> Vec<String> {
    pages_with(pdf, output_format, reads_pages, true).await
}

async fn pages_with(
    pdf: &[u8],
    output_format: OutputFormat,
    reads_pages: bool,
    strip_repeating_text: bool,
) -> Vec<String> {
    let config = ExtractionConfig {
        // Even a default filter takes the page numbers out of Plain text when it is set. ~keep
        content_filter: (!strip_repeating_text).then(|| ContentFilterConfig {
            strip_repeating_text,
            ..Default::default()
        }),
        use_cache: false,
        output_format,
        ocr_near_empty_fallback: (!reads_pages).then_some(false),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    pages_of(pdf, &config).await
}

async fn pages_of(pdf: &[u8], config: &ExtractionConfig) -> Vec<String> {
    let pages = document_of(pdf, config).await.pages;
    pages.into_iter().map(|page| page.content).collect()
}

async fn document_of(pdf: &[u8], config: &ExtractionConfig) -> ExtractedDocument {
    let input = ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None);
    let mut output = xberg::extract(input, config).await.expect("extract the file");
    assert!(output.errors.is_empty());
    assert_eq!(output.results.len(), 1);
    output.results.remove(0)
}

fn distinct_ocr_body_words(text: &str) -> usize {
    let words: HashSet<_> = text.split(|c: char| !c.is_ascii_alphabetic()).collect();
    BODY_WORDS.iter().filter(|word| words.contains(**word)).count()
}

fn holds_line(text: &str, wanted: &str) -> bool {
    text.lines().any(|line| line.trim() == wanted)
}

#[tokio::test]
async fn a_page_that_is_not_read_keeps_its_text_when_another_page_is_read() {
    for (case, pdf, native_markdown_prints_numbers) in [
        ("under the share", UNDER, true),
        ("over the share", OVER, false),
        ("a typed table", TABLE, true),
    ] {
        for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
            let unread_prints_numbers = output_format == OutputFormat::Plain || native_markdown_prints_numbers;
            let case = format!("{case}, {output_format:?}");
            let read = pages(pdf, output_format.clone(), true).await;
            let unread = pages(pdf, output_format, false).await;
            assert_eq!((read.len(), unread.len()), (TYPED_PAGES + 1, TYPED_PAGES + 1), "{case}");
            assert!(
                read[TYPED_PAGES].contains("pump house"),
                "{case}: {}",
                read[TYPED_PAGES]
            );
            assert!(!unread[TYPED_PAGES].contains("pump house"), "{case}");
            if unread_prints_numbers {
                assert_eq!(read[..TYPED_PAGES], unread[..TYPED_PAGES], "{case}");
            }
            for (index, (with_ocr, without_ocr)) in read[..TYPED_PAGES].iter().zip(&unread[..TYPED_PAGES]).enumerate() {
                let number = (index + 1).to_string();
                if !unread_prints_numbers {
                    assert!(
                        !holds_line(without_ocr, &number),
                        "{case}, page {number}: native-only footer"
                    );
                    assert_eq!(
                        with_ocr.trim_end(),
                        format!("{}\n\n{number}", without_ocr.trim_end()),
                        "{case}, page {number}: only the final page number should differ"
                    );
                }
                assert!(holds_line(with_ocr, &number), "{case}: {with_ocr}");
            }
        }
    }
}

/// The typed table of an unread page stays in the list of tables, beside the table that the read of another page
/// brings, and its row prints once.
#[tokio::test]
async fn a_typed_table_of_an_unread_page_stays_in_the_list_when_another_page_is_read() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        for (reads_pages, listed) in [(false, &[3][..]), (true, &[3, 9])] {
            let case = format!("{output_format:?}, reads_pages {reads_pages}");
            let config = ExtractionConfig {
                use_cache: false,
                output_format: output_format.clone(),
                ocr_near_empty_fallback: (!reads_pages).then_some(false),
                pages: Some(PageConfig {
                    extract_pages: true,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let input = ExtractInput::from_bytes(TABLE.to_vec(), "application/pdf", None);
            let mut output = xberg::extract(input, &config).await.expect("extract the file");
            let result = output.results.remove(0);
            let method = if reads_pages {
                ExtractionMethod::Mixed
            } else {
                ExtractionMethod::Native
            };
            assert_eq!(result.extraction_method, Some(method), "{case}");
            let pages: Vec<u32> = result.tables.iter().map(|table| table.page_number).collect();
            assert_eq!(pages, listed, "{case}");
            assert!(
                result.tables[0]
                    .cells
                    .iter()
                    .any(|row| row == &["Valve", "316", "9,635"]),
                "{case}"
            );
            assert_eq!(result.pages[2].tables.len(), 1, "{case}");
            assert_eq!(result.content.matches("9,635").count(), 1, "{case}: {}", result.content);
            assert_eq!(
                result.content.contains("pump house"),
                reads_pages,
                "{case}: {}",
                result.content
            );
        }
    }
}

/// The list of tables keeps the order of the pages when typed tables stand before and after the page that is read.
#[tokio::test]
async fn the_tables_of_unread_pages_keep_the_page_order_around_a_page_that_is_read() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        for (reads_pages, listed) in [(false, &[1, 4][..]), (true, &[1, 2, 4])] {
            let case = format!("{output_format:?}, reads_pages {reads_pages}");
            let config = ExtractionConfig {
                use_cache: false,
                output_format: output_format.clone(),
                ocr_near_empty_fallback: (!reads_pages).then_some(false),
                ..Default::default()
            };
            let input = ExtractInput::from_bytes(TABLES_AROUND.to_vec(), "application/pdf", None);
            let mut output = xberg::extract(input, &config).await.expect("extract the file");
            let result = output.results.remove(0);
            let pages: Vec<u32> = result.tables.iter().map(|table| table.page_number).collect();
            assert_eq!(pages, listed, "{case}");
            assert_eq!(result.content.matches("9,635").count(), 2, "{case}: {}", result.content);
        }
    }
}

/// OCR reads the page without its native glyphs, so the read cannot hold the label.
#[tokio::test]
async fn placed_text_prints_once_on_a_page_that_is_read_without_its_glyphs() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let read = pages(PLACED_LABEL, output_format.clone(), true).await;
        for line in [
            "Quartz marker north",
            "Quarterly bulletin",
            "Issued by the clerk",
            "pump house",
        ] {
            assert_eq!(
                read[0].matches(line).count(),
                1,
                "{line}, {output_format:?}: {}",
                read[0]
            );
        }
    }
}

/// The text layer shows nothing, so OCR reads the page with its glyphs and the read holds the label.
#[tokio::test]
async fn placed_text_prints_once_on_a_page_that_is_read_with_its_glyphs() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let read = pages(PLACED_LABEL_OVER_HIDDEN_LINE, output_format.clone(), true).await;
        for line in ["Quartz marker north", "harbor meadow lantern"] {
            assert_eq!(
                read[0].matches(line).count(),
                1,
                "{line}, {output_format:?}: {}",
                read[0]
            );
        }
    }
}

/// Typed lines that later paint covers do not print, also when the check for unread text adds another page.
#[tokio::test]
async fn a_covered_line_does_not_print_when_another_page_is_added() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let read = pages(COVERED, output_format.clone(), true).await;
        assert_eq!(read.len(), 3, "{output_format:?}");
        for page in &read[1..] {
            assert!(page.contains("pump house"), "{output_format:?}: {page}");
        }
        assert!(!read[1].contains("Withdrawn"), "{output_format:?}: {}", read[1]);
        assert!(read[2].contains("Quarterly bulletin"), "{output_format:?}: {}", read[2]);
    }
}

/// Typed text that a picture of the whole page covers does not print beside an added page. The picture is read.
#[tokio::test]
async fn text_under_a_picture_of_the_page_does_not_print_when_another_page_is_added() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let read = pages(PICTURE_OVER_TEXT, output_format.clone(), true).await;
        assert_eq!(read.len(), 3, "{output_format:?}");
        assert!(!read[1].contains("Withdrawn"), "{output_format:?}: {}", read[1]);
        assert!(read[1].contains("lantern"), "{output_format:?}: {}", read[1]);
        assert!(read[2].contains("pump house"), "{output_format:?}: {}", read[2]);
    }
}

/// A typed table under a white box does not print when its page and an added page are read. The read of the covered page
/// is not the read of an added page, so the typed pages print their structure.
#[tokio::test]
async fn a_covered_table_does_not_print_beside_an_added_page() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let read = pages(COVERED_TABLE, output_format.clone(), true).await;
        for page in &read[TYPED_PAGES..] {
            assert!(page.contains("pump house"), "{output_format:?}: {page}");
            assert_eq!(
                page.matches("Quarterly bulletin").count(),
                1,
                "{output_format:?}: {page}"
            );
        }
        for covered in ["731", "864", "408", "297", "615"] {
            assert!(
                read.iter().all(|page| !page.contains(covered)),
                "{output_format:?}: {covered}: {read:?}"
            );
        }
        if output_format == OutputFormat::Markdown {
            let is_row =
                |line: &&str| line.starts_with('|') && ["Valve", "316", "9,635"].iter().all(|cell| line.contains(cell));
            assert_eq!(read[2].lines().filter(is_row).count(), 1, "{}", read[2]);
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

/// Reads `pdf` with and without the check for unread text: each page of `drawn` prints its line once, and each other
/// page prints the same as without the check.
async fn assert_line_stays(case: &str, pdf: &[u8], line: &dyn Fn(usize) -> String, drawn: &[usize]) {
    for (output_format, strip_repeating_text) in [
        (OutputFormat::Plain, true),
        (OutputFormat::Markdown, true),
        (OutputFormat::Markdown, false),
    ] {
        let case = format!("{case}, {output_format:?}, strip_repeating_text {strip_repeating_text}");
        let unread = pages_with(pdf, output_format.clone(), false, strip_repeating_text).await;
        let read = pages_with(pdf, output_format, true, strip_repeating_text).await;
        assert_eq!(read.len(), unread.len(), "{case}");
        for (page, (read, unread)) in (1..).zip(read.iter().zip(&unread)) {
            if !drawn.contains(&page) {
                assert_eq!(read, unread, "{case}, page {page}");
                continue;
            }
            let line = line(page);
            assert_eq!(unread.trim(), line, "{case}, page {page}");
            assert!(distinct_ocr_body_words(read) >= 3, "{case}, page {page}: {read}");
            assert_eq!(read.matches(&line).count(), 1, "{case}, page {page}: {read}");
        }
    }
}

/// A long line that repeats stays too. The structure pass puts it on the footer layer when the page holds prose, and
/// counts it as kept there, but no page prints that layer.
#[tokio::test]
async fn a_long_hidden_line_that_repeats_stays_on_the_pages_that_are_read() {
    let line = |_| LONG.to_string();
    assert_line_stays("a long line under prose", LONG_LINE_UNDER_PROSE, &line, &[1, 2, 3]).await;
}

/// A line of a hidden text layer that the drawing shows too stays on each page that is read, also when it repeats on
/// other pages or differs only by its number.
#[tokio::test]
async fn a_hidden_line_that_repeats_stays_on_the_pages_that_are_read() {
    let line = |_| "Minutes of the harbour board 4,821".to_string();
    let numbered = |page| format!("Harbour board file 4471-B, sheet {page}");
    let drawn_beside_typed = [3, 7, 8, 12, 17, 20];
    for (case, pdf, line, drawn) in [
        (
            "three pages",
            REPEATED_LINE_3,
            &line as &dyn Fn(usize) -> String,
            &[1, 2, 3][..],
        ),
        ("six pages", REPEATED_LINE_6, &line, &[1, 2, 3, 4, 5, 6]),
        ("a number for each page", NUMBERED_LINE, &numbered, &[1, 2, 3, 4, 5, 6]),
        ("beside typed pages", LINE_ON_ALL_PAGES, &line, &drawn_beside_typed),
    ] {
        assert_line_stays(case, pdf, line, drawn).await;
    }
}

/// As above, with a layout model that marks the line as the footer of its page.
#[cfg(feature = "layout-detection")]
#[tokio::test]
async fn a_hidden_line_that_layout_detection_marks_as_a_footer_stays_on_the_pages_that_are_read() {
    for (case, pdf, line) in [
        ("three pages", REPEATED_LINE_3, "Minutes of the harbour board 4,821"),
        ("a long line", LONG_LINE_UNDER_PROSE, LONG),
    ] {
        for strip_repeating_text in [true, false] {
            let case = format!("{case}, strip_repeating_text {strip_repeating_text}");
            let config = ExtractionConfig {
                content_filter: Some(ContentFilterConfig {
                    strip_repeating_text,
                    ..Default::default()
                }),
                use_cache: false,
                output_format: OutputFormat::Markdown,
                layout: Some(xberg::core::config::layout::LayoutDetectionConfig::default()),
                pages: Some(PageConfig {
                    extract_pages: true,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let read = document_of(pdf, &config).await;
            assert!(
                matches!(
                    read.extraction_method,
                    Some(ExtractionMethod::Ocr | ExtractionMethod::Mixed)
                ),
                "{case}: {:?}",
                read.extraction_method
            );
            assert_eq!(read.pages.len(), 3, "{case}");
            for (index, page) in read.pages.iter().enumerate() {
                assert_eq!(page.page_number, (index + 1) as u32, "{case}");
                assert!(distinct_ocr_body_words(&page.content) >= 3, "{case}: {}", page.content);
                assert_eq!(page.content.matches(line).count(), 1, "{case}: {}", page.content);
            }
        }
    }
}

/// Markdown leaves a running footer out of the typed pages. The read of one more page does not bring it back, and the
/// page that is read keeps its own copy.
#[tokio::test]
async fn a_running_footer_stays_off_the_typed_pages_when_another_page_is_read() {
    let line = "Minutes of the harbour board 4,821";
    let unread = pages(RUNNING_LINE, OutputFormat::Markdown, false).await;
    let read = pages(RUNNING_LINE, OutputFormat::Markdown, true).await;
    assert_eq!((unread.len(), read.len()), (4, 4));
    for index in [0, 2, 3] {
        assert!(!unread[index].contains(line), "page {}: {}", index + 1, unread[index]);
        assert_eq!(read[index], unread[index], "page {}", index + 1);
    }
    assert_eq!(unread[1].trim(), line);
    assert!(distinct_ocr_body_words(&read[1]) >= 3, "{}", read[1]);
    assert_eq!(read[1].matches(line).count(), 1, "{}", read[1]);
}
