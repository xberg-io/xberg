//! France: the numéro de permis de conduire, twelve digits with no published check digit.

use once_cell::sync::Lazy;
use regex::Regex;

pub(super) static CANDIDATE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{12}\b").expect("fr driver licence regex compiles"));

pub(super) const KEYWORDS: &[&str] = &[
    "permis de conduire",
    "numéro de permis",
    "numero de permis",
    "n° de permis",
    "no de permis",
    "driving licence",
    "driving license",
];

pub(super) fn validate(raw: &str) -> bool {
    raw.len() == 12 && raw.bytes().all(|b| b.is_ascii_digit()) && raw.bytes().any(|b| b != raw.as_bytes()[0])
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{found, one};
    use super::validate;

    #[test]
    fn accepts_twelve_digits_and_rejects_a_repeated_digit_or_other_lengths() {
        assert!(validate("123456789012"));
        assert!(!validate("111111111111"));
        assert!(!validate("12345678901"));
        assert!(!validate("1234567890123"));
    }

    #[test]
    fn matches_only_after_a_keyword() {
        assert_eq!(
            found("Permis de conduire n° 123456789012", "FR"),
            one("123456789012", "fr.driver_license")
        );
        assert_eq!(found("Commande 123456789012", "FR"), vec![]);
        assert_eq!(found("Permis de conduire 111111111111", "FR"), vec![]);
        assert_eq!(found("Permis de conduire 12345678901", "FR"), vec![]);
    }
}
