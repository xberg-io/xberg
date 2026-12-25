//! The sentence splitter shared by TextRank and token-reduction sentence selection.

/// Terminators of scripts written with a space between sentences.
const SPACED_TERMINATORS: [char; 6] = ['.', '!', '?', '؟', '۔', '।'];
/// Terminators that end a sentence whatever follows them.
const UNSPACED_TERMINATORS: [char; 3] = ['。', '！', '？'];
const CLOSERS: [char; 9] = ['"', '\'', ')', ']', '}', '”', '’', '」', '』'];
/// Words whose period does not end a sentence.
const ABBREVIATIONS: [&str; 8] = ["mr", "mrs", "ms", "dr", "prof", "fig", "vs", "approx"];
/// Longest number read as an ordered list marker, so that a year at a line start is not one.
const MAX_ITEM_DIGITS: usize = 3;

/// Splits `text` into trimmed sentences that keep their punctuation.
///
/// A period inside a number, a URL or an abbreviation does not end a sentence, and a single
/// line break does not either unless a Markdown block starts or ends there.
pub(crate) fn split_sentences(text: &str) -> Vec<&str> {
    let mut sentences = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();

    while let Some((index, c)) = chars.next() {
        let mut end = index + c.len_utf8();
        let unspaced = UNSPACED_TERMINATORS.contains(&c);
        if unspaced || SPACED_TERMINATORS.contains(&c) {
            while let Some((next_index, next)) = chars.next_if(|&(_, next)| {
                SPACED_TERMINATORS.contains(&next) || UNSPACED_TERMINATORS.contains(&next) || CLOSERS.contains(&next)
            }) {
                end = next_index + next.len_utf8();
            }
            let numbers_an_item = c == '.' && ends_in_item_number(&text[..index]);
            if !unspaced && (numbers_an_item || !ends_sentence(&text[start..index], c, &text[end..])) {
                continue;
            }
        } else if c != '\n' || !ends_block(&text[start..index], &text[end..]) {
            continue;
        }
        push_trimmed(&mut sentences, &text[start..end]);
        start = end;
    }
    push_trimmed(&mut sentences, &text[start..]);
    sentences
}

/// Joins sentences with a space, or with nothing after a terminator that takes none.
pub(crate) fn join_sentences<S: AsRef<str>>(sentences: &[S]) -> String {
    let mut joined = String::new();
    for sentence in sentences {
        if !joined.is_empty() && !joined.trim_end_matches(CLOSERS).ends_with(UNSPACED_TERMINATORS) {
            joined.push(' ');
        }
        joined.push_str(sentence.as_ref());
    }
    joined
}

/// `sentence` without the punctuation that ends it.
#[cfg(feature = "quality")]
pub(crate) fn without_terminator(sentence: &str) -> &str {
    sentence.trim_end_matches(|c: char| {
        SPACED_TERMINATORS.contains(&c) || UNSPACED_TERMINATORS.contains(&c) || CLOSERS.contains(&c)
    })
}

fn push_trimmed<'a>(sentences: &mut Vec<&'a str>, candidate: &'a str) {
    let candidate = candidate.trim();
    if !candidate.is_empty() {
        sentences.push(candidate);
    }
}

fn ends_sentence(before: &str, terminator: char, after: &str) -> bool {
    if after.is_empty() {
        return true;
    }
    if !after.starts_with(char::is_whitespace) {
        return false;
    }
    if terminator != '.' {
        return true;
    }
    let last_word = before.rsplit(|c: char| !c.is_alphabetic()).next().unwrap_or_default();
    if ABBREVIATIONS.iter().any(|known| last_word.eq_ignore_ascii_case(known)) {
        return false;
    }
    !after.trim_start().starts_with(char::is_lowercase)
}

/// Whether the line break after `before` separates two blocks rather than wrapping a line.
fn ends_block(before: &str, after: &str) -> bool {
    let line = before.rsplit('\n').next().unwrap_or_default().trim_start();
    let next = after.trim_start_matches([' ', '\t', '\r']);
    next.starts_with(['\n', '#', '|', '>']) || starts_list_item(next) || line.starts_with(['#', '|'])
}

fn starts_list_item(line: &str) -> bool {
    let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
    let numbered = (1..=MAX_ITEM_DIGITS).contains(&(line.len() - rest.len()))
        && (rest.starts_with(". ") || rest.starts_with(") "));
    numbered || ["- ", "* ", "+ ", "• "].iter().any(|marker| line.starts_with(marker))
}

/// Whether `text` ends in the number of an ordered list item: a short number that opens its line.
fn ends_in_item_number(text: &str) -> bool {
    let head = text.trim_end_matches(|c: char| c.is_ascii_digit());
    let margin = head.trim_end_matches([' ', '\t']);
    (1..=MAX_ITEM_DIGITS).contains(&(text.len() - head.len())) && (margin.is_empty() || margin.ends_with('\n'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_keep_numbers_urls_and_wrapped_lines_in_one_sentence() {
        let text = "Revenue rose 3.5 percent\nin v2.0.1, see example.com/a.html for Dr. Smith. Costs fell!";

        assert_eq!(
            split_sentences(text),
            [
                "Revenue rose 3.5 percent\nin v2.0.1, see example.com/a.html for Dr. Smith.",
                "Costs fell!",
            ]
        );
    }

    #[test]
    fn should_split_at_block_breaks_and_unspaced_terminators() {
        let text = "# Title\nFirst item\n- second item\n\n「好。」然后！done";

        assert_eq!(
            split_sentences(text),
            ["# Title", "First item", "- second item", "「好。」", "然后！", "done"]
        );
    }

    #[test]
    fn should_keep_each_list_number_with_its_item() {
        let text = "Steps:\n1. Open the file\n2. Save it\n• Close";

        assert_eq!(
            split_sentences(text),
            ["Steps:", "1. Open the file", "2. Save it", "• Close"]
        );
    }

    #[test]
    fn should_join_sentences_without_a_space_after_unspaced_terminators() {
        assert_eq!(
            join_sentences(&["好。", "然后！", "Done.", "Next."]),
            "好。然后！Done. Next."
        );
    }
}
