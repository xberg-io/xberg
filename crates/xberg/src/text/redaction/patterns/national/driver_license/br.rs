//! Brazil: the CNH registration number (Carteira Nacional de Habilitação).
//!
//! Eleven digits; the tenth and eleventh are the DENATRAN check digits. The first is the sum of the
//! first nine digits weighted 9 down to 1, modulo 11, with a remainder of 10 giving 0 and lowering
//! the second sum's result by 2. The second weights the same digits 1 up to 9, modulo 11, minus that
//! adjustment, wrapped into 0..=10 with 10 giving 0. The algorithm is the one circulated for
//! validating the number; no specimen from DENATRAN is available to confirm it.

use once_cell::sync::Lazy;
use regex::Regex;

pub(super) static CANDIDATE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{11}\b").expect("br cnh regex compiles"));

pub(super) const KEYWORDS: &[&str] = &[
    "CNH",
    "Carteira Nacional de Habilitação",
    "Carteira Nacional de Habilitacao",
    "habilitação",
    "habilitacao",
    "carteira de motorista",
    "registro CNH",
];

pub(super) fn validate(raw: &str) -> bool {
    let digits: Vec<u32> = raw.chars().filter_map(|c| c.to_digit(10)).collect();
    if digits.len() != 11 || digits.windows(2).all(|pair| pair[0] == pair[1]) {
        return false;
    }
    let descending: u32 = digits[..9].iter().zip((1..=9).rev()).map(|(d, w)| d * w).sum();
    let ascending: u32 = digits[..9].iter().zip(1..=9).map(|(d, w)| d * w).sum();
    let (first, adjustment) = match descending % 11 {
        10 => (0, 2),
        r => (r, 0),
    };
    let second = match (ascending % 11 + 11 - adjustment) % 11 {
        10 => 0,
        r => r,
    };
    digits[9] == first && digits[10] == second
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{found, one};
    use super::validate;

    #[test]
    fn accepts_the_widely_cited_test_number() {
        assert!(validate("02650306461"));
    }

    #[test]
    fn rejects_a_changed_check_digit_a_changed_body_and_repeated_digits() {
        assert!(!validate("02650306460"));
        assert!(!validate("02650306471"));
        assert!(!validate("12650306461"));
        assert!(!validate("00000000000"));
        assert!(!validate("0265030646"));
    }

    #[test]
    fn matches_only_after_a_keyword() {
        assert_eq!(found("CNH: 02650306461", "BR"), one("02650306461", "br.driver_license"));
        assert_eq!(found("Número 02650306461", "BR"), vec![]);
        assert_eq!(found("CNH: 02650306460", "BR"), vec![]);
    }
}
