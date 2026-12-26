use std::convert::Infallible;
use std::ops::Range;
use std::sync::LazyLock;

use aho_corasick::AhoCorasick;

use crate::types::redaction::PiiCategory;
use crate::{Result, XbergError};

static WORD_CHAR: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^\w$").expect("static pattern"));

/// Literal mentions (NER detections and external findings) compiled into one automaton.
///
/// A hit is kept under the semantics of a per-mention `\b<mention>\b` regex:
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
            XbergError::validation(format!("redaction terms cannot be compiled into a matcher: {error}"))
        })?;
        let anchored = terms.iter().map(|(_, mention)| anchors(mention)).collect();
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
        match self.find_charged(text, &mut || Ok::<(), Infallible>(())) {
            Ok(hits) => hits,
            Err(never) => match never {},
        }
    }

    /// [`Self::find`] for a budgeted caller: `charge` runs once for every automaton hit, so a
    /// spent budget stops the scan before the hits are collected.
    pub(in crate::text::redaction) fn find_charged<'a, E>(
        &'a self,
        text: &str,
        charge: &mut dyn FnMut() -> std::result::Result<(), E>,
    ) -> std::result::Result<Vec<(&'a PiiCategory, Range<usize>)>, E> {
        let Some(automaton) = &self.automaton else {
            return Ok(Vec::new());
        };
        let mut previous_end = vec![0usize; self.categories.len()];
        let mut hits: Vec<(usize, Range<usize>)> = Vec::new();
        for found in automaton.find_overlapping_iter(text) {
            charge()?;
            let term = found.pattern().as_usize();
            let (start, end) = (found.start(), found.end());
            if start < previous_end[term] {
                continue;
            }
            if !has_boundaries(text, start..end, self.anchored[term]) {
                continue;
            }
            previous_end[term] = end;
            hits.push((term, start..end));
        }
        hits.sort_by_key(|(term, _)| *term);
        Ok(hits
            .into_iter()
            .map(|(term, span)| (&self.categories[term], span))
            .collect())
    }
}

/// Whether `literal` starts at byte `start` of `text` as a whole mention.
pub(in crate::text::redaction) fn holds_boundaries(text: &str, start: usize, literal: &str) -> bool {
    text.get(start..).is_some_and(|rest| rest.starts_with(literal))
        && has_boundaries(text, start..start + literal.len(), anchors(literal))
}

/// Which ends of `mention` need a word boundary: those that both `is_word_char` and the regex `\w`
/// class count as part of a word. ~keep
fn anchors(mention: &str) -> (bool, bool) {
    let needs_boundary = |character: char| super::engine::is_word_char(character) && is_word(character);
    (
        mention.chars().next().is_some_and(needs_boundary),
        mention.chars().next_back().is_some_and(needs_boundary),
    )
}

/// No word character stands next to an anchored end of `span`.
fn has_boundaries(text: &str, span: Range<usize>, (start, end): (bool, bool)) -> bool {
    !(start && text[..span.start].chars().next_back().is_some_and(is_word))
        && !(end && text[span.end..].chars().next().is_some_and(is_word))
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

    /// The per-mention matcher the automaton must agree with.
    fn literal_regex(mention: &str) -> Option<regex::Regex> {
        let (start, end) = anchors(mention);
        let prefix = if start { r"\b" } else { "" };
        let suffix = if end { r"\b" } else { "" };
        regex::Regex::new(&format!("{prefix}{}{suffix}", regex::escape(mention))).ok()
    }

    fn regex_hits(mentions: &[(&PiiCategory, &str)], text: &str) -> Vec<(PiiCategory, Range<usize>)> {
        mentions
            .iter()
            .flat_map(|(category, mention)| {
                let regex = literal_regex(mention).expect("compiles");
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
            (&person, "\u{bd}"),
        ];
        let text = "Bill Gates, billing Bill. aaaa aaa Zoë Zoëx éZoë (Acme) (Acme)x _x a_x Bill's --- ---- \u{bd} a\u{bd} \u{bd}a";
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
    fn holds_boundaries_matches_the_per_mention_regex_at_every_offset() {
        let mentions = ["Bill", "Bill Gates", "aa", "Zo\u{eb}", "(Acme)", "_x", "--", "\u{bd}"];
        let text = "Bill Gates, billing Bill. aaaa Zo\u{eb} Zo\u{eb}x (Acme)x _x a_x --- \u{bd} a\u{bd} \u{bd}a a\u{bd}a Bill Bill";
        let mut held = 0;
        for mention in mentions {
            let regex = literal_regex(mention).expect("compiles");
            for (at, _) in text.char_indices() {
                let expected = regex.find_at(text, at).map(|found| found.start()) == Some(at);
                assert_eq!(holds_boundaries(text, at, mention), expected, "{mention:?} at {at}");
                held += usize::from(expected);
            }
        }
        assert!(held >= 10, "fixture must exercise many hits, got {held}");
    }

    #[test]
    fn a_charge_error_stops_the_scan() {
        let person = PiiCategory::Person;
        let mut calls = 0;
        let matcher = terms(&[(&person, "Bill")]);
        let result = matcher.find_charged("Bill Bill Bill", &mut || {
            calls += 1;
            Err("spent")
        });
        assert_eq!(result.expect_err("must fail"), "spent");
        assert_eq!(calls, 1);
    }

    #[test]
    fn literal_regex_anchors_on_word_boundaries() {
        let regex = literal_regex("Bill").expect("compiles");
        assert!(regex.is_match("Bill signed"));
        assert!(!regex.is_match("Billingsgate"));
        assert!(!regex.is_match("bill"), "matching must stay case-sensitive");
        let person = PiiCategory::Person;
        let matcher = terms(&[(&person, "Bill")]);
        let found = matcher.find("Bill signed, Billingsgate, bill");
        assert_eq!(found, vec![(&person, 0..4)]);
    }

    #[test]
    fn boundary_anchors_follow_both_word_classes() {
        let person = PiiCategory::Person;
        let text = "a \u{bd} share";
        assert_eq!(terms(&[(&person, "\u{bd} share")]).find(text), vec![(&person, 2..10)]);
        assert!(holds_boundaries(text, 2, "\u{bd} share"));
    }

    #[test]
    fn empty_set_finds_nothing() {
        assert!(NerTerms::default().find("anything").is_empty());
        assert!(NerTerms::build(Vec::new()).expect("builds").is_empty());
    }
}
