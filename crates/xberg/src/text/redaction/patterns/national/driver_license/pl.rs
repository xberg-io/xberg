//! Poland: the numer prawa jazdy, `NNNNN/YY/NNNN`: a serial, the two-digit year of issue
//! and the code of the issuing authority. No check digit is published.
//!
//! Source: the Minister of Infrastructure regulation of 5 August 2025 (Dz. U. poz. 1073),
//! <https://eli.gov.pl/api/acts/DU/2025/1073/text.pdf>, defines the number as 9, 11 or 14
//! characters: a 2, 4 or 7 character territorial code and a 7 character driver-card number. The
//! slash-separated printed layout and its order are not described there and are unverified.

use once_cell::sync::Lazy;
use regex::Regex;

pub(super) static CANDIDATE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{5}/[0-9]{2}/[0-9]{4}\b").expect("pl driver licence regex compiles"));

pub(super) const KEYWORDS: &[&str] = &[
    "prawo jazdy",
    "prawa jazdy",
    "prawem jazdy",
    "prawu jazdy",
    "blankiet prawa jazdy",
];

pub(super) fn validate(raw: &str) -> bool {
    let mut parts = raw.split('/');
    let (Some(serial), Some(year), Some(authority), None) = (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    serial.len() == 5
        && year.len() == 2
        && authority.len() == 4
        && [serial, year, authority]
            .iter()
            .all(|p| p.bytes().all(|b| b.is_ascii_digit()))
        && serial != "00000"
        && authority != "0000"
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{found, one};
    use super::validate;

    #[test]
    fn accepts_the_layout_and_rejects_a_zero_serial_or_authority() {
        assert!(validate("01234/18/1425"));
        assert!(!validate("00000/18/1425"));
        assert!(!validate("01234/18/0000"));
        assert!(!validate("01234/18"));
        assert!(!validate("0123/18/1425"));
        assert!(!validate("012345/18/1425"));
        assert!(!validate("01234/181/1425"));
        assert!(!validate("01234/18/14255"));
        assert!(!validate("01234/18/1425/1"));
    }

    #[test]
    fn matches_only_after_a_keyword() {
        assert_eq!(
            found("Prawo jazdy nr 01234/18/1425", "PL"),
            one("01234/18/1425", "pl.driver_license")
        );
        assert_eq!(found("Sygnatura 01234/18/1425", "PL"), vec![]);
        assert_eq!(found("Prawo jazdy 01234/18/0000", "PL"), vec![]);
    }

    #[test]
    fn each_polish_keyword_matches_in_either_case() {
        for keyword in [
            "prawo jazdy",
            "PRAWO JAZDY",
            "Prawa jazdy",
            "Prawem jazdy",
            "Prawu jazdy",
            "Blankiet prawa jazdy",
        ] {
            assert_eq!(
                found(&format!("{keyword}: 01234/18/1425"), "PL"),
                one("01234/18/1425", "pl.driver_license"),
                "{keyword}"
            );
        }
    }

    #[test]
    fn the_english_licence_words_do_not_match() {
        assert_eq!(found("Driving licence 01234/18/1425", "PL"), vec![]);
        assert_eq!(found("Driving license 01234/18/1425", "PL"), vec![]);
    }
}
