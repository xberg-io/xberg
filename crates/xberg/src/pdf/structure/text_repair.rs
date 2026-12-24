//! Text repair utilities for PDF extraction.
//!
//! Handles three classes of text corruption common in PDFs with broken font encodings:
//!
//! 1. **Ligature corruption** – contextual heuristics repair ligature glyphs
//!    (fi, fl, ff, ffi, ffl) that map to wrong characters.
//!
//! 2. **Broken word spacing** – PDFs with broken CMap/ToUnicode tables may cause
//!    spaces to be inserted mid-word. Repaired by rejoining single-letter fragments.
//!
//! 3. **Unicode normalization** – curly quotes, fraction slash, and other PDF-specific
//!    Unicode characters are normalized to their ASCII equivalents.

use std::borrow::Cow;

use super::types::PdfParagraph;

/// Lowercased standalone alphabetic words the document itself writes elsewhere,
/// used by [`repair_ligature_spaces`] to tell a genuine word boundary apart from
/// a decomposed-ligature gap that looks identical at the string layer (#1591).
/// Collected once per document by `pipeline::collect_word_witnesses` and
/// threaded alongside the document's hyphen witnesses. ~keep
pub(super) type WordWitnesses = ahash::AHashSet<String>;

/// Minimum letters a fragment must have before it can count as evidence of a
/// standalone word. A single decomposed-ligature fragment (the bare `f` in
/// `f irst`) is common and must never witness itself. ~keep
pub(super) const MIN_LIGATURE_WITNESS_WORD_LEN: usize = 2;

pub(super) struct TextReplacement {
    pub before: std::ops::Range<usize>,
    pub after: std::ops::Range<usize>,
}

pub(super) struct RepairedText<'a> {
    pub text: Cow<'a, str>,
    pub replacements: Vec<TextReplacement>,
}

impl<'a> RepairedText<'a> {
    fn unchanged(text: &'a str) -> Self {
        Self {
            text: Cow::Borrowed(text),
            replacements: Vec::new(),
        }
    }
}

fn record_replacement(
    replacements: &mut Vec<TextReplacement>,
    enabled: bool,
    before: std::ops::Range<usize>,
    after: std::ops::Range<usize>,
) {
    if enabled {
        replacements.push(TextReplacement { before, after });
    }
}

/// Repair ligature corruption using contextual heuristics.
///
/// Some PDF fonts have broken ToUnicode CMaps that map ligature glyphs to
/// ASCII characters. This function detects and repairs these patterns:
///
/// **f-ligatures**: `!` → fi/ff, `"` → ffi, `#` → fi/fl
/// **t-ligature**: `*` → tt
///
/// All patterns are contextual: the corrupt character must appear between
/// alphabetic characters (mid-word), where it virtually never occurs in real text.
pub(super) fn repair_contextual_ligatures(text: &str) -> Cow<'_, str> {
    repair_contextual_ligatures_mapped(text, false).text
}

pub(super) fn repair_contextual_ligatures_mapped(text: &str, record: bool) -> RepairedText<'_> {
    if text.len() < 2 {
        return RepairedText::unchanged(text);
    }

    let mut result = String::with_capacity(text.len() + 16);
    let mut repaired = false;
    let mut replacements = Vec::new();
    let bytes = text.as_bytes();
    let chars = text.chars().peekable();
    let mut byte_idx = 0;
    let mut prev_is_alpha = false;
    let mut prev_is_space_or_start = true;

    for ch in chars {
        let char_len = ch.len_utf8();
        let next_byte_idx = byte_idx + char_len;

        let next_is_alpha = if next_byte_idx < bytes.len() {
            if let Some(&next_byte) = bytes.get(next_byte_idx) {
                (next_byte as char).is_alphabetic()
            } else {
                false
            }
        } else {
            false
        };

        let next_is_lower = if next_byte_idx < bytes.len() {
            if let Some(&next_byte) = bytes.get(next_byte_idx) {
                (next_byte as char).is_lowercase()
            } else {
                false
            }
        } else {
            false
        };

        let next_is_vowel = if next_byte_idx < bytes.len() {
            if let Some(&next_byte) = bytes.get(next_byte_idx) {
                matches!(
                    next_byte as char,
                    'a' | 'e' | 'i' | 'o' | 'u' | 'A' | 'E' | 'I' | 'O' | 'U'
                )
            } else {
                false
            }
        } else {
            false
        };

        let output_start = result.len();
        match ch {
            '!' if prev_is_alpha && next_is_vowel => {
                result.push_str("ff");
                repaired = true;
            }
            '!' if prev_is_alpha && next_is_alpha => {
                result.push_str("fi");
                repaired = true;
            }
            // NOTE: deliberately NO letter+'!'+end-of-string repair. A sentence-final
            '"' if prev_is_alpha && next_is_alpha => {
                result.push_str("ffi");
                repaired = true;
            }
            '#' if prev_is_alpha && next_is_alpha => {
                result.push_str("fi");
                repaired = true;
            }
            '#' if prev_is_space_or_start && next_is_lower => {
                result.push_str("fi");
                repaired = true;
            }
            '!' if prev_is_space_or_start && next_is_lower => {
                result.push_str("fi");
                repaired = true;
            }
            '*' if prev_is_alpha && next_is_alpha => {
                result.push_str("tt");
                repaired = true;
            }
            // NOTE: deliberately NO letter+'*'+end/non-alpha repair.

            // Issue #1556 removed the ':'→"ti" and 'M'→"tti" arms: both are ordinary
            // characters that occur constantly in healthy text (ratios, times, URLs,
            // units like "nM"/"µM", identifiers), and corrupted arbitrary text
            // (e.g. "aMb" -> "attib"). The evidence that justified them at
            // introduction — a per-font broken-CMap signal from pdfium's
            // has_unicode_map_error() — no longer exists in this codebase; pdfium was
            // removed as a backend and that font-level detection was never ported to
            // pdf_oxide. Re-add only alongside a real document-level evidence gate. ~keep
            _ => result.push(ch),
        }

        if record && result[output_start..] != text[byte_idx..next_byte_idx] {
            record_replacement(
                &mut replacements,
                record,
                byte_idx..next_byte_idx,
                output_start..result.len(),
            );
        }
        prev_is_alpha = ch.is_alphabetic();
        prev_is_space_or_start = ch.is_whitespace();
        byte_idx = next_byte_idx;
    }

    if repaired {
        RepairedText {
            text: Cow::Owned(result),
            replacements,
        }
    } else {
        RepairedText::unchanged(text)
    }
}

/// Repair broken word spacing by joining short fragments to adjacent words.
///
/// Targets the pattern where the PDF extractor inserts spaces mid-word due to broken font
/// CMap/ToUnicode tables. Handles both single-character and multi-character
/// fragments:
/// - `"M ust Be Tough"` → `"Must Be Tough"` (single-char)
/// - `"s hall a b e active"` → `"shall be active"` (multi-char)
/// - `"a dd ress"` → `"address"` (mixed)
/// - `"sen d er"` → `"sender"` (mixed)
///
/// Only joins when:
/// - The fragment is a short alphabetic word (1-3 chars)
/// - It's not a common standalone short word
/// - The next word starts with a lowercase letter (continuation)
/// - Or the fragment is part of a run of consecutive short fragments
pub(in crate::pdf::structure) fn repair_broken_word_spacing(text: &str) -> Cow<'_, str> {
    if text.is_empty() {
        return Cow::Borrowed(text);
    }

    if text.contains("| --- |") || text.starts_with('|') {
        return Cow::Borrowed(text);
    }

    let words: Vec<&str> = text.split_whitespace().collect();

    let has_joinable = words.windows(2).any(|window| {
        is_joinable_fragment(window[0], window[1])
            || (window[0].chars().all(|c| c.is_alphabetic())
                && !is_common_short_word(window[0])
                && is_trailing_fragment(window[1]))
    });

    if !has_joinable {
        return Cow::Borrowed(text);
    }

    let mut result = String::with_capacity(text.len());
    let mut i = 0;
    while i < words.len() {
        if i > 0 && !result.is_empty() {
            result.push(' ');
        }

        let w = words[i];

        if w.len() == 1
            && w.chars().next().is_some_and(|c| c.is_alphabetic())
            && !is_common_short_word(w)
            && i + 1 < words.len()
            && words[i + 1].chars().next().is_some_and(|c| c.is_lowercase())
        {
            result.push_str(w);
            result.push_str(words[i + 1]);
            i += 2;
            continue;
        }

        if i + 1 < words.len() && is_joinable_fragment(w, words[i + 1]) {
            result.push_str(w);
            i += 1;
            let mut last_consumed_len = w.len();
            let mut total_consumed = w.len();
            while i < words.len() {
                let next = words[i];
                let next_starts_lower = next.chars().next().is_some_and(|c| c.is_lowercase());
                if !next_starts_lower {
                    break;
                }
                if last_consumed_len <= 3 && next.len() <= 3 {
                    result.push_str(next);
                    last_consumed_len = next.len();
                    total_consumed += next.len();
                    i += 1;
                    continue;
                }
                if total_consumed <= 3 {
                    result.push_str(next);
                    i += 1;
                    break;
                }
                break;
            }
            continue;
        }

        if i + 1 < words.len()
            && w.chars().all(|c| c.is_alphabetic())
            && !is_common_short_word(w)
            && is_trailing_fragment(words[i + 1])
        {
            result.push_str(w);
            while i + 1 < words.len() && is_trailing_fragment(words[i + 1]) {
                i += 1;
                result.push_str(words[i]);
            }
            i += 1;
            continue;
        }

        result.push_str(w);
        i += 1;
    }

    if result == text.split_whitespace().collect::<Vec<_>>().join(" ") {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(result)
    }
}

/// Check if a word is a trailing fragment: very short (1-2 chars), all lowercase
/// alphabetic, and not a common standalone word. These are fragments that were
/// split off from the end of a word by the PDF extractor.
fn is_trailing_fragment(word: &str) -> bool {
    word.len() <= 2
        && !word.is_empty()
        && word.chars().all(|c| c.is_lowercase() && c.is_alphabetic())
        && !is_common_short_word(word)
}

/// Check if a word is a joinable fragment: short, alphabetic, not a common
/// standalone word, and followed by a lowercase-starting continuation.
fn is_joinable_fragment(word: &str, next: &str) -> bool {
    word.len() <= 3
        && !word.is_empty()
        && word.chars().all(|c| c.is_alphabetic())
        && !word.chars().all(|c| c.is_uppercase())
        && !is_common_short_word(word)
        && next.chars().next().is_some_and(|c| c.is_lowercase())
}

/// Check if a short word is a common standalone English word that should
/// not be joined to adjacent words.
///
/// Covers articles, pronouns, prepositions, conjunctions, and common verbs
/// up to 3 characters. This is intentionally conservative — when in doubt,
/// include the word to avoid false joins.
fn is_common_short_word(word: &str) -> bool {
    matches!(
        word,
        "a" | "A"
            | "I"
            | "an"
            | "am"
            | "as"
            | "at"
            | "be"
            | "by"
            | "do"
            | "go"
            | "he"
            | "if"
            | "in"
            | "is"
            | "it"
            | "me"
            | "my"
            | "no"
            | "of"
            | "oh"
            | "on"
            | "or"
            | "so"
            | "to"
            | "up"
            | "us"
            | "we"
            | "An"
            | "Am"
            | "As"
            | "At"
            | "Be"
            | "By"
            | "Do"
            | "Go"
            | "He"
            | "If"
            | "In"
            | "Is"
            | "It"
            | "Me"
            | "My"
            | "No"
            | "Of"
            | "Oh"
            | "On"
            | "Or"
            | "So"
            | "To"
            | "Up"
            | "Us"
            | "We"
            | "the"
            | "and"
            | "are"
            | "but"
            | "can"
            | "did"
            | "for"
            | "got"
            | "had"
            | "has"
            | "her"
            | "him"
            | "his"
            | "how"
            | "its"
            | "let"
            | "may"
            | "new"
            | "nor"
            | "not"
            | "now"
            | "old"
            | "one"
            | "our"
            | "out"
            | "own"
            | "ran"
            | "say"
            | "she"
            | "too"
            | "two"
            | "use"
            | "was"
            | "way"
            | "who"
            | "why"
            | "yet"
            | "you"
            | "all"
            | "any"
            | "big"
            | "day"
            | "end"
            | "far"
            | "few"
            | "put"
            | "run"
            | "saw"
            | "set"
            | "top"
            | "try"
            | "win"
            | "yes"
            | "The"
            | "And"
            | "Are"
            | "But"
            | "Can"
            | "Did"
            | "For"
            | "Got"
            | "Had"
            | "Has"
            | "Her"
            | "Him"
            | "His"
            | "How"
            | "Its"
            | "Let"
            | "May"
            | "New"
            | "Nor"
            | "Not"
            | "Now"
            | "Old"
            | "One"
            | "Our"
            | "Out"
            | "Own"
            | "Ran"
            | "Say"
            | "She"
            | "Too"
            | "Two"
            | "Use"
            | "Was"
            | "Way"
            | "Who"
            | "Why"
            | "Yet"
            | "You"
            | "All"
            | "Any"
            | "Big"
            | "Day"
            | "End"
            | "Far"
            | "Few"
            | "Put"
            | "Run"
            | "Saw"
            | "Set"
            | "Top"
            | "Try"
            | "Win"
            | "Yes"
    )
}

/// The letters a Latin ligature code point (U+FB00–U+FB06) stands for.
pub(crate) fn ligature_letters(ch: char) -> Option<&'static str> {
    match ch {
        '\u{FB00}' => Some("ff"),
        '\u{FB01}' => Some("fi"),
        '\u{FB02}' => Some("fl"),
        '\u{FB03}' => Some("ffi"),
        '\u{FB04}' => Some("ffl"),
        '\u{FB05}' | '\u{FB06}' => Some("st"),
        _ => None,
    }
}

/// Expand Unicode ligature characters (U+FB00–U+FB06) to their letters.
///
/// With `absorb_space`, a space between a ligature glyph and the alphanumeric run after
/// it is dropped ("ﬁ eld" becomes "field"). That is only sound for text whose word
/// boundaries were not measured from glyph geometry (OCR). Extracted PDF text keeps the
/// space: the extractor already placed it from glyph geometry, or the author wrote it
/// ("staﬀ only"), and the string alone cannot tell which (#2322).
///
/// Uses `Cow<str>` for zero-alloc fast path when no ligatures are present.
pub(super) fn expand_ligatures(text: &str, absorb_space: bool) -> Cow<'_, str> {
    expand_ligatures_mapped(text, false, absorb_space).text
}

pub(super) fn expand_ligatures_mapped(text: &str, record: bool, absorb_space: bool) -> RepairedText<'_> {
    if !text.contains([
        '\u{FB00}', '\u{FB01}', '\u{FB02}', '\u{FB03}', '\u{FB04}', '\u{FB05}', '\u{FB06}',
    ]) {
        return RepairedText::unchanged(text);
    }
    let mut result = String::with_capacity(text.len());
    let mut replacements = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((offset, ch)) = chars.next() {
        let Some(expansion) = ligature_letters(ch) else {
            result.push(ch);
            continue;
        };
        let output_start = result.len();
        result.push_str(expansion);
        record_replacement(
            &mut replacements,
            record,
            offset..offset + ch.len_utf8(),
            output_start..result.len(),
        );
        if absorb_space && chars.peek().is_some_and(|(_, ch)| *ch == ' ') {
            let mut lookahead = chars.clone();
            lookahead.next();
            if lookahead
                .peek()
                .is_some_and(|(_, ch)| ch.is_alphanumeric() || *ch == '_')
            {
                let (space_offset, _) = chars.next().expect("the absorbed space was inspected");
                record_replacement(
                    &mut replacements,
                    record,
                    space_offset..space_offset + 1,
                    result.len()..result.len(),
                );
            }
        }
    }
    RepairedText {
        text: Cow::Owned(result),
        replacements,
    }
}

/// Repair ligature-glyph word breaks in extracted text.
///
/// When the PDF extractor decomposes ligature glyphs (fi, fl, ff, ffi, ffl) into individual
/// characters, the resulting character positions often have gaps that get interpreted
/// as word boundaries. This produces patterns like "eff iciently", "signif icant",
/// "f irst" where the space appears at the ligature position.
///
/// This function detects the pattern `f` followed by space followed by a lowercase
/// letter that would form a common ligature combination (fi, fl, ff), and removes the
/// space UNLESS one of the two fragments the space separates is independently attested
/// elsewhere in the document as a standalone word (see `pipeline::collect_word_witnesses`).
/// The same character pattern is also an ordinary word boundary whenever a word happens
/// to end in `f` and the next happens to begin with `i`, `l` or `f` ("relief for",
/// "bedrijf is"). Only a space recorded in `inferred_space_offsets` — one the extractor
/// synthesized from glyph positioning rather than decoded from the PDF string — may be a
/// decomposed-ligature gap (#4256); an encoded U+0020 is a real word boundary and is never
/// welded. The witness checks remain as a second gate for an inferred gap that happens to
/// coincide with an attested word (#1591).
///
/// False negatives: a genuine decomposed-ligature fragment that happens to coincide with an
/// attested word (e.g. a document containing both `office` and, coincidentally, a decomposed
/// `of ficial`) is left split, or a ligature-gap space the extractor path did not mark as
/// inferred stays split. Both are preferable to welding an encoded word boundary.
pub(super) fn repair_ligature_spaces<'a>(
    text: &'a str,
    word_witnesses: &WordWitnesses,
    inferred_space_offsets: &[usize],
) -> Cow<'a, str> {
    if !text.contains("f ") || inferred_space_offsets.is_empty() {
        return Cow::Borrowed(text);
    }

    let mut result = String::with_capacity(text.len());
    let mut chars = text.char_indices().peekable();
    let mut word_start = 0;
    let mut not_english: Option<bool> = None;

    while let Some((index, ch)) = chars.next() {
        if ch == 'f'
            && chars.peek().is_some_and(|(_, next)| *next == ' ')
            && inferred_space_offsets.contains(&(index + ch.len_utf8()))
        {
            let space_end = index + ch.len_utf8() + ' '.len_utf8();
            let right_word = alphabetic_run_at(text, space_end);
            let is_ligature_continuation = right_word.chars().next().is_some_and(|c| matches!(c, 'i' | 'l' | 'f'));

            if is_ligature_continuation {
                let left_word = &text[word_start..index + ch.len_utf8()];
                let welds_a_witnessed_word =
                    is_witnessed_word(left_word, word_witnesses) || is_witnessed_word(right_word, word_witnesses);

                let joined = format!("{left_word}{right_word}");
                if !welds_a_witnessed_word
                    && (!is_function_word_before_i_or_l(left_word, right_word)
                        || is_witnessed_word(&joined, word_witnesses)
                        || *not_english.get_or_insert_with(|| is_not_english(text)))
                {
                    result.push(ch);
                    chars.next();
                    continue;
                }
            }
        }

        result.push(ch);
        if !ch.is_alphabetic() {
            word_start = index + ch.len_utf8();
        }
    }

    if result == text {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(result)
    }
}

/// Whether `text` reads as a language other than English.
///
/// `of` and `if` before an `i`- or `l`-word are English function words, so the rule that keeps
/// them apart holds only for English; a text whose own words match another language's stopwords
/// more often than English's has a decomposed ligature there ("la of icina" -> "la oficina").
/// The two words of a ligature-space candidate are left out of the vote: one of them is the
/// split `f`/`i`/`l` half itself, and counting it would misread the repair as evidence. Words are
/// compared as written, so title-case place names (`Los Angeles`) do not vote for another
/// language. The document's lower-cased word witnesses are deliberately not consulted: a witness
/// is any word used anywhere in the document, and `Los` or `IL` elsewhere must not switch the rule
/// off for an English segment. ~keep
fn is_not_english(text: &str) -> bool {
    let tokens = stopword_tokens(text);
    if tokens.is_empty() {
        return false;
    }
    let stopwords = &*crate::stopwords::STOPWORDS;
    let hits = |words: &ahash::AHashSet<String>| tokens.iter().filter(|token| words.contains(**token)).count();
    let english_hits = stopwords.get("en").map(&hits).unwrap_or(0);
    stopwords
        .iter()
        .any(|(language, words)| language != "en" && hits(words) > english_hits)
}

/// The alphabetic words of `text` that do not belong to an `f`-space-i/l/f ligature-space
/// candidate, in order. The slices borrow from `text`.
fn stopword_tokens(text: &str) -> Vec<&str> {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut start: Option<usize> = None;
    for (index, ch) in text.char_indices() {
        if ch.is_alphabetic() {
            start.get_or_insert(index);
        } else if let Some(begin) = start.take() {
            spans.push((begin, index));
        }
    }
    if let Some(begin) = start {
        spans.push((begin, text.len()));
    }
    let mut in_candidate = vec![false; spans.len()];
    for (index, window) in spans.windows(2).enumerate() {
        let (left_start, left_end) = window[0];
        let (right_start, right_end) = window[1];
        let left = &text[left_start..left_end];
        let right = &text[right_start..right_end];
        if left.ends_with('f') && &text[left_end..right_start] == " " && right.starts_with(['i', 'l', 'f']) {
            in_candidate[index] = true;
            in_candidate[index + 1] = true;
        }
    }
    spans
        .into_iter()
        .enumerate()
        .filter(|(index, _)| !in_candidate[*index])
        .map(|(_, (begin, end))| &text[begin..end])
        .collect()
}

/// "of" and "if" are the commonest words ending in `f`, so a short document that uses one only once
/// has no witness for it. A decomposed ligature never leaves either before a word starting with `i`
/// or `l` ("of inbound", "if line"); a split `ffi`/`ffl` ligature continues with `f` ("of fice").
fn is_function_word_before_i_or_l(left_word: &str, right_word: &str) -> bool {
    matches!(left_word.to_ascii_lowercase().as_str(), "of" | "if") && right_word.starts_with(['i', 'l'])
}

/// Whether `word` is long enough to count as evidence, and is attested in the
/// document's word-witness set (case-insensitive).
fn is_witnessed_word(word: &str, word_witnesses: &WordWitnesses) -> bool {
    word.chars().count() >= MIN_LIGATURE_WITNESS_WORD_LEN && word_witnesses.contains(&word.to_ascii_lowercase())
}

/// The maximal run of alphabetic characters in `text` starting at byte offset `start`.
/// Empty if `start` is at or past the end of `text`, or is not itself alphabetic.
fn alphabetic_run_at(text: &str, start: usize) -> &str {
    let tail = &text[start.min(text.len())..];
    let end = tail.find(|c: char| !c.is_alphabetic()).unwrap_or(tail.len());
    &tail[..end]
}

/// Normalize curly quotes and the fraction slash to ASCII and the bullet to a middle dot.
///
/// Matches the reference `sanitize_text()` normalizations so extracted text tokenizes like
/// the ground truth. U+2010/U+2011 hyphens are left alone here: segment repair still needs to
/// see them, and [`finalize_hyphens`] maps them once each element's text is assembled.
pub(super) fn normalize_unicode_text(text: &str) -> Cow<'_, str> {
    normalize_unicode_text_mapped(text, false).text
}

pub(super) fn normalize_unicode_text_mapped(text: &str, record: bool) -> RepairedText<'_> {
    if !text.contains(['\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2044}', '\u{2022}']) {
        return RepairedText::unchanged(text);
    }
    let mut result = String::with_capacity(text.len());
    let mut replacements = Vec::new();
    for (offset, ch) in text.char_indices() {
        let normalized = match ch {
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{201C}' | '\u{201D}' => '"',
            '\u{2044}' => '/',
            '\u{2022}' => '\u{00B7}',
            other => other,
        };
        let output_start = result.len();
        result.push(normalized);
        if normalized != ch {
            record_replacement(
                &mut replacements,
                record,
                offset..offset + ch.len_utf8(),
                output_start..result.len(),
            );
        }
    }
    RepairedText {
        text: Cow::Owned(result),
        replacements,
    }
}

/// Final hyphen polish applied to assembled element text: maps U+2010/U+2011
/// to ASCII `-` to match ground-truth tokenization.
///
/// Spacing around the hyphen is left alone. Once segments are joined, a space the
/// PDF draws (`unfurl ‑ Extract`, a name/description separator) cannot be told
/// from one the join inserted, and the drawn kind is the common one. A hyphen
/// isolated by line breaks inside one segment is collapsed earlier, by
/// [`collapse_spaced_hyphens`] during text repair.
pub(super) fn finalize_hyphens(text: &str) -> Cow<'_, str> {
    finalize_hyphens_mapped(text, false).text
}

pub(super) fn finalize_hyphens_mapped(text: &str, record: bool) -> RepairedText<'_> {
    if !text.contains(['\u{2010}', '\u{2011}']) {
        return RepairedText::unchanged(text);
    }
    let mut result = String::with_capacity(text.len());
    let mut replacements = Vec::new();
    for (offset, ch) in text.char_indices() {
        if matches!(ch, '\u{2010}' | '\u{2011}') {
            let output_start = result.len();
            result.push('-');
            record_replacement(
                &mut replacements,
                record,
                offset..offset + ch.len_utf8(),
                output_start..result.len(),
            );
        } else {
            result.push(ch);
        }
    }
    RepairedText {
        text: Cow::Owned(result),
        replacements,
    }
}

/// Collapse line breaks isolating a Unicode hyphen between alphanumerics.
///
/// A hyphenated identifier whose U+2010/U+2011 hyphens are separate PDF text runs
/// ("DARPA", "‐", "BAA") can arrive with each hyphen on a line of its own:
/// `DARPA\n‐\nBAA`. A hyphen with a line break on both sides joins nothing on
/// either line, so it collapses to `DARPA‐BAA`. A hyphen flanked by plain spaces
/// is kept as it is: there the PDF draws the spaces, and the hyphen separates a
/// name from its description (`Velociraptor ‐ Velociraptor is`). ASCII `-`, en
/// dashes, and em dashes are left untouched.
///
/// Must run before [`finalize_hyphens`] maps U+2010/U+2011 to ASCII `-`, while the
/// artifact is still distinguishable from a spaced ASCII hyphen.
pub(super) fn collapse_spaced_hyphens(text: &str) -> Cow<'_, str> {
    if !text.contains(['\u{2010}', '\u{2011}']) {
        return Cow::Borrowed(text);
    }

    let is_gap = |c: char| matches!(c, ' ' | '\u{00A0}' | '\n' | '\r' | '\t');
    let has_break = |gap: &[char]| gap.iter().any(|c| matches!(c, '\n' | '\r'));
    let chars: Vec<char> = text.chars().collect();
    let mut result = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_alphanumeric() {
            let mut j = i + 1;
            while j < chars.len() && is_gap(chars[j]) {
                j += 1;
            }
            if has_break(&chars[i + 1..j]) && j < chars.len() && matches!(chars[j], '\u{2010}' | '\u{2011}') {
                let mut k = j + 1;
                while k < chars.len() && is_gap(chars[k]) {
                    k += 1;
                }
                if has_break(&chars[j + 1..k]) && k < chars.len() && chars[k].is_alphanumeric() {
                    result.push(chars[i]);
                    result.push('-');
                    i = k;
                    continue;
                }
            }
        }
        result.push(chars[i]);
        i += 1;
    }

    if result == text {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(result)
    }
}

/// Clean up duplicate punctuation artifacts from PDF text extraction.
///
/// When segment-level re-extraction picks up characters from adjacent
/// cells (due to slightly overlapping bounding boxes), duplicate punctuation
/// patterns like `, ,` or `. .` appear. This collapses them to single
/// punctuation marks.
///
/// Patterns handled:
/// - `, ,` → `,`
/// - `. .` → `.`
/// - `; ;` → `;`
/// - `: :` → `:`
pub(super) fn clean_duplicate_punctuation(text: &str) -> Cow<'_, str> {
    if !has_duplicate_punctuation(text) {
        return Cow::Borrowed(text);
    }

    let mut current = collapse_duplicate_punctuation_once(text);
    while has_duplicate_punctuation(&current) {
        current = collapse_duplicate_punctuation_once(&current);
    }

    Cow::Owned(current)
}

/// Single pass of duplicate punctuation collapsing.
fn collapse_duplicate_punctuation_once(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        let b = bytes[i];
        if is_dup_punct_byte(b) && i + 2 < len && bytes[i + 1] == b' ' && bytes[i + 2] == b {
            result.push(b as char);
            i += 3;
        } else {
            result.push(b as char);
            i += 1;
        }
    }

    result
}

/// Check if the text contains any duplicate punctuation pattern.
fn has_duplicate_punctuation(text: &str) -> bool {
    let bytes = text.as_bytes();
    for i in 0..bytes.len().saturating_sub(2) {
        let b = bytes[i];
        if is_dup_punct_byte(b) && bytes[i + 1] == b' ' && bytes[i + 2] == b {
            return true;
        }
    }
    false
}

/// Check if a byte is a punctuation character subject to duplicate cleanup.
fn is_dup_punct_byte(b: u8) -> bool {
    matches!(b, b',' | b'.' | b';' | b':')
}

/// A combining mark or joiner that `char::is_alphabetic` leaves out: an accent, a virama or nukta,
/// a tone or cantillation mark, a zero-width joiner. It belongs to the letter before it.
fn is_word_internal_mark(c: char) -> bool {
    matches!(
        c,
        '\u{0300}'..='\u{036F}'
            | '\u{0483}'..='\u{0489}'
            | '\u{0591}'..='\u{05BD}'
            | '\u{05BF}'
            | '\u{05C1}'
            | '\u{05C2}'
            | '\u{05C4}'
            | '\u{05C5}'
            | '\u{05C7}'
            | '\u{0610}'..='\u{061A}'
            | '\u{064B}'..='\u{065F}'
            | '\u{0670}'
            | '\u{06D6}'..='\u{06DC}'
            | '\u{06DF}'..='\u{06E4}'
            | '\u{06E7}'
            | '\u{06E8}'
            | '\u{06EA}'..='\u{06ED}'
            | '\u{093C}'
            | '\u{094D}'
            | '\u{0951}'..='\u{0954}'
            | '\u{09BC}'
            | '\u{09CD}'
            | '\u{0A3C}'
            | '\u{0A4D}'
            | '\u{0ABC}'
            | '\u{0ACD}'
            | '\u{0B3C}'
            | '\u{0B4D}'
            | '\u{0BCD}'
            | '\u{0C4D}'
            | '\u{0CBC}'
            | '\u{0CCD}'
            | '\u{0D3B}'
            | '\u{0D3C}'
            | '\u{0D4D}'
            | '\u{0DCA}'
            | '\u{0E3A}'
            | '\u{0E47}'..='\u{0E4E}'
            | '\u{0EBA}'
            | '\u{0EC8}'..='\u{0ECE}'
            | '\u{0F84}'
            | '\u{1037}'
            | '\u{1039}'
            | '\u{103A}'
            | '\u{17C9}'..='\u{17D3}'
            | '\u{17DD}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{200C}'
            | '\u{200D}'
            | '\u{20D0}'..='\u{20F0}'
            | '\u{FE20}'..='\u{FE2F}'
    )
}

/// A letter, or what a word can end in before a break: a combining mark or an apostrophe.
fn ends_word_fragment(c: char) -> bool {
    c.is_alphabetic() || is_word_internal_mark(c) || matches!(c, '\'' | '\u{2019}')
}

/// Whether a U+00AD between `previous` and `next` stands for a hyphen: at the end of a word, or
/// between characters that are not both letters.
fn soft_hyphen_shows(previous: Option<char>, next: Option<char>) -> bool {
    match (previous, next) {
        (_, None) => true,
        (_, Some(next)) if next.is_whitespace() => true,
        // The last soft hyphen of a run decides. ~keep
        (_, Some('\u{00AD}')) => false,
        (Some(previous), Some(next)) => {
            !previous.is_whitespace() && !(ends_word_fragment(previous) && next.is_alphabetic())
        }
        (None, Some(_)) => false,
    }
}

/// Normalize text encoding: handle soft hyphens, PDF word-break markers,
/// and strip control characters.
///
/// - `\u{00AD}` (soft hyphen) at end of text → replaced with `-` so downstream
///   hyphen-rejoining logic can merge word fragments.
/// - `\u{00AD}` mid-text between two letters → removed (invisible break hint). Next to anything
///   else, such as a digit in a part number, it is a hyphen the page shows → replaced with `-`.
/// - `\x02` (STX) followed by space/newline → both removed, rejoining the word
///   fragments. Pdfium emits `\x02` at soft-hyphen positions where the hyphen
///   character was discarded by the PDF producer.
/// - Other C0 control characters (U+0000–U+001F except `\t`, `\n`, `\r`) → removed.
pub(super) fn normalize_text_encoding(text: &str) -> Cow<'_, str> {
    if !text.contains('\u{00AD}') && !text.bytes().any(|b| b < 0x20 && b != b'\t' && b != b'\n' && b != b'\r') {
        return Cow::Borrowed(text);
    }

    let mut result = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '\u{00AD}' => {
                if soft_hyphen_shows(result.chars().next_back(), chars.peek().copied()) {
                    result.push('-');
                }
            }
            '\x02' => {
                while chars.peek().is_some_and(|c| *c == ' ' || *c == '\n') {
                    chars.next();
                }
            }
            c if c.is_control() && c != '\n' && c != '\r' && c != '\t' => {}
            _ => result.push(ch),
        }
    }

    Cow::Owned(result)
}

/// [`normalize_text_encoding`] together with the inferred-space offsets remapped to the normalized
/// string. Offsets of spaces the normalization removed are dropped.
pub(super) fn normalize_text_encoding_with_inferred_spaces<'a>(
    text: &'a str,
    inferred_space_offsets: &[usize],
) -> (Cow<'a, str>, Vec<usize>) {
    let normalized = normalize_text_encoding(text);
    if inferred_space_offsets.is_empty() || matches!(normalized, Cow::Borrowed(_)) {
        return (normalized, inferred_space_offsets.to_vec());
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut mapped = Vec::new();
    let mut new_byte = 0usize;
    let mut index = 0usize;
    while index < chars.len() {
        let (old_byte, ch) = chars[index];
        match ch {
            '\u{00AD}' => {
                // The character written before this one, as `normalize_text_encoding` sees it. ~keep
                let previous = normalized.get(..new_byte).and_then(|head| head.chars().next_back());
                if soft_hyphen_shows(previous, chars.get(index + 1).map(|&(_, next)| next)) {
                    new_byte += 1;
                }
                index += 1;
            }
            '\x02' => {
                index += 1;
                while index < chars.len() && matches!(chars[index].1, ' ' | '\n') {
                    index += 1;
                }
            }
            c if c.is_control() && c != '\n' && c != '\r' && c != '\t' => index += 1,
            _ => {
                if ch == ' ' && inferred_space_offsets.contains(&old_byte) {
                    mapped.push(new_byte);
                }
                new_byte += ch.len_utf8();
                index += 1;
            }
        }
    }
    (normalized, mapped)
}

/// Apply a text transformation to every segment in every paragraph.
///
/// The repair function receives the segment text, whether its face is monospace and the byte
/// offsets of spaces inferred from positioning, and returns `Cow<'_, str>`: if it returns
/// `Cow::Borrowed`, the segment text is unchanged and no allocation is performed. Only
/// `Cow::Owned` results trigger an update.
pub(super) fn apply_to_all_segments(
    paragraphs: &mut [PdfParagraph],
    repair_fn: impl for<'a> Fn(&'a str, bool, &'a [usize]) -> Cow<'a, str>,
) {
    for para in paragraphs {
        for line in &mut para.lines {
            for seg in &mut line.segments {
                if let Cow::Owned(s) = repair_fn(&seg.text, seg.is_monospace, &seg.inferred_space_offsets) {
                    seg.text = s;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_repair_contextual_ligatures_empty() {
        assert_eq!(repair_contextual_ligatures(""), "");
    }

    #[test]
    fn test_repair_contextual_ligatures_single_char() {
        assert_eq!(repair_contextual_ligatures("a"), "a");
    }

    #[test]
    fn test_repair_contextual_ligatures_no_corruption() {
        assert_eq!(repair_contextual_ligatures("hello world"), "hello world");
    }

    #[test]
    fn test_repair_contextual_ligatures_mid_word_fi() {
        assert_eq!(repair_contextual_ligatures("di!erent"), "different");
        assert_eq!(repair_contextual_ligatures("speci!c"), "specific");
    }

    #[test]
    fn test_repair_contextual_ligatures_mid_word_ff() {
        assert_eq!(repair_contextual_ligatures("di!erent effort"), "different effort");
        assert_eq!(repair_contextual_ligatures("e!ective"), "effective");
    }

    #[test]
    fn test_repair_contextual_ligatures_mid_word_ffi() {
        assert_eq!(repair_contextual_ligatures("e\u{22}cient"), "efficient");
    }

    #[test]
    fn test_repair_contextual_ligatures_word_start() {
        assert_eq!(repair_contextual_ligatures("#nancial"), "financial");
        assert_eq!(repair_contextual_ligatures("!nally"), "finally");
    }

    #[test]
    fn test_repair_contextual_ligatures_normal_punctuation() {
        assert_eq!(repair_contextual_ligatures("say \"hello\""), "say \"hello\"");
        assert_eq!(repair_contextual_ligatures("hello # world"), "hello # world");
    }

    #[test]
    fn test_repair_contextual_ligatures_multiple() {
        assert_eq!(
            repair_contextual_ligatures("ef!cient and #nancial"),
            "efficient and financial"
        );
    }

    #[test]
    fn test_repair_broken_word_spacing() {
        let broken = "M ust B e T ough";
        let repaired = repair_broken_word_spacing(broken);
        assert_eq!(repaired, "Must Be Tough");
    }

    #[test]
    fn test_repair_preserves_standalone_a_and_i() {
        let text = "I have a dog";
        let repaired = repair_broken_word_spacing(text);
        assert_eq!(repaired, "I have a dog");
    }

    #[test]
    fn test_repair_joins_multi_char_fragments() {
        let broken = "rom ance and m arriage";
        let repaired = repair_broken_word_spacing(broken);
        assert_eq!(repaired, "romance and marriage");
    }

    #[test]
    fn test_repair_joins_shall_be_active() {
        let broken = "s hall a b e active";
        let repaired = repair_broken_word_spacing(broken);
        assert_eq!(repaired, "shall a be active");
    }

    #[test]
    fn test_repair_joins_address_fragments() {
        let broken = "a dd ress";
        let repaired = repair_broken_word_spacing(broken);
        assert_eq!(repaired, "a ddress");
    }

    #[test]
    fn test_repair_joins_sender() {
        let broken = "sen d er hardware";
        let repaired = repair_broken_word_spacing(broken);
        assert_eq!(repaired, "sender hardware");
    }

    #[test]
    fn test_pipe_table_guard_standard() {
        let table = "| CTC_ARP | s hall be | active |";
        assert_eq!(repair_broken_word_spacing(table), table);
    }

    #[test]
    fn test_pipe_table_separator_guard() {
        let sep = "| --- | --- |";
        assert_eq!(repair_broken_word_spacing(sep), sep);
    }

    #[test]
    fn test_normalize_plain_text_unchanged() {
        assert_eq!(normalize_text_encoding("hello world"), "hello world");
    }

    #[test]
    fn test_normalize_trailing_soft_hyphen() {
        assert_eq!(normalize_text_encoding("soft\u{00AD}"), "soft-");
    }

    #[test]
    fn test_collapse_line_isolated_unicode_hyphen_chain() {
        assert_eq!(
            collapse_spaced_hyphens("DARPA\n\u{2010}\nBAA\n\u{2010}\n15\n\u{2010}\n58"),
            "DARPA-BAA-15-58"
        );
        assert_eq!(collapse_spaced_hyphens("VA 22203\n\u{2010} \n2114"), "VA 22203-2114");
        assert_eq!(collapse_spaced_hyphens("multi\u{2010}\nline"), "multi\u{2010}\nline");
    }

    #[test]
    fn test_collapse_keeps_drawn_spaces_around_a_separator_hyphen() {
        let separator = "Velociraptor \u{2011} Velociraptor is a tool";
        assert_eq!(collapse_spaced_hyphens(separator), separator);
        let wrapped = "unfurl \u{2011}\nExtract and visualize data";
        assert_eq!(collapse_spaced_hyphens(wrapped), wrapped);
    }

    #[test]
    fn test_collapse_leaves_ascii_and_dashes_alone() {
        assert_eq!(collapse_spaced_hyphens("pages 10 - 20"), "pages 10 - 20");
        assert_eq!(collapse_spaced_hyphens("one \u{2013} two"), "one \u{2013} two");
        assert_eq!(collapse_spaced_hyphens("a \u{2014} b"), "a \u{2014} b");
    }

    #[test]
    fn test_finalize_hyphens_maps_and_keeps_drawn_spacing() {
        assert_eq!(
            finalize_hyphens("unfurl \u{2011} Extract and visualize data"),
            "unfurl - Extract and visualize data"
        );
        assert_eq!(
            finalize_hyphens("quark\u{2011}engine \u{2011} An Obfuscation\u{2011}Neglect scorer"),
            "quark-engine - An Obfuscation-Neglect scorer"
        );
        assert_eq!(finalize_hyphens("DARPA\u{2010}BAA"), "DARPA-BAA");
        assert_eq!(finalize_hyphens("non\u{2011}breaking"), "non-breaking");
        assert_eq!(finalize_hyphens("pages 10 - 20"), "pages 10 - 20");
    }

    #[test]
    fn test_normalize_mid_word_soft_hyphen_removed() {
        assert_eq!(normalize_text_encoding("soft\u{00AD}ware"), "software");
    }

    #[test]
    fn test_normalize_soft_hyphen_between_digits_is_a_hyphen() {
        assert_eq!(
            normalize_text_encoding("SS\u{00AD}2541\u{00AD}03\u{00AD}M"),
            "SS-2541-03-M"
        );
        assert_eq!(normalize_text_encoding("2023\u{00AD}06\u{00AD}15"), "2023-06-15");
    }

    #[test]
    fn test_normalize_consecutive_soft_hyphens_in_a_word_are_removed() {
        assert_eq!(normalize_text_encoding("soft\u{00AD}\u{00AD}ware"), "software");
        assert_eq!(normalize_text_encoding("soft\u{00AD}\u{00AD}"), "soft-");
    }

    #[test]
    fn test_normalize_inferred_spaces_after_a_soft_hyphen_behind_a_control_character() {
        let (text, spaces) = normalize_text_encoding_with_inferred_spaces("a\u{1}\u{00AD}b c", &[5]);
        assert_eq!(text, "ab c");
        assert_eq!(spaces, vec![2]);
    }

    #[test]
    fn test_normalize_soft_hyphen_before_space() {
        assert_eq!(normalize_text_encoding("soft\u{00AD} ware"), "soft- ware");
    }

    #[test]
    fn test_normalize_strips_control_chars() {
        assert_eq!(normalize_text_encoding("he\x01llo"), "hello");
    }

    #[test]
    fn test_normalize_stx_word_break_with_space() {
        assert_eq!(normalize_text_encoding("soft\x02 ware"), "software");
    }

    #[test]
    fn test_normalize_stx_word_break_with_newline() {
        assert_eq!(normalize_text_encoding("recog\x02\nnition"), "recognition");
    }

    #[test]
    fn test_normalize_stx_at_end() {
        assert_eq!(normalize_text_encoding("hello\x02"), "hello");
    }

    #[test]
    fn test_normalize_stx_no_trailing_space() {
        assert_eq!(normalize_text_encoding("soft\x02ware"), "software");
    }

    #[test]
    fn test_normalize_preserves_tabs_newlines() {
        assert_eq!(normalize_text_encoding("a\tb\nc\r"), "a\tb\nc\r");
    }

    #[test]
    fn test_expand_ligatures_no_ligatures() {
        let text = "hello world";
        let result = expand_ligatures(text, false);
        assert!(matches!(result, Cow::Borrowed(_)));
        assert_eq!(result, "hello world");
    }

    #[test]
    fn test_expand_ligatures_fi() {
        assert_eq!(expand_ligatures("\u{FB01}eld", false), "field");
    }

    #[test]
    fn test_expand_ligatures_fl() {
        assert_eq!(expand_ligatures("\u{FB02}oor", false), "floor");
    }

    #[test]
    fn test_expand_ligatures_ff() {
        assert_eq!(expand_ligatures("e\u{FB00}ect", false), "effect");
    }

    #[test]
    fn test_expand_ligatures_ffi() {
        assert_eq!(expand_ligatures("e\u{FB03}cient", false), "efficient");
    }

    #[test]
    fn test_expand_ligatures_ffl() {
        assert_eq!(expand_ligatures("ba\u{FB04}e", false), "baffle");
    }

    #[test]
    fn test_expand_ligatures_st() {
        assert_eq!(expand_ligatures("\u{FB05}art", false), "start");
        assert_eq!(expand_ligatures("\u{FB06}art", false), "start");
    }

    #[test]
    fn test_expand_ligatures_keeps_the_space_after_a_ligature() {
        assert_eq!(expand_ligatures("sta\u{FB00} only", false), "staff only");
        // Known limit, not the wanted output: a space the extractor placed inside a word after a
        // ligature ("ﬁ eld") stays, because the string cannot tell it from an authored space.
        assert_eq!(expand_ligatures("\u{FB01} eld", false), "fi eld");
        assert_eq!(expand_ligatures("e \u{FB00} ect", false), "e ff ect");
        assert_eq!(expand_ligatures("\u{FB01} .", false), "fi .");
        assert_eq!(expand_ligatures("\u{FB01}  word", false), "fi  word");
    }

    #[test]
    fn test_expand_ligatures_ocr_absorbs_the_space_after_a_ligature() {
        assert_eq!(expand_ligatures("\u{FB01} eld", true), "field");
        assert_eq!(expand_ligatures("\u{FB02} oor", true), "floor");
        assert_eq!(expand_ligatures("e \u{FB00} ect", true), "e ffect");
        assert_eq!(
            expand_ligatures("the \u{FB01} rst \u{FB02} oor", true),
            "the first floor"
        );
        assert_eq!(expand_ligatures("\u{FB01} .", true), "fi .");
        assert_eq!(expand_ligatures("\u{FB01}  word", true), "fi  word");
        assert_eq!(expand_ligatures("\u{FB01} ", true), "fi ");
    }

    #[test]
    fn test_expand_ligatures_at_end_of_string() {
        assert_eq!(expand_ligatures("pro\u{FB01}", false), "profi");
    }

    #[test]
    fn test_expand_ligatures_space_at_end_not_absorbed() {
        assert_eq!(expand_ligatures("\u{FB01} ", false), "fi ");
    }

    #[test]
    fn test_expand_ligatures_multiple_in_sentence() {
        assert_eq!(
            expand_ligatures("the \u{FB01} rst \u{FB02} oor", false),
            "the fi rst fl oor"
        );
    }

    #[test]
    fn test_expand_ligatures_mixed_with_normal_text() {
        assert_eq!(
            expand_ligatures("a \u{FB01} eld of \u{FB02} owers", false),
            "a fi eld of fl owers"
        );
    }

    #[test]
    fn test_expand_ligatures_no_space_no_absorption() {
        assert_eq!(expand_ligatures("\u{FB01}nally", false), "finally");
    }

    fn repair_inferred<'a>(text: &'a str, witnesses: &WordWitnesses) -> Cow<'a, str> {
        let offsets: Vec<usize> = text.match_indices(' ').map(|(offset, _)| offset).collect();
        repair_ligature_spaces(text, witnesses, &offsets)
    }

    #[test]
    fn test_repair_ligature_spaces_preserves_witnessed_word_boundary() {
        let text = "café kinetics of inhibitor adsorption if flow changes";
        let witnesses: WordWitnesses = ["of", "if"].into_iter().map(str::to_string).collect();
        let repaired = repair_inferred(text, &witnesses);

        assert_eq!(repaired, text);
        assert!(matches!(repaired, Cow::Borrowed(_)));
    }

    #[test]
    fn test_repair_ligature_spaces_repairs_intra_word_breaks() {
        let witnesses = WordWitnesses::default();
        assert_eq!(
            repair_inferred("f irst eff iciently signif icant f lange", &witnesses),
            "first efficiently significant flange"
        );
    }

    /// #4256: an encoded U+0020 is a real word boundary and is never welded, even with no
    /// witness anywhere in the document. An inferred glyph-gap space at the same pattern may
    /// still be a decomposed ligature, while an encoded Spanish boundary stays split too.
    #[test]
    fn test_repair_ligature_spaces_welds_only_inferred_spaces() {
        let witnesses = WordWitnesses::default();
        assert_eq!(
            repair_inferred("relief for the victims", &witnesses),
            "relieffor the victims"
        );
        assert_eq!(
            repair_ligature_spaces("relief for the victims", &witnesses, &[]),
            "relief for the victims"
        );
        for encoded in [
            "la of icina del of icial",
            "to jest of icjalny dokument",
            "f irst eff iciently",
        ] {
            assert_eq!(repair_ligature_spaces(encoded, &witnesses, &[]), encoded);
        }
    }

    /// Only the inferred space is joined in mixed text; an encoded boundary beside it stays.
    #[test]
    fn test_repair_ligature_spaces_joins_only_the_inferred_space() {
        let witnesses = WordWitnesses::default();
        let text = "la of icina del of icial";
        let inferred = vec![text.find("of icina").unwrap() + 2];
        assert_eq!(
            repair_ligature_spaces(text, &witnesses, &inferred),
            "la oficina del of icial"
        );
    }

    /// With no witness at all, `of` before an `i`-word is English only when the text is: Spanish,
    /// Portuguese and Italian words that carry a decomposed `fi` weld, English `of inbound` does not.
    #[test]
    fn test_repair_ligature_spaces_welds_of_before_i_in_text_that_is_not_english() {
        let witnesses = WordWitnesses::default();
        for (split, joined) in [
            ("la of icina del of icial", "la oficina del oficial"),
            ("uma of icina das of iciais", "uma oficina das oficiais"),
            ("il of idio della valle", "il ofidio della valle"),
        ] {
            assert_eq!(repair_inferred(split, &witnesses), joined);
        }
        for kept in ["the of inbound call", "60% of inbound PDFs if late", "of lines"] {
            assert_eq!(repair_inferred(kept, &witnesses), kept);
        }
    }

    /// A place name that starts like a Spanish function word must not switch the English rule off:
    /// the document's lower-cased word witnesses are not read by the language check.
    #[test]
    fn english_document_that_names_los_angeles_keeps_of_inbound() {
        let witnesses: WordWitnesses = ["los", "angeles", "call"].into_iter().map(str::to_string).collect();
        assert_eq!(
            repair_inferred("the of inbound call", &witnesses),
            "the of inbound call"
        );
    }

    #[test]
    fn decomposed_fi_welds_without_a_listed_word() {
        let witnesses = WordWitnesses::default();
        assert_eq!(
            repair_inferred("to jest of icjalny dokument", &witnesses),
            "to jest oficjalny dokument"
        );
        assert_eq!(
            repair_inferred("el of icial firma el acta", &witnesses),
            "el oficial firma el acta"
        );
    }

    /// A decomposed `fi` splits Spanish `oficina` into `of icina`; the joined word attested
    /// elsewhere in the document tells it from the English boundary in `of inbound`.
    #[test]
    fn test_repair_ligature_spaces_welds_of_before_i_when_the_joined_word_is_attested() {
        let witnesses: WordWitnesses = ["oficina"].into_iter().map(str::to_string).collect();
        assert_eq!(repair_inferred("la of icina abre", &witnesses), "la oficina abre");
        assert_eq!(
            repair_inferred("the of inbound call", &witnesses),
            "the of inbound call"
        );
    }

    /// GH#1591: the fix. When either fragment is independently attested elsewhere in
    /// the document (here supplied directly, as `pipeline::collect_word_witnesses`
    /// would gather it from another page or line), the space is recognised as a real
    /// word boundary and preserved. English examples from the issue's reproducer.
    #[test]
    fn test_repair_ligature_spaces_preserves_english_word_boundaries_with_witnesses() {
        let witnesses: WordWitnesses = ["relief", "itself"].into_iter().map(str::to_string).collect();

        assert_eq!(
            repair_inferred("relief for the victims", &witnesses),
            "relief for the victims"
        );
        assert_eq!(
            repair_inferred("itself infringes the patent", &witnesses),
            "itself infringes the patent"
        );
    }

    /// GH#1591: the issue's Dutch reproducer example -- `bedrijf is` and `bedrijf komen`
    /// have identical gap geometry, glyph height and font; only whether "bedrijf" is
    /// independently attested elsewhere in the document tells them apart from a
    /// decomposed ligature.
    #[test]
    fn test_repair_ligature_spaces_preserves_dutch_word_boundary_with_witness() {
        let witnesses: WordWitnesses = ["bedrijf"].into_iter().map(str::to_string).collect();
        assert_eq!(
            repair_inferred("bedrijf is gesloten", &witnesses),
            "bedrijf is gesloten"
        );
    }

    /// GH#1591: a witness on the RIGHT fragment is equally sufficient -- the guard does
    /// not require evidence for the left fragment specifically.
    #[test]
    fn test_repair_ligature_spaces_preserves_word_boundary_via_right_witness() {
        let witnesses: WordWitnesses = ["instructions"].into_iter().map(str::to_string).collect();
        assert_eq!(repair_inferred("of instructions", &witnesses), "of instructions");
    }

    #[test]
    fn test_repair_ligature_spaces_keeps_unwitnessed_of_and_if_before_i_or_l() {
        let witnesses = WordWitnesses::default();
        assert_eq!(
            repair_inferred("60% of inbound PDFs if late", &witnesses),
            "60% of inbound PDFs if late"
        );
        assert_eq!(repair_inferred("the of fice", &witnesses), "the office");
        for kept in ["of lines", "If inbound", "Of line", "if inbound"] {
            assert_eq!(repair_inferred(kept, &witnesses), kept);
        }
        assert_eq!(repair_inferred("the if fy", &witnesses), "the iffy");
    }

    /// GH#1591: a witness shorter than `MIN_LIGATURE_WITNESS_WORD_LEN` cannot itself
    /// count as evidence -- a bare `f` fragment must never witness itself, mirroring
    /// the hyphen-witness collector's own single-letter guard.
    #[test]
    fn test_repair_ligature_spaces_single_letter_witness_is_ignored() {
        let witnesses: WordWitnesses = ["f"].into_iter().map(str::to_string).collect();
        assert_eq!(repair_inferred("f irst", &witnesses), "first");
    }

    #[test]
    fn test_clean_duplicate_comma() {
        assert_eq!(
            clean_duplicate_punctuation("simple, , self-contained"),
            "simple, self-contained"
        );
    }

    #[test]
    fn test_clean_duplicate_period() {
        assert_eq!(clean_duplicate_punctuation("end. . next"), "end. next");
    }

    #[test]
    fn test_clean_duplicate_semicolon() {
        assert_eq!(clean_duplicate_punctuation("a; ; b"), "a; b");
    }

    #[test]
    fn test_clean_duplicate_colon() {
        assert_eq!(clean_duplicate_punctuation("key: : value"), "key: value");
    }

    #[test]
    fn test_clean_duplicate_punctuation_no_change() {
        let text = "Hello, world. This is normal; right: yes";
        assert!(matches!(clean_duplicate_punctuation(text), Cow::Borrowed(_)));
    }

    #[test]
    fn test_clean_duplicate_punctuation_multiple() {
        assert_eq!(clean_duplicate_punctuation("a, , b, , c"), "a, b, c");
    }

    #[test]
    fn test_clean_duplicate_punctuation_triple() {
        assert_eq!(
            clean_duplicate_punctuation("[12, 13, 9]. Docling is designed as a simple, , , self-contained"),
            "[12, 13, 9]. Docling is designed as a simple, self-contained"
        );
    }
}

#[cfg(test)]
mod overreach_regression_tests {
    //! Regression tests: ligature repair must not fire on common punctuation
    //! patterns (sentence-final '!', footnote '*', word-final 'M').
    use super::*;

    #[test]
    fn sentence_final_exclamation_is_preserved() {
        assert_eq!(repair_contextual_ligatures("Encore du contenu!"), "Encore du contenu!");
        assert_eq!(repair_contextual_ligatures("Thank you!"), "Thank you!");
    }

    #[test]
    fn footnote_star_is_preserved() {
        assert_eq!(repair_contextual_ligatures("value*"), "value*");
        assert_eq!(
            repair_contextual_ligatures("significant* results"),
            "significant* results"
        );
    }

    #[test]
    fn word_final_uppercase_m_is_preserved() {
        assert_eq!(repair_contextual_ligatures("50 µM"), "50 µM");
        assert_eq!(repair_contextual_ligatures("about 3 µM."), "about 3 µM.");
    }

    #[test]
    fn mid_word_repairs_still_fire() {
        assert_eq!(repair_contextual_ligatures("di!erent"), "different");
        assert_eq!(repair_contextual_ligatures("speci!c"), "specific");
    }

    // Issue #1556: ':' -> "ti" and 'M' -> "tti" were removed outright (not gated) because
    // they rewrite ordinary text. Healthy documents must pass through unchanged. ~keep
    #[test]
    fn colon_and_uppercase_m_never_rewritten() {
        assert_eq!(repair_contextual_ligatures("aMb"), "aMb");
        assert_eq!(repair_contextual_ligatures("ges:one"), "ges:one");
        assert_eq!(repair_contextual_ligatures("progeM"), "progeM");
        assert_eq!(repair_contextual_ligatures("ratio:x"), "ratio:x");
        assert_eq!(repair_contextual_ligatures("TestMethodOrder"), "TestMethodOrder");
        assert_eq!(repair_contextual_ligatures("currentTimeMillis"), "currentTimeMillis");
        assert_eq!(
            repair_contextual_ligatures("TestMethodOrder(OrderAnnotation.class)"),
            "TestMethodOrder(OrderAnnotation.class)"
        );
        assert_eq!(
            repair_contextual_ligatures("engine:junit-jupiter"),
            "engine:junit-jupiter"
        );
        assert_eq!(repair_contextual_ligatures("class:example"), "class:example");
        assert_eq!(
            repair_contextual_ligatures("method:skippedTest()"),
            "method:skippedTest()"
        );
    }

    #[test]
    fn a_soft_hyphen_after_an_accent_or_apostrophe_stays_invisible() {
        assert_eq!(normalize_text_encoding("cafe\u{301}\u{AD}teria"), "cafe\u{301}teria");
        assert_eq!(normalize_text_encoding("l\u{2019}\u{AD}eau"), "l\u{2019}eau");
    }

    #[test]
    fn a_soft_hyphen_after_a_virama_tone_mark_or_joiner_stays_invisible() {
        assert_eq!(
            normalize_text_encoding("\u{935}\u{93F}\u{926}\u{94D}\u{AD}\u{92F}\u{93E}\u{932}\u{92F}"),
            "\u{935}\u{93F}\u{926}\u{94D}\u{92F}\u{93E}\u{932}\u{92F}"
        );
        assert_eq!(
            normalize_text_encoding("\u{E17}\u{E35}\u{E48}\u{AD}\u{E19}\u{E35}\u{E48}"),
            "\u{E17}\u{E35}\u{E48}\u{E19}\u{E35}\u{E48}"
        );
        assert_eq!(
            normalize_text_encoding("\u{995}\u{9CD}\u{200D}\u{AD}\u{9B7}"),
            "\u{995}\u{9CD}\u{200D}\u{9B7}"
        );
    }

    #[test]
    fn a_soft_hyphen_after_a_mark_still_shows_before_a_digit() {
        assert_eq!(normalize_text_encoding("\u{926}\u{94D}\u{AD}7"), "\u{926}\u{94D}-7");
    }
}
