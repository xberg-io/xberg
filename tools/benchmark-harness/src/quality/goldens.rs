//! The Rust OmniDocBench ports against values OmniDocBench's own evaluator computed.
//!
//! `scripts/omnidocbench_goldens.py` runs the upstream evaluator at the pinned revision on the
//! synthetic cases of `scripts/data/omnidocbench-golden-cases.json` and writes
//! `scripts/data/omnidocbench-goldens.json`; see that script for the command.

use std::path::Path;

use serde::Deserialize;

use super::html_tables::tables_in_output;
use super::latex_text::{normalized_formula, normalized_text};
use super::table_normalize::normalized_html_table;
use super::teds::{score_tables, teds};

const EPS: f64 = 1e-9;

#[derive(Deserialize)]
struct Goldens {
    evaluator_revision: String,
    teds: Vec<TedsCase>,
    normalized_html_table: Vec<StringCase>,
    normalized_text: Vec<StringCase>,
    normalized_formula: Vec<StringCase>,
    tables_in_output: Vec<OutputTablesCase>,
    page_tables: Vec<PageCase>,
}

#[derive(Deserialize)]
struct TedsCase {
    name: String,
    pred: String,
    gt: String,
    teds: f64,
    teds_structure: f64,
}

#[derive(Deserialize)]
struct StringCase {
    input: String,
    expected: String,
}

#[derive(Deserialize)]
struct OutputTablesCase {
    markdown: String,
    expected: Vec<String>,
}

#[derive(Deserialize)]
struct PageCase {
    name: String,
    pred: Vec<String>,
    gt: Vec<String>,
    teds: Option<f64>,
    teds_structure: Option<f64>,
    table_count: usize,
}

fn goldens() -> Goldens {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/data");
    let path = data.join("omnidocbench-goldens.json");
    let json = std::fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "{} is missing ({error}); generate it with scripts/omnidocbench_goldens.py",
            path.display()
        )
    });
    let goldens: Goldens = serde_json::from_str(&json).expect("valid goldens");
    let upstream: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(data.join("omnidocbench-upstream.json")).expect("upstream pins"))
            .expect("valid upstream pins");
    assert_eq!(
        Some(goldens.evaluator_revision.as_str()),
        upstream["sources"]["omnidocbench-v1"]["evaluator_revision"].as_str(),
        "goldens were generated at another evaluator revision"
    );
    goldens
}

fn assert_close(actual: f64, expected: f64, case: &str) {
    assert!(
        (actual - expected).abs() < EPS,
        "{case}: expected {expected}, got {actual}"
    );
}

#[test]
fn teds_matches_upstream() {
    let cases = goldens().teds;
    assert!(cases.len() >= 10, "only {} TEDS cases", cases.len());
    for case in &cases {
        assert_close(teds(&case.pred, &case.gt, false), case.teds, &case.name);
        assert_close(
            teds(&case.pred, &case.gt, true),
            case.teds_structure,
            &format!("{} (TEDS-S)", case.name),
        );
    }
}

#[test]
fn page_table_scores_match_upstream() {
    let cases = goldens().page_tables;
    assert!(!cases.is_empty());
    for case in &cases {
        let scores = score_tables(&case.pred, &case.gt);
        assert_eq!(
            scores.map(|s| s.table_count).unwrap_or(0),
            case.table_count,
            "{}",
            case.name
        );
        match (scores, case.teds, case.teds_structure) {
            (Some(scores), Some(teds), Some(structure)) => {
                assert_close(scores.teds, teds, &case.name);
                assert_close(scores.teds_structure, structure, &case.name);
            }
            (None, None, None) => {}
            (scores, teds, _) => panic!("{}: expected {teds:?}, got {scores:?}", case.name),
        }
    }
}

fn assert_strings(cases: &[StringCase], port: impl Fn(&str) -> String, what: &str) {
    assert!(!cases.is_empty(), "no {what} cases");
    for case in cases {
        assert_eq!(port(&case.input), case.expected, "{what} of {:?}", case.input);
    }
}

#[test]
fn normalized_html_table_matches_upstream() {
    assert_strings(
        &goldens().normalized_html_table,
        normalized_html_table,
        "normalized_html_table",
    );
}

#[test]
fn normalized_text_matches_upstream() {
    assert_strings(&goldens().normalized_text, normalized_text, "normalized_text");
}

#[test]
fn normalized_formula_matches_upstream() {
    assert_strings(&goldens().normalized_formula, normalized_formula, "normalized_formula");
}

#[test]
fn tables_in_output_match_upstream() {
    let cases = goldens().tables_in_output;
    assert!(!cases.is_empty());
    for case in &cases {
        let mut tables = tables_in_output(&case.markdown);
        tables.sort();
        assert_eq!(tables, case.expected, "tables of {:?}", case.markdown);
    }
}
