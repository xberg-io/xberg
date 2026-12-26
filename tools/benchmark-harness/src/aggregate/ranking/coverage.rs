//! Which part of a ranking's corpus each framework was measured on, and the metrics taken over it.

use super::super::percentiles::weighted_avg;
use super::super::types::{FrameworkModeAggregation, ParetoPoint, Percentiles, PerformancePercentiles};
use super::{accountable_sample_count, coverage_adjusted_quality};
use crate::types::OutputFormat;
use std::collections::BTreeSet;

/// Minimum share of its accountable shared-corpus samples a framework must succeed on to enter the
/// throughput, memory, CPU-seconds and pages/sec rankings, `deltas_vs_baseline` and the Pareto
/// frontier. Those metrics are measured on successes only, so below this a framework would be
/// ranked on whichever documents it happened to survive.
const MIN_RANKING_SUCCESS_RATE_PERCENT: f64 = 80.0;

/// How much of a ranking's corpus one framework was measured on.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Coverage {
    pub(super) successful: usize,
    pub(super) accountable: usize,
}

impl Coverage {
    pub(super) fn success_rate_percent(self) -> f64 {
        if self.accountable == 0 {
            return 0.0;
        }
        self.successful as f64 * 100.0 / self.accountable as f64
    }
}

const EXCLUDED_FROM: &str = "excluded from throughput_ranking, memory_ranking, \
     cpu_seconds_ranking, pages_per_sec_ranking, and pareto_frontier";

/// The file types a framework has at least one accountable sample in.
pub(super) fn attempted_file_types(agg: &FrameworkModeAggregation) -> BTreeSet<&str> {
    agg.by_file_type
        .iter()
        .filter(|(_, ft)| {
            [&ft.no_ocr, &ft.with_ocr, &ft.unknown_ocr]
                .into_iter()
                .flatten()
                .any(|perf| accountable_sample_count(perf) > 0)
        })
        .map(|(file_type, _)| file_type.as_str())
        .collect()
}

/// A native batch is measured once, and that sample sits in whichever bucket its first successful
/// file fell in, so its process metrics exist only for the run as a whole.
fn is_batch(agg: &FrameworkModeAggregation) -> bool {
    agg.mode == "batch"
}

/// The non-empty OCR buckets of one framework over `file_types`.
fn corpus_buckets<'a>(
    agg: &'a FrameworkModeAggregation,
    file_types: &'a [String],
) -> impl Iterator<Item = &'a PerformancePercentiles> {
    file_types
        .iter()
        .filter_map(move |file_type| agg.by_file_type.get(file_type))
        .flat_map(|ft| [&ft.no_ocr, &ft.with_ocr, &ft.unknown_ocr].into_iter().flatten())
        .filter(|perf| accountable_sample_count(perf) > 0)
}

pub(super) fn corpus_coverage(agg: &FrameworkModeAggregation, file_types: &[String]) -> Coverage {
    corpus_buckets(agg, file_types).fold(Coverage::default(), |total, perf| Coverage {
        successful: total.successful + perf.successful_sample_count,
        accountable: total.accountable + accountable_sample_count(perf),
    })
}

/// Mean of a per-bucket metric over `file_types`, weighted by each bucket's accountable samples so
/// that a framework's own failures do not shift the weight towards the documents it survived.
/// `None` when no bucket measured the metric.
pub(super) fn corpus_mean(
    agg: &FrameworkModeAggregation,
    file_types: &[String],
    metric: impl Fn(&PerformancePercentiles) -> Option<f64>,
) -> Option<f64> {
    let contributions: Vec<(f64, usize)> = corpus_buckets(agg, file_types)
        .filter_map(|perf| metric(perf).map(|value| (value, accountable_sample_count(perf))))
        .collect();
    let mean = weighted_avg(&contributions);
    mean.is_finite().then_some(mean)
}

pub(super) fn measured(percentiles: &Percentiles) -> Option<f64> {
    (percentiles.sample_count > 0).then_some(percentiles.p50)
}

/// A throughput, memory or CPU-seconds ranking value. A batch is read from its overall figures;
/// otherwise every shared file type must have measured the metric, because a mean that silently
/// drops one is taken over a different corpus than the other frameworks'.
pub(super) fn process_metric(
    agg: &FrameworkModeAggregation,
    file_types: &[String],
    metric: impl Fn(&PerformancePercentiles) -> Option<f64>,
) -> Option<f64> {
    if is_batch(agg) {
        return agg.overall_performance.as_ref().and_then(metric);
    }
    let every_type_measured = file_types
        .iter()
        .all(|file_type| corpus_buckets(agg, std::slice::from_ref(file_type)).any(|perf| metric(perf).is_some()));
    every_type_measured
        .then(|| corpus_mean(agg, file_types, metric))
        .flatten()
}

/// The pages/sec ranking value. Only paginated file types have one, so the others are not required.
pub(super) fn pages_per_sec(agg: &FrameworkModeAggregation, file_types: &[String]) -> Option<f64> {
    let metric = |perf: &PerformancePercentiles| perf.pages_per_sec.as_ref().and_then(measured);
    if is_batch(agg) {
        return agg.overall_performance.as_ref().and_then(metric);
    }
    corpus_mean(agg, file_types, metric)
}

/// Why a framework with timing samples still cannot enter the performance rankings, if it cannot.
pub(super) fn performance_exclusion_reason(
    agg: &FrameworkModeAggregation,
    file_types: &[String],
    coverage: Coverage,
) -> Option<String> {
    if file_types.is_empty() {
        return Some(format!(
            "no file type is shared by every framework of this output format and mode; {EXCLUDED_FROM}"
        ));
    }
    let shared = file_types.join(", ");
    let attempted = attempted_file_types(agg);
    if is_batch(agg) && !attempted.iter().copied().eq(file_types.iter().map(String::as_str)) {
        return Some(format!(
            "batch measurements cover the whole run and cannot be split by file type: attempted [{}], \
             shared corpus [{shared}]; {EXCLUDED_FROM}",
            attempted.into_iter().collect::<Vec<_>>().join(", "),
        ));
    }
    let rate = coverage.success_rate_percent();
    if rate < MIN_RANKING_SUCCESS_RATE_PERCENT {
        return Some(format!(
            "succeeded on {} of {} accountable sample(s) of the shared corpus [{shared}] ({rate:.1}%), below the \
             {MIN_RANKING_SUCCESS_RATE_PERCENT}% minimum; {EXCLUDED_FROM}",
            coverage.successful, coverage.accountable,
        ));
    }
    let failed: Vec<&str> = file_types
        .iter()
        .filter(|file_type| corpus_coverage(agg, std::slice::from_ref(*file_type)).successful == 0)
        .map(String::as_str)
        .collect();
    (!failed.is_empty()).then(|| {
        format!(
            "no successful sample in shared file type(s) [{}]; {EXCLUDED_FROM}",
            failed.join(", ")
        )
    })
}

/// The Pareto candidate for one markdown framework, scored on the shared corpus. A bucket that
/// failed entirely contributes an SF1 of 0.0, as in the PDF quality rankings; a bucket whose
/// successes were never scored is left out of the SF1 mean.
pub(super) fn pareto_candidate(
    key: &str,
    agg: &FrameworkModeAggregation,
    file_types: &[String],
) -> Option<ParetoPoint> {
    if agg.output_format != OutputFormat::Markdown {
        return None;
    }
    let has_layout_score =
        corpus_buckets(agg, file_types).any(|perf| perf.quality.as_ref().is_some_and(|q| q.f1_layout_p50.is_some()));
    if !has_layout_score {
        return None;
    }
    let sf1 = corpus_mean(agg, file_types, |perf| match &perf.quality {
        Some(quality) => quality
            .f1_layout_p50
            .map(|value| coverage_adjusted_quality(value, perf)),
        None => (perf.successful_sample_count == 0).then_some(0.0),
    })?;
    Some(ParetoPoint {
        framework_mode: key.to_string(),
        pages_per_sec: pages_per_sec(agg, file_types)?,
        sf1,
        peak_memory_mb: process_metric(agg, file_types, |perf| measured(&perf.memory))?,
    })
}
