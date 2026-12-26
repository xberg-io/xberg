use once_cell::sync::Lazy;
use regex::{Captures, Regex};
use std::borrow::Cow;

static REPEATED_EXCLAMATION: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"[!]{2,}").expect("Repeated exclamation regex pattern is valid and should compile"));
static REPEATED_QUESTION: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"[?]{2,}").expect("Repeated question regex pattern is valid and should compile"));
static REPEATED_COMMA: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"[,]{2,}").expect("Repeated comma regex pattern is valid and should compile"));

/// Handles punctuation cleaning and normalization.
pub struct PunctuationCleaner;

impl PunctuationCleaner {
    /// Cleans excessive punctuation from text using optimized Cow pattern.
    pub(crate) fn clean_punctuation_optimized(text: &str) -> String {
        let mut result = Cow::Borrowed(text);

        for (pattern, single) in [
            (&REPEATED_EXCLAMATION, "!"),
            (&REPEATED_QUESTION, "?"),
            (&REPEATED_COMMA, ","),
        ] {
            if pattern.is_match(&result) {
                let replaced = pattern.replace_all(&result, |found: &Captures| {
                    let run = found.get_match();
                    if run_closes_a_word(&result, run.start(), run.end()) {
                        single.to_string()
                    } else {
                        run.as_str().to_string()
                    }
                });
                result = Cow::Owned(replaced.into_owned());
            }
        }

        result.into_owned()
    }
}

/// Whether the punctuation run at `start..end` ends a word of prose. Only such a run can lose
/// its repeats: elsewhere it is part of a range, a path or an operator.
pub(crate) fn run_closes_a_word(text: &str, start: usize, end: usize) -> bool {
    let follows_word = text[..start]
        .chars()
        .next_back()
        .is_some_and(|c| c.is_alphanumeric() || matches!(c, ')' | ']'));
    let ends_word = text[end..]
        .chars()
        .next()
        .is_none_or(|c| c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\''));
    follows_word && ends_word
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_punctuation_normalization() {
        let input = "Text!!!!!! with????? excessive,,,,,, punctuation";
        let result = PunctuationCleaner::clean_punctuation_optimized(input);

        assert!(!result.contains("!!!!!!"));
        assert!(!result.contains("?????"));
        assert!(!result.contains(",,,,,,"));
    }

    #[test]
    fn test_punctuation_no_change() {
        let input = "Text with normal punctuation!";
        let result = PunctuationCleaner::clean_punctuation_optimized(input);
        assert_eq!(result, input);
    }
}
