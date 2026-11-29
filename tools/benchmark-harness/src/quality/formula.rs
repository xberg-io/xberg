//! Display-formula edit distance, OmniDocBench's formula `Edit_dist` without CDM.
//!
//! Reference: github.com/opendatalab/OmniDocBench commit baf13e5a009cb3bc7400ab7891b6a05d7fd330b7.
//! Formulas are normalized with `normalized_formula` ([`normalized_formula`]); ground truth and
//! prediction are paired by `_build_display_formula_hungarian_candidate` in
//! `src/dataset/end2end_dataset.py` (a square assignment in which a ground-truth formula may stay
//! unmatched at cost 1); the page score is `Edit_dist`'s per-page value in `src/metrics/cal_metric.py`:
//! the summed character Levenshtein distances over the summed longer lengths, an unmatched
//! ground-truth formula counting its whole length.
//!
//! Upstream scores several matching candidates (quick match, Hungarian, order-preserving DP, split
//! variants) and keeps the cheapest; this is the Hungarian candidate alone, so a page can score
//! worse here than upstream. CDM is left out: it renders both formulas to images.

use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;

use super::latex_text::normalized_formula;

/// Upstream's `display_reg`: every `$$..$$`, `\[..\]`, `$..$` and `\(..\)` is a formula candidate.
static DISPLAY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)\$\$(.*?)\$\$|\\\[(.*?)\\\]|\$(.*?)\$|\\\((.*?)\\\)").expect("invalid display formula regex")
});

/// Formula score of one fixture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FormulaScore {
    /// Page-level normalized edit distance (0 is perfect, 1 is everything wrong).
    pub edit_distance: f64,
    /// Ground-truth formulas scored.
    pub formula_count: usize,
}

#[derive(Deserialize)]
struct FormulasSidecar {
    formulas: Vec<String>,
}

/// The formulas of a `formulas_json` ground-truth file (`{"formulas": ["latex", ...]}`).
pub fn parse_formulas_sidecar(json: &str) -> Result<Vec<String>, serde_json::Error> {
    serde_json::from_str::<FormulasSidecar>(json).map(|sidecar| sidecar.formulas)
}

/// Formula candidates in a framework's output, HTML tables excluded as upstream removes them first.
pub fn formulas_in_output(output: &str) -> Vec<String> {
    let mut content = output.to_string();
    for (start, end) in super::html_tables::extract_html_tables(output).into_iter().rev() {
        let spaces = " ".repeat(content[start..end].chars().count());
        content.replace_range(start..end, &spaces);
    }
    DISPLAY_RE
        .find_iter(&content)
        .map(|found| found.as_str().trim().split('\n').collect::<Vec<_>>().join(" "))
        .collect()
}

fn char_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    super::edit_distance(&a, &b)
}

/// `_normalized_edit_distance`: 1 when exactly one side is empty.
fn match_cost(gt: &str, pred: &str) -> f64 {
    match (gt.is_empty(), pred.is_empty()) {
        (true, true) => 0.0,
        (true, false) | (false, true) => 1.0,
        (false, false) => char_distance(gt, pred) as f64 / gt.chars().count().max(pred.chars().count()) as f64,
    }
}

/// Score predicted formulas against ground-truth formulas; `None` when the ground truth has none.
pub fn score_formulas(pred: &[String], gt: &[String]) -> Option<FormulaScore> {
    let normalize = |formulas: &[String]| -> Vec<String> {
        formulas
            .iter()
            .filter(|formula| !formula.is_empty())
            .map(|formula| normalized_formula(formula))
            .filter(|normalized| !normalized.is_empty())
            .collect()
    };
    let (gt, pred) = (normalize(gt), normalize(pred));
    if gt.is_empty() {
        return None;
    }
    let size = gt.len() + pred.len();
    let costs: Vec<Vec<f64>> = (0..size)
        .map(|row| {
            (0..size)
                .map(|col| match (row < gt.len(), col < pred.len()) {
                    (true, true) => match_cost(&gt[row], &pred[col]),
                    (false, false) => 0.0,
                    _ => 1.0,
                })
                .collect()
        })
        .collect();
    let mut assigned: Vec<Option<usize>> = vec![None; gt.len()];
    for (row, col) in super::assignment::linear_sum_assignment(&costs) {
        if row < gt.len() && col < pred.len() {
            assigned[row] = Some(col);
        }
    }
    let (mut edits, mut upper) = (0usize, 0usize);
    for (gt_formula, pred_index) in gt.iter().zip(assigned) {
        let pred_formula = pred_index.map_or("", |index| pred[index].as_str());
        edits += char_distance(pred_formula, gt_formula);
        upper += gt_formula.chars().count().max(pred_formula.chars().count());
    }
    Some(FormulaScore {
        edit_distance: edits as f64 / upper as f64,
        formula_count: gt.len(),
    })
}

#[cfg(test)]
#[path = "formula/tests.rs"]
mod tests;
