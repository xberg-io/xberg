//! A page whose text layer holds a table keeps that layer, whatever its scan shows (#4836).
#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

use serde_json::Value;
use xberg::{ExtractInput, ExtractionConfig, OutputFormat, PdfConfig};

const RULED: &[u8] = include_bytes!("fixtures/ocr/typed_table_over_scan_4836/typed_table.pdf");
const WITHOUT_RULES: &[u8] = include_bytes!("fixtures/ocr/typed_table_over_scan_4836/typed_table_without_rules.pdf");
const ALSO_IN_SCAN: &[u8] = include_bytes!("fixtures/ocr/typed_table_over_scan_4836/typed_table_also_in_scan.pdf");
const OTHER_CELL_IN_SCAN: &[u8] =
    include_bytes!("fixtures/ocr/typed_table_over_scan_4836/typed_table_other_cell_in_scan.pdf");
const EQUAL_ROWS: &[u8] = include_bytes!("fixtures/ocr/typed_table_over_scan_4836/typed_equal_rows_also_in_scan.pdf");
const CONTENTS_LIST: &[u8] = include_bytes!("fixtures/ocr/typed_table_over_scan_4836/typed_contents_list.pdf");
const LINE_IN_SCAN: &[u8] = include_bytes!("fixtures/ocr/typed_table_over_scan_4836/typed_line_also_in_scan.pdf");

/// The whole result without its times. `reads_pages` is false for a run that sends no page to OCR by its text.
async fn result(pdf: &[u8], output_format: OutputFormat, reads_pages: bool, extract_tables: bool) -> Value {
    let config = ExtractionConfig {
        use_cache: false,
        output_format,
        ocr_near_empty_fallback: (!reads_pages).then_some(false),
        pdf_options: Some(PdfConfig {
            extract_tables,
            ..Default::default()
        }),
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None);
    let mut output = xberg::extract(input, &config).await.expect("extract the page");
    let mut result = serde_json::to_value(output.results.remove(0)).expect("the result as JSON");
    without_times(&mut result);
    result
}

fn without_times(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.retain(|name, _| !name.ends_with("_ms") && name != "peak_memory_bytes");
            fields.values_mut().for_each(without_times);
        }
        Value::Array(items) => items.iter_mut().for_each(without_times),
        _ => {}
    }
}

fn content(result: &Value) -> &str {
    result["content"].as_str().expect("the text of the page")
}

/// How often `text` holds the words of `row` one after the other, whatever stands between them.
fn printed(text: &str, row: &str) -> usize {
    fn words(text: &str) -> Vec<&str> {
        text.split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect()
    }
    let row = words(row);
    words(text)
        .windows(row.len())
        .filter(|window| *window == row.as_slice())
        .count()
}

fn exact_amount_count(text: &str, amount: &str) -> usize {
    text.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | ',' | '.' | '+' | '-' | '−')))
        .filter(|word| word.trim_matches([',', '.']) == amount)
        .count()
}

#[test]
fn typed_table_receipts_distinguish_the_whole_amount_from_longer_numbers() {
    let text = "Valve 316 9,6350\nValve 316 19,635\nValve 316 9,635";
    assert_eq!(printed(text, "Valve 316 9,635"), 1);
    assert_eq!(
        exact_amount_count("9,6350 19,635 9,635,000 9,635.0 -9,635 x9,635 9,635.", "9,635"),
        1
    );
}

#[tokio::test]
async fn a_page_with_a_typed_table_keeps_its_text_layer() {
    for (case, pdf, row) in [
        ("a ruled table", RULED, "Valve 316 9,635"),
        ("a table that the scan holds too", ALSO_IN_SCAN, "Swim 5-48 10-14"),
        ("a scan with another cell", OTHER_CELL_IN_SCAN, "Row 9-12 15-18"),
        ("equal rows", EQUAL_ROWS, "Gasket 57 2,018"),
    ] {
        for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
            let case = format!("{case}, {output_format:?}");
            let read = result(pdf, output_format.clone(), true, true).await;
            assert_eq!(read, result(pdf, output_format, false, true).await, "{case}");
            assert_eq!(read["tables"].as_array().map(Vec::len), Some(1), "{case}");
            assert_eq!(printed(content(&read), row), 1, "{case}: {read}");
            if row == "Valve 316 9,635" {
                assert_eq!(exact_amount_count(content(&read), "9,635"), 1, "{case}: {read}");
            }
        }
    }
}

/// The search finds no table on this page, so the page is read. Its ten scanned sentences and its typed rows print once
/// each.
#[tokio::test]
async fn a_page_whose_typed_table_is_not_found_is_read_and_prints_each_row_once() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let unread = result(WITHOUT_RULES, output_format.clone(), false, true).await;
        assert_eq!(unread["tables"].as_array().map_or(0, Vec::len), 0, "{unread}");
        let read = result(WITHOUT_RULES, output_format.clone(), true, true).await;
        for row in [
            "The council approved the minutes",
            "Crews repaired 48 hydrants",
            "The treatment plant replaced two pumps",
            "Residents asked for a crossing",
            "The library lent 9,630 books",
            "A new boiler for the town hall costs 27,450",
            "The harbour office moves to the ground floor",
            "Volunteers planted 315 trees",
            "The board postponed the hearing",
            "Questions about a bill go to the counter",
            "Checked by the storekeeper",
            "Item Units Cost",
            "Pump 482 1,274",
            "Valve 316 9,635",
            "Gasket 57 2,018",
        ] {
            assert_eq!(printed(content(&read), row), 1, "{output_format:?}, {row}: {read}");
        }
    }
}

/// Without a search for tables there is no table that could print beside the read.
#[tokio::test]
async fn a_page_with_a_typed_table_is_read_when_no_tables_are_asked_for() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let read = result(RULED, output_format, true, false).await;
        assert_eq!(printed(content(&read), "council approved"), 1, "{read}");
        assert_eq!(printed(content(&read), "Valve 316 9,635"), 1, "{read}");
    }
}

/// Known limit: the search for tables takes this typed table of contents for a table, so the scan stays unread.
#[tokio::test]
async fn known_limit_a_page_with_a_typed_contents_list_is_read_only_when_no_tables_are_asked_for() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        for (extract_tables, sentences) in [(true, 0), (false, 1)] {
            let case = format!("{output_format:?}, extract_tables {extract_tables}");
            let read = result(CONTENTS_LIST, output_format.clone(), true, extract_tables).await;
            assert_eq!(printed(content(&read), "council approved"), sentences, "{case}: {read}");
            assert_eq!(printed(content(&read), "Dock repairs 18"), 1, "{case}: {read}");
        }
    }
}

/// Known limit: without a search for tables, a typed table row that the scan holds too prints twice.
#[tokio::test]
async fn known_limit_a_typed_table_row_that_the_scan_holds_too_prints_twice_when_no_tables_are_asked_for() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let read = result(ALSO_IN_SCAN, output_format, true, false).await;
        assert_eq!(printed(content(&read), "council approved"), 1, "{read}");
        assert_eq!(printed(content(&read), "Swim 5-48 10-14"), 2, "{read}");
    }
}

/// Known limit: a typed line beside a table of the scan, which the scan holds too, prints twice. No word is lost.
#[tokio::test]
async fn known_limit_a_typed_line_that_the_scan_holds_too_prints_twice() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let read = result(LINE_IN_SCAN, output_format, true, true).await;
        assert_eq!(printed(content(&read), "Counted by hand in March"), 2, "{read}");
        assert_eq!(printed(content(&read), "Valve 316 9,635"), 1, "{read}");
    }
}
