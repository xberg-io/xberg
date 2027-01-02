//! The numbers of a tilted scan whose invisible text layer runs neighbouring table rows into each other (#6187).
//! The rebuilt lines put the cells of one column side by side, and each cell must stay a number of its own.
#![cfg(all(feature = "pdf", feature = "tokio-runtime"))]

use std::collections::BTreeMap;

use xberg::{ExtractInput, ExtractionConfig, OcrMode, OutputFormat};

const PAGE: &[u8] = include_bytes!("fixtures/pdf_slanted_scan_numbers_6187/slanted-numbers.pdf");
/// The rows and the columns of `generate.py`: each column as its first value and its step, in thousandths.
const ROWS: u32 = 40;
const COLUMNS: [(u32, u32); 6] = [(3000, 1), (2250, 7), (3302, 11), (4060, 9), (6184, 13), (5020, 17)];

/// The words of the page with the blank inside a cell of two strings removed: `3. 009` reads as `3.009`.
fn cells(text: &str) -> BTreeMap<String, usize> {
    let mut found = BTreeMap::new();
    let mut words = text.split_whitespace().peekable();
    while let Some(word) = words.next() {
        let mut cell = word.to_owned();
        let is_whole_part = word.len() == 2 && word.ends_with('.');
        if let Some(fraction) = words.next_if(|next| is_whole_part && next.bytes().all(|byte| byte.is_ascii_digit())) {
            cell.push_str(fraction);
        }
        *found.entry(cell).or_default() += 1;
    }
    found
}

async fn read(output_format: OutputFormat) -> String {
    let config = ExtractionConfig {
        ocr_mode: OcrMode::Disabled,
        output_format,
        use_cache: false,
        ..Default::default()
    };
    let output = xberg::extract(
        ExtractInput::from_bytes(PAGE.to_vec(), "application/pdf", None),
        &config,
    )
    .await
    .expect("extract the scan layer");
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    let [document] = output.results.as_slice() else {
        panic!("expected one document");
    };
    // Markdown escapes the dot of a number at the start of a line. ~keep
    document.content.replace('\\', "")
}

async fn assert_every_number_is_read(output_format: OutputFormat) {
    let text = read(output_format).await;
    let found = cells(&text);
    let mut wanted = BTreeMap::<String, usize>::new();
    for (first, step) in COLUMNS {
        for value in (0..ROWS).map(|row| first + row * step) {
            *wanted
                .entry(format!("{}.{:03}", value / 1000, value % 1000))
                .or_default() += 1;
        }
    }
    let missing: Vec<_> = wanted
        .iter()
        .filter(|(cell, count)| found.get(*cell).unwrap_or(&0) < count)
        .collect();
    assert!(missing.is_empty(), "missing {missing:?} in {text}");
}

#[tokio::test]
async fn plain_text_keeps_the_numbers_of_neighbouring_rows_apart() {
    assert_every_number_is_read(OutputFormat::Plain).await;
}

#[tokio::test]
async fn markdown_keeps_the_numbers_of_neighbouring_rows_apart() {
    assert_every_number_is_read(OutputFormat::Markdown).await;
}
