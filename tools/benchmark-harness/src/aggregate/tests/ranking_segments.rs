//! Segmented-ranking (`(output_format, mode)`-scoped) and per-fixture-row losslessness tests.

use super::support::create_test_result;
use super::*;
use crate::system_load::SystemLoad;
use crate::types::{OcrStatus, PdfMetadata, QualityMetrics};

#[test]
fn warm_in_process_results_are_reported_but_excluded_from_cold_rankings() {
    let cold = create_test_result("competitor", "pdf", OcrStatus::NotUsed, 1_000, 1_000_000.0, 10_000_000);
    let mut warm = create_test_result(
        "xberg-markdown-layout-steady-state",
        "pdf",
        OcrStatus::NotUsed,
        100,
        10_000_000.0,
        20_000_000,
    );
    warm.framework_capabilities.timing_regime = crate::types::TimingRegime::WarmInProcess;
    warm.framework_capabilities.resource_measurement_scope =
        crate::types::ResourceMeasurementScope::HarnessProcessLatencyOnly;

    let aggregated = aggregate_new_format(&[cold, warm]);

    assert!(
        aggregated
            .by_framework_mode
            .values()
            .any(|entry| entry.timing_regime == crate::types::TimingRegime::WarmInProcess)
    );
    assert!(
        aggregated
            .comparison
            .throughput_ranking
            .iter()
            .all(|entry| !entry.framework_mode.contains("steady-state"))
    );
    let steady = aggregated
        .by_framework_mode
        .values()
        .find(|entry| entry.timing_regime == crate::types::TimingRegime::WarmInProcess)
        .unwrap();
    let performance = steady.overall_performance.as_ref().unwrap();
    assert_eq!(performance.memory.sample_count, 0);
    assert_eq!(performance.cpu_seconds.sample_count, 0);
}

#[test]
fn default_capabilities_are_unknown_and_unranked() {
    let mut result = create_test_result(
        "unknown-default",
        "pdf",
        OcrStatus::NotUsed,
        100,
        1_000_000.0,
        1_000_000,
    );
    result.framework_capabilities = crate::types::FrameworkCapabilities::default();

    let aggregated = aggregate_new_format(&[result]);

    assert_eq!(
        aggregated.by_framework_mode.values().next().unwrap().timing_regime,
        crate::types::TimingRegime::Unknown
    );
    assert!(aggregated.comparison.throughput_ranking.is_empty());
    assert!(aggregated.comparison.memory_ranking.is_empty());
    assert!(aggregated.comparison.warm.is_none());
    assert!(aggregated.comparison.cold.is_none());
    assert_eq!(
        aggregated.comparison.headline_timing_regime, aggregated.comparison.headline.timing_regime,
        "the advertised headline regime must match the empty headline it describes"
    );
    assert_eq!(
        aggregated.comparison.headline_timing_regime,
        crate::types::TimingRegime::Unknown
    );
    assert_eq!(aggregated.comparison.excluded_timing_regimes.len(), 1);
}

fn ranking_keys(ranking: &[RankedFramework]) -> Vec<String> {
    ranking.iter().map(|entry| entry.framework_mode.clone()).collect()
}

#[test]
fn comparison_segments_warm_and_cold_with_cold_as_the_headline() {
    let cold_xberg = create_test_result(
        "xberg-markdown-baseline",
        "pdf",
        OcrStatus::NotUsed,
        2_000,
        500_000.0,
        10_000_000,
    );
    let mut warm_xberg = create_test_result(
        "xberg-markdown-baseline-steady-state",
        "pdf",
        OcrStatus::NotUsed,
        100,
        10_000_000.0,
        20_000_000,
    );
    warm_xberg.framework_capabilities.timing_regime = crate::types::TimingRegime::WarmInProcess;
    warm_xberg.framework_capabilities.resource_measurement_scope =
        crate::types::ResourceMeasurementScope::HarnessProcessLatencyOnly;
    let mut warm_docling = create_test_result("docling", "pdf", OcrStatus::NotUsed, 120, 8_000_000.0, 30_000_000);
    warm_docling.framework_capabilities.timing_regime = crate::types::TimingRegime::WarmInProcess;

    let aggregated = aggregate_new_format(&[cold_xberg, warm_xberg, warm_docling]);
    let comparison = &aggregated.comparison;

    assert_eq!(
        comparison.headline_timing_regime,
        crate::types::TimingRegime::ColdProcess
    );
    let warm = comparison.warm.as_ref().expect("warm table");
    assert_eq!(warm.timing_regime, crate::types::TimingRegime::WarmInProcess);
    let warm_keys = ranking_keys(&warm.throughput_ranking);
    assert!(
        warm_keys
            .iter()
            .any(|key| key.starts_with("xberg-markdown-baseline-steady-state")),
        "warm xberg must rank in the warm table: {warm_keys:?}"
    );
    assert!(
        warm_keys.iter().any(|key| key.starts_with("docling")),
        "warm docling must rank in the warm table: {warm_keys:?}"
    );

    let cold = comparison.cold.as_ref().expect("cold table");
    assert_eq!(cold.timing_regime, crate::types::TimingRegime::ColdProcess);
    assert_eq!(
        ranking_keys(&cold.throughput_ranking),
        vec!["xberg-markdown-baseline:single"]
    );
    assert_eq!(
        ranking_keys(&comparison.headline.throughput_ranking),
        ranking_keys(&cold.throughput_ranking),
        "the headline table must be the cold table"
    );
    assert_eq!(
        ranking_keys(&comparison.throughput_ranking),
        vec!["xberg-markdown-baseline:single"],
        "legacy flat fields must mirror the cold table"
    );
}

#[test]
fn cold_xberg_rows_headline_the_cold_table_beside_a_warm_docling_row() {
    let cold_xberg = create_test_result(
        "xberg-markdown-baseline",
        "pdf",
        OcrStatus::NotUsed,
        2_000,
        500_000.0,
        10_000_000,
    );
    let cold_tika = create_test_result("tika", "pdf", OcrStatus::NotUsed, 500, 2_000_000.0, 10_000_000);
    let mut warm_docling = create_test_result("docling", "pdf", OcrStatus::NotUsed, 120, 8_000_000.0, 30_000_000);
    warm_docling.framework_capabilities.timing_regime = crate::types::TimingRegime::WarmInProcess;

    let aggregated = aggregate_new_format(&[cold_xberg, cold_tika, warm_docling]);
    let comparison = &aggregated.comparison;

    assert_eq!(
        comparison.headline_timing_regime,
        crate::types::TimingRegime::ColdProcess
    );
    let cold = comparison.cold.as_ref().expect("cold table");
    let headline_keys = ranking_keys(&comparison.headline.throughput_ranking);
    assert_eq!(headline_keys, ranking_keys(&cold.throughput_ranking));
    assert!(
        headline_keys
            .iter()
            .any(|key| key.starts_with("xberg-markdown-baseline")),
        "the headline must carry the xberg rows: {headline_keys:?}"
    );
    assert!(
        !headline_keys.iter().any(|key| key.starts_with("docling")),
        "warm docling must stay out of the cold headline: {headline_keys:?}"
    );
    let warm = comparison.warm.as_ref().expect("warm table");
    assert_eq!(ranking_keys(&warm.throughput_ranking), vec!["docling:markdown:single"]);
}

#[test]
fn a_single_regime_framework_still_ranks_in_its_own_table() {
    let mut warm_only = create_test_result("docling", "pdf", OcrStatus::NotUsed, 120, 8_000_000.0, 30_000_000);
    warm_only.framework_capabilities.timing_regime = crate::types::TimingRegime::WarmInProcess;
    let warm_aggregated = aggregate_new_format(&[warm_only]);
    let warm_comparison = &warm_aggregated.comparison;

    assert_eq!(
        warm_comparison.headline_timing_regime,
        crate::types::TimingRegime::WarmInProcess
    );
    let warm = warm_comparison.warm.as_ref().expect("warm table");
    assert_eq!(warm.throughput_ranking.len(), 1);
    assert_eq!(warm.throughput_ranking[0].framework_mode, "docling:markdown:single");
    assert_eq!(warm.throughput_ranking[0].rank, 1);
    assert!(warm_comparison.cold.is_none());
    assert!(warm_comparison.throughput_ranking.is_empty());

    let cold_only = create_test_result("tika", "pdf", OcrStatus::NotUsed, 500, 2_000_000.0, 10_000_000);
    let cold_aggregated = aggregate_new_format(&[cold_only]);
    let cold_comparison = &cold_aggregated.comparison;

    assert_eq!(
        cold_comparison.headline_timing_regime,
        crate::types::TimingRegime::ColdProcess
    );
    let cold = cold_comparison.cold.as_ref().expect("cold table");
    assert_eq!(cold.throughput_ranking.len(), 1);
    assert_eq!(cold.throughput_ranking[0].framework_mode, "tika:markdown:single");
    assert_eq!(cold.throughput_ranking[0].rank, 1);
    assert!(cold_comparison.warm.is_none());
    assert_eq!(cold_comparison.throughput_ranking.len(), 1);
}

#[test]
fn mixed_regimes_are_recorded_as_excluded_instead_of_vanishing() {
    let cold = create_test_result("same-name", "pdf", OcrStatus::NotUsed, 1_000, 1_000_000.0, 10_000_000);
    let mut warm = cold.clone();
    warm.file_path = std::path::PathBuf::from("second.pdf");
    warm.framework_capabilities.timing_regime = crate::types::TimingRegime::WarmInProcess;

    let aggregated = aggregate_new_format(&[cold, warm]);

    assert!(aggregated.comparison.warm.is_none());
    assert!(aggregated.comparison.cold.is_none());
    assert_eq!(
        aggregated.comparison.headline_timing_regime,
        crate::types::TimingRegime::Unknown
    );
    assert_eq!(
        aggregated.comparison.headline.timing_regime,
        crate::types::TimingRegime::Unknown
    );
    assert_eq!(aggregated.comparison.excluded_timing_regimes.len(), 1);
    assert!(
        aggregated.comparison.excluded_timing_regimes[0]
            .reason
            .contains("Mixed")
    );
}

#[test]
fn mixed_regimes_under_one_framework_name_fail_closed_out_of_rankings() {
    let cold = create_test_result("same-name", "pdf", OcrStatus::NotUsed, 1_000, 1_000_000.0, 10_000_000);
    let mut warm = cold.clone();
    warm.file_path = std::path::PathBuf::from("second.pdf");
    warm.framework_capabilities.timing_regime = crate::types::TimingRegime::WarmInProcess;

    let aggregated = aggregate_new_format(&[cold, warm]);
    let group = aggregated.by_framework_mode.values().next().unwrap();

    assert_eq!(group.timing_regime, crate::types::TimingRegime::Mixed);
    assert!(aggregated.comparison.throughput_ranking.is_empty());
}

#[test]
fn comparison_order_is_deterministic_when_metrics_tie() {
    let docling = create_test_result("docling", "pdf", OcrStatus::NotUsed, 1_000, 1_000_000.0, 10_000_000);
    let tika = create_test_result("tika", "pdf", OcrStatus::NotUsed, 1_000, 1_000_000.0, 10_000_000);

    let forward = aggregate_new_format(&[docling.clone(), tika.clone()]);
    let reverse = aggregate_new_format(&[tika, docling]);

    assert_eq!(
        serde_json::to_value(forward.comparison).unwrap(),
        serde_json::to_value(reverse.comparison).unwrap()
    );
}

/// Defect regression: a markdown-batch framework and a plaintext-single-file framework must
/// never be pooled into one `throughput_ranking`. Markdown serialization cost and
/// batch-amortized process overhead are not comparable to plaintext-single-file numbers, so
/// each framework here is the sole (and therefore winning) member of its own
/// `(output_format, mode)` segment. Under the old pooled logic, the higher-throughput
/// framework would have won rank 1 globally and the other would have been rank 2.
#[test]
fn throughput_ranking_never_pools_across_output_format_and_mode_segments() {
    let markdown_batch = create_test_result(
        "framework-a-batch",
        "pdf",
        OcrStatus::NotUsed,
        1_000,
        5_000_000.0,
        10_000_000,
    );
    let mut plaintext_single =
        create_test_result("framework-b", "pdf", OcrStatus::NotUsed, 1_000, 1_000_000.0, 10_000_000);
    plaintext_single.output_format = OutputFormat::Plaintext;

    let aggregated = aggregate_new_format(&[markdown_batch, plaintext_single]);
    let ranking = &aggregated.comparison.throughput_ranking;
    assert_eq!(ranking.len(), 2);

    let markdown_entry = ranking
        .iter()
        .find(|r| r.framework_mode.contains("framework-a"))
        .expect("markdown-batch entry present");
    let plaintext_entry = ranking
        .iter()
        .find(|r| r.framework_mode.contains("framework-b"))
        .expect("plaintext-single entry present");

    assert_eq!(markdown_entry.rank, 1, "sole member of its segment must be rank 1");
    assert_eq!(markdown_entry.relative, 1.0);
    assert_eq!(markdown_entry.output_format, OutputFormat::Markdown);
    assert_eq!(markdown_entry.mode, "batch");

    assert_eq!(plaintext_entry.rank, 1, "sole member of its segment must be rank 1");
    assert_eq!(plaintext_entry.relative, 1.0);
    assert_eq!(plaintext_entry.output_format, OutputFormat::Plaintext);
    assert_eq!(plaintext_entry.mode, "single");
}

/// Defect regression: `deltas_vs_baseline` must be computed against each entry's own
/// `(output_format, mode)` segment baseline, not a single cross-segment winner. `seg2-*` has
/// much higher raw throughput than `seg1-*`, so under the old pooled logic `seg1-low`'s delta
/// would have been computed against `seg2-high` (throughput_delta_mbs = 5.0 - 100.0 = -95.0),
/// not its own segment's `seg1-high` (throughput_delta_mbs = 5.0 - 10.0 = -5.0).
#[test]
fn deltas_vs_baseline_use_the_segment_baseline_of_their_own_entry() {
    let seg1_high = create_test_result("seg1-high", "pdf", OcrStatus::NotUsed, 1_000, 10_000_000.0, 5_000_000);
    let seg1_low = create_test_result("seg1-low", "pdf", OcrStatus::NotUsed, 1_000, 5_000_000.0, 8_000_000);
    let mut seg2_high = create_test_result("seg2-high", "pdf", OcrStatus::NotUsed, 1_000, 100_000_000.0, 2_000_000);
    seg2_high.output_format = OutputFormat::Plaintext;
    let mut seg2_low = create_test_result("seg2-low", "pdf", OcrStatus::NotUsed, 1_000, 50_000_000.0, 3_000_000);
    seg2_low.output_format = OutputFormat::Plaintext;

    let aggregated = aggregate_new_format(&[seg1_high, seg1_low, seg2_high, seg2_low]);
    let deltas = &aggregated.comparison.deltas_vs_baseline;

    let seg1_low_key = deltas
        .keys()
        .find(|k| k.contains("seg1-low"))
        .cloned()
        .expect("seg1-low delta present");
    let seg1_delta = &deltas[&seg1_low_key];
    assert_eq!(seg1_delta.throughput_delta_mbs, -5.0);
    assert_eq!(seg1_delta.throughput_delta_percent, -50.0);
    assert_eq!(seg1_delta.memory_delta_mb, Some(3.0));
    assert_eq!(seg1_delta.memory_delta_percent, Some(60.0));

    let seg2_low_key = deltas
        .keys()
        .find(|k| k.contains("seg2-low"))
        .cloned()
        .expect("seg2-low delta present");
    let seg2_delta = &deltas[&seg2_low_key];
    assert_eq!(seg2_delta.throughput_delta_mbs, -50.0);
    assert_eq!(seg2_delta.throughput_delta_percent, -50.0);
    assert_eq!(seg2_delta.memory_delta_mb, Some(1.0));
    assert_eq!(seg2_delta.memory_delta_percent, Some(50.0));

    assert!(
        !deltas.keys().any(|k| k.contains("seg1-high")),
        "the segment baseline itself must not get a delta entry"
    );
    assert!(
        !deltas.keys().any(|k| k.contains("seg2-high")),
        "the segment baseline itself must not get a delta entry"
    );
}

/// Defect regression: `memory_ranking` (lower is better) must rank ascending independently
/// within each `(output_format, mode)` segment. `mem-b-low` has more memory than
/// `mem-a-low`'s segment, yet must still land at rank 1 in its own segment because it is the
/// smallest within `mem-b-*`.
#[test]
fn memory_ranking_segments_independently_by_output_format_and_mode() {
    let mem_a_low = create_test_result("mem-a-low", "pdf", OcrStatus::NotUsed, 1_000, 1_000_000.0, 2_000_000);
    let mem_a_high = create_test_result("mem-a-high", "pdf", OcrStatus::NotUsed, 1_000, 1_000_000.0, 9_000_000);
    let mut mem_b_low = create_test_result("mem-b-low", "pdf", OcrStatus::NotUsed, 1_000, 1_000_000.0, 5_000_000);
    mem_b_low.output_format = OutputFormat::Plaintext;
    let mut mem_b_high = create_test_result("mem-b-high", "pdf", OcrStatus::NotUsed, 1_000, 1_000_000.0, 20_000_000);
    mem_b_high.output_format = OutputFormat::Plaintext;

    let aggregated = aggregate_new_format(&[mem_a_low, mem_a_high, mem_b_low, mem_b_high]);
    let ranking = &aggregated.comparison.memory_ranking;
    assert_eq!(ranking.len(), 4);

    let find = |needle: &str| {
        ranking
            .iter()
            .find(|r| r.framework_mode.contains(needle))
            .unwrap_or_else(|| panic!("expected a ranking entry containing {needle:?}, got {ranking:?}"))
    };

    let a_low = find("mem-a-low");
    assert_eq!(a_low.rank, 1);
    assert_eq!(a_low.value, 2.0);
    assert_eq!(a_low.relative, 1.0);

    let b_low = find("mem-b-low");
    assert_eq!(
        b_low.rank, 1,
        "mem-b-low is the smallest within its own segment despite exceeding mem-a-low"
    );
    assert_eq!(b_low.value, 5.0);
    assert_eq!(b_low.relative, 1.0);

    let a_high = find("mem-a-high");
    assert_eq!(a_high.rank, 2);
    assert_eq!(a_high.value, 9.0);
    assert_eq!(a_high.relative, 4.5);

    let b_high = find("mem-b-high");
    assert_eq!(b_high.rank, 2);
    assert_eq!(b_high.value, 20.0);
    assert_eq!(b_high.relative, 4.0);
}

/// A warm row measured as harness-process latency only collects no memory samples, so
/// `build_percentiles` leaves a fabricated `0.0` p50 with `sample_count == 0`. Ranking that value
/// would put the unmeasured framework first in the ascending memory table; it must be excluded
/// and recorded, while staying in throughput and pages-per-second.
#[test]
fn warm_memory_ranking_excludes_frameworks_without_memory_samples() {
    let mut unmeasured = create_test_result(
        "warm-unmeasured",
        "pdf",
        OcrStatus::NotUsed,
        100,
        10_000_000.0,
        4_000_000,
    );
    unmeasured.framework_capabilities.timing_regime = crate::types::TimingRegime::WarmInProcess;
    unmeasured.framework_capabilities.resource_measurement_scope =
        crate::types::ResourceMeasurementScope::HarnessProcessLatencyOnly;
    let mut measured = create_test_result("warm-measured", "pdf", OcrStatus::NotUsed, 120, 8_000_000.0, 6_000_000);
    measured.framework_capabilities.timing_regime = crate::types::TimingRegime::WarmInProcess;

    let aggregated = aggregate_new_format(&[unmeasured, measured]);
    let warm = aggregated.comparison.warm.as_ref().expect("warm table");

    assert_eq!(
        ranking_keys(&warm.memory_ranking),
        vec![warm.memory_ranking[0].framework_mode.clone()],
        "only the framework with memory samples may rank"
    );
    assert!(
        warm.memory_ranking[0].framework_mode.contains("warm-measured"),
        "the measured framework must hold the only memory rank: {:?}",
        warm.memory_ranking
    );
    assert!(
        warm.throughput_ranking
            .iter()
            .any(|entry| entry.framework_mode.contains("warm-unmeasured")),
        "excluding memory must not remove the framework from throughput"
    );
    let memory_exclusion = warm
        .unranked_frameworks
        .iter()
        .find(|entry| entry.framework_mode.contains("warm-unmeasured") && entry.reason.contains("memory_ranking"))
        .expect("the memory exclusion must be recorded, not silent");
    assert!(memory_exclusion.reason.contains("memory samples"));
}

/// A successful sample with zero throughput is dropped from the `throughput` percentile
/// calculation (unchanged pre-v2.8.0 behavior), but the exclusion must now be visible via
/// `throughput_excluded_sample_count` instead of silent.
#[test]
fn zero_throughput_successful_sample_is_counted_as_excluded() {
    let zero = create_test_result("framework-x", "pdf", OcrStatus::NotUsed, 100, 0.0, 10_000_000);
    let positive = create_test_result("framework-x", "pdf", OcrStatus::NotUsed, 100, 1_000_000.0, 10_000_000);

    let percentiles = calculate_percentiles(&[&zero, &positive]);

    assert_eq!(percentiles.successful_sample_count, 2);
    assert_eq!(percentiles.throughput_excluded_sample_count, 1);
    assert!(percentiles.throughput.p50 > 0.0);
}

#[test]
fn no_throughput_exclusions_when_all_samples_are_positive() {
    let a = create_test_result("framework-x", "pdf", OcrStatus::NotUsed, 100, 1_000_000.0, 10_000_000);
    let b = create_test_result("framework-x", "pdf", OcrStatus::NotUsed, 100, 2_000_000.0, 10_000_000);

    let percentiles = calculate_percentiles(&[&a, &b]);

    assert_eq!(percentiles.throughput_excluded_sample_count, 0);
}

/// `disk_sizes` keeps only the last-seen `installation_size` per framework (documented
/// last-writer-wins behavior). When two results for the same framework disagree, the
/// conflict must now be surfaced in `metadata.disk_size_conflicts` instead of silently
/// overwritten with no trace.
#[test]
fn conflicting_installation_size_for_same_framework_is_recorded() {
    let mut first = create_test_result("framework-x", "pdf", OcrStatus::NotUsed, 100, 1_000_000.0, 10_000_000);
    first.framework_capabilities.installation_size = Some(DiskSizeInfo {
        size_bytes: 1_000,
        package_bytes: 1_000,
        system_deps_bytes: 0,
        model_bytes: 0,
        method: "binary_size".to_string(),
        description: "first measurement".to_string(),
        system_deps_detail: HashMap::new(),
    });

    let mut second = create_test_result("framework-x", "pdf", OcrStatus::NotUsed, 100, 1_000_000.0, 10_000_000);
    second.framework_capabilities.installation_size = Some(DiskSizeInfo {
        size_bytes: 2_000,
        package_bytes: 2_000,
        system_deps_bytes: 0,
        model_bytes: 0,
        method: "binary_size".to_string(),
        description: "second measurement".to_string(),
        system_deps_detail: HashMap::new(),
    });

    let aggregated = aggregate_new_format(&[first, second]);

    assert_eq!(aggregated.disk_sizes["framework-x"].size_bytes, 2_000);
    assert_eq!(aggregated.metadata.disk_size_conflicts.len(), 1);
    assert!(aggregated.metadata.disk_size_conflicts[0].contains("framework-x"));
}

#[test]
fn agreeing_installation_size_across_results_records_no_conflict() {
    let disk_size = DiskSizeInfo {
        size_bytes: 1_000,
        package_bytes: 1_000,
        system_deps_bytes: 0,
        model_bytes: 0,
        method: "binary_size".to_string(),
        description: "measurement".to_string(),
        system_deps_detail: HashMap::new(),
    };
    let mut first = create_test_result("framework-x", "pdf", OcrStatus::NotUsed, 100, 1_000_000.0, 10_000_000);
    first.framework_capabilities.installation_size = Some(disk_size.clone());
    let mut second = create_test_result("framework-x", "pdf", OcrStatus::NotUsed, 100, 1_000_000.0, 10_000_000);
    second.framework_capabilities.installation_size = Some(disk_size);

    let aggregated = aggregate_new_format(&[first, second]);

    assert!(aggregated.metadata.disk_size_conflicts.is_empty());
}

/// Every measured field on a `BenchmarkResult` must reach its `PerFixtureRow` (the row-level
/// half of B2 losslessness; see `tests/lossless_aggregation.rs` for the provenance half and
/// the full round-trip test).
#[test]
fn per_fixture_row_carries_every_measured_field_losslessly() {
    let mut result = create_test_result("framework-x", "pdf", OcrStatus::NotUsed, 100, 1_000_000.0, 10_000_000);
    result.file_size = 4_096;
    result.metrics.baseline_memory_bytes = 111;
    result.metrics.peak_memory_delta_bytes = 222;
    result.metrics.avg_cpu_percent = 42.5;
    result.metrics.cpu_seconds = 1.25;
    result.metrics.p50_memory_bytes = 300;
    result.metrics.p95_memory_bytes = 400;
    result.metrics.p99_memory_bytes = 500;
    result.extraction_duration = Some(std::time::Duration::from_millis(77));
    result.subprocess_overhead = Some(std::time::Duration::from_millis(23));
    result.cold_start_duration = Some(std::time::Duration::from_millis(555));
    result.success = false;
    result.error_message = Some("framework exploded".to_string());
    result.quality = Some(QualityMetrics {
        f1_score_text: 0.9,
        f1_score_numeric: 0.8,
        f1_score_layout: Some(0.7),
        quality_score: 0.85,
        missing_tokens: vec![("foo".to_string(), 2)],
        extra_tokens: vec![("bar".to_string(), 1)],
        correct: false,
        reading_order_score: None,
        f1_score_text_excluding_ignorable: None,
        table_teds: None,
        table_teds_structure: None,
        table_count: None,
        formula_edit_distance_hungarian: None,
        formula_count: None,
        cer: Some(0.25),
        wer: Some(0.5),
    });
    result.pdf_metadata = Some(PdfMetadata {
        has_text_layer: true,
        detection_method: "pdftotext".to_string(),
        page_count: Some(3),
        ocr_enabled: false,
        text_quality_score: Some(0.6),
    });
    result.framework_capabilities.version = "9.9.9".to_string();
    result.framework_capabilities.ocr_support = true;
    result.framework_capabilities.async_support = true;
    result.framework_capabilities.supported_extensions = vec!["pdf".to_string()];
    result.framework_capabilities.supported_output_formats = vec![OutputFormat::Markdown];
    result.framework_capabilities.batch_capability = Some(crate::types::BatchCapability {
        entry_point: crate::types::BatchEntryPoint::XbergCliExtractBatch,
        timing_scope: crate::types::BatchTimingScope::ColdEndToEndSubprocess,
        per_item_timing: true,
    });
    result.system_load = Some(SystemLoad {
        load_avg_1m: 1.0,
        load_avg_5m: 2.0,
        load_avg_15m: 3.0,
        logical_cores: 8,
        physical_cores: 4,
    });
    result.iterations = vec![crate::types::IterationResult {
        iteration: 0,
        success: Some(true),
        error_kind: Some(crate::types::ErrorKind::None),
        duration: std::time::Duration::from_millis(10),
        extraction_duration: None,
        subprocess_overhead: None,
        metrics: result.metrics.clone(),
        batch_sample_id: None,
        batch_performance_sample: None,
    }];
    result.statistics = Some(crate::types::DurationStatistics {
        mean: std::time::Duration::from_millis(100),
        median: std::time::Duration::from_millis(95),
        std_dev_ms: 5.0,
        min: std::time::Duration::from_millis(80),
        max: std::time::Duration::from_millis(150),
        p95: std::time::Duration::from_millis(140),
        p99: std::time::Duration::from_millis(148),
        sample_count: 3,
    });

    let aggregated = aggregate_new_format(&[result.clone()]);
    let row = &aggregated.per_fixture_results[0];

    assert_eq!(row.file_size, 4_096);
    assert_eq!(row.baseline_memory_bytes, 111);
    assert_eq!(row.peak_memory_delta_bytes, 222);
    assert_eq!(row.avg_cpu_percent, 42.5);
    assert_eq!(row.cpu_seconds, 1.25);
    assert_eq!(row.p50_memory_bytes, 300);
    assert_eq!(row.p95_memory_bytes, 400);
    assert_eq!(row.p99_memory_bytes, 500);
    assert_eq!(row.extraction_duration_ms, Some(77.0));
    assert_eq!(row.subprocess_overhead_ms, Some(23.0));
    assert_eq!(row.cold_start_duration_ms, Some(555.0));
    assert_eq!(row.error_message.as_deref(), Some("framework exploded"));
    let quality = row.quality.as_ref().expect("quality present");
    assert_eq!(quality.missing_tokens, vec![("foo".to_string(), 2)]);
    assert_eq!(quality.extra_tokens, vec![("bar".to_string(), 1)]);
    assert_eq!(row.cer, Some(0.25));
    assert_eq!(row.wer, Some(0.5));
    let pdf_metadata = row.pdf_metadata.as_ref().expect("pdf_metadata present");
    assert_eq!(pdf_metadata.text_quality_score, Some(0.6));
    assert_eq!(pdf_metadata.page_count, Some(3));
    assert_eq!(row.framework_capabilities.version, "9.9.9");
    assert!(row.framework_capabilities.batch_capability.is_some());
    let system_load = row.system_load.expect("system_load present");
    assert_eq!(system_load.load_avg_1m, 1.0);
    assert_eq!(system_load.logical_cores, 8);
    assert_eq!(row.iterations.len(), 1);
    assert_eq!(row.statistics.as_ref().expect("statistics present").sample_count, 3);
}

#[test]
fn performance_rankings_compare_frameworks_on_shared_file_types_only() {
    let results = [
        create_test_result("framework-a", "pdf", OcrStatus::NotUsed, 1_000, 1_000_000.0, 10_000_000),
        create_test_result("framework-a", "txt", OcrStatus::NotUsed, 10, 100_000_000.0, 1_000_000),
        create_test_result("framework-b", "pdf", OcrStatus::NotUsed, 500, 2_000_000.0, 20_000_000),
    ];

    let comparison = aggregate_new_format(&results).comparison;

    let throughput: Vec<(&str, f64, usize, f64)> = comparison
        .throughput_ranking
        .iter()
        .map(|entry| {
            (
                entry.framework_mode.as_str(),
                entry.value,
                entry.sample_count,
                entry.success_rate_percent,
            )
        })
        .collect();
    assert_eq!(
        throughput,
        vec![
            ("framework-b:markdown:single", 2.0, 1, 100.0),
            ("framework-a:markdown:single", 1.0, 1, 100.0),
        ]
    );
    assert_eq!(
        comparison.memory_ranking[0].framework_mode,
        "framework-a:markdown:single"
    );
    assert_eq!(comparison.memory_ranking[0].value, 10.0);
}

#[test]
fn a_framework_succeeding_on_one_of_ten_documents_is_unranked_for_performance() {
    let mut results = vec![create_test_result(
        "framework-complete",
        "pdf",
        OcrStatus::NotUsed,
        1_000,
        1_000_000.0,
        10_000_000,
    )];
    for index in 0..10 {
        let mut result = create_test_result(
            "framework-survivor",
            "pdf",
            OcrStatus::NotUsed,
            10,
            100_000_000.0,
            1_000_000,
        );
        if index > 0 {
            result.success = false;
            result.error_kind = crate::types::ErrorKind::FrameworkError;
        }
        results.push(result);
    }

    let comparison = aggregate_new_format(&results).comparison;

    for ranking in [
        &comparison.throughput_ranking,
        &comparison.memory_ranking,
        &comparison.cpu_seconds_ranking,
    ] {
        assert_eq!(ranking_keys(ranking), vec!["framework-complete:markdown:single"]);
    }
    assert!(comparison.deltas_vs_baseline.is_empty());
    assert_eq!(comparison.unranked_frameworks.len(), 1);
    assert_eq!(
        comparison.unranked_frameworks[0].framework_mode,
        "framework-survivor:markdown:single"
    );
    assert_eq!(
        comparison.unranked_frameworks[0].reason,
        "succeeded on 1 of 10 accountable sample(s) of the shared corpus [pdf] (10.0%), below the 80% minimum; \
         excluded from throughput_ranking, memory_ranking, cpu_seconds_ranking, pages_per_sec_ranking, and \
         pareto_frontier"
    );
}

const EXCLUDED_FROM_PERFORMANCE: &str = "excluded from throughput_ranking, memory_ranking, cpu_seconds_ranking, \
     pages_per_sec_ranking, and pareto_frontier";

/// One row of a native batch: only the anchor owns the process sample, which describes every row.
fn batch_row(file_ext: &str, anchor: bool) -> BenchmarkResult {
    let mut result = create_test_result(
        "framework-a-batch",
        file_ext,
        OcrStatus::NotUsed,
        1_000,
        4_000_000.0,
        10_000_000,
    );
    result.framework_capabilities.batch_sample_id = Some("batch-1".to_string());
    result.framework_capabilities.batch_performance_sample = Some(anchor);
    result
}

fn ranked_values(ranking: &[RankedFramework]) -> Vec<(&str, f64)> {
    ranking
        .iter()
        .map(|entry| (entry.framework_mode.as_str(), entry.value))
        .collect()
}

fn unranked_reasons(comparison: &ComparisonData) -> Vec<(&str, &str)> {
    comparison
        .unranked_frameworks
        .iter()
        .map(|entry| (entry.framework_mode.as_str(), entry.reason.as_str()))
        .collect()
}

#[test]
fn a_batch_that_attempted_more_than_the_shared_corpus_is_unranked_for_performance() {
    let results = [
        batch_row("docx", true),
        batch_row("pdf", false),
        create_test_result(
            "framework-b-batch",
            "pdf",
            OcrStatus::NotUsed,
            500,
            2_000_000.0,
            20_000_000,
        ),
    ];

    let comparison = aggregate_new_format(&results).comparison;

    for ranking in [
        &comparison.throughput_ranking,
        &comparison.memory_ranking,
        &comparison.cpu_seconds_ranking,
    ] {
        assert_eq!(ranking_keys(ranking), vec!["framework-b:markdown:batch"]);
    }
    let expected = format!(
        "batch measurements cover the whole run and cannot be split by file type: attempted [docx, pdf], \
         shared corpus [pdf]; {EXCLUDED_FROM_PERFORMANCE}"
    );
    assert_eq!(
        unranked_reasons(&comparison),
        vec![("framework-a:markdown:batch", expected.as_str())]
    );
}

/// The anchor is the `txt` row, so the `pdf` bucket has no process sample of its own.
#[test]
fn a_batch_over_exactly_the_shared_corpus_is_ranked_on_its_overall_figures() {
    let results = [
        batch_row("txt", true),
        batch_row("pdf", false),
        create_test_result("framework-b", "pdf", OcrStatus::NotUsed, 500, 2_000_000.0, 20_000_000),
        create_test_result("framework-b", "txt", OcrStatus::NotUsed, 500, 2_000_000.0, 20_000_000),
    ];

    let comparison = aggregate_new_format(&results).comparison;

    assert_eq!(
        ranked_values(&comparison.throughput_ranking),
        vec![
            ("framework-a:markdown:batch", 4.0),
            ("framework-b:markdown:single", 2.0),
        ]
    );
    assert_eq!(
        ranked_values(&comparison.memory_ranking),
        vec![
            ("framework-a:markdown:batch", 10.0),
            ("framework-b:markdown:single", 20.0),
        ]
    );
    assert!(comparison.unranked_frameworks.is_empty());
}

#[test]
fn a_narrower_single_file_framework_does_not_remove_a_batch_from_its_segment() {
    let results = [
        batch_row("docx", true),
        batch_row("pdf", false),
        create_test_result("framework-b", "pdf", OcrStatus::NotUsed, 500, 2_000_000.0, 20_000_000),
    ];

    let comparison = aggregate_new_format(&results).comparison;

    assert_eq!(
        ranked_values(&comparison.throughput_ranking),
        vec![
            ("framework-a:markdown:batch", 4.0),
            ("framework-b:markdown:single", 2.0),
        ]
    );
    assert!(comparison.unranked_frameworks.is_empty());
}

#[test]
fn deltas_omit_memory_that_was_not_measured() {
    let baseline = create_test_result("framework-a", "pdf", OcrStatus::NotUsed, 1_000, 10_000_000.0, 5_000_000);
    let mut unmeasured = create_test_result("framework-b", "pdf", OcrStatus::NotUsed, 1_000, 5_000_000.0, 0);
    unmeasured.framework_capabilities.resource_measurement_scope =
        crate::types::ResourceMeasurementScope::HarnessProcessLatencyOnly;

    let comparison = aggregate_new_format(&[baseline, unmeasured]).comparison;

    let delta = &comparison.deltas_vs_baseline["framework-b:markdown:single"];
    assert_eq!(delta.throughput_delta_percent, -50.0);
    assert_eq!(delta.memory_delta_mb, None);
    assert_eq!(delta.memory_delta_percent, None);
}

#[test]
fn a_framework_that_fails_a_whole_shared_file_type_is_unranked_for_performance() {
    let row = |framework: &str, file_ext: &str| {
        create_test_result(framework, file_ext, OcrStatus::NotUsed, 1_000, 1_000_000.0, 10_000_000)
    };
    let mut results: Vec<BenchmarkResult> = (0..9).map(|_| row("framework-a", "pdf")).collect();
    let mut failure = row("framework-a", "txt");
    failure.success = false;
    failure.error_kind = crate::types::ErrorKind::FrameworkError;
    results.push(failure);
    results.push(row("framework-b", "pdf"));
    results.push(row("framework-b", "txt"));

    let comparison = aggregate_new_format(&results).comparison;

    for ranking in [
        &comparison.throughput_ranking,
        &comparison.memory_ranking,
        &comparison.cpu_seconds_ranking,
    ] {
        assert_eq!(ranking_keys(ranking), vec!["framework-b:markdown:single"]);
    }
    let expected = format!("no successful sample in shared file type(s) [txt]; {EXCLUDED_FROM_PERFORMANCE}");
    assert_eq!(
        unranked_reasons(&comparison),
        vec![("framework-a:markdown:single", expected.as_str())]
    );
}

#[test]
fn a_metric_missing_from_a_shared_file_type_omits_that_ranking_row() {
    let row = |framework: &str, file_ext: &str| {
        create_test_result(framework, file_ext, OcrStatus::NotUsed, 1_000, 1_000_000.0, 10_000_000)
    };
    let mut unmeasured = row("framework-a", "txt");
    unmeasured.metrics.throughput_bytes_per_sec = 0.0;
    unmeasured.metrics.cpu_seconds = 0.0;
    let results = [
        row("framework-a", "pdf"),
        unmeasured,
        row("framework-b", "pdf"),
        row("framework-b", "txt"),
    ];

    let comparison = aggregate_new_format(&results).comparison;

    assert_eq!(
        ranked_values(&comparison.throughput_ranking),
        vec![("framework-b:markdown:single", 1.0)]
    );
    assert_eq!(
        ranked_values(&comparison.cpu_seconds_ranking),
        vec![("framework-b:markdown:single", 50.0)]
    );
    assert_eq!(comparison.memory_ranking.len(), 2);
    assert!(comparison.deltas_vs_baseline.is_empty());
    assert_eq!(
        unranked_reasons(&comparison),
        vec![
            (
                "framework-a:markdown:single",
                "at least one shared file type has no CPU-seconds sample above 0.0 (below monitoring resolution, \
                 not a real measurement); excluded from cpu_seconds_ranking"
            ),
            (
                "framework-a:markdown:single",
                "no measured throughput in at least one shared file type; excluded from throughput_ranking and \
                 deltas_vs_baseline"
            ),
        ]
    );
}
