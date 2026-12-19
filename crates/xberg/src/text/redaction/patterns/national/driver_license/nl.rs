//! Netherlands: the rijbewijsnummer, ten digits with no published check digit.

use once_cell::sync::Lazy;
use regex::Regex;

pub(super) static CANDIDATE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{10}\b").expect("nl driver licence regex compiles"));

pub(super) const KEYWORDS: &[&str] = &[
    "rijbewijs",
    "rijbewijsnummer",
    "rijbewijzen",
    "driving licence",
    "driving license",
];

pub(super) fn validate(raw: &str) -> bool {
    raw.len() == 10 && raw.bytes().all(|b| b.is_ascii_digit()) && raw.bytes().any(|b| b != raw.as_bytes()[0])
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{found, one};
    use super::validate;

    #[test]
    fn accepts_ten_digits_and_rejects_a_repeated_digit_or_other_lengths() {
        assert!(validate("5123456789"));
        assert!(!validate("5555555555"));
        assert!(!validate("512345678"));
    }

    #[test]
    fn matches_only_after_a_keyword() {
        assert_eq!(
            found("Rijbewijsnummer: 5123456789", "NL"),
            one("5123456789", "nl.driver_license")
        );
        assert_eq!(found("Telefoon 5123456789", "NL"), vec![]);
        assert_eq!(found("Rijbewijs 5555555555", "NL"), vec![]);
        assert_eq!(found("Rijbewijs 512345678", "NL"), vec![]);
    }
}
