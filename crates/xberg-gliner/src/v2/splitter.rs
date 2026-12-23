use regex::Regex;

use crate::{Result, Token};

/// The reference word pattern without its email branch: as an alternative of the
/// scanning pattern, that branch is retried at every token and reads to the end
/// of each run of local-part characters, which is quadratic. Emails are located
/// from their `@` instead.
pub(crate) const V2_SPLITTER_REGEX: &str = r"(?i)(?:https?://[^\s]+|www\.[^\s]+)|@[a-z0-9_]+|\w+(?:[-_]\w+)*|\S";

/// The domain part of an email, matched right after its `@`.
const EMAIL_DOMAIN_REGEX: &str = r"(?i)^[a-z0-9.-]+\.[a-z]{2,}";

/// Byte offsets of one email in the input.
struct EmailCandidate {
    local_start: usize,
    at: usize,
    end: usize,
}

/// The characters Python's case-insensitive `[a-z0-9._%+-]` accepts, which
/// include U+0130, U+0131, U+017F and U+212A.
fn is_email_local_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "._%+-\u{130}\u{131}\u{17f}\u{212a}".contains(c)
}

/// Every email in `input`, in order. `@` is in neither the local-part nor the
/// domain class, so the scans around different `@` never overlap: linear time.
fn email_candidates(input: &str, domain: &Regex) -> Vec<EmailCandidate> {
    input
        .match_indices('@')
        .filter_map(|(at, _)| {
            let (local_start, _) = input[..at]
                .char_indices()
                .rev()
                .take_while(|&(_, c)| is_email_local_char(c))
                .last()?;
            let end = at + 1 + domain.find(&input[at + 1..])?.end();
            Some(EmailCandidate { local_start, at, end })
        })
        .collect()
}

/// GLiNER2 word splitter. Matches the original text and lowercases only the
/// token value, as the `fastino/gliner2` reference preprocessing does, so byte
/// offsets always index the caller's string.
pub struct V2Splitter {
    regex: Regex,
    email_domain: Regex,
}

impl V2Splitter {
    pub fn new() -> Result<Self> {
        Ok(Self {
            regex: Regex::new(V2_SPLITTER_REGEX)?,
            email_domain: Regex::new(EMAIL_DOMAIN_REGEX)?,
        })
    }

    pub fn split(&self, input: &str) -> Vec<Token> {
        let mut emails = email_candidates(input, &self.email_domain).into_iter().peekable();
        let mut tokens = Vec::new();
        let mut position = 0;
        while let Some(word) = self.regex.find_at(input, position) {
            let start = word.start();
            let mut end = word.end();
            while emails.next_if(|email| email.at <= start).is_some() {}
            // A URL that runs past the `@` wins over the email, as it does in the reference. ~keep
            if let Some(email) = emails.next_if(|email| email.local_start <= start && end <= email.at) {
                end = email.end;
            }
            tokens.push(Token::new(start, end, &input[start..end].to_lowercase()));
            position = end;
        }
        tokens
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

    #[test]
    fn email_scan_matches_the_single_pattern_it_replaces() {
        let single = Regex::new(
            r"(?i)(?:https?://[^\s]+|www\.[^\s]+)|[a-z0-9._%+-]+@[a-z0-9.-]+\.[a-z]{2,}|@[a-z0-9_]+|\w+(?:[-_]\w+)*|\S",
        )
        .expect("valid regex");
        let splitter = V2Splitter::new().expect("valid regex");
        for text in [
            "Mail Ada.Lovelace@Example.co.uk, now.",
            "\u{e9}_ab@x.io and foo.www.bar@x.com",
            "https://user@host.com/x www.a.com@b.co",
            "a@@b.com a@b @handle q@r.st.",
            "a@b.com@c.de a@b.com.d@e.fg",
            "@x.com .@x.yz trailing@",
            // A URL that runs past the end of the email inside it wins. ~keep
            "www.a.com@b.co/x",
            // Non-ASCII letters that match `[a-z]` case-insensitively. ~keep
            "\u{212a}im@x.io a\u{17f}b@x.io",
        ] {
            let expected: Vec<(usize, usize, String)> = single
                .find_iter(text)
                .map(|m| (m.start(), m.end(), m.as_str().to_lowercase()))
                .collect();
            let actual: Vec<(usize, usize, String)> = splitter
                .split(text)
                .iter()
                .map(|t| (t.start(), t.end(), t.text().to_string()))
                .collect();
            assert_eq!(actual, expected, "{text}");
        }
    }

    #[test]
    fn dotted_and_dotless_i_belong_to_an_email_local_part() {
        let splitter = V2Splitter::new().expect("valid regex");
        for text in ["\u{130}k@x.io", "\u{131}k@x.io"] {
            let tokens = splitter.split(text);
            assert_eq!(tokens.len(), 1, "{text}");
            assert_eq!((tokens[0].start(), tokens[0].end()), (0, text.len()), "{text}");
        }
    }

    #[test]
    fn splits_a_long_run_of_email_local_characters_in_linear_time() {
        let splitter = V2Splitter::new().expect("valid regex");
        let text = ".".repeat(100_000);
        let started = std::time::Instant::now();
        assert_eq!(splitter.split(&text).len(), 100_000);
        // Quadratic scanning needs minutes here; the bound is loose for loaded CI machines. ~keep
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "{:?}",
            started.elapsed()
        );
    }
}
