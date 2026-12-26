//! Numbers in a running margin line.
//!
//! A running header or footer changes only its page counter from page to page, so the margin
//! passes compare such lines with the counter masked. Every other figure is content: a line that
//! differs from its peers in an amount or a count is not a repeat of them.

use std::collections::BTreeMap;

const MASK: char = '#';

/// A margin line split into its comparison key and the figures the key hides.
pub(super) struct MarginLine {
    /// The line with each plain integer replaced by `#`. An amount (a number with a decimal or
    /// group separator, or beside a currency sign) stays in the key.
    pub(super) key: String,
    /// The hidden integers that [`figures_follow_pages`] still has to accept. A plain integer
    /// that `Page` names, and the total of its `Page N of M`, is a counter by its words and is
    /// not listed.
    pub(super) figures: Vec<u128>,
}

fn is_currency_sign(character: char) -> bool {
    matches!(character, '$' | '€' | '£' | '¥' | '₹')
}

/// `text` with every run of digits replaced by one `#`.
pub(super) fn mask_all_numbers(text: &str) -> String {
    let mut key = String::with_capacity(text.len());
    for character in text.chars() {
        if !character.is_ascii_digit() {
            key.push(character);
        } else if !key.ends_with(MASK) {
            key.push(MASK);
        }
    }
    key
}

/// The end of the number that starts at `start`, and whether a separator joins it from parts.
fn number_end(chars: &[char], start: usize) -> (usize, bool) {
    let mut end = start;
    let mut grouped = false;
    loop {
        while chars.get(end).is_some_and(char::is_ascii_digit) {
            end += 1;
        }
        if matches!(chars.get(end), Some('.' | ',')) && chars.get(end + 1).is_some_and(char::is_ascii_digit) {
            grouped = true;
            end += 1;
        } else {
            return (end, grouped);
        }
    }
}

/// Split `text` into its key and figures. With `alphanumeric_only`, the key holds no spaces or
/// punctuation, and masked numbers that only punctuation separates share one `#`.
pub(super) fn margin_line(text: &str, alphanumeric_only: bool) -> MarginLine {
    let chars: Vec<char> = text.chars().collect();
    let mut key = String::with_capacity(text.len());
    let mut figures = Vec::new();
    // The word before the number being read, the words since the last number, and whether that
    // number was a page counter.
    let mut word = String::new();
    let mut words = 0_usize;
    let mut word_is_open = false;
    let mut after_counter = false;
    let mut index = 0;
    while index < chars.len() {
        let character = chars[index];
        if !character.is_ascii_digit() {
            if character.is_alphabetic() {
                if !word_is_open {
                    word.clear();
                    words += 1;
                }
                word.extend(character.to_lowercase());
            }
            word_is_open = character.is_alphabetic();
            if !alphanumeric_only || character.is_alphanumeric() {
                key.push(character);
            }
            index += 1;
            continue;
        }
        word_is_open = false;
        let (end, grouped) = number_end(&chars, index);
        let number = &chars[index..end];
        let beside_currency = chars[..index]
            .iter()
            .rev()
            .find(|c| !c.is_whitespace())
            .is_some_and(|c| is_currency_sign(*c))
            || chars[end..]
                .iter()
                .find(|c| !c.is_whitespace())
                .is_some_and(|c| is_currency_sign(*c));
        let value = number.iter().collect::<String>().parse::<u128>().ok();
        // An amount is never a counter, whatever words come before it. ~keep
        let plain = !grouped && !beside_currency && value.is_some();
        let named_counter = plain && (word == "page" || (after_counter && words == 1 && word == "of"));
        if !plain {
            key.extend(number.iter().filter(|c| !alphanumeric_only || c.is_ascii_digit()));
        } else {
            if !alphanumeric_only || !key.ends_with(MASK) {
                key.push(MASK);
            }
            if !named_counter && let Some(value) = value {
                figures.push(value);
            }
        }
        after_counter = named_counter;
        word.clear();
        words = 0;
        index = end;
    }
    MarginLine { key, figures }
}

/// How many pages that carry the key, before and after a page, can hold the neighbor of its counter. Left and
/// right pages can print their counters in different lines, so the next page is not enough.
const COUNTER_REACH: usize = 2;

/// Whether the figures of lines that share a key behave like page furniture: each figure is 1, or a
/// nearby page that carries the key has the same figure or one that differs by as much as the page index.
/// `pages` maps a page index to the figures its lines hide.
pub(super) fn figures_follow_pages(pages: &BTreeMap<usize, Vec<u128>>) -> bool {
    let pages: Vec<(usize, &[u128])> = pages
        .iter()
        .map(|(page, figures)| (*page, figures.as_slice()))
        .collect();
    let agree = |(page, value): (usize, u128), (other_page, other): (usize, &[u128])| {
        let step = page.abs_diff(other_page) as u128;
        other.iter().any(|&other_value| {
            let (first, second) = if page < other_page {
                (value, other_value)
            } else {
                (other_value, value)
            };
            other_value == value || first.checked_add(step) == Some(second)
        })
    };
    pages.len() < 2
        || pages.iter().enumerate().all(|(index, &(page, figures))| {
            let near = index.saturating_sub(COUNTER_REACH)..(index + COUNTER_REACH + 1).min(pages.len());
            let others = || pages[near.clone()].iter().filter(|(other, _)| *other != page);
            figures
                .iter()
                .all(|&value| value == 1 || others().any(|&other| agree((page, value), other)))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn follow(pages: &[(usize, &[u128])]) -> bool {
        figures_follow_pages(&pages.iter().map(|(page, figures)| (*page, figures.to_vec())).collect())
    }

    #[test]
    fn a_counter_that_only_the_left_pages_print_follows_the_pages() {
        assert!(follow(&[
            (0, &[47700, 85, 152]),
            (1, &[85, 152]),
            (2, &[47702, 85, 152]),
            (3, &[85, 152]),
            (4, &[47704, 85, 152]),
        ]));
        assert!(follow(&[(0, &[85]), (1, &[47701, 85]), (2, &[85]), (3, &[47703, 85])]));
    }

    #[test]
    fn a_counter_can_start_again_at_one() {
        assert!(follow(&[(0, &[1]), (1, &[2]), (2, &[3]), (3, &[1]), (4, &[2])]));
    }

    #[test]
    fn one_figure_that_no_nearby_page_explains_makes_the_lines_content() {
        assert!(!follow(&[(0, &[412]), (1, &[97]), (2, &[655]), (3, &[230])]));
        assert!(!follow(&[(0, &[12]), (1, &[13]), (2, &[40]), (3, &[15])]));
        assert!(!follow(&[(0, &[12, 412]), (1, &[13, 97]), (2, &[14, 655])]));
        assert!(
            !follow(&[(0, &[500]), (1, &[90]), (2, &[91]), (7, &[507])]),
            "too far apart"
        );
    }
}
