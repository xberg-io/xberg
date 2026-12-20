//! Italy: the numero di patente, a letter, a letter or digit, seven digits and a closing letter.
//!
//! Source: the Italian transport ministry (MIT) circular prot. 30039 of 24 October 2011
//! <https://www.mit.gov.it/normativa/circolare-protocollo-30039-del-24102011> describes the
//! duplicate-licence form `U1` + seven digits + an alphabetic check character. The general
//! two-character prefix layout matched here is NOT covered by an official source found, so the
//! detector is gated on a keyword.
//!
//! The closing letter is a check character whose algorithm is not published, so it is not
//! verified and the number is only reported after a keyword.

use once_cell::sync::Lazy;
use regex::Regex;

pub(super) static CANDIDATE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[A-Z][A-Z0-9][0-9]{7}[A-Z]\b").expect("it driver licence regex compiles"));

pub(super) const KEYWORDS: &[&str] = &["patente", "patente di guida", "numero patente", "n. patente"];

pub(super) fn validate(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() == 10
        && bytes[0].is_ascii_uppercase()
        && bytes[2..9].iter().all(u8::is_ascii_digit)
        && bytes[2..9].iter().any(|b| *b != bytes[2])
        && bytes[9].is_ascii_uppercase()
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{found, one};
    use super::validate;

    #[test]
    fn accepts_the_layout_and_rejects_repeated_digits_and_other_shapes() {
        assert!(validate("RM1234567A"));
        assert!(validate("U11234567B"));
        assert!(!validate("RM1111111A"));
        assert!(!validate("RM123456AA"));
        assert!(!validate("1M1234567A"));
    }

    #[test]
    fn rejects_a_number_longer_than_ten_characters() {
        assert!(!validate("RM1234567AB"));
        assert!(!validate("RM1234567AXY"));
    }

    #[test]
    fn requires_a_letter_as_the_closing_character() {
        assert!(!validate("RM12345678"));
        assert!(!validate("RM1234567a"));
        assert!(!validate("RM1234567-"));
    }

    #[test]
    fn matches_only_after_a_keyword() {
        assert_eq!(
            found("Patente di guida n. RM1234567A", "IT"),
            one("RM1234567A", "it.driver_license")
        );
        assert_eq!(found("Codice RM1234567A", "IT"), vec![]);
        assert_eq!(found("Patente RM12345678A", "IT"), vec![]);
        assert_eq!(found("Patente RM1111111A", "IT"), vec![]);
    }

    #[test]
    fn each_italian_keyword_matches_in_either_case() {
        for keyword in ["patente", "PATENTE", "Patente di guida", "Numero patente", "N. patente"] {
            assert_eq!(
                found(&format!("{keyword}: RM1234567A"), "IT"),
                one("RM1234567A", "it.driver_license"),
                "{keyword}"
            );
        }
    }

    #[test]
    fn the_english_licence_words_do_not_match() {
        assert_eq!(found("Driving licence RM1234567A", "IT"), vec![]);
        assert_eq!(found("Driving license RM1234567A", "IT"), vec![]);
    }
}
