//! Keyword proximity for contextual detectors.
//!
//! Keyword hits are computed once per text and keyword list, on the first
//! candidate that needs them, so each candidate costs two binary searches and
//! detectors sharing a list scan and charge it once.

use super::{KEYWORD_WINDOW, push_charged, registry};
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

/// Whether `text[start..end]` stands as a whole word: no letter or digit
/// directly before or after it.
fn on_word_boundaries(text: &str, start: usize, end: usize) -> bool {
    let before = text[..start].chars().next_back();
    let after = text[end..].chars().next();
    !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
}

/// A keyword list and the byte spans of its whole-word hits in the text.
type KeywordHits = (&'static [&'static str], Vec<(usize, usize)>);

pub(super) struct KeywordContext<'s> {
    text: &'s str,
    /// Keyword hits per keyword list, in the order first needed.
    hits: Vec<KeywordHits>,
}

impl<'s> KeywordContext<'s> {
    pub(super) fn new(text: &'s str) -> Self {
        Self { text, hits: Vec::new() }
    }

    /// Whether a whole-word keyword from `keywords`, the list of the detector at
    /// registry position `index`, ends at most [`KEYWORD_WINDOW`] bytes before `start`, or starts at most
    /// [`KEYWORD_WINDOW`] bytes after `end` on the same line.
    ///
    /// Every allocation for the keyword hits is passed to `scratch` in bytes
    /// before it is made; its error aborts the search.
    pub(super) fn has_keyword<E>(
        &mut self,
        index: usize,
        keywords: &'static [&'static str],
        (start, end): (usize, usize),
        scratch: &mut impl FnMut(usize) -> Result<(), E>,
    ) -> Result<bool, E> {
        if keywords.is_empty() {
            return Ok(false);
        }
        let Some(Some(automaton)) = KEYWORD_INDEX.get(index) else {
            return Ok(false);
        };
        let text = self.text;
        // Compared by content: a `const` list is not guaranteed one address across its uses. ~keep
        let slot = match self.hits.iter().position(|(list, _)| *list == keywords) {
            Some(slot) => slot,
            None => {
                let mut found = Vec::new();
                for hit in automaton.find_iter(text) {
                    if on_word_boundaries(text, hit.start(), hit.end()) {
                        push_charged(&mut found, (hit.start(), hit.end()), scratch)?;
                    }
                }
                push_charged(&mut self.hits, (keywords, found), scratch)?;
                self.hits.len() - 1
            }
        };
        let hits = &self.hits[slot].1;
        // Leftmost non-overlapping hits ascend in both start and end. ~keep
        let before = hits.partition_point(|&(_, hit_end)| hit_end <= start);
        if before > 0 && start - hits[before - 1].1 <= KEYWORD_WINDOW {
            return Ok(true);
        }
        let after = hits.partition_point(|&(hit_start, _)| hit_start < end);
        let Some(&(next_start, _)) = hits.get(after) else {
            return Ok(false);
        };
        Ok(next_start - end <= KEYWORD_WINDOW && memchr::memchr(b'\n', &text.as_bytes()[end..next_start]).is_none())
    }
}

#[cfg(test)]
mod tests {
    use super::on_word_boundaries;

    #[test]
    fn word_boundaries_reject_a_keyword_inside_a_longer_word() {
        let text = "Ausweise, Kinderausweis und Ausweis-Nr";
        assert!(!on_word_boundaries(text, 0, 7));
        assert!(!on_word_boundaries(text, 16, 23));
        assert!(on_word_boundaries(text, 28, 35));
        assert!(on_word_boundaries("Ä Ausweis €", 3, 10));
        assert!(!on_word_boundaries("ÄAusweis", 2, 9));
    }
}
