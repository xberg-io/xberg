//! Keyword proximity for contextual detectors.
//!
//! Keyword hits are computed once per text and keyword list, on the first
//! candidate that needs them, so each candidate costs two binary searches and
//! detectors sharing a list scan and charge it once.

use super::{KEYWORD_WINDOW, push_charged, registry};
use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use once_cell::sync::Lazy;

/// One case-insensitive keyword automaton per registry position; `None` for a
/// detector without keywords. Standard match semantics allow overlapping
/// search, so a keyword inside a longer one that is not a whole word (`IdNr` in
/// `Lohnsteuer-IdNr`) is still found.
static KEYWORD_INDEX: Lazy<Vec<Option<AhoCorasick>>> = Lazy::new(|| {
    registry()
        .map(|(_, detector)| {
            (!detector.keywords.is_empty()).then(|| {
                AhoCorasickBuilder::new()
                    .ascii_case_insensitive(true)
                    .match_kind(MatchKind::Standard)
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

/// A keyword list and the start and end offsets of its whole-word hits in the
/// text, each sorted ascending on its own: overlapping hits can nest, so one
/// order does not fit both.
type KeywordHits = (&'static [&'static str], Vec<usize>, Vec<usize>);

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
        let slot = match self.hits.iter().position(|(list, _, _)| *list == keywords) {
            Some(slot) => slot,
            None => {
                let mut starts = Vec::new();
                let mut ends = Vec::new();
                for hit in automaton.find_overlapping_iter(text) {
                    if on_word_boundaries(text, hit.start(), hit.end()) {
                        push_charged(&mut starts, hit.start(), scratch)?;
                        push_charged(&mut ends, hit.end(), scratch)?;
                    }
                }
                starts.sort_unstable();
                ends.sort_unstable();
                push_charged(&mut self.hits, (keywords, starts, ends), scratch)?;
                self.hits.len() - 1
            }
        };
        let (_, starts, ends) = &self.hits[slot];
        let before = ends.partition_point(|&hit_end| hit_end <= start);
        if before > 0 && start - ends[before - 1] <= KEYWORD_WINDOW {
            return Ok(true);
        }
        let after = starts.partition_point(|&hit_start| hit_start < end);
        let Some(&next_start) = starts.get(after) else {
            return Ok(false);
        };
        Ok(next_start - end <= KEYWORD_WINDOW && memchr::memchr(b'\n', &text.as_bytes()[end..next_start]).is_none())
    }
}

#[cfg(test)]
mod tests {
    use super::on_word_boundaries;
    use crate::text::redaction::patterns::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn tax_ids(text: &str) -> Vec<(usize, usize, String)> {
        scan_text_in(text, &[PiiCategory::TaxId], &[])
            .expect("no countries requested")
            .into_iter()
            .map(|m| (m.start, m.end, m.text))
            .collect()
    }

    #[test]
    fn keyword_ending_a_hyphenated_compound_counts() {
        assert_eq!(tax_ids("IdNr 65938214002"), vec![(5, 16, "65938214002".to_string())]);
        assert_eq!(
            tax_ids("Lohnsteuer-IdNr 65938214002"),
            vec![(16, 27, "65938214002".to_string())]
        );
        assert_eq!(
            tax_ids("Einkommensteuer-IdNr 65938214002"),
            vec![(21, 32, "65938214002".to_string())]
        );
        assert_eq!(
            tax_ids("65938214002 laut Lohnsteuer-Identifikationsnummer"),
            vec![(0, 11, "65938214002".to_string())]
        );
    }

    #[test]
    fn keyword_inside_a_longer_word_without_a_boundary_does_not_count() {
        assert_eq!(tax_ids("LohnsteuerIdNr 65938214002"), vec![]);
        assert_eq!(tax_ids("Lohnsteuer-IdNrn 65938214002"), vec![]);
    }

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
