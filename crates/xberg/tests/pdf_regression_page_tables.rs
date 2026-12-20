//! Table shapes on real pages from `test_documents/pdf/regression_pages/` (xberg-io/xberg#3445).
//!
//! The Markdown snapshots in `pdf_regression_pages` pin each page's whole output; these tests state
//! the table rows a reader expects, so a snapshot refresh cannot silently accept a broken grid.

#![cfg(feature = "pdf")]

mod helpers;

use helpers::{extract_uri_document_blocking, get_test_documents_dir};
use xberg::types::Table;
use xberg::{ExtractionConfig, OutputFormat};

#[allow(clippy::print_stderr)]
fn page_tables(stem: &str) -> Option<Vec<Table>> {
    let page = get_test_documents_dir().join(format!("pdf/regression_pages/{stem}.pdf"));
    if !page.exists() {
        assert!(
            std::env::var_os("CI").is_none(),
            "{page:?} is missing; fetch it with: python3 test_documents/scripts/fetch_corpus.py --include 'pdf/**'"
        );
        eprintln!("skipping {stem}: {page:?} is not fetched");
        return None;
    }
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        enable_quality_processing: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    let document = extract_uri_document_blocking(&page, Some("application/pdf"), &config)
        .unwrap_or_else(|e| panic!("extract {stem}: {e}"));
    Some(document.tables.iter().map(|table| table.as_ref().clone()).collect())
}

fn trimmed(row: &[String]) -> Vec<&str> {
    row.iter().map(|cell| cell.trim()).collect()
}

fn describe(tables: &[Table]) -> String {
    tables
        .iter()
        .map(xberg::table_to_markdown)
        .collect::<Vec<_>>()
        .join("\n---\n")
}

/// The table on `stem` holding a row that equals `row`, cell for cell.
fn assert_has_row(stem: &str, row: &[&str]) {
    let Some(tables) = page_tables(stem) else {
        return;
    };
    let found = tables
        .iter()
        .flat_map(|table| table.cells.iter())
        .any(|cells| trimmed(cells) == row);
    assert!(found, "{stem}: no table row {row:?}; tables:\n{}", describe(&tables));
}

#[test]
fn log_table_title_lines_stay_out_of_the_header_row() {
    let stem = "gutenberg-33283-p155";
    let Some(tables) = page_tables(stem) else {
        return;
    };
    assert_eq!(tables.len(), 1, "{stem}: tables:\n{}", describe(&tables));
    let cells = &tables[0].cells;
    assert_eq!(trimmed(&cells[0]), ["Number", "log ϵ", "Number", "log ϵ"]);
    assert_eq!(trimmed(&cells[1]), ["1", "0.0000", "6", "1.7918"]);
    assert_eq!(cells.len(), 16, "{stem}: header and the 15 value rows the page prints");
}

#[test]
fn withholding_band_values_split_into_their_unruled_columns() {
    for (stem, row) in [
        (
            "irs-p15t--2025-p57",
            [
                "$577", "$1,036", "$0.00", "10%", "$577", "$288", "$518", "$0.00", "10%", "$288",
            ],
        ),
        (
            "irs-p15t--2025-p58",
            [
                "$1,154", "$2,071", "$0.00", "10%", "$1,154", "$577", "$1,036", "$0.00", "10%", "$577",
            ],
        ),
        (
            "irs-p15t--2025-p60",
            [
                "$2,500", "$4,488", "$0.00", "10%", "$2,500", "$1,250", "$2,244", "$0.00", "10%", "$1,250",
            ],
        ),
    ] {
        assert_has_row(stem, &row);
    }
}

#[test]
fn wrapped_measure_records_read_as_one_row_each() {
    for (stem, first_cell) in [
        ("fr-2026-08190-hcbs-p10", "00961–01–C–LTSS"),
        ("fr-2026-08190-hcbs-p11", "000414–03–C–"),
        ("fr-2026-08190-hcbs-p12", "01823–04–C–"),
        ("fr-2026-08190-hcbs-p15", "01255–01–C–LTSS"),
    ] {
        let Some(tables) = page_tables(stem) else {
            continue;
        };
        let found = tables.iter().any(|table| {
            table.cells.first().is_some_and(|header| {
                let header = trimmed(header).join(" ");
                header.contains("CMIT") && header.contains("Measure steward")
            }) && table
                .cells
                .iter()
                .skip(1)
                .any(|row| row.first().is_some_and(|cell| cell.trim().starts_with(first_cell)))
        });
        assert!(found, "{stem}: no measure table; tables:\n{}", describe(&tables));
    }
}

#[test]
fn rotated_page_table_headers_keep_their_stacked_column_labels() {
    for (stem, first_row, expected_rows) in [("usgs-dr1160-p17", "1", 33), ("usgs-dr1160-p18", "21", 33)] {
        let Some(tables) = page_tables(stem) else {
            continue;
        };
        assert_eq!(tables.len(), 1, "{stem}: tables:\n{}", describe(&tables));
        let cells = &tables[0].cells;
        assert_eq!(cells.len(), expected_rows, "{stem}: rows");
        let header = trimmed(&cells[0]).join(" ");
        for label in [
            "Site number",
            "Sampling site",
            "Station number",
            "Station name",
            "Latitude",
            "Longitude",
        ] {
            assert!(header.contains(label), "{stem}: header {header:?} lacks {label}");
        }
        assert_eq!(cells[0].len(), 6, "{stem}: header:\n{}", describe(&tables));
        assert_eq!(cells[1][0].trim(), first_row, "{stem}: first data row");
    }

    let stem = "usgs-dr1160-p21";
    let Some(tables) = page_tables(stem) else {
        return;
    };
    assert_eq!(tables.len(), 1, "{stem}: tables:\n{}", describe(&tables));
    let header = trimmed(&tables[0].cells[0]);
    assert!(header.iter().any(|cell| cell.contains("Site number")), "{header:?}");
    assert!(
        header.iter().any(|cell| cell.contains("USGS station number")),
        "{header:?}"
    );
    assert_eq!(trimmed(&tables[0].cells[1]), ["22", "01100475"]);
}

#[test]
fn footnote_marker_stays_with_the_specifications_header() {
    let stem = "fr-2026-08190-hcbs-p12";
    let Some(tables) = page_tables(stem) else {
        return;
    };
    let header = trimmed(&tables[0].cells[0]);
    assert!(
        header.iter().any(|cell| cell.contains("Technical specifications 33")),
        "{stem}: header {header:?} lost the footnote marker"
    );
    assert!(
        !header.iter().any(|cell| cell.contains("reporting 33")),
        "{stem}: marker landed in the next header: {header:?}"
    );
}

#[test]
fn nist_conversion_table_keeps_script_markup_in_cells() {
    let stem = "nist-sp811-2008-p57";
    let Some(tables) = page_tables(stem) else {
        return;
    };
    assert!(!tables[0].has_header, "{stem}: first data row promoted to a header");
    let markdown = describe(&tables);
    assert!(
        markdown.contains("m<sup>2</sup>"),
        "{stem}: superscript lost:\n{markdown}"
    );
    assert!(
        markdown.contains("Btu<sub>IT</sub>"),
        "{stem}: subscript lost:\n{markdown}"
    );
    assert!(!markdown.contains("IT IT"), "{stem}: stray script row:\n{markdown}");
    assert!(
        markdown.lines().next().is_some_and(|line| line == "|  |  |"),
        "{stem}: first conversion row is the header:\n{markdown}"
    );
}

#[test]
fn nasa_fixed_width_fields_split_into_five_cells_per_coefficient_row() {
    for stem in [
        "nasa-tp-2002-211556-p57",
        "nasa-tp-2002-211556-p59",
        "nasa-tp-2002-211556-p61",
        "nasa-tp-2002-211556-p67",
        "nasa-tp-2002-211556-p69",
        "nasa-tp-2002-211556-p73",
        "nasa-tp-2002-211556-p129",
        "nasa-tp-2002-211556-p145",
        "nasa-tp-2002-211556-p243",
        "nasa-tp-2002-211556-p247",
    ] {
        let Some(tables) = page_tables(stem) else {
            continue;
        };
        assert!(!tables.is_empty(), "{stem}: no table");
        for table in &tables {
            assert!(
                table.cells.iter().all(|row| row.len() == 5),
                "{stem}: not five fields per row:\n{}",
                describe(&tables)
            );
        }
    }
    let stem = "nasa-tp-2002-211556-p57";
    let Some(tables) = page_tables(stem) else {
        return;
    };
    let cells = &tables[0].cells;
    assert!(
        cells.iter().any(|row| trimmed(row)
            == [
                "-3.759114030D+04",
                "5.089002230D+02",
                "1.128086896D+00",
                "3.988660910D-03",
                "-2.150790303D-07",
            ]),
        "{stem}: packed coefficient fields did not split:\n{}",
        describe(&tables)
    );
    assert!(
        cells.iter().any(|row| trimmed(row)
            == [
                "-2.176790819D-09",
                "1.020805902D-12",
                "",
                "2.644431827D+04",
                "1.650021856D+01",
            ]),
        "{stem}: blank fixed field not kept:\n{}",
        describe(&tables)
    );
}
