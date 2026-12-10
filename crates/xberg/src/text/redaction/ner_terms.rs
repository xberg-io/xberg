use std::ops::Range;
use std::sync::LazyLock;

use aho_corasick::AhoCorasick;

use crate::types::redaction::PiiCategory;
use crate::{Result, XbergError};

static WORD_CHAR: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^\w$").expect("static pattern"));

/// Every detected mention compiled into one automaton.
///
/// A hit is kept under the semantics of the per-mention `\b<mention>\b` regex it replaces:
/// a boundary is required only where the mention starts or ends on a word character, and
/// hits of one mention never overlap each other.
#[derive(Default)]
pub(in crate::text::redaction) struct NerTerms {
    automaton: Option<AhoCorasick>,
    categories: Vec<PiiCategory>,
    anchored: Vec<(bool, bool)>,
}

impl NerTerms {
    pub(in crate::text::redaction) fn build(terms: Vec<(PiiCategory, String)>) -> Result<Self> {
        if terms.is_empty() {
            return Ok(Self::default());
        }
        let automaton = AhoCorasick::new(terms.iter().map(|(_, mention)| mention.as_str())).map_err(|error| {
            XbergError::validation(format!("NER mentions cannot be compiled into a matcher: {error}"))
        })?;
        let anchored = terms
            .iter()
            .map(|(_, mention)| {
                (
                    mention.chars().next().is_some_and(super::engine::is_word_char),
                    mention.chars().next_back().is_some_and(super::engine::is_word_char),
                )
            })
            .collect();
        Ok(Self {
            automaton: Some(automaton),
            categories: terms.into_iter().map(|(category, _)| category).collect(),
            anchored,
        })
    }

    pub(in crate::text::redaction) fn len(&self) -> usize {
        self.categories.len()
    }

    pub(in crate::text::redaction) fn is_empty(&self) -> bool {
        self.categories.is_empty()
    }

    /// Hits as `(category, span)`, grouped by mention in mention order and ascending within one.
    pub(in crate::text::redaction) fn find<'a>(&'a self, text: &str) -> Vec<(&'a PiiCategory, Range<usize>)> {
        let Some(automaton) = &self.automaton else {
            return Vec::new();
        };
        let mut previous_end = vec![0usize; self.categories.len()];
        let mut hits: Vec<(usize, Range<usize>)> = Vec::new();
        for found in automaton.find_overlapping_iter(text) {
            let term = found.pattern().as_usize();
            let (start, end) = (found.start(), found.end());
            if start < previous_end[term] {
                continue;
            }
            let (word_start, word_end) = self.anchored[term];
            if word_start && text[..start].chars().next_back().is_some_and(is_word) {
                continue;
            }
            if word_end && text[end..].chars().next().is_some_and(is_word) {
                continue;
            }
            previous_end[term] = end;
            hits.push((term, start..end));
        }
        hits.sort_by_key(|(term, _)| *term);
        hits.into_iter()
            .map(|(term, span)| (&self.categories[term], span))
            .collect()
    }
}

fn is_word(character: char) -> bool {
    let mut buffer = [0u8; 4];
    WORD_CHAR.is_match(character.encode_utf8(&mut buffer))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terms(mentions: &[(&PiiCategory, &str)]) -> NerTerms {
        NerTerms::build(mentions.iter().map(|(c, m)| ((*c).clone(), (*m).to_string())).collect()).expect("builds")
    }

    fn regex_hits(mentions: &[(&PiiCategory, &str)], text: &str) -> Vec<(PiiCategory, Range<usize>)> {
        mentions
            .iter()
            .flat_map(|(category, mention)| {
                let regex = super::super::engine::literal_regex(mention).expect("compiles");
                regex
                    .find_iter(text)
                    .map(|m| ((*category).clone(), m.start()..m.end()))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    #[test]
    fn matches_the_per_mention_regex_on_boundaries_overlaps_and_unicode() {
        let (person, org) = (PiiCategory::Person, PiiCategory::Organization);
        let mentions = [
            (&person, "Bill"),
            (&person, "Bill Gates"),
            (&org, "aa"),
            (&org, "Bill"),
            (&person, "Zoë"),
            (&org, "(Acme)"),
            (&person, "_x"),
            (&org, "--"),
        ];
        let text = "Bill Gates, billing Bill. aaaa aaa Zoë Zoëx éZoë (Acme) (Acme)x _x a_x Bill's --- ----";
        let found: Vec<_> = terms(&mentions)
            .find(text)
            .into_iter()
            .map(|(category, span)| (category.clone(), span))
            .collect();
        assert_eq!(found, regex_hits(&mentions, text));
        assert!(
            found.len() >= 10,
            "fixture must exercise many hits, got {}",
            found.len()
        );
    }

    #[test]
    fn empty_set_finds_nothing() {
        assert!(NerTerms::default().find("anything").is_empty());
        assert!(NerTerms::build(Vec::new()).expect("builds").is_empty());
    }
}
