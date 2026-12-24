//! Regression for #5036: a table whose cells are drawn in one text run with wide tracking must
//! keep every numeric cell separate in plain, Markdown and the structured table.

#![cfg(feature = "pdf")]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::{ExtractedDocument, ExtractionConfig, OutputFormat};

const PAGE: &[u8] = include_bytes!("../../../fixtures/repros/nics-table-5036/nics-background-checks-2015-11.pdf");

const AFFECTED: [(&str, [&str; 10]); 9] = [
    ("Guam", ["0", "100", "55", "12", "3", "0", "0", "0", "0", "1"]),
    ("Hawaii", ["1,248", "0", "0", "0", "0", "0", "0", "0", "0", "0"]),
    ("Mariana Islands", ["0", "0", "0", "0", "0", "0", "0", "0", "0", "0"]),
    (
        "Maryland",
        ["1,512", "3,220", "8,310", "96", "9", "0", "0", "3", "0", "72"],
    ),
    (
        "New Hampshire",
        ["3,630", "4,847", "4,165", "95", "2", "1", "0", "0", "0", "0"],
    ),
    (
        "New Jersey",
        ["0", "3,462", "4,704", "147", "0", "0", "0", "0", "0", "0"],
    ),
    (
        "Oklahoma",
        ["0", "15,005", "14,753", "778", "998", "0", "11", "7", "1", "1,639"],
    ),
    ("Vermont", ["0", "1,189", "1,826", "49", "70", "0", "0", "1", "0", "0"]),
    (
        "Virginia",
        ["622", "24,052", "22,348", "974", "0", "0", "0", "0", "0", "0"],
    ),
];

fn extract(format: OutputFormat) -> ExtractedDocument {
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: xberg::OcrMode::Disabled,
        enable_quality_processing: false,
        output_format: format,
        ..Default::default()
    };
    extract_bytes_document_blocking(PAGE, "application/pdf", &config).unwrap()
}

fn assert_structured_rows(document: &ExtractedDocument) {
    let [table] = document.tables.as_slice() else {
        panic!(
            "expected one structured table, got {}:\n{}",
            document.tables.len(),
            document.content
        );
    };
    for (name, expected) in AFFECTED {
        let row = table
            .cells
            .iter()
            .find(|row| row.first().is_some_and(|cell| cell.trim() == name))
            .unwrap_or_else(|| panic!("missing table row {name}"));
        let cells: Vec<&str> = row.iter().skip(1).take(10).map(|cell| cell.trim()).collect();
        assert_eq!(cells, expected, "structured cells of {name}");
    }
}

fn assert_plain(document: &ExtractedDocument) {
    for (name, expected) in AFFECTED {
        let prefix = format!("{name} ");
        let line = document
            .content
            .lines()
            .find(|line| line.trim_start().starts_with(&prefix))
            .unwrap_or_else(|| panic!("missing plain row {name}"));
        let name_words = name.split_whitespace().count();
        let tokens: Vec<&str> = line.split_whitespace().skip(name_words).take(10).collect();
        assert_eq!(tokens, expected, "plain cells of {name}");
    }
}

fn assert_markdown(document: &ExtractedDocument) {
    for (name, expected) in AFFECTED {
        let prefix = format!("| {name} | {} |", expected.join(" | "));
        assert!(
            document.content.contains(&prefix),
            "Markdown row for {name} must start {prefix:?}:\n{}",
            document.content
        );
    }
    for joined in ["3,4624,704", "15,00514,753", "1,1891,826"] {
        assert!(
            !document.content.contains(joined),
            "Markdown output still joins {joined:?}:\n{}",
            document.content
        );
    }
}

#[test]
fn plain_markdown_and_structured_table_keep_each_numeric_cell() {
    let markdown = extract(OutputFormat::Markdown);
    assert_structured_rows(&markdown);
    assert_markdown(&markdown);

    let plain = extract(OutputFormat::Plain);
    assert_structured_rows(&plain);
    assert_plain(&plain);
}
