//! The union of two reads of one picture.

use std::collections::{HashMap, HashSet};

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

/// The words of `line` that `available` no longer holds. A word that `available` holds is used up
/// once, so a word the second read repeats beyond the first read's count is missing.
fn missing_words<'a>(line: &'a str, available: &mut HashMap<String, usize>) -> Vec<&'a str> {
    let mut missing = Vec::new();
    for token in line.split_whitespace() {
        let key = word_key(token);
        if key.is_empty() {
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
/// added again, and the text of `first` is never changed or reordered.
pub(super) fn union_of_reads(first: &str, second: &str) -> String {
    let first_lines: Vec<&str> = first.lines().collect();
    let first_keys: Vec<HashSet<String>> = first_lines.iter().map(|line| line_keys(line)).collect();
    let mut available = word_counts(first);
    let mut inserts: Vec<Vec<String>> = vec![Vec::new(); first_lines.len() + 1];
    let mut anchor = 0;
    for line in second.lines() {
        let missing = missing_words(line, &mut available);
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
    use super::union_of_reads;

    #[test]
    fn the_union_of_two_reads_adds_only_the_words_the_first_lacks_in_reading_order() {
        let first = "SCHEMATIC\nSTART STOP\nOUTPUT";
        let second = "START STOP\nPROTECTION ACTIVE\nOUTPUT";
        assert_eq!(
            union_of_reads(first, second),
            "SCHEMATIC\nSTART STOP\nPROTECTION ACTIVE\nOUTPUT"
        );
    }

    #[test]
    fn the_union_of_two_equal_reads_is_the_first_read() {
        assert_eq!(union_of_reads("one two\nthree", "ONE two.\nthree"), "one two\nthree");
    }

    #[test]
    fn the_union_of_two_equal_reads_keeps_the_bytes_of_the_first_read() {
        assert_eq!(union_of_reads("one two\n", "one two"), "one two\n");
    }

    #[test]
    fn the_union_keeps_a_word_the_first_read_holds_once_and_adds_a_repeat_the_second_holds_twice() {
        assert_eq!(union_of_reads("open valve", "valve open valve"), "open valve\nvalve");
    }

    #[test]
    fn the_union_adds_the_words_of_a_second_read_to_a_first_read_with_no_text() {
        assert_eq!(union_of_reads("", "START STOP"), "START STOP");
    }

    #[test]
    fn the_union_puts_a_line_that_shares_no_word_after_the_last_anchor() {
        let first = "alpha beta\ngamma";
        let second = "alpha beta\nlonely";
        assert_eq!(union_of_reads(first, second), "alpha beta\nlonely\ngamma");
    }
}
