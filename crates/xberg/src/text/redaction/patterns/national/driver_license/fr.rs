//! France: the numéro de permis de conduire, twelve digits with no published check digit.
//!
//! Source: ANTS states that a licence of the pre-card format issued after 1 June 1975 carries a
//! 12-digit number beside the photo, the NEPH file number:
//! <https://permisdeconduire.ants.gouv.fr/home/all-about-the-driving-licence/the-file-number-on-an-old-licence>.
//! The same page gives the card-format number as 1 to 15 alphanumeric characters, so this detector
//! covers only the twelve-digit form and is gated on a keyword.

use once_cell::sync::Lazy;
use regex::Regex;

pub(super) static CANDIDATE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{12}\b").expect("fr driver licence regex compiles"));

/// French terms only, with the accented capital spelled out because the matcher folds ASCII case.
pub(super) const KEYWORDS: &[&str] = &[
    "permis de conduire",
    "numéro de permis",
    "NUMÉRO DE PERMIS",
    "numero de permis",
    "n° de permis",
    "no de permis",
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
        assert!(!validate("12345678901234"));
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

    #[test]
    fn each_french_keyword_matches_in_either_case() {
        for keyword in [
            "permis de conduire",
            "PERMIS DE CONDUIRE",
            "Numéro de permis",
            "NUMÉRO DE PERMIS",
            "numero de permis",
            "N° de permis",
            "N° DE PERMIS",
            "No de permis",
        ] {
            assert_eq!(
                found(&format!("{keyword} : 123456789012"), "FR"),
                one("123456789012", "fr.driver_license"),
                "{keyword}"
            );
        }
    }

    #[test]
    fn the_english_licence_words_do_not_match() {
        for text in [
            "Driving licence 123456789012",
            "Driving license 123456789012",
            "Licence number 123456789012",
        ] {
            assert_eq!(found(text, "FR"), vec![], "{text}");
        }
    }
}
