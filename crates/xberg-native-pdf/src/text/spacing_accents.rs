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

/// `text` without its accents: decomposed (NFD), with every spacing accent and every
/// combining mark dropped. Span extraction composes an accent drawn over a letter into the
/// letter after it (`´Ecole` → `École`) or the letter before it (`Fro¨hlich` → `Fröhlich`),
/// and other reads of the same glyphs keep it apart, so text read both ways is compared
/// in this form. Text with no accent is returned as is.
pub fn without_accents(text: &str) -> Cow<'_, str> {
    use unicode_normalization::char::canonical_combining_class;

    let is_accent =
        |glyph: char| spacing_accent_combining_mark(glyph).is_some() || canonical_combining_class(glyph) != 0;
    if text.is_ascii() && !text.chars().any(is_accent) {
        return Cow::Borrowed(text);
    }
    let stripped: String = text.nfd().filter(|&glyph| !is_accent(glyph)).collect();
    if stripped == text {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(stripped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accents_are_dropped_on_either_side_of_their_letter() {
        assert_eq!(without_accents("\u{b4}Ecole du nord"), "Ecole du nord");
        assert_eq!(without_accents("\u{c9}cole du nord"), "Ecole du nord");
        assert_eq!(without_accents("Fro\u{a8}hlich"), "Frohlich");
        assert_eq!(without_accents("Fr\u{f6}hlich"), "Frohlich");
        assert_eq!(without_accents("x^2 ~half `a"), "x2 half a");
    }

    #[test]
    fn text_without_an_accent_is_borrowed() {
        for text in ["Ecole", "\u{131}stanbul \u{6771}\u{4eac}", ""] {
            assert!(matches!(without_accents(text), Cow::Borrowed(same) if same == text));
        }
    }
}
