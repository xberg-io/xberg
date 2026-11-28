//! Remove ground-truth-ignorable spans (headers, footers, page numbers, captions, ...) from an
//! extraction before text scoring, so they are neither rewarded nor penalised.
//!
//! Mirrors OmniDocBench's quick-match matcher at github.com/opendatalab/OmniDocBench commit
//! baf13e5a009cb3bc7400ab7891b6a05d7fd330b7 (`src/core/matching/match_quick.py`): every ground-truth
//! block of an ignored category is compared with every predicted block, and a predicted block whose
//! normalized edit distance to one of them is below 0.25 is set aside instead of being scored.
//! Texts are compared after upstream's `normalized_text` ([`super::latex_text::normalized_text`]):
//! inline LaTeX becomes text, then only word characters remain, so whitespace, punctuation and
//! markdown syntax do not count.
//!
//! The ignorable blocks come from the `<id>.ignorable.json` sidecar written by
//! `scripts/import_omnidocbench.py`. A predicted block is a blank-line separated paragraph; when a
//! paragraph as a whole matches nothing, each of its lines is tried, because a running header or a
//! page number often shares a paragraph with body text in a framework's output. Table rows are never
//! removed line by line, so a page number cannot take a numeric table row with it.

use serde::Deserialize;

/// Normalized edit distance below which a predicted span is the ignorable block (upstream's `< 0.25`).
const IGNORE_MATCH_THRESHOLD: f64 = 0.25;

#[derive(Deserialize)]
struct IgnorableSidecar {
    blocks: Vec<IgnorableBlock>,
}

#[derive(Deserialize)]
struct IgnorableBlock {
    #[serde(default)]
    text: String,
}

/// The ignorable blocks' texts from an `.ignorable.json` sidecar, empty texts dropped.
pub fn parse_ignorable_sidecar(json: &str) -> Result<Vec<String>, serde_json::Error> {
    let sidecar: IgnorableSidecar = serde_json::from_str(json)?;
    Ok(sidecar
        .blocks
        .into_iter()
        .map(|block| block.text)
        .filter(|text| !match_key(text).is_empty())
        .collect())
}

/// Upstream's `normalized_text`: inline LaTeX converted, then only word characters kept.
fn match_key(text: &str) -> Vec<char> {
    super::latex_text::normalized_text(text).chars().collect()
}

fn matches_any(span: &[char], ignorable: &[Vec<char>]) -> bool {
    if span.is_empty() {
        return false;
    }
    ignorable.iter().any(|key| {
        let longest = span.len().max(key.len());
        // The length difference alone is a lower bound on the edit distance. ~keep
        if span.len().abs_diff(key.len()) as f64 / longest as f64 >= IGNORE_MATCH_THRESHOLD {
            return false;
        }
        (super::edit_distance(span, key) as f64 / longest as f64) < IGNORE_MATCH_THRESHOLD
    })
}

fn is_table_row(line: &str) -> bool {
    line.trim_start().starts_with('|')
}

/// `extracted` without the paragraphs and lines that match an ignorable block.
pub fn remove_ignorable_spans(extracted: &str, ignorable: &[String]) -> String {
    let keys: Vec<Vec<char>> = ignorable.iter().map(|text| match_key(text)).collect();
    if keys.is_empty() {
        return extracted.to_string();
    }
    let normalized = extracted.replace("\r\n", "\n");
    let mut kept_paragraphs: Vec<String> = Vec::new();
    for paragraph in normalized.split("\n\n") {
        if matches_any(&match_key(paragraph), &keys) {
            continue;
        }
        if paragraph.to_ascii_lowercase().contains("<table") {
            kept_paragraphs.push(paragraph.to_string());
            continue;
        }
        let kept_lines: Vec<&str> = paragraph
            .lines()
            .filter(|line| is_table_row(line) || !matches_any(&match_key(line), &keys))
            .collect();
        if !kept_lines.is_empty() {
            kept_paragraphs.push(kept_lines.join("\n"));
        }
    }
    kept_paragraphs.join("\n\n")
}

#[cfg(test)]
#[path = "ignorable/tests.rs"]
mod tests;
