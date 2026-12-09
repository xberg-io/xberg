//! Spacing accent glyphs and the combining marks they stand for when drawn over a letter.

use std::borrow::Cow;
use unicode_normalization::UnicodeNormalization;

/// The combining mark a spacing accent glyph stands for when it is drawn over a letter.
pub fn spacing_accent_combining_mark(spacing: char) -> Option<char> {
    Some(match spacing {
        '\u{00B4}' => '\u{0301}',
        '\u{0060}' => '\u{0300}',
        '\u{005E}' => '\u{0302}',
        '\u{02C6}' => '\u{0302}',
        '\u{007E}' => '\u{0303}',
        '\u{02DC}' => '\u{0303}',
        '\u{00A8}' => '\u{0308}',
        '\u{00AF}' => '\u{0304}',
        '\u{02C9}' => '\u{0304}',
        '\u{00B8}' => '\u{0327}',
        '\u{02DA}' => '\u{030A}',
        _ => return None,
    })
}

/// `text` with every spacing accent that directly precedes a letter composed into that
/// letter, in NFC, as span extraction composes an accent drawn over its letter. This is a
/// comparison form for text read with and without that composition, since it ignores where
/// the accent was drawn; text with no such pair is returned as is.
pub fn compose_spacing_accents(text: &str) -> Cow<'_, str> {
    let mut chars = text.chars().peekable();
    let mut unfolded = String::new();
    let mut changed = false;
    while let Some(glyph) = chars.next() {
        match (spacing_accent_combining_mark(glyph), chars.peek()) {
            (Some(mark), Some(&letter)) if letter.is_alphabetic() => {
                unfolded.push(letter);
                unfolded.push(mark);
                chars.next();
                changed = true;
            }
            _ => unfolded.push(glyph),
        }
    }
    if changed {
        Cow::Owned(unfolded.nfc().collect())
    } else {
        Cow::Borrowed(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spacing_accent_before_a_letter_composes_into_it() {
        assert_eq!(compose_spacing_accents("\u{b4}Ecole du nord"), "\u{c9}cole du nord");
        assert_eq!(compose_spacing_accents("na\u{a8}ive `a"), "na\u{ef}ve \u{e0}");
    }

    #[test]
    fn text_without_an_accent_before_a_letter_is_borrowed() {
        for text in ["\u{c9}cole", "x ^2 \u{b4}", "e\u{301}"] {
            assert!(matches!(compose_spacing_accents(text), Cow::Borrowed(same) if same == text));
        }
    }
}
