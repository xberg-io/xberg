//! Croatian identifier validators.

use super::checksum::iso7064_mod_11_10;
use super::helpers_e1::compact_digits;

/// OIB (osobni identifikacijski broj), per the Tax Administration and HRN ISO 7064: eleven digits
/// whose last is the ISO 7064 MOD 11,10 check digit of the first ten.
pub(crate) fn oib(raw: &str) -> bool {
    compact_digits(raw).is_some_and(|digits| digits.len() == 11 && iso7064_mod_11_10(&digits[..10]) == digits[10])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oib_accepts_the_published_example() {
        assert!(oib("69435151530"));
        assert!(oib("33392005961"));
    }

    #[test]
    fn oib_rejects_a_wrong_check_digit_or_length() {
        assert!(!oib("69435151531"));
        assert!(!oib("6943515153"));
    }
}
