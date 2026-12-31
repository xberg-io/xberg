#![cfg(feature = "pdf")]

//! A page set as two copies of one table side by side, the left copy written to the content stream
//! before the right, reads left copy then right copy whether or not the producer tagged the header
//! cells as untyped pagination. Both pages are built from scratch on a landscape sheet with a
//! different type size, offset and header than the IRS tax tables the behaviour was found on.

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::{ExtractionConfig, OutputFormat};

#[path = "support/pdf_repeated_halves.rs"]
mod fixture;

use fixture::{CAPTION, Emission, HEADER_CELLS, pdf};

fn markdown(tag_header: bool, emission: Emission) -> String {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        enable_quality_processing: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    extract_bytes_document_blocking(&pdf(&[(tag_header, emission)]), "application/pdf", &config)
        .unwrap()
        .content
}

fn assert_repeated_halves(content: &str) {
    let labels: Vec<_> = HEADER_CELLS.iter().flatten().copied().collect();
    let header = format!("{CAPTION}\n\n{}", labels.join(" "));
    let left_table = concat!(
        "|  |  |  |\n",
        "| --- | --- | --- |\n",
        "| 1,000 | 210 | 340 |\n",
        "| 1,050 | 205 | 335 |\n",
        "| 1,100 | 200 | 330 |",
    );
    let right_table = concat!(
        "|  |  |  |\n",
        "| --- | --- | --- |\n",
        "| 8,000 | 880 | 990 |\n",
        "| 8,050 | 875 | 985 |\n",
        "| 8,100 | 870 | 980 |",
    );

    assert_eq!(
        content.trim_end(),
        format!("{header}\n\n{left_table}\n\n{header}\n\n{right_table}")
    );
}

#[test]
fn left_copy_reads_before_right_copy_when_the_header_cells_are_untagged() {
    assert_repeated_halves(&markdown(false, Emission::Copies));
}

#[test]
fn left_copy_reads_before_right_copy_when_the_header_cells_are_tagged_untyped_pagination() {
    assert_repeated_halves(&markdown(true, Emission::Copies));
}

fn assert_wide_comparison_table(output: &str) {
    assert_eq!(output.matches(CAPTION).count(), 2, "{output}");

    let table_lines: Vec<_> = output.lines().filter(|line| line.starts_with('|')).collect();
    assert_eq!(
        table_lines,
        [
            "|  |  |  |  |  |  |",
            "| --- | --- | --- | --- | --- | --- |",
            "| 1,000 | 210 | 340 | 8,000 | 880 | 990 |",
            "| 1,050 | 205 | 335 | 8,050 | 875 | 985 |",
            "| 1,100 | 200 | 330 | 8,100 | 870 | 980 |",
        ],
        "{output}"
    );
}

#[test]
fn same_geometry_emitted_row_major_stays_one_comparison_table() {
    assert_wide_comparison_table(&markdown(false, Emission::Rows));
}

#[test]
fn same_geometry_with_both_heading_bands_emitted_first_stays_one_comparison_table() {
    assert_wide_comparison_table(&markdown(false, Emission::SharedHeadings));
}

#[test]
fn same_geometry_with_a_late_touching_fragment_stays_one_comparison_table() {
    assert_wide_comparison_table(&markdown(false, Emission::LateFragment));
}
