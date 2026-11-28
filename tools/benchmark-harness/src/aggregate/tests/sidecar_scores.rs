//! Sidecar-backed scores (table TEDS, ignorable-excluded TF1) in per-fixture rows and percentiles.

use super::support::create_test_result;
use super::*;
use crate::quality::sidecars::ScoringSidecars;
use crate::quality::{apply_sidecar_scores, compute_quality_with_structure};
use crate::types::{OcrStatus, OutputFormat};
use std::path::PathBuf;

const FRAMEWORK: &str = "xberg-markdown-baseline";
const OUTPUT: &str = "Running head\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n$$x^2$$";
const GROUND_TRUTH: &str = "a b 1 2 x2";
const GROUND_TRUTH_MARKDOWN: &str = "| a | b |\n|---|---|\n| 1 | 2 |";

/// A result scored the way the runner scores it, with `sidecars` found beside its ground truth.
fn scored(fixture: &str, sidecars: &ScoringSidecars) -> BenchmarkResult {
    let mut result = create_test_result(FRAMEWORK, "pdf", OcrStatus::NotUsed, 100, 1_000_000.0, 10_000_000);
    result.file_path = PathBuf::from(format!("{fixture}.pdf"));
    let mut quality = compute_quality_with_structure(
        OUTPUT,
        GROUND_TRUTH,
        Some(GROUND_TRUTH_MARKDOWN),
        OutputFormat::Markdown,
    );
    apply_sidecar_scores(&mut quality, OUTPUT, GROUND_TRUTH, sidecars, OutputFormat::Markdown);
    result.quality = Some(quality);
    result
}

fn with_sidecars() -> ScoringSidecars {
    ScoringSidecars {
        tables: Some(vec![
            "<table><tr><td>a</td><td>b</td></tr><tr><td>1</td><td>2</td></tr></table>".to_string(),
        ]),
        formulas: Some(vec!["x^{2}".to_string()]),
        ignorable: Some(vec!["Running head".to_string()]),
    }
}

fn quality_percentiles(aggregated: &NewConsolidatedResults) -> &QualityPercentiles {
    aggregated.by_framework_mode[&format!("{FRAMEWORK}:single")].by_file_type["pdf"]
        .no_ocr
        .as_ref()
        .and_then(|p| p.quality.as_ref())
        .expect("quality percentiles")
}

fn row<'a>(aggregated: &'a NewConsolidatedResults, fixture: &str) -> &'a PerFixtureRow {
    aggregated
        .per_fixture_results
        .iter()
        .find(|row| row.fixture_id == fixture)
        .expect("per-fixture row")
}

#[test]
fn fixtures_without_sidecars_report_none_not_zero() {
    let aggregated = aggregate_new_format(&[
        scored("bare_one", &ScoringSidecars::default()),
        scored("bare_two", &ScoringSidecars::default()),
    ]);

    for fixture in ["bare_one", "bare_two"] {
        let row = row(&aggregated, fixture);
        assert!(row.f1_text.is_some(), "the existing TF1 is still reported");
        assert_eq!(row.f1_text_excluding_ignorable, None);
        assert_eq!(row.table_teds, None);
        assert_eq!(row.table_teds_structure, None);
        let quality = row.quality.as_ref().expect("quality block");
        assert_eq!(quality.f1_score_text_excluding_ignorable, None);
        assert_eq!(quality.table_teds, None);
        assert_eq!(row.formula_edit_distance_hungarian, None);
    }
    let quality = quality_percentiles(&aggregated);
    assert_eq!(quality.f1_text_excluding_ignorable_p50, None);
    assert_eq!(quality.f1_text_excluding_ignorable_sample_count, 0);
    assert_eq!(quality.table_teds_p50, None);
    assert_eq!(quality.table_teds_structure_p50, None);
    assert_eq!(quality.table_teds_sample_count, 0);
    assert_eq!(quality.table_teds_per_table_mean, None);
    assert_eq!(quality.table_count, 0);
    assert_eq!(quality.formula_edit_distance_hungarian_page_mean, None);
    assert_eq!(quality.formula_edit_distance_hungarian_sample_count, 0);
}

#[test]
fn only_fixtures_with_sidecars_enter_the_sidecar_medians() {
    let aggregated = aggregate_new_format(&[
        scored("with_sidecars", &with_sidecars()),
        scored("bare", &ScoringSidecars::default()),
    ]);

    let scored_row = row(&aggregated, "with_sidecars");
    assert_eq!(scored_row.table_teds, Some(1.0));
    assert_eq!(scored_row.table_teds_structure, Some(1.0));
    assert_eq!(scored_row.f1_text_excluding_ignorable, Some(1.0));
    assert!(scored_row.f1_text.unwrap() < 1.0, "TF1 still counts the running head");

    let bare_row = row(&aggregated, "bare");
    assert_eq!(bare_row.table_teds, None);
    assert_eq!(bare_row.f1_text_excluding_ignorable, None);

    let quality = quality_percentiles(&aggregated);
    assert_eq!(quality.table_teds_sample_count, 1);
    assert_eq!(quality.table_teds_p50, Some(1.0));
    assert_eq!(quality.table_teds_structure_p50, Some(1.0));
    assert_eq!(quality.f1_text_excluding_ignorable_sample_count, 1);
    assert_eq!(quality.f1_text_excluding_ignorable_p50, Some(1.0));
    assert_eq!(quality.table_teds_per_table_mean, Some(1.0));
    assert_eq!(quality.table_count, 1);
    assert_eq!(scored_row.formula_edit_distance_hungarian, Some(0.0));
    assert_eq!(quality.formula_edit_distance_hungarian_page_mean, Some(0.0));
    assert_eq!(quality.formula_edit_distance_hungarian_sample_count, 1);
}
