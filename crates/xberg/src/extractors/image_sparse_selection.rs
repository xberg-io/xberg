//! Chooses between two sparse reads of a picture when neither has a robust confidence distribution.

use super::{SPARSE_IMAGE_OCR_MIN_JUDGEABLE_WORDS, usable_word_confidences};
use crate::types::{ExtractedDocument, OcrElementLevel};

/// Recognition confidence from which a word of a sparse page counts as clearly read. ~keep
const CLEAR_WORD_CONFIDENCE: f64 = 0.80;
/// Fewest letters or digits of a clearly read word: marks and short scraps of a misread background
/// reach a high confidence too. ~keep
const CLEAR_WORD_MIN_CHARACTERS: usize = 3;

/// Most words, noise included, that a read may hold for each of its clear words. `cord_receipt_16.jpg`
/// reads 6 clear words among 20; the sideways page `complex_document_rotated_270.png` reads 5 among 63
/// by chance. ~keep
const WORDS_PER_CLEAR_WORD: usize = 5;

/// Whether `fallback` holds enough clearly read words to vouch for itself beside its noise, and every
/// clear word of the primary among them. On a photo the background reads as a few low-confidence marks
/// beside the text, and one such mark more or less must not decide between the text and a read of
/// nothing (#5204). A clear word that only the primary read, such as an amount, keeps the primary. ~keep
pub(super) fn reads_clearly_more(primary: &ExtractedDocument, fallback: &ExtractedDocument) -> bool {
    let clear: Vec<&str> = clear_words(fallback).collect();
    clear.len() >= SPARSE_IMAGE_OCR_MIN_JUDGEABLE_WORDS
        && clear.len() * WORDS_PER_CLEAR_WORD >= usable_word_confidences(fallback).len()
        && clear.len() > clear_words(primary).count()
        && clear_words(primary).all(|word| clear.contains(&word))
}

fn clear_words(result: &ExtractedDocument) -> impl Iterator<Item = &str> {
    result
        .ocr_elements
        .iter()
        .filter(|element| {
            element.level == OcrElementLevel::Word && element.confidence.recognition >= CLEAR_WORD_CONFIDENCE
        })
        .map(|element| element.text.trim())
        .filter(|text| {
            text.chars().filter(|character| character.is_alphanumeric()).count() >= CLEAR_WORD_MIN_CHARACTERS
        })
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
