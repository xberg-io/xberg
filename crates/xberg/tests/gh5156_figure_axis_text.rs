//! GH#5156: the axis text of the charts on a two-column paper stays in the output. The titles that
//! read up the right axis lie inside their figure's `/BBox`, and the turned x-axis ticks below a
//! table of y-axis ticks are not copies of its cells.
#![cfg(all(feature = "pdf", feature = "tokio-runtime"))]

mod helpers;

use helpers::{extract_bytes_document_blocking, get_test_file_path, skip_if_missing};
use xberg::core::config::{ExtractionConfig, OutputFormat, PageConfig};

const PAPER: &str = "pdf/a_comprehensive_study_of_main_memory_partitioning_and_its_application_to_large_scale_comparison_and_radix_sort_sigmod14_i.pdf";

fn word_count(text: &str, word: &str) -> usize {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|candidate| *candidate == word)
        .count()
}

#[test]
fn chart_axis_titles_and_ticks_are_extracted() {
    if skip_if_missing(PAPER) {
        return;
    }
    let paper = std::fs::read(get_test_file_path(PAPER)).unwrap();
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        enable_quality_processing: false,
        output_format: OutputFormat::Plain,
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let document = extract_bytes_document_blocking(&paper, "application/pdf", &config).unwrap();

    for (title, copies) in [
        ("GB / second", 9),
        ("speedup (NUMA awareness)", 1),
        ("speedup (4-way SIMD)", 1),
    ] {
        assert_eq!(document.content.matches(title).count(), copies, "{title}");
    }
    let words = document.content.split_whitespace().collect::<Vec<_>>().join(" ");
    for sentence in [
        "and a comparison-sort that uses range partitioning",
        "and M. T. Ozsu. Main-memory hash joins",
    ] {
        assert!(words.contains(sentence), "an axis title splits: {sentence}");
    }
    // Page 10 holds six charts; the counts are those of `pdftotext -raw`.
    let pages = document.pages.expect("pages were requested");
    for (tick, copies) in [("2", 14), ("4", 13), ("8", 9)] {
        assert_eq!(word_count(&pages[9].content, tick), copies, "{tick}");
    }
}
