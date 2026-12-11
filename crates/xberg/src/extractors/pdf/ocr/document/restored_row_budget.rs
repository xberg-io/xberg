//! The words of a restored native row that the page's final OCR text does not already hold.
//!
//! A native line that crosses table columns has no single misread OCR row, so the restore writes
//! it whole while the OCR rows that read its words in parts stay. The budget runs on the text the
//! page will hold, after the literal-matching stages, and writes each restored word only as often
//! as the OCR text lacks it. ~keep

use super::LayerFirst;

/// A run of letters and digits counts only from this many characters: a one-character run is
/// as likely a bullet or a column label as a word. ~keep
const MIN_COUNTED_RUN: usize = 2;

type Budget = ahash::AHashMap<String, usize>;

/// The restored rows of `first` that write only the letter-digit runs the OCR text lacks.
///
/// The OCR rows at the `removed` line numbers leave the page, so their words are not counted. A
/// token whose runs are all held writes nothing; a token with some held runs writes the span from
/// its first uncovered run to its last. A row with no written word is dropped. A token with no
/// counted run, and a row that loses nothing, stay byte for byte. ~keep
pub(super) fn without_covered_words(
    first: &LayerFirst,
    ocr_text: &str,
    removed: &ahash::AHashSet<usize>,
) -> LayerFirst {
    let mut budget = Budget::new();
    for (at, line) in ocr_text.lines().enumerate() {
        if removed.contains(&at) {
            continue;
        }
        for token in line.split_whitespace() {
            for (start, end) in token_runs(token) {
                if let Some(key) = counted(&token[start..end]) {
                    *budget.entry(key).or_insert(0) += 1;
                }
            }
        }
    }
    LayerFirst {
        lines: written_lines(&first.lines, &mut budget),
        lost_glyphs: first.lost_glyphs,
        misread_ocr_rows: first.misread_ocr_rows.clone(),
    }
}

fn written_lines(lines: &str, budget: &mut Budget) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut changed = false;
    for row in lines.split('\n') {
        let mut kept: Vec<String> = Vec::new();
        let (mut kept_run, mut row_changed) = (false, false);
        for token in row.split_whitespace() {
            match uncovered_span(token, budget) {
                Span::NoRun => kept.push(token.to_string()),
                Span::Covered => row_changed = true,
                Span::Uncovered(span) => {
                    kept_run = true;
                    row_changed |= span.len() != token.len();
                    kept.push(span.to_string());
                }
            }
        }
        if !row_changed {
            out.push(row.to_string());
        } else if kept_run {
            out.push(kept.join(" "));
        }
        changed |= row_changed;
    }
    if !changed {
        return lines.to_string();
    }
    let mut collapsed: Vec<String> = Vec::new();
    for row in out {
        if row.trim().is_empty() && collapsed.last().is_none_or(|last| last.trim().is_empty()) {
            continue;
        }
        collapsed.push(row);
    }
    while collapsed.last().is_some_and(|last| last.trim().is_empty()) {
        collapsed.pop();
    }
    collapsed.join("\n")
}

enum Span<'a> {
    NoRun,
    Covered,
    Uncovered(&'a str),
}

fn uncovered_span<'a>(token: &'a str, budget: &mut Budget) -> Span<'a> {
    let runs = token_runs(token);
    let mut uncovered: Vec<usize> = Vec::new();
    let mut counted_runs = 0;
    for (at, &(start, end)) in runs.iter().enumerate() {
        let Some(key) = counted(&token[start..end]) else {
            continue;
        };
        counted_runs += 1;
        match budget.get_mut(&key) {
            Some(left) if *left > 0 => *left -= 1,
            _ => uncovered.push(at),
        }
    }
    let (Some(&first), Some(&last)) = (uncovered.first(), uncovered.last()) else {
        return if counted_runs == 0 { Span::NoRun } else { Span::Covered };
    };
    let is_short = |at: usize| counted(&token[runs[at].0..runs[at].1]).is_none();
    let (mut lo, mut hi) = (first, last);
    while lo > 0 && is_short(lo - 1) {
        lo -= 1;
    }
    while hi + 1 < runs.len() && is_short(hi + 1) {
        hi += 1;
    }
    let start = if lo == 0 { 0 } else { runs[lo].0 };
    let end = if hi + 1 == runs.len() { token.len() } else { runs[hi].1 };
    Span::Uncovered(&token[start..end])
}

fn counted(run: &str) -> Option<String> {
    (run.chars().count() >= MIN_COUNTED_RUN).then(|| run.to_lowercase())
}

/// The byte ranges of the letter-digit runs of a token. ~keep
fn token_runs(token: &str) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    let mut start = None;
    for (at, c) in token.char_indices() {
        match (c.is_alphanumeric(), start) {
            (true, None) => start = Some(at),
            (false, Some(from)) => {
                runs.push((from, at));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(from) = start {
        runs.push((from, token.len()));
    }
    runs
}
