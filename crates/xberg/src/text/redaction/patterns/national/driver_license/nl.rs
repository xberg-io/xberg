//! Netherlands: the rijbewijsnummer, ten digits with no published check digit.
//!
//! The ten-digit length is reported by a search summary of the "Regeling centrale database
//! taxivervoer" (<https://wetten.overheid.nl/BWBR0051129>); the page could not be opened to quote
//! it, so the length is unverified against an authoritative text and the detector is keyword-gated.

use once_cell::sync::Lazy;
use regex::Regex;

pub(super) static CANDIDATE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{10}\b").expect("nl driver licence regex compiles"));

pub(super) const KEYWORDS: &[&str] = &["rijbewijs", "rijbewijsnummer", "rijbewijzen"];

/// Ten digits that are not a Dutch telephone number: national numbers are ten digits led by the
/// trunk `0`, and `06` (mobile), `08` and `09` (service numbers) are prefixes of the public
/// numbering plan, so a run with one of them is a phone number, not a licence.
pub(super) fn validate(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() == 10
        && bytes.iter().all(u8::is_ascii_digit)
        && bytes.iter().any(|b| *b != bytes[0])
        && !(bytes[0] == b'0' && matches!(bytes[1], b'6' | b'8' | b'9'))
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
        assert!(!validate("51234567890"));
        assert!(!validate("512345678901"));
    }

    #[test]
    fn rejects_the_mobile_and_service_number_prefixes() {
        assert!(!validate("0612345678"));
        assert!(!validate("0812345678"));
        assert!(!validate("0912345678"));
        assert!(validate("0112345678"));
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

    #[test]
    fn a_phone_number_beside_a_keyword_is_not_a_licence() {
        for phone in ["0612345678", "0800123456", "0900123456"] {
            assert_eq!(found(&format!("Rijbewijs, bel {phone}"), "NL"), vec![], "{phone}");
        }
    }

    #[test]
    fn each_dutch_keyword_matches_and_the_english_words_do_not() {
        for keyword in ["rijbewijs", "Rijbewijsnummer", "RIJBEWIJZEN"] {
            assert_eq!(
                found(&format!("{keyword}: 5123456789"), "NL"),
                one("5123456789", "nl.driver_license"),
                "{keyword}"
            );
        }
        assert_eq!(found("Driving licence 5123456789", "NL"), vec![]);
        assert_eq!(found("Driving license 5123456789", "NL"), vec![]);
    }
}
