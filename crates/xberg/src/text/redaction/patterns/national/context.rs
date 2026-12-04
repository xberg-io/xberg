//! Keyword proximity for contextual detectors.
//!
//! Keyword hits and line ends are computed once per text and detector, on the
//! first candidate that needs them, so each candidate costs two binary searches.

use super::{KEYWORD_WINDOW, registry};
use ahash::AHashMap;
use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use once_cell::sync::Lazy;

/// One case-insensitive keyword automaton per registry position; `None` for a
/// detector without keywords.
static KEYWORD_INDEX: Lazy<Vec<Option<AhoCorasick>>> = Lazy::new(|| {
    registry()
        .map(|(_, detector)| {
            (!detector.keywords.is_empty()).then(|| {
                AhoCorasickBuilder::new()
                    .ascii_case_insensitive(true)
                    .match_kind(MatchKind::LeftmostLongest)
                    .build(detector.keywords)
                    .expect("national identifier keywords compile")
            })
        })
        .collect()
});

pub(super) struct KeywordContext<'s> {
    text: &'s str,
    newlines: Option<Vec<usize>>,
    hits: AHashMap<usize, Vec<(usize, usize)>>,
}

impl<'s> KeywordContext<'s> {
    pub(super) fn new(text: &'s str) -> Self {
        Self {
            text,
            newlines: None,
            hits: AHashMap::new(),
        }
    }

    /// Whether a keyword of the detector at registry position `index` ends at
    /// most [`KEYWORD_WINDOW`] bytes before `start`, or starts at or after `end`
    /// on the same line.
    pub(super) fn has_keyword(&mut self, index: usize, keywords: &[&str], start: usize, end: usize) -> bool {
        if keywords.is_empty() {
            return false;
        }
        let Some(Some(automaton)) = KEYWORD_INDEX.get(index) else {
            return false;
        };
        let text = self.text;
        let hits = self.hits.entry(index).or_insert_with(|| {
            automaton
                .find_iter(text)
                .map(|found| (found.start(), found.end()))
                .collect()
        });
        // Leftmost non-overlapping hits ascend in both start and end. ~keep
        let before = hits.partition_point(|&(_, hit_end)| hit_end <= start);
        if before > 0 && start - hits[before - 1].1 <= KEYWORD_WINDOW {
            return true;
        }
        let after = hits.partition_point(|&(hit_start, _)| hit_start < end);
        let Some(&(next_start, _)) = hits.get(after) else {
            return false;
        };
        let newlines = self
            .newlines
            .get_or_insert_with(|| memchr::memchr_iter(b'\n', text.as_bytes()).collect());
        let line_end = newlines
            .get(newlines.partition_point(|&newline| newline < end))
            .copied()
            .unwrap_or(text.len());
        next_start < line_end
    }
}
