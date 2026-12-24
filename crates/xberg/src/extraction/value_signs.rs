//! The signs that change the value of the number beside them.
//!
//! Text that is compared by its words loses them, because a word is its letters and digits. ~keep

/// Each sign of `text` that changes a value, with its byte position. Every kind of minus is `-`.
///
/// Other marks are left out, because they are often noise of an OCR read.
pub(crate) fn value_signs(text: &str) -> impl Iterator<Item = (usize, char)> + '_ {
    text.char_indices().filter_map(|(index, character)| {
        let sign = sign_of(character)?;
        // A dash, a tilde or `≈` counts only before a value: not in a word, in a range or in a list. ~keep
        let is_before_value = || {
            !text[..index].ends_with(char::is_alphanumeric)
                && text[index + character.len_utf8()..]
                    .trim_start()
                    .starts_with(|next: char| next.is_ascii_digit() || ".$€£¥".contains(next))
        };
        (!matches!(sign, '-' | '~' | '≈') || is_before_value()).then_some((index, sign))
    })
}

/// The sign that a character stands for, whatever is beside it, so a dash, a tilde and `≈` always count.
pub(crate) fn sign_of(character: char) -> Option<char> {
    match character {
        '-' | '−' | '–' => Some('-'),
        '~' | '≈' | '+' | '<' | '>' | '±' | '≤' | '≥' | '%' | '$' | '€' | '£' | '¥' | '¢' => {
            Some(character)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_sign_of_the_list_counts() {
        for sign in "-~≈+<>±≤≥%$€£¥¢".chars() {
            let found: Vec<_> = value_signs(&format!("Ada {sign} 21.0")).collect();
            assert_eq!(found, [(4, sign)]);
        }
        for minus in "−–".chars() {
            assert_eq!(value_signs(&format!("{minus}21.0")).collect::<Vec<_>>(), [(0, '-')]);
        }
    }

    #[test]
    fn a_dash_or_an_almost_sign_counts_only_before_a_value() {
        let signs = |text| value_signs(text).map(|(_, sign)| sign).collect::<String>();
        for text in ["- 21.0", "−21.0", "Total – 21.0", "(-.5)"] {
            assert_eq!(signs(text), "-", "{text:?}");
        }
        assert_eq!(signs("-$5"), "-$");
        assert_eq!(signs("~ 21.0"), "~");
        assert_eq!(signs("≈ 21.0"), "≈");
        for text in ["- item", "2019-2020", "water-level", "21.0 -", "~ item", "≈ item", "•"] {
            assert_eq!(signs(text), "", "{text:?}");
        }
    }
}
