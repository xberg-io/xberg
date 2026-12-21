//! Ireland: the driver number printed on the licence, nine digits.
//!
//! Sources: S.I. No. 508/2020, Schedule 9, Part 1A, item 1, names the number at item 4d "Driver
//! number" (item 5 of a licence issued before 19 January 2013),
//! <https://www.irishstatutebook.ie/eli/2020/si/508/made/en/print>. The NDLS FAQ,
//! <https://www.ndls.ie/help/faq>, states: "This is a 9 digit number that appears in field 4d on
//! your learner permit and remains with you throughout your driving history." and "This is a 9
//! digit number that appears in field 5 of your paper driving licence or field 4d on your plastic
//! card driving licence and this number remains with you throughout your driving history."
//!
//! Its structure is not published and no check digit is known, so only the nine-digit length is
//! verified and the number is reported after a keyword; any nine-digit run after `NDLS` is
//! redacted, even when it is not a driver number.

use once_cell::sync::Lazy;
use regex::Regex;

pub(super) static CANDIDATE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{9}\b").expect("ie driver licence regex compiles"));

/// Local-language terms only: the English words `driving licence` and `licence number` also name
/// firearms, TV and trading licences, and a nine-digit run beside them is not a driver number.
/// The matcher folds ASCII case only, so the accented capitals are listed.
pub(super) const KEYWORDS: &[&str] = &["NDLS", "ceadúnas tiomána", "CEADÚNAS TIOMÁNA", "ceadunas tiomana"];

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
        assert!(!validate("1234567890"));
        assert!(!validate("12345678901"));
    }

    #[test]
    fn matches_only_after_a_keyword() {
        assert_eq!(
            found("NDLS driver number: 123456789", "IE"),
            one("123456789", "ie.driver_license")
        );
        assert_eq!(found("Reference 123456789", "IE"), vec![]);
        assert_eq!(found("NDLS 999999999", "IE"), vec![]);
        assert_eq!(found("NDLS 12345678", "IE"), vec![]);
    }

    #[test]
    fn each_irish_keyword_matches_in_either_case() {
        for keyword in [
            "NDLS",
            "ndls",
            "Ceadúnas tiomána",
            "CEADÚNAS TIOMÁNA",
            "ceadunas tiomana",
            "CEADUNAS TIOMANA",
        ] {
            assert_eq!(
                found(&format!("{keyword}: 123456789"), "IE"),
                one("123456789", "ie.driver_license"),
                "{keyword}"
            );
        }
    }

    #[test]
    fn the_english_licence_words_of_other_licences_do_not_match() {
        for text in [
            "Licence number: 123456789",
            "Driver number: 123456789",
            "Driving licence 123456789",
            "Driving license 123456789",
            "Firearms licence number 123456789",
        ] {
            assert_eq!(found(text, "IE"), vec![], "{text}");
        }
    }
}
