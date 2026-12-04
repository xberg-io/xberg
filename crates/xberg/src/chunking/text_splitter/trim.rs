//! Vendored from text-splitter v0.30.1 (MIT, © 2023 Benjamin Brandt). See ATTRIBUTIONS.md.

/// Out-of-the-box trim options.
/// If you need a custom trim behavior, you can implement the `Trim` trait.
#[derive(Clone, Copy, Debug)]
pub enum Trim {
    /// Will remove all leading and trailing whitespaces.
    All,
    /// Will remove all leading newlines and all trailing whitespace.
    /// If there are newlines within the text, then indentation will be preserved
    /// (leading spaces or tabs at the beginning of the text). If not, then all
    /// leading whitespace will be trimmed.
    /// Useful for text like Markdown or code, where indentation is important to
    /// the meaning of the text.
    PreserveIndentation,
    /// Apply no trimming
    None,
}

const NEWLINES: [char; 2] = ['\n', '\r'];

fn has_interior_newline(text: &str) -> bool {
    memchr::memchr2(b'\n', b'\r', text.trim().as_bytes()).is_some()
}

impl Trim {
    /// Choose the trimming mode once for all chunks of a document.
    pub fn for_text(self, text: &str) -> Self {
        // A newline interior to a trimmed chunk is also interior to the trimmed document.
        match self {
            Self::PreserveIndentation if !has_interior_newline(text) => Self::All,
            _ => self,
        }
    }

    pub fn trim(self, offset: usize, chunk: &str) -> (usize, &str) {
        match self {
            Self::All => {
                let diff = chunk.len() - chunk.trim_start().len();
                (offset + diff, chunk.trim())
            }
            Self::PreserveIndentation => {
                if has_interior_newline(chunk) {
                    let diff = chunk.len() - chunk.trim_start_matches(NEWLINES).len();
                    (offset + diff, chunk.trim_start_matches(NEWLINES).trim_end())
                } else {
                    Self::All.trim(offset, chunk)
                }
            }
            Self::None => (offset, chunk),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_all() {
        let chunk = "  hello world  ";
        let (offset, chunk) = Trim::All.trim(0, chunk);
        assert_eq!(offset, 2);
        assert_eq!(chunk, "hello world");
    }

    #[test]
    fn trim_indentation_fallback() {
        let chunk = "  hello world  ";
        let (offset, chunk) = Trim::PreserveIndentation.trim(0, chunk);
        assert_eq!(offset, 2);
        assert_eq!(chunk, "hello world");
    }

    #[test]
    fn trim_indentation_preserved() {
        let chunk = "\n  hello\n  world  ";
        let (offset, chunk) = Trim::PreserveIndentation.trim(0, chunk);
        assert_eq!(offset, 1);
        assert_eq!(chunk, "  hello\n  world");
    }

    #[test]
    fn only_interior_cr_or_lf_preserves_indentation() {
        for (chunk, expected) in [
            ("\r\n  猫\r犬  \n", (12, "  猫\r犬")),
            ("\r\n  猫  \r\n", (14, "猫")),
            ("  猫\u{2028}犬", (12, "猫\u{2028}犬")),
        ] {
            assert_eq!(Trim::PreserveIndentation.trim(10, chunk), expected);
        }
    }

    #[test]
    fn document_trim_preserves_every_slice() {
        for (text, no_interior_newline) in [
            ("", true),
            ("\r\n \t\r", true),
            ("\r\n  猫\u{2028}犬  \n", true),
            ("  猫\n  犬  ", false),
            ("  猫\r  犬  ", false),
        ] {
            let trim = Trim::PreserveIndentation.for_text(text);
            assert_eq!(matches!(trim, Trim::All), no_interior_newline);
            for start in 0..=text.len() {
                for end in start..=text.len() {
                    if let Some(chunk) = text.get(start..end) {
                        assert_eq!(
                            trim.trim(start, chunk),
                            Trim::PreserveIndentation.trim(start, chunk),
                            "{text:?}[{start}..{end}]"
                        );
                    }
                }
            }
        }
    }
}
