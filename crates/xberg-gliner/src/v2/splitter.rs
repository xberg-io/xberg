use regex::Regex;

use crate::{Result, Token};

pub(crate) const V2_SPLITTER_REGEX: &str =
    r"(?i)(?:https?://[^\s]+|www\.[^\s]+)|[a-z0-9._%+-]+@[a-z0-9.-]+\.[a-z]{2,}|@[a-z0-9_]+|\w+(?:[-_]\w+)*|\S";

/// GLiNER2 word splitter. Matches the original text and lowercases only the
/// token value, as the `fastino/gliner2` reference preprocessing does, so byte
/// offsets always index the caller's string.
pub struct V2Splitter {
    regex: Regex,
}

impl V2Splitter {
    pub fn new() -> Result<Self> {
        Ok(Self {
            regex: Regex::new(V2_SPLITTER_REGEX)?,
        })
    }

    pub fn split(&self, input: &str) -> Vec<Token> {
        self.regex
            .find_iter(input)
            .map(|m| Token::new(m.start(), m.end(), &m.as_str().to_lowercase()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_and_lowercases_plain_words() {
        let splitter = V2Splitter::new().expect("valid regex");
        let tokens = splitter.split("Steve Jobs founded Apple Inc.");
        let texts: Vec<&str> = tokens.iter().map(Token::text).collect();
        assert_eq!(texts, vec!["steve", "jobs", "founded", "apple", "inc", "."]);
    }

    #[test]
    fn matches_emails_and_urls_as_single_tokens() {
        let splitter = V2Splitter::new().expect("valid regex");
        let tokens = splitter.split("contact ada@example.com or https://example.com/path now");
        let texts: Vec<&str> = tokens.iter().map(Token::text).collect();
        assert_eq!(
            texts,
            vec!["contact", "ada@example.com", "or", "https://example.com/path", "now"]
        );
    }

    #[test]
    fn preserves_byte_offsets_into_original_text() {
        let splitter = V2Splitter::new().expect("valid regex");
        let text = "Apple Inc. was founded in Cupertino.";
        let tokens = splitter.split(text);
        let cupertino = tokens.iter().find(|token| token.text() == "cupertino").expect("found");
        assert_eq!(&text[cupertino.start()..cupertino.end()], "Cupertino");
    }

    #[test]
    fn offsets_index_the_original_text_when_lowercasing_changes_length() {
        let splitter = V2Splitter::new().expect("valid regex");
        // Dotted capital I grows when lowercased; the Kelvin and ohm signs shrink. ~keep
        for text in [
            "\u{130}stanbul Ada Lovelace",
            "\u{212A}elvin Ada",
            "\u{2126} Ada Lovelace",
        ] {
            let tokens = splitter.split(text);
            assert!(!tokens.is_empty(), "{text}");
            for token in &tokens {
                let source = text.get(token.start()..token.end()).map(str::to_lowercase);
                assert_eq!(source.as_deref(), Some(token.text()), "{text}");
            }
        }
    }
}
