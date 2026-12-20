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

/// Whether `c` belongs to a script written without spaces between words (CJK, kana, Hangul,
/// Hebrew, Devanagari, Thai), where a keyword is routinely set directly against its neighbours
/// (`私のマイナンバーは`, `בתעודת זהות`).
fn is_unspaced_script(c: char) -> bool {
    matches!(
        u32::from(c),
        0x0590..=0x05FF
            | 0x0900..=0x097F
            | 0x0E00..=0x0E7F
            | 0x1100..=0x11FF
            | 0x2E80..=0x2FDF
            | 0x3040..=0x30FF
            | 0x3130..=0x318F
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFF66..=0xFF9F
            | 0x20000..=0x2FFFF
    )
}

#[derive(PartialEq)]
enum Script {
    Latin,
    Greek,
    Cyrillic,
}

fn script(c: char) -> Option<Script> {
    match u32::from(c) {
        0x41..=0x5A | 0x61..=0x7A | 0xC0..=0x24F | 0x1E00..=0x1EFF => Some(Script::Latin),
        0x370..=0x3FF | 0x1F00..=0x1FFF => Some(Script::Greek),
        0x400..=0x52F => Some(Script::Cyrillic),
        _ => None,
    }
}

/// Whether `neighbour` is a letter of a different script than the keyword edge `edge`: a change
/// among Latin, Greek and Cyrillic marks a word boundary (`номерIdNr`), as the alphabets share no
/// word.
fn script_changes(edge: Option<char>, neighbour: Option<char>) -> bool {
    match (edge.and_then(script), neighbour.and_then(script)) {
        (Some(a), Some(b)) => a != b,
        _ => false,
    }
}

/// Whether `text[start..end]` stands as a whole word: no letter or digit directly before or after
/// it. A side whose keyword edge character is in an unspaced script imposes no requirement, and a
/// neighbour in another of the Latin, Greek and Cyrillic scripts is not part of the keyword's word.
fn on_word_boundaries(text: &str, start: usize, end: usize) -> bool {
    let keyword = &text[start..end];
    let first = keyword.chars().next();
    let last = keyword.chars().next_back();
    let before = text[..start].chars().next_back();
    let after = text[end..].chars().next();
    let open_before = first.is_some_and(is_unspaced_script) || script_changes(first, before);
    let open_after = last.is_some_and(is_unspaced_script) || script_changes(last, after);
    (open_before || !before.is_some_and(char::is_alphanumeric))
        && (open_after || !after.is_some_and(char::is_alphanumeric))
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

    #[test]
    fn unspaced_script_keywords_need_no_boundary_on_their_script_side() {
        let text = "私のマイナンバーは";
        let (start, end) = (text.find('マ').unwrap(), text.find('は').unwrap());
        assert!(on_word_boundaries(text, start, end));
        assert!(on_word_boundaries("x1マイナンバー2y", 2, 2 + "マイナンバー".len()));
        let latin = "myNumber1";
        assert!(!on_word_boundaries(latin, 2, 8));
    }

    #[test]
    fn a_latin_keyword_set_against_cyrillic_or_greek_text_is_a_whole_word() {
        let cyrillic = "номерIdNr 1";
        let start = cyrillic.find('I').unwrap();
        assert!(on_word_boundaries(cyrillic, start, start + 4));
        let cyrillic_after = "IdNrномер";
        assert!(on_word_boundaries(cyrillic_after, 0, 4));
        let greek = "αριθμόςIdNr";
        let start = greek.find('I').unwrap();
        assert!(on_word_boundaries(greek, start, start + 4));
        assert!(on_word_boundaries("IdNrαριθμός", 0, 4));
        assert_eq!(
            tax_ids("номерIdNr 65938214002"),
            vec![(15, 26, "65938214002".to_string())]
        );
    }

    #[test]
    fn a_keyword_inside_a_word_of_its_own_script_still_needs_a_boundary() {
        // Each side is decided on its own: a script change opens only the side it borders.
        assert!(!on_word_boundaries("номерIdNrx", 10, 14));
        assert!(!on_word_boundaries("xIdNrномер", 1, 5));
        assert!(!on_word_boundaries("xIdNr", 1, 5));
        assert!(!on_word_boundaries("IdNrx", 0, 4));
    }

    #[test]
    fn a_digit_still_closes_a_keyword_set_against_another_script() {
        assert!(!on_word_boundaries("номерIdNr1", 10, 14));
        assert!(!on_word_boundaries("1IdNrномер", 1, 5));
    }

    #[test]
    fn a_latin_extended_neighbour_is_part_of_the_latin_word() {
        assert!(!on_word_boundaries("éIdNr", 2, 6));
        assert!(!on_word_boundaries("IdNré", 0, 4));
        assert!(on_word_boundaries("é IdNr é", 3, 7));
    }

    #[test]
    fn a_greek_or_cyrillic_neighbour_opens_a_latin_keyword_on_that_side_only() {
        assert!(on_word_boundaries("жIdNr ", 2, 6));
        assert!(on_word_boundaries(" IdNrж", 1, 5));
        assert!(on_word_boundaries("ωIdNr ", 2, 6));
        assert!(on_word_boundaries(" IdNrω", 1, 5));
        assert!(!on_word_boundaries("жIdNrx", 2, 6));
        assert!(!on_word_boundaries("xIdNrж", 1, 5));
    }

    #[test]
    fn a_cyrillic_keyword_set_against_latin_text_is_a_whole_word() {
        let text = "xномер";
        assert!(on_word_boundaries(text, 1, text.len()));
        let text = "номерx";
        assert!(on_word_boundaries(text, 0, text.len() - 1));
    }

    /// Each script's range edges: a neighbour at one opens the boundary of a keyword in another script.
    #[test]
    fn every_character_range_of_each_script_opens_a_keyword_of_another_script() {
        let latin: &[&str] = &["A", "Z", "a", "z", "\u{C0}", "\u{24F}", "\u{1E00}", "\u{1EFF}"];
        let greek: &[&str] = &["\u{370}", "\u{3FF}", "\u{1F00}", "\u{1FFC}"];
        let cyrillic: &[&str] = &["\u{400}", "\u{4FF}", "\u{500}", "\u{52F}"];
        let keywords = [
            ("IdNr", greek, cyrillic),
            ("\u{3B1}\u{3B2}", latin, cyrillic),
            ("\u{43D}\u{43E}", latin, greek),
        ];
        for (keyword, first, second) in keywords {
            for neighbour in first.iter().chain(second.iter()) {
                let after = format!("{keyword}{neighbour}");
                assert!(
                    on_word_boundaries(&after, 0, keyword.len()),
                    "{keyword} then U+{:X}",
                    neighbour.chars().next().unwrap() as u32
                );
                let before = format!("{neighbour}{keyword}");
                assert!(
                    on_word_boundaries(&before, neighbour.len(), before.len()),
                    "U+{:X} then {keyword}",
                    neighbour.chars().next().unwrap() as u32
                );
            }
        }
    }

    /// Letters just past a script's range belong to none of the three: they stay part of the word.
    #[test]
    fn letters_outside_the_three_scripts_still_close_a_keyword() {
        for neighbour in ["\u{250}", "\u{531}", "\u{2071}"] {
            for keyword in ["IdNr", "\u{3B1}\u{3B2}", "\u{43D}\u{43E}"] {
                let after = format!("{keyword}{neighbour}");
                assert!(
                    !on_word_boundaries(&after, 0, keyword.len()),
                    "{keyword} then {neighbour}"
                );
                let before = format!("{neighbour}{keyword}");
                assert!(
                    !on_word_boundaries(&before, neighbour.len(), before.len()),
                    "{neighbour} then {keyword}"
                );
            }
        }
    }
}
