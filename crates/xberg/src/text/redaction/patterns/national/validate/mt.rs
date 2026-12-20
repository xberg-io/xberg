//! Maltese identifier validators.

/// Identity card number (karta tal-identità), per the Identity Malta Agency: up to seven digits
/// and a letter, the letter being one of `M G A P L H B Z`. There is no check digit; the number is
/// validated by its shape.
pub(crate) fn id_card(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() == 8
        && bytes[..7].iter().all(u8::is_ascii_digit)
        && b"MGAPLHBZ".contains(&bytes[7])
        && bytes[..7].iter().any(|b| *b != b'0')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_card_accepts_the_issued_letters() {
        for letter in "MGAPLHBZ".chars() {
            assert!(id_card(&format!("1234567{letter}")), "{letter}");
        }
        assert!(id_card("0012345M"));
    }

    #[test]
    fn id_card_rejects_other_letters_all_zero_digits_and_a_wrong_length() {
        assert!(!id_card("1234567X"));
        assert!(!id_card("1234567m"));
        assert!(!id_card("0000000M"));
        assert!(!id_card("123456M"));
    }
}
