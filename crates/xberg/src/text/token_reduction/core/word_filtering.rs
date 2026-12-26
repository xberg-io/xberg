use crate::text::token_reduction::cjk_utils::CjkTokenizer;
use ahash::AHashMap;

use super::analysis::TextAnalyzer;

/// Handles word filtering and token removal operations.
pub struct WordFilter {
    cjk_tokenizer: CjkTokenizer,
    /// Mirrors `TokenReductionConfig::preserve_important_words` (#269): when
    /// `true`, words with "important" characteristics (all-caps, digits,
    /// mixed case, very long) are always kept by
    /// [`Self::remove_additional_common_words`] regardless of frequency;
    /// when `false`, those words are judged by the same frequency/length
    /// heuristics as everything else.
    preserve_important_words: bool,
}

impl WordFilter {
    pub(crate) fn new(preserve_important_words: bool) -> Self {
        Self {
            cjk_tokenizer: CjkTokenizer::new(),
            preserve_important_words,
        }
    }

    /// Removes additional common words based on frequency and characteristics.
    pub(crate) fn remove_additional_common_words(&self, text: &str) -> String {
        let source_words: Vec<Vec<String>> = text
            .split_whitespace()
            .map(|word| self.universal_tokenize(word))
            .collect();
        let words = source_words.concat();

        if words.len() < 4 {
            return text.to_string();
        }

        let (word_freq, avg_length) = Self::compute_word_frequency_and_average_length(&words);
        let original_count = words.len();
        let has_cjk_content = text.chars().any(|c| c as u32 >= 0x4E00 && (c as u32) <= 0x9FFF);

        let keeps_by_frequency = |word: &String| self.keeps_by_frequency(word, &word_freq, avg_length);
        let kept_count = words.iter().filter(|word| keeps_by_frequency(word)).count();

        let fallback_threshold = if has_cjk_content {
            original_count / 5
        } else {
            original_count / 3
        };

        if kept_count < fallback_threshold {
            Self::rejoin(&source_words, |word| self.keeps_by_fallback(word))
        } else {
            Self::rejoin(&source_words, keeps_by_frequency)
        }
    }

    /// Builds the lowercased-clean-word frequency map and the average clean-word length
    /// across `words`, in a single pass.
    fn compute_word_frequency_and_average_length(words: &[String]) -> (AHashMap<String, i32>, f32) {
        let estimated_unique = (words.len() as f32 * 0.7).ceil() as usize;
        let mut word_freq = AHashMap::with_capacity(estimated_unique);
        let mut word_lengths = Vec::with_capacity(words.len());

        for word in words {
            let clean_word = if word.chars().all(|c| c.is_alphabetic()) {
                word.to_lowercase()
            } else {
                word.chars()
                    .filter(|c| c.is_alphabetic())
                    .collect::<String>()
                    .to_lowercase()
            };

            if !clean_word.is_empty() {
                *word_freq.entry(clean_word.clone()).or_insert(0) += 1;
                word_lengths.push(clean_word.chars().count());
            }
        }

        let avg_length = if !word_lengths.is_empty() {
            word_lengths.iter().sum::<usize>() as f32 / word_lengths.len() as f32
        } else {
            5.0
        };

        (word_freq, avg_length)
    }

    /// Keeps a word when it is important (and preservation is enabled), infrequent and at
    /// least 80% of the average length, or at least 150% of the average length.
    fn keeps_by_frequency(&self, word: &str, word_freq: &AHashMap<String, i32>, avg_length: f32) -> bool {
        let clean_word = if word.chars().all(|c| c.is_alphabetic()) {
            word.to_lowercase()
        } else {
            word.chars()
                .filter(|c| c.is_alphabetic())
                .collect::<String>()
                .to_lowercase()
        };

        if clean_word.is_empty() {
            return true;
        }

        let freq = word_freq.get(&clean_word).unwrap_or(&0);
        let word_len = clean_word.chars().count() as f32;

        (self.preserve_important_words && TextAnalyzer::has_important_characteristics(word))
            || (*freq <= 2 && word_len >= avg_length * 0.8)
            || (word_len >= avg_length * 1.5)
    }

    /// Looser fallback filter used when [`Self::keeps_by_frequency`] drops too much
    /// of the text: keeps any word at least 3 characters long, plus important words when
    /// preservation is enabled.
    fn keeps_by_fallback(&self, word: &str) -> bool {
        let clean_word = if word.chars().all(|c| c.is_alphabetic()) {
            word.to_lowercase()
        } else {
            word.chars().filter(|c| c.is_alphabetic()).collect::<String>()
        };

        clean_word.is_empty()
            || clean_word.chars().count() >= 3
            || (self.preserve_important_words && TextAnalyzer::has_important_characteristics(word))
    }

    /// Puts the kept tokens back together: the tokens of one source word without a space,
    /// the source words with one.
    fn rejoin(source_words: &[Vec<String>], keep: impl Fn(&String) -> bool) -> String {
        source_words
            .iter()
            .map(|tokens| {
                tokens
                    .iter()
                    .filter(|token| keep(token))
                    .map(String::as_str)
                    .collect::<String>()
            })
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Universal tokenizer that handles both CJK and non-CJK text.
    pub(crate) fn universal_tokenize(&self, text: &str) -> Vec<String> {
        self.cjk_tokenizer.tokenize_mixed_text(text)
    }
}

impl Default for WordFilter {
    fn default() -> Self {
        Self::new(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_universal_tokenize_english() {
        let filter = WordFilter::new(true);
        let tokens = filter.universal_tokenize("hello world test");
        assert_eq!(tokens, vec!["hello", "world", "test"]);
    }

    #[test]
    fn test_universal_tokenize_cjk() {
        let filter = WordFilter::new(true);
        let tokens = filter.universal_tokenize("中文");
        assert!(!tokens.is_empty());
    }

    #[test]
    fn should_keep_the_spaces_of_the_source_around_cjk_words() {
        let filter = WordFilter::new(true);

        let result = filter.remove_additional_common_words("documentation 北京大学 implementation specification");

        assert_eq!(result, "documentation 北京大学 implementation specification");
    }

    #[test]
    fn test_fallback_threshold() {
        let filter = WordFilter::new(true);
        let input = "a the is of to in for on at by";
        let result = filter.remove_additional_common_words(input);
        assert!(!result.is_empty());
    }

    /// Shared fixture for the `preserve_important_words` tests below.
    ///
    /// Fifteen distinct long words (each appearing once) keep
    /// `filtered_words` comfortably above the fallback threshold on their
    /// own — via the frequency/length heuristic, independent of
    /// `preserve_important_words` — so the fallback path (which would mask
    /// the effect under test by keeping every word of length >= 3) never
    /// triggers. "CEO" (all-caps, len 3) repeats three times and is short
    /// relative to the average word length, so neither of those heuristics
    /// keeps it: only `has_important_characteristics` does (#269).
    const IMPORTANT_WORD_FIXTURE: &str = "documentation implementation specification organization architecture \
         infrastructure optimization configuration authentication authorization synchronization virtualization \
         containerization orchestration serialization CEO CEO CEO";

    #[test]
    fn preserve_important_words_true_keeps_the_acronym() {
        let filter = WordFilter::new(true);
        let result = filter.remove_additional_common_words(IMPORTANT_WORD_FIXTURE);
        assert!(result.contains("CEO"), "expected CEO to survive, got: {result}");
    }

    #[test]
    fn preserve_important_words_false_lets_the_acronym_be_removed() {
        let filter = WordFilter::new(false);
        let result = filter.remove_additional_common_words(IMPORTANT_WORD_FIXTURE);
        assert!(
            !result.contains("CEO"),
            "expected CEO to be removed once the important-word guard is disabled, got: {result}"
        );
    }
}
