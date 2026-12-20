//! The union of two reads of one picture.

use std::collections::{HashMap, HashSet};

use crate::types::{OcrElement, OcrElementLevel};

/// The lowest recognition confidence, from 0 to 1, at which a word of the second read joins the text.
///
/// The second read runs at the low resolution of the smallest text, where the engine also reads
/// diagram strokes and icons as letters. Those words come back at 0.27 or less in the measured
/// pages; the small labels and tick numbers the read exists for come back at 0.77 or more.
pub(super) const MIN_ADDED_WORD_CONFIDENCE: f64 = 0.5;

/// A word counts by its lowercase alphanumerics, so punctuation and case do not make a word new.
fn word_key(token: &str) -> String {
    token
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn line_keys(line: &str) -> HashSet<String> {
    line.split_whitespace()
        .map(word_key)
        .filter(|key| !key.is_empty())
        .collect()
}

/// How many times each word occurs in `text`.
fn word_counts(text: &str) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for key in text.split_whitespace().map(word_key).filter(|key| !key.is_empty()) {
        *counts.entry(key).or_insert(0) += 1;
    }
    counts
}

/// The words of a read that the engine recognized with at least [`MIN_ADDED_WORD_CONFIDENCE`], by
/// their key, or `None` when the read reports no word confidence and every word stays in play.
pub(super) fn credible_words(elements: Option<&[OcrElement]>) -> Option<HashSet<String>> {
    let words: Vec<&OcrElement> = elements?
        .iter()
        .filter(|element| element.level == OcrElementLevel::Word)
        .collect();
    if words.is_empty() {
        return None;
    }
    Some(
        words
            .into_iter()
            .filter(|word| {
                !word.has_recognition_confidence() || word.confidence.recognition >= MIN_ADDED_WORD_CONFIDENCE
            })
            .map(|word| word_key(&word.text))
            .collect(),
    )
}

/// The words of `line` that `available` no longer holds. A word that `available` holds is used up
/// once, so a word the second read repeats beyond the first read's count is missing.
fn missing_words<'a>(
    line: &'a str,
    available: &mut HashMap<String, usize>,
    credible: Option<&HashSet<String>>,
) -> Vec<&'a str> {
    let mut missing = Vec::new();
    for token in line.split_whitespace() {
        let key = word_key(token);
        if key.is_empty() || credible.is_some_and(|credible| !credible.contains(&key)) {
            continue;
        }
        match available.get_mut(&key) {
            Some(count) if *count > 0 => *count -= 1,
            _ => missing.push(token),
        }
    }
    missing
}

/// The index of the line of the first read that shares most words with `line`, the line nearest
/// to `anchor` among ties, or `None` when no line shares a word.
fn best_line(first_keys: &[HashSet<String>], line: &HashSet<String>, anchor: usize) -> Option<usize> {
    first_keys
        .iter()
        .enumerate()
        .map(|(index, keys)| (index, keys.intersection(line).count()))
        .filter(|&(_, shared)| shared > 0)
        .max_by_key(|&(index, shared)| (shared, std::cmp::Reverse(index.abs_diff(anchor))))
        .map(|(index, _)| index)
}

/// The text of `first` with the words of `second` that it lacks added.
///
/// Each added run of words goes after the line of `first` that its line of `second` shares most
/// words with, so the added words stay near their neighbours. A word that `first` holds is not
/// added again, and the text of `first` is never changed or reordered. When `credible` is given,
/// only a word of `second` that it holds is added.
pub(super) fn union_of_reads(first: &str, second: &str, credible: Option<&HashSet<String>>) -> String {
    let first_lines: Vec<&str> = first.lines().collect();
    let first_keys: Vec<HashSet<String>> = first_lines.iter().map(|line| line_keys(line)).collect();
    let mut available = word_counts(first);
    let mut inserts: Vec<Vec<String>> = vec![Vec::new(); first_lines.len() + 1];
    let mut anchor = 0;
    for line in second.lines() {
        let missing = missing_words(line, &mut available, credible);
        if let Some(index) = best_line(&first_keys, &line_keys(line), anchor) {
            anchor = index + 1;
        }
        if !missing.is_empty() {
            inserts[anchor.min(first_lines.len())].push(missing.join(" "));
        }
    }
    if inserts.iter().all(Vec::is_empty) {
        return first.to_string();
    }
    let mut merged: Vec<String> = Vec::with_capacity(first_lines.len() + 1);
    for (index, line) in first_lines.iter().enumerate() {
        merged.append(&mut inserts[index]);
        merged.push((*line).to_string());
    }
    merged.append(&mut inserts[first_lines.len()]);
    merged.join("\n")
}

#[cfg(test)]
mod tests {
    use super::{MIN_ADDED_WORD_CONFIDENCE, credible_words, union_of_reads};
    use crate::types::{OcrConfidence, OcrElement, OcrElementLevel};

    fn word(text: &str, recognition: f64) -> OcrElement {
        OcrElement {
            text: text.to_string(),
            level: OcrElementLevel::Word,
            confidence: OcrConfidence {
                detection: None,
                recognition,
            },
            ..Default::default()
        }
    }

    #[test]
    fn the_union_of_two_reads_adds_only_the_words_the_first_lacks_in_reading_order() {
        let first = "SCHEMATIC\nSTART STOP\nOUTPUT";
        let second = "START STOP\nPROTECTION ACTIVE\nOUTPUT";
        assert_eq!(
            union_of_reads(first, second, None),
            "SCHEMATIC\nSTART STOP\nPROTECTION ACTIVE\nOUTPUT"
        );
    }

    #[test]
    fn the_union_of_two_equal_reads_is_the_first_read() {
        assert_eq!(
            union_of_reads("one two\nthree", "ONE two.\nthree", None),
            "one two\nthree"
        );
    }

    #[test]
    fn the_union_of_two_equal_reads_keeps_the_bytes_of_the_first_read() {
        assert_eq!(union_of_reads("one two\n", "one two", None), "one two\n");
    }

    #[test]
    fn the_union_keeps_a_word_the_first_read_holds_once_and_adds_a_repeat_the_second_holds_twice() {
        assert_eq!(
            union_of_reads("open valve", "valve open valve", None),
            "open valve\nvalve"
        );
    }

    #[test]
    fn the_union_adds_the_words_of_a_second_read_to_a_first_read_with_no_text() {
        assert_eq!(union_of_reads("", "START STOP", None), "START STOP");
    }

    #[test]
    fn the_union_puts_a_line_that_shares_no_word_after_the_last_anchor() {
        let first = "alpha beta\ngamma";
        let second = "alpha beta\nlonely";
        assert_eq!(union_of_reads(first, second, None), "alpha beta\nlonely\ngamma");
    }

    #[test]
    fn the_union_adds_only_the_words_the_engine_read_with_confidence() {
        let second = "START STOP\nnoisy glyphs\nPROTECTION";
        let elements = [
            word("START", 0.9),
            word("STOP", 0.9),
            word("noisy", 0.1),
            word("glyphs", MIN_ADDED_WORD_CONFIDENCE - 0.01),
            word("PROTECTION", MIN_ADDED_WORD_CONFIDENCE),
        ];
        let credible = credible_words(Some(&elements));
        assert_eq!(
            union_of_reads("SCHEMATIC\nSTART STOP", second, credible.as_ref()),
            "SCHEMATIC\nSTART STOP\nPROTECTION"
        );
    }

    #[test]
    fn a_read_with_no_word_confidence_leaves_every_word_in_play() {
        assert!(credible_words(None).is_none());
        let lines_only = [OcrElement {
            level: OcrElementLevel::Line,
            ..word("START STOP", 0.0)
        }];
        assert!(credible_words(Some(&lines_only)).is_none());
    }

    #[test]
    fn a_word_without_a_measured_confidence_stays_credible() {
        let mut unmeasured = word("VALVE", 0.0);
        unmeasured.backend_metadata.insert(
            "recognition_confidence_unavailable".to_string(),
            serde_json::Value::Bool(true),
        );
        let credible = credible_words(Some(&[unmeasured, word("junk", 0.0)])).unwrap();
        assert!(credible.contains("valve") && !credible.contains("junk"));
    }
}
