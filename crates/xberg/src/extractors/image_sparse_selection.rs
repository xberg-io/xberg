//! Chooses between two sparse reads of a picture when neither has a robust confidence distribution.

use std::collections::HashMap;

use super::{SPARSE_IMAGE_OCR_MIN_JUDGEABLE_WORDS, usable_word_confidences};
use crate::types::{ExtractedDocument, OcrElementLevel};

/// Recognition confidence from which a word of a sparse page counts as clearly read. ~keep
const CLEAR_WORD_CONFIDENCE: f64 = 0.80;
/// Fewest letters or digits of a clearly read word: marks and short scraps of a misread background
/// reach a high confidence too. ~keep
const CLEAR_WORD_MIN_CHARACTERS: usize = 3;

/// Recognition confidence from which a word of the primary must not be lost, whatever its length: a
/// unit such as `kg` is worth as much as a long word. ~keep
const PRESERVED_WORD_CONFIDENCE: f64 = 0.80;
/// The same for a lone letter or digit. A stray mark of a photo reads as one at 0.80
/// (`textocr_scene_02.jpg` reads a `4` that is not printed on it). ~keep
const PRESERVED_CHARACTER_CONFIDENCE: f64 = 0.90;

/// Most words, noise included, that a read may hold for each of its clear words. `cord_receipt_16.jpg`
/// reads 6 clear words among 20; the sideways page `complex_document_rotated_270.png` reads 5 among 63
/// by chance. ~keep
const WORDS_PER_CLEAR_WORD: usize = 5;

/// Whether `fallback` holds enough clearly read words to vouch for itself beside its noise, and keeps
/// what the primary is sure of. On a photo the background reads as a few low-confidence marks
/// beside the text, and one such mark more or less must not decide between the text and a read of
/// nothing (#5204). A word that only the primary is sure of, or sure of more often, keeps the primary. ~keep
pub(super) fn reads_clearly_more(primary: &ExtractedDocument, fallback: &ExtractedDocument) -> bool {
    let clear = clear_word_count(fallback);
    clear >= SPARSE_IMAGE_OCR_MIN_JUDGEABLE_WORDS
        && clear * WORDS_PER_CLEAR_WORD >= usable_word_confidences(fallback).len()
        && clear > clear_word_count(primary)
        && keeps_certain_words(primary, fallback)
}

/// Whether `fallback` is sure of each word of the primary at least as many times. ~keep
fn keeps_certain_words(primary: &ExtractedDocument, fallback: &ExtractedDocument) -> bool {
    let kept = certain_word_counts(fallback);
    certain_word_counts(primary)
        .iter()
        .all(|(word, count)| kept.get(word).is_some_and(|kept| kept >= count))
}

fn certain_word_counts(result: &ExtractedDocument) -> HashMap<&str, usize> {
    let mut counts = HashMap::new();
    for (word, confidence) in words(result) {
        let certain = match alphanumeric_count(word) {
            0 => false,
            1 => confidence >= PRESERVED_CHARACTER_CONFIDENCE,
            _ => confidence >= PRESERVED_WORD_CONFIDENCE,
        };
        if certain {
            *counts.entry(word).or_insert(0) += 1;
        }
    }
    counts
}

fn clear_word_count(result: &ExtractedDocument) -> usize {
    words(result)
        .filter(|(word, confidence)| {
            *confidence >= CLEAR_WORD_CONFIDENCE && alphanumeric_count(word) >= CLEAR_WORD_MIN_CHARACTERS
        })
        .count()
}

fn alphanumeric_count(word: &str) -> usize {
    word.chars().filter(|character| character.is_alphanumeric()).count()
}

fn words(result: &ExtractedDocument) -> impl Iterator<Item = (&str, f64)> {
    result
        .ocr_elements
        .iter()
        .filter(|element| element.level == OcrElementLevel::Word)
        .map(|element| (element.text.trim(), element.confidence.recognition))
}

#[cfg(test)]
mod tests {
    use super::super::{has_robust_word_confidence_distribution, should_select_sparse_fallback};
    use super::*;
    use crate::types::{OcrConfidence, OcrElement};

    /// The second read of `images/textocr_scene_02.jpg`, as Tesseract 5.5.6 returns it.
    const PHOTO_FALLBACK: [(&str, f64); 17] = [
        ("ORGANIC", 0.95),
        ("FAIR", 0.96),
        ("TRADE", 0.96),
        ("ORGANIC", 0.95),
        ("FAIR", 0.95),
        ("TRADE", 0.96),
        ("DARK", 0.95),
        ("CHOCOLAT", 0.92),
        ("DARK", 0.95),
        ("-", 0.0),
        ("\u{2014}.", 0.11),
        (":", 0.40),
        ("7O%", 0.68),
        ("cacao", 0.78),
        ("CHOCOLATE", 0.96),
        ("7O%", 0.49),
        ("Cacag", 0.32),
    ];

    fn read(words: &[(&str, f64)]) -> ExtractedDocument {
        ExtractedDocument {
            ocr_elements: words
                .iter()
                .map(|(text, recognition)| OcrElement {
                    text: (*text).to_string(),
                    confidence: OcrConfidence {
                        recognition: *recognition,
                        ..Default::default()
                    },
                    level: OcrElementLevel::Word,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn photo_text_beside_two_noise_marks_replaces_a_read_of_nothing() {
        let primary = read(&[("(ho", 0.42), ("=", 0.06), ("ia", 0.37), ("ad", 0.30), ("OGum", 0.20)]);
        let fallback = read(&PHOTO_FALLBACK);
        assert!(!has_robust_word_confidence_distribution(&primary));
        assert!(!has_robust_word_confidence_distribution(&fallback));
        assert!(should_select_sparse_fallback(&primary, &fallback));
    }

    #[test]
    fn receipt_lines_beside_a_noisy_background_replace_a_read_without_clear_words() {
        let primary = read(&[("Pies", 0.2), ("oe", 0.5), ("_", 0.0), ("ae", 0.3), ("iL", 0.1)]);
        let words: Vec<_> = [("TOTAL", 0.95); 6].into_iter().chain([("ee", 0.1); 14]).collect();
        let fallback = read(&words);
        assert!(!has_robust_word_confidence_distribution(&fallback));
        assert!(should_select_sparse_fallback(&primary, &fallback));
    }

    #[test]
    fn a_clear_amount_that_only_the_primary_reads_keeps_the_primary() {
        let fallback = read(&PHOTO_FALLBACK);
        let with_word = |word| read(&[(word, 0.95), ("-", 0.0), ("|", 0.05), ("~", 0.1)]);
        assert!(should_select_sparse_fallback(&with_word("DARK"), &fallback));
        assert!(!should_select_sparse_fallback(&with_word("45,455"), &fallback));
    }

    #[test]
    fn a_robust_primary_is_kept_beside_a_noisy_fallback() {
        let primary = read(&[("DARK", 0.95)]);
        assert!(!should_select_sparse_fallback(&primary, &read(&PHOTO_FALLBACK)));
    }

    #[test]
    fn a_short_word_that_only_the_primary_reads_keeps_the_primary() {
        for (word, confidence) in [
            ("42", 0.95),
            ("7", 0.95),
            ("5%", 0.95),
            ("kg", 0.95),
            ("kg", 0.80),
            ("L", 0.95),
        ] {
            let primary = read(&[(word, confidence), ("-", 0.0), ("|", 0.05), ("~", 0.1)]);
            let mut words = PHOTO_FALLBACK.to_vec();
            assert!(!has_robust_word_confidence_distribution(&primary), "{word}");
            assert!(!has_robust_word_confidence_distribution(&read(&words)), "{word}");
            assert!(!should_select_sparse_fallback(&primary, &read(&words)), "{word}");
            words.push((word, 0.95));
            assert!(should_select_sparse_fallback(&primary, &read(&words)), "{word}");
        }
    }

    #[test]
    fn a_stray_digit_of_the_primary_does_not_keep_it() {
        let primary = read(&[("4", 0.80), ("(ho", 0.5), ("=", 0.42), ("OGum", 0.07)]);
        assert!(should_select_sparse_fallback(&primary, &read(&PHOTO_FALLBACK)));
    }

    #[test]
    fn a_word_that_the_primary_reads_more_often_keeps_the_primary() {
        for (word, kept) in [("45,455", 1), ("42", 1), ("kg", 1)] {
            let primary = read(&[(word, 0.95), (word, 0.95), ("-", 0.0), ("|", 0.05), ("~", 0.1)]);
            let mut words = PHOTO_FALLBACK.to_vec();
            words.extend(vec![(word, 0.95); kept]);
            assert!(!should_select_sparse_fallback(&primary, &read(&words)), "{word}");
            words.push((word, 0.95));
            assert!(should_select_sparse_fallback(&primary, &read(&words)), "{word}");
        }
    }

    #[test]
    fn a_primary_with_as_many_clear_words_is_kept() {
        let mut words = PHOTO_FALLBACK.to_vec();
        words.push(("~", 0.1));
        let primary = read(&words);
        assert!(!has_robust_word_confidence_distribution(&primary));
        assert!(!should_select_sparse_fallback(&primary, &read(&PHOTO_FALLBACK)));
    }

    #[test]
    fn a_fallback_without_enough_clear_words_is_refused() {
        let primary = read(&[("fi", 0.1)]);
        let marks: Vec<_> = (0..12)
            .map(|index| if index < 9 { ("ee", 0.95) } else { ("-", 0.0) })
            .collect();
        let four_words: Vec<_> = [("DARK", 0.95); 4].into_iter().chain([("-", 0.0); 2]).collect();
        let sideways_page: Vec<_> = [("DARK", 0.95); 5].into_iter().chain([("ee", 0.1); 58]).collect();
        for (name, words) in [
            ("short marks", marks),
            ("four clear words", four_words),
            ("five clear words by chance on a sideways page", sideways_page),
        ] {
            let fallback = read(&words);
            assert!(!has_robust_word_confidence_distribution(&fallback), "{name}");
            assert!(!should_select_sparse_fallback(&primary, &fallback), "{name}");
        }
    }
}
