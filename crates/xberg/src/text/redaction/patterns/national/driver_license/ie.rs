//! Ireland: the driver number printed on the licence, nine digits. Its structure is not published
//! by the National Driver Licence Service and no check digit is known, so only the length is
//! verified and the number is reported after a keyword.

use once_cell::sync::Lazy;
use regex::Regex;

pub(super) static CANDIDATE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{9}\b").expect("ie driver licence regex compiles"));

pub(super) const KEYWORDS: &[&str] = &[
    "driving licence",
    "driving license",
    "driver licence",
    "driver number",
    "driver licence number",
    "licence number",
    "NDLS",
    "ceadúnas tiomána",
];

pub(super) fn validate(raw: &str) -> bool {
    raw.len() == 9 && raw.bytes().all(|b| b.is_ascii_digit()) && raw.bytes().any(|b| b != raw.as_bytes()[0])
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{found, one};
    use super::validate;

    #[test]
    fn accepts_nine_digits_and_rejects_a_repeated_digit_or_other_lengths() {
        assert!(validate("123456789"));
        assert!(!validate("999999999"));
        assert!(!validate("12345678"));
    }

    #[test]
    fn matches_only_after_a_keyword() {
        assert_eq!(
            found("Driver number: 123456789", "IE"),
            one("123456789", "ie.driver_license")
        );
        assert_eq!(found("Reference 123456789", "IE"), vec![]);
        assert_eq!(found("Driving licence 999999999", "IE"), vec![]);
        assert_eq!(found("Driving licence 12345678", "IE"), vec![]);
    }
}
