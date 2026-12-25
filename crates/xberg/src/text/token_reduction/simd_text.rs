use crate::text::token_reduction::core::run_closes_a_word;
use crate::text::utf8_validation;
use memchr::{memchr, memchr3};

pub struct SimdTextProcessor;

impl Default for SimdTextProcessor {
    fn default() -> Self {
        Self
    }
}

impl SimdTextProcessor {
    pub(crate) fn new() -> Self {
        Self
    }

    pub(crate) fn clean_punctuation(&self, text: &str) -> String {
        let bytes = text.as_bytes();
        let mut result = Vec::with_capacity(text.len());
        let mut i = 0;
        let len = bytes.len();

        while i < len {
            match self.find_next_punctuation(bytes, i) {
                Some(offset) => {
                    if offset > 0 {
                        result.extend_from_slice(&bytes[i..i + offset]);
                        i += offset;
                    }
                }
                None => {
                    result.extend_from_slice(&bytes[i..]);
                    break;
                }
            }

            if i >= len {
                break;
            }

            let sequence_end = self.find_complex_punctuation_sequence_end(bytes, i);

            let run = &bytes[i..sequence_end];
            // A mix such as `.,` after an abbreviation is two marks, not a repeat.
            let repeats = run.iter().all(|&b| b == run[0]) || run.iter().all(|&b| matches!(b, b'!' | b'?'));
            if repeats && run_closes_a_word(text, i, sequence_end) {
                result.push(run[0]);
            } else {
                result.extend_from_slice(run);
            }

            i = sequence_end;
        }

        utf8_validation::string_from_utf8(result).unwrap_or_else(|_| text.to_string())
    }

    #[inline]
    fn is_repeated_punctuation(&self, byte: u8) -> bool {
        matches!(byte, b'!' | b'?' | b'.' | b',')
    }

    fn find_complex_punctuation_sequence_end(&self, bytes: &[u8], start: usize) -> usize {
        let mut i = start + 1;

        while i < bytes.len() && self.is_repeated_punctuation(bytes[i]) {
            i += 1;
        }

        i
    }

    #[inline]
    fn find_next_punctuation(&self, bytes: &[u8], start: usize) -> Option<usize> {
        let search = &bytes[start..];
        let primary = memchr3(b'!', b'?', b'.', search);
        let comma = memchr(b',', search);

        match (primary, comma) {
            (Some(p), Some(c)) => Some(p.min(c)),
            (Some(p), None) => Some(p),
            (None, Some(c)) => Some(c),
            (None, None) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::token_reduction::core::PunctuationCleaner;

    #[test]
    fn test_clean_punctuation() {
        let processor = SimdTextProcessor::new();
        let input = "What???!!! Really... Yes,,,";
        let result = processor.clean_punctuation(input);
        assert_eq!(result, "What? Really. Yes,");
    }

    #[test]
    fn should_keep_punctuation_runs_that_do_not_end_a_word() {
        let processor = SimdTextProcessor::new();
        let input = "pages 1..10, see ../../a.md and cd .. or a ?? b, x,,y, etc., then";

        assert_eq!(processor.clean_punctuation(input), input);
        assert_eq!(PunctuationCleaner::clean_punctuation_optimized(input), input);
    }

    #[test]
    fn test_clean_punctuation_large_ascii_block() {
        let processor = SimdTextProcessor::new();
        let mut input = "a".repeat(1024);
        input.push_str("!!!");
        let expected = format!("{}!", "a".repeat(1024));

        let result = processor.clean_punctuation(&input);
        assert_eq!(result, expected);
    }
}
