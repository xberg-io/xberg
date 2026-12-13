//! The restored native rows that the page's final OCR text does not already hold.
//!
//! A restored row is dropped when the kept OCR text holds a copy of every word in it, copies the
//! rows before it did not use. Any other row is written whole. Per page, a word is spent as often
//! as the OCR text holds it, minus the copies that belong to native rows that are not restored. ~keep

use super::LayerFirst;

/// A token counts as a word only with this many letters or digits: a one-character token is as
/// likely a bullet or a column label as a word. ~keep
const MIN_COUNTED_CHARS: usize = 2;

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
    let mut budget = word_counts(kept_ocr);
    let restored = word_counts(first.lines.lines());
    for (word, held) in word_counts(first.source_layer.lines()) {
        let elsewhere = held.saturating_sub(restored.get(&word).copied().unwrap_or(0));
        if let Some(left) = budget.get_mut(&word) {
            *left = left.saturating_sub(elsewhere);
        }
    }
    LayerFirst {
        band_rule: first.band_rule,
        lines: written_lines(&first.lines, &mut budget),
        lost_glyphs: first.lost_glyphs,
        source_layer: first.source_layer.clone(),
        misread_ocr_rows: first.misread_ocr_rows.clone(),
    }
}

fn written_lines(lines: &str, budget: &mut Budget) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut changed = false;
    for row in lines.split('\n') {
        let need = word_counts(std::iter::once(row));
        let held = !need.is_empty()
            && need
                .iter()
                .all(|(key, count)| budget.get(key).is_some_and(|left| left >= count));
        if !held {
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

fn word_counts<'a>(lines: impl Iterator<Item = &'a str>) -> Budget {
    let mut counts = Budget::new();
    for token in lines.flat_map(str::split_whitespace) {
        if let Some(key) = word(token) {
            *counts.entry(key).or_insert(0) += 1;
        }
    }
    counts
}

/// The lower-case token without clause punctuation, or `None` for a token with fewer than
/// `MIN_COUNTED_CHARS` letters or digits.
fn word(token: &str) -> Option<String> {
    let trimmed = token.trim_matches(CLAUSE_PUNCTUATION);
    let counted = trimmed.chars().filter(|c| c.is_alphanumeric()).count();
    (counted >= MIN_COUNTED_CHARS).then(|| trimmed.to_lowercase())
}
