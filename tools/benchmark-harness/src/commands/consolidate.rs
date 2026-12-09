//! `consolidate`: merges per-framework `results.json`/`provenance.json` directories into one
//! ranked `aggregated.json`.

use benchmark_harness::{Result, load_run_provenance, load_run_results};
use std::collections::HashSet;
use std::path::PathBuf;

fn print_framework_summaries(aggregated: &benchmark_harness::NewConsolidatedResults) {
    for agg in aggregated.by_framework_mode.values() {
        if let Some(cs) = &agg.cold_start {
            tracing::info!(
                framework = %agg.framework,
                mode = %agg.mode,
                file_type_count = agg.by_file_type.len(),
                cold_start_p50_ms = cs.p50_ms,
                "framework summary"
            );
        } else {
            tracing::info!(
                framework = %agg.framework,
                mode = %agg.mode,
                file_type_count = agg.by_file_type.len(),
                "framework summary"
            );
        }
    }
}

/// Report which regime the published comparison covers and how many rows each table holds.
///
/// `aggregated.json` carries `comparison.headline` (cold-first) plus the explicit `warm` and
/// `cold` tables; this summary is the CLI view of the same selection so a run log names the
/// headline regime instead of leaving a reader to infer it. ~keep
fn print_comparison_summary(aggregated: &benchmark_harness::NewConsolidatedResults) {
    let comparison = &aggregated.comparison;
    println!(
        "Comparison headline: {:?} ({} ranked framework(s))",
        comparison.headline_timing_regime,
        comparison.headline_table().throughput_ranking.len()
    );
    match comparison.warm.as_ref() {
        Some(warm) => println!("  Warm table: {} ranked framework(s)", warm.throughput_ranking.len()),
        None => println!("  Warm table: none in this run"),
    }
    match comparison.cold.as_ref() {
        Some(cold) => println!("  Cold table: {} ranked framework(s)", cold.throughput_ranking.len()),
        None => println!("  Cold table: none in this run"),
    }
    for excluded in &comparison.excluded_timing_regimes {
        println!(
            "  Excluded from both tables: {} ({})",
            excluded.framework_mode, excluded.reason
        );
    }
}

/// Embed an OmniDocBench official report whose frameworks all appear in the consolidated results.
fn attach_omnidocbench_official(
    aggregated: &mut benchmark_harness::NewConsolidatedResults,
    results: &[benchmark_harness::BenchmarkResult],
    path: &std::path::Path,
) -> Result<()> {
    let report = benchmark_harness::omnidocbench_official::load_official_report(path)?;
    let frameworks: HashSet<&str> = results.iter().map(|result| result.framework.as_str()).collect();
    let unknown: Vec<&str> = report
        .frameworks
        .keys()
        .map(String::as_str)
        .filter(|framework| !frameworks.contains(framework))
        .collect();
    if !unknown.is_empty() {
        return Err(benchmark_harness::Error::Benchmark(format!(
            "{} scores frameworks absent from the consolidated results: {}",
            path.display(),
            unknown.join(", ")
        )));
    }
    aggregated.omnidocbench_official = Some(report);
    Ok(())
}

pub(crate) fn execute(inputs: Vec<PathBuf>, output: PathBuf, omnidocbench_official: Option<PathBuf>) -> Result<()> {
    if inputs.is_empty() {
        return Err(benchmark_harness::Error::Benchmark(
            "No input directories specified".to_string(),
        ));
    }

    println!("Loading benchmark results from {} directory(ies)...", inputs.len());

    let mut all_results = Vec::new();
    let mut all_provenance = Vec::new();
    for input in &inputs {
        if !input.is_dir() {
            return Err(benchmark_harness::Error::Benchmark(format!(
                "Input path is not a directory: {}",
                input.display()
            )));
        }
        println!("  Loading from: {}", input.display());
        let run_results = load_run_results(input)?;
        println!("    Loaded {} results", run_results.len());
        all_results.extend(run_results);
        all_provenance.extend(load_run_provenance(input)?);
    }

    println!("\nAggregating {} results...", all_results.len());
    let mut aggregated = benchmark_harness::aggregate_new_format(&all_results);
    aggregated.run_provenance = all_provenance;
    benchmark_harness::aggregate::apply_pinned_cohort_comparison(&mut aggregated)?;
    if let Some(path) = &omnidocbench_official {
        attach_omnidocbench_official(&mut aggregated, &all_results, path)?;
    }
    println!(
        "  Aggregated {} frameworks across {} file types",
        aggregated.by_framework_mode.len(),
        aggregated
            .by_framework_mode
            .values()
            .flat_map(|fm| fm.by_file_type.keys())
            .collect::<HashSet<_>>()
            .len()
    );

    print_framework_summaries(&aggregated);
    print_comparison_summary(&aggregated);

    std::fs::create_dir_all(&output).map_err(benchmark_harness::Error::Io)?;

    let output_file = output.join("aggregated.json");
    let json = serde_json::to_string_pretty(&aggregated)
        .map_err(|e| benchmark_harness::Error::Benchmark(format!("Failed to serialize results: {}", e)))?;
    std::fs::write(&output_file, json).map_err(benchmark_harness::Error::Io)?;
    println!("\nResults written to: {}", output_file.display());

    Ok(())
}
