//! The restored native rows that the page's final OCR text does not already hold.
//!
//! A restored row is dropped when the kept OCR text holds a copy of every word in it, copies the
//! rows before it did not use, and holds those words as one run in the order of the row. Any other
//! row is written whole. Per page, a word is spent as often as the OCR text holds it, minus the
//! copies that belong to native rows that are not restored. Words that the OCR text holds in
//! other places do not make a copy of a row. ~keep

use super::LayerFirst;

/// The punctuation trimmed from the ends of a token. A sign, a hyphen or a slash stays: `-100`
/// and `100` are two words. ~keep
const CLAUSE_PUNCTUATION: &[char] = &['.', ',', ';', ':', '!', '?', '(', ')', '[', ']', '"', '\''];

type Budget = ahash::AHashMap<String, usize>;

/// The restored rows of `first` that the OCR text does not hold.
///
/// The OCR rows at the `removed` line numbers leave the page, so their words are not counted. A
/// word the layer holds in a row that is not restored is held there, so the OCR copy of it belongs
/// to that row. A row that is written stays byte for byte. ~keep
pub(super) fn without_covered_words(
    first: &LayerFirst,
    ocr_text: &str,
    removed: &ahash::AHashSet<usize>,
) -> LayerFirst {
    let kept_ocr = ocr_text
        .lines()
        .enumerate()
        .filter(|(at, _)| !removed.contains(at))
        .map(|(_, line)| line);
    let kept_ocr: Vec<&str> = kept_ocr.collect();
    let mut budget = word_counts(kept_ocr.iter().copied());
    let mut run = OcrWords::new(&kept_ocr);
    let restored = word_counts(first.lines.lines());
    for (word, held) in word_counts(first.source_layer.lines()) {
        let elsewhere = held.saturating_sub(restored.get(&word).copied().unwrap_or(0));
        if let Some(left) = budget.get_mut(&word) {
            *left = left.saturating_sub(elsewhere);
        }
    }
    LayerFirst {
        band_rule: first.band_rule,
        lines: written_lines(&first.lines, &mut budget, &mut run),
        lost_glyphs: first.lost_glyphs,
        source_layer: first.source_layer.clone(),
        misread_ocr_rows: first.misread_ocr_rows.clone(),
    }
}

fn written_lines(lines: &str, budget: &mut Budget, run: &mut OcrWords) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut changed = false;
    for row in lines.split('\n') {
        let need = word_counts(std::iter::once(row));
        let held = !need.is_empty()
            && need
                .iter()
                .all(|(key, count)| budget.get(key).is_some_and(|left| left >= count));
        if !held || !run.take(row) {
            out.push(row);
            continue;
        }
        for (key, count) in &need {
            if let Some(left) = budget.get_mut(key) {
                *left -= count;
            }
        }
        changed = true;
    }
    if !changed {
        return lines.to_string();
    }
    let mut collapsed: Vec<&str> = Vec::new();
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

/// The words of the kept OCR text in reading order, and which of them a dropped row has used.
struct OcrWords {
    words: Vec<String>,
    used: Vec<bool>,
}

impl OcrWords {
    fn new(lines: &[&str]) -> Self {
        // A blank line is a barrier: it holds an empty word, which no row has. ~keep
        let words: Vec<String> = lines
            .iter()
            .flat_map(|line| {
                let barrier = line.trim().is_empty().then(String::new);
                line.split_whitespace().filter_map(word).chain(barrier)
            })
            .collect();
        let used = vec![false; words.len()];
        Self { words, used }
    }

    /// Marks the first unused run of the words of `row`, in its order, as used. Returns false and
    /// marks nothing when the OCR text holds no such run.
    fn take(&mut self, row: &str) -> bool {
        let need: Vec<String> = row.split_whitespace().filter_map(word).collect();
        if need.is_empty() || need.len() > self.words.len() {
            return false;
        }
        let Some(start) = (0..=self.words.len() - need.len()).find(|&at| {
            self.words[at..at + need.len()] == need[..] && !self.used[at..at + need.len()].contains(&true)
        }) else {
            return false;
        };
        self.used[start..start + need.len()].fill(true);
        true
    }
}

fn word_counts<'a>(lines: impl Iterator<Item = &'a str>) -> Budget {
    let mut counts = Budget::new();
    for token in lines.flat_map(str::split_whitespace) {
        if let Some(key) = word(token) {
            *counts.entry(key).or_insert(0) += 1;
        }
    }
    counts
}

/// The lower-case token without clause punctuation, or `None` for a token with no letter or
/// digit, such as a bullet or a rule. A one-character token is a word: its value decides. ~keep
fn word(token: &str) -> Option<String> {
    let trimmed = token.trim_matches(CLAUSE_PUNCTUATION);
    trimmed
        .chars()
        .any(char::is_alphanumeric)
        .then(|| trimmed.to_lowercase())
}
