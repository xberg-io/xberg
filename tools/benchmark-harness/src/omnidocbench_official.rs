//! Results of OmniDocBench's official evaluator, imported into the aggregate report.
//!
//! `omnidocbench_official/runner.py` runs the evaluator (github.com/opendatalab/OmniDocBench at the
//! pinned revision) on the outputs a harness run saved with `--save-extractions`, and writes
//! `omnidocbench-official.json` in this shape. `consolidate --omnidocbench-official <file>` embeds it
//! as `NewConsolidatedResults::omnidocbench_official`, keyed per framework. Edit distances are lower
//! is better; TEDS is higher is better. A metric the evaluator reported as `NaN` (no sample) is
//! `None`, never 0.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// Version of the `omnidocbench-official.json` layout this crate reads.
pub const OFFICIAL_SCHEMA_VERSION: u32 = 1;

/// One evaluation of a frozen OmniDocBench selection, for every framework scored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OmniDocBenchOfficialReport {
    pub schema_version: u32,
    /// The OmniDocBench evaluator commit that produced the scores.
    pub evaluator_revision: String,
    /// The selection lock's name, and the cohorts of it that were scored.
    pub selection: String,
    pub cohorts: Vec<String>,
    pub frameworks: BTreeMap<String, OmniDocBenchOfficialFramework>,
}

/// The evaluator's aggregate and per-page results for one framework.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OmniDocBenchOfficialFramework {
    /// Text block `Edit_dist`, mean of the per-page values (`ALL_page_avg`).
    pub omnidocbench_official_text_edit: Option<f64>,
    /// Text block `Edit_dist` over all samples pooled (`edit_whole`).
    pub omnidocbench_official_text_edit_whole: Option<f64>,
    /// Display formula `Edit_dist` (`ALL_page_avg`); CDM is not run.
    pub omnidocbench_official_formula_edit: Option<f64>,
    pub omnidocbench_official_formula_edit_whole: Option<f64>,
    /// Table TEDS and TEDS-S over all ground-truth tables.
    pub omnidocbench_official_table_teds: Option<f64>,
    pub omnidocbench_official_table_teds_structure: Option<f64>,
    /// Table `Edit_dist` (`ALL_page_avg`).
    pub omnidocbench_official_table_edit: Option<f64>,
    /// Reading order `Edit_dist` (`ALL_page_avg`).
    pub omnidocbench_official_reading_order_edit: Option<f64>,
    /// Pages scored, pages whose prediction was empty, and pages whose extraction failed (scored
    /// with an empty prediction, as the evaluator scores a missing one).
    pub pages: usize,
    pub empty_predictions: usize,
    pub failed_extractions: usize,
    /// Per-page results keyed by fixture id.
    pub per_page: BTreeMap<String, OmniDocBenchOfficialPage>,
}

/// The evaluator's results for one page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OmniDocBenchOfficialPage {
    pub text_edit: Option<f64>,
    pub formula_edit: Option<f64>,
    pub table_edit: Option<f64>,
    pub reading_order_edit: Option<f64>,
    /// TEDS and TEDS-S of each ground-truth table on the page, in ground-truth order.
    pub table_teds: Vec<f64>,
    pub table_teds_structure: Vec<f64>,
}

/// Read and check an `omnidocbench-official.json` file.
pub fn load_official_report(path: &Path) -> Result<OmniDocBenchOfficialReport> {
    let json = std::fs::read_to_string(path)
        .map_err(|error| Error::Benchmark(format!("cannot read {}: {error}", path.display())))?;
    parse_official_report(&json).map_err(|error| Error::Benchmark(format!("{}: {error}", path.display())))
}

/// Parse and check the report: known schema version, finite scores in range, consistent counts.
pub fn parse_official_report(json: &str) -> std::result::Result<OmniDocBenchOfficialReport, String> {
    let report: OmniDocBenchOfficialReport = serde_json::from_str(json).map_err(|error| error.to_string())?;
    if report.schema_version != OFFICIAL_SCHEMA_VERSION {
        return Err(format!(
            "unsupported schema_version {}, expected {OFFICIAL_SCHEMA_VERSION}",
            report.schema_version
        ));
    }
    if report.frameworks.is_empty() {
        return Err("no framework was scored".to_string());
    }
    for (name, framework) in &report.frameworks {
        let edits = [
            framework.omnidocbench_official_text_edit,
            framework.omnidocbench_official_text_edit_whole,
            framework.omnidocbench_official_formula_edit,
            framework.omnidocbench_official_formula_edit_whole,
            framework.omnidocbench_official_table_edit,
            framework.omnidocbench_official_reading_order_edit,
        ];
        // Normalized edit distances lie in 0..=1; TEDS is at most 1 and upstream does not clamp it
        // below, so only finiteness is required there. ~keep
        let teds = [
            framework.omnidocbench_official_table_teds,
            framework.omnidocbench_official_table_teds_structure,
        ];
        if edits.into_iter().flatten().any(|edit| !(0.0..=1.0).contains(&edit))
            || teds
                .into_iter()
                .flatten()
                .any(|score| !score.is_finite() || score > 1.0)
        {
            return Err(format!("{name}: a score is out of range"));
        }
        if framework.per_page.len() != framework.pages
            || framework.empty_predictions > framework.pages
            || framework.failed_extractions > framework.empty_predictions
        {
            return Err(format!("{name}: page counts are inconsistent"));
        }
    }
    Ok(report)
}

#[cfg(test)]
#[path = "omnidocbench_official/tests.rs"]
mod tests;
