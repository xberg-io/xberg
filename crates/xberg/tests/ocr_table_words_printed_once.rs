//! A scanned page read with OCR, table detection and the layout model prints each word of a table as
//! often as the page has it (GH#4825). The last test is a guard for a page that is read from its
//! text layer, without OCR.

#![cfg(all(
    feature = "ocr",
    feature = "pdf",
    feature = "layout-detection",
    not(target_arch = "wasm32")
))]

mod helpers;
use helpers::extract_bytes_document_blocking;
use std::collections::BTreeMap;
use xberg::core::config::layout::LayoutDetectionConfig;
use xberg::core::config::{ExtractionConfig, OcrConfig, OutputFormat};
use xberg::types::TesseractConfig;

/// A picture of a page with two ruled tables of six columns, 12 and 14 rows, and no text layer. The
/// two OCR reads of the page give each number alike. ~keep
const TWO_TABLES: &[u8] = include_bytes!("fixtures/ocr/scan_two_ruled_tables_read_alike.pdf");
/// The same page with 774 as the total of row 6 of the first table, a number that one OCR read of
/// the page gives as 714. ~keep
const TWO_TABLES_READ_IN_TWO_WAYS: &[u8] = include_bytes!("fixtures/ocr/scan_two_ruled_tables.pdf");
/// A picture of a page with one ruled table and a sentence below it. The amount 425 stands in two
/// cells of the table and in the sentence. ~keep
const AMOUNT_AT_THREE_PLACES: &[u8] = include_bytes!("fixtures/ocr/scan_amount_at_three_places.pdf");

/// Markdown: layout detection refuses plain output.
fn config() -> ExtractionConfig {
    ExtractionConfig {
        output_format: OutputFormat::Markdown,
        use_cache: false,
        ocr_mode: xberg::OcrMode::Force,
        layout: Some(LayoutDetectionConfig::default()),
        ocr: Some(OcrConfig {
            backend: "tesseract".to_string(),
            language: vec!["eng".to_string()],
            tesseract_config: Some(TesseractConfig {
                enable_table_detection: true,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn word_counts(content: &str) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    let is_gap = |c: char| !(c.is_alphanumeric() || c == '.');
    for word in content.split(is_gap).map(|word| word.trim_matches('.')) {
        if !word.is_empty() {
            *counts.entry(word.to_string()).or_insert(0) += 1;
        }
    }
    counts
}

/// The words of the two tables of the scan, as its generator writes them. `total_of_row_six` is the
/// total of row 6 of the first table, the one number in which the two pages differ.
fn words_of_the_two_tables(total_of_row_six: usize) -> BTreeMap<String, usize> {
    let mut words = Vec::new();
    for (rows, offset) in [(12, 0), (14, 451)] {
        words.extend(["Year", "North", "South", "East", "West", "Total"].map(str::to_string));
        for row in 1..=rows {
            words.push(row.to_string());
            words.extend((0..5).map(|column| {
                let by_rule = (offset + row * 37 + column * 113) % 900 + 100;
                let value = if (offset, row, column) == (0, 6, 4) {
                    total_of_row_six
                } else {
                    by_rule
                };
                value.to_string()
            }));
        }
    }
    word_counts(&words.join(" "))
}

#[test]
fn each_word_of_two_scanned_tables_is_printed_as_often_as_the_page_has_it() {
    let document =
        extract_bytes_document_blocking(TWO_TABLES, "application/pdf", &config()).expect("the page must be read");
    let printed = word_counts(&document.content);
    for (word, count) in words_of_the_two_tables(264) {
        let found = printed.get(&word).copied().unwrap_or(0);
        // Tesseract does not read the years of one digit on this page, so they are asked for repeats only. ~keep
        if word.len() == 1 {
            assert!(found <= count, "{word} is printed {found} times: {}", document.content);
        } else {
            assert_eq!(found, count, "{word}: {}", document.content);
        }
    }
    assert_eq!(document.tables.len(), 2, "{}", document.content);
}

/// The page gives 774 once, as the scan has it, and no second reading of that number. So the two
/// tables that the OCR engine and the layout model build of the first table hold the same words,
/// and one of them leaves. ~keep
#[test]
fn a_page_with_a_corrected_number_prints_each_table_once_and_loses_no_word() {
    let document = extract_bytes_document_blocking(TWO_TABLES_READ_IN_TWO_WAYS, "application/pdf", &config())
        .expect("the page must be read");
    let printed = word_counts(&document.content);
    for (word, count) in words_of_the_two_tables(774) {
        let found = printed.get(&word).copied().unwrap_or(0);
        // Tesseract does not read the years of one digit on this page, so they are asked for repeats only. ~keep
        if word.len() == 1 {
            assert!(found <= count, "{word} is printed {found} times: {}", document.content);
        } else {
            assert_eq!(found, count, "{word}: {}", document.content);
        }
    }
    assert_eq!(document.tables.len(), 2, "{}", document.content);
}

#[test]
fn an_amount_in_two_cells_and_in_a_sentence_is_printed_three_times() {
    let document = extract_bytes_document_blocking(AMOUNT_AT_THREE_PLACES, "application/pdf", &config())
        .expect("the page must be read");
    let counts = word_counts(&document.content);
    assert_eq!(counts.get("425"), Some(&3), "{}", document.content);
    for (word, count) in [
        ("Rent", 2),
        ("March", 2),
        ("Repairs", 1),
        ("239", 1),
        ("deposit", 1),
        ("flat", 1),
    ] {
        assert_eq!(counts.get(word), Some(&count), "{word}: {}", document.content);
    }
    assert_eq!(document.tables.len(), 1, "{}", document.content);
}

/// A guard for a read without OCR. A Federal Register page with a text layer and a table without
/// cell borders: the automatic mode reads the text layer, runs no OCR, and prints one table. ~keep
#[test]
fn a_page_with_a_text_layer_prints_each_word_of_its_table_once_in_automatic_mode() {
    let page = helpers::get_test_file_path("pdf/regression_pages/fr-2025-04604-nofa-p5.pdf");
    let pdf = std::fs::read(&page).expect("the page must be in the test documents");
    let mut config = config();
    config.ocr_mode = xberg::OcrMode::Auto;
    config.ocr.as_mut().expect("the config has OCR").tesseract_config = None;
    let document = extract_bytes_document_blocking(&pdf, "application/pdf", &config).expect("the page must be read");
    let counts = word_counts(&document.content);
    for word in [
        "Canola", "Cotton", "Lentils", "Sesame", "31.83", "84.74", "19.30", "16.83",
    ] {
        assert_eq!(counts.get(word), Some(&1), "{word}: {}", document.content);
    }
    assert_eq!(document.tables.len(), 1, "{}", document.content);
}

#[test]
#[ignore = "requires pinned public Federal Register page and native layout model qualification"]
fn forced_ocr_keeps_the_borderless_table_words_out_of_prose() {
    use sha2::{Digest, Sha256};
    use xberg::types::ExtractionMethod;

    let page = helpers::get_test_file_path("pdf/regression_pages/fr-2025-04604-nofa-p5.pdf");
    let pdf = std::fs::read(page).expect("the pinned public page is required");
    assert_eq!(
        hex::encode(Sha256::digest(&pdf)),
        "420a91c487f745d2b874d405d6140ad4f9f0597d380477f2725bf36d15ec915f"
    );
    let mut config = config();
    config.ocr.as_mut().expect("the config has OCR").tesseract_config = None;

    for (mode, method) in [
        (xberg::OcrMode::Auto, ExtractionMethod::Native),
        (xberg::OcrMode::Force, ExtractionMethod::Ocr),
    ] {
        config.ocr_mode = mode;
        let document = extract_bytes_document_blocking(&pdf, "application/pdf", &config)
            .unwrap_or_else(|_| panic!("{method:?} extraction failed"));
        assert_eq!(document.extraction_method, Some(method));
        let [table] = document.tables.as_slice() else {
            panic!("{method:?} must publish one table");
        };
        let cell_counts = word_counts(&table.cells.iter().flatten().cloned().collect::<Vec<_>>().join(" "));
        let (table_rows, prose): (Vec<_>, Vec<_>) = document
            .content
            .lines()
            .partition(|line| line.trim_start().starts_with('|'));
        let row_counts = word_counts(&table_rows.join("\n"));
        let prose_counts = word_counts(&prose.join("\n"));
        let anchors = ["Canola", "31.83", "Sesame", "16.83"];
        let counts = |inventory: &BTreeMap<String, usize>| {
            anchors.map(|anchor| inventory.get(anchor).copied().unwrap_or_default())
        };

        assert_eq!(counts(&cell_counts), [1; 4], "{method:?} table cell anchors");
        assert_eq!(counts(&row_counts), [1; 4], "{method:?} rendered table anchors");
        assert_eq!(counts(&prose_counts), [0; 4], "{method:?} duplicate prose anchors");
    }
}
