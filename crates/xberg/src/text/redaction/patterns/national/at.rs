//! Austrian identifier detectors.
//!
//! - `at.svnr`: Versicherungsnummer of the Sozialversicherung, ten digits (a
//!   three-digit serial, a check digit and the birth date `TTMMJJ`), compact or
//!   as printed with a space after the fourth digit. About one random ten-digit
//!   run in eleven passes the check digit, so a keyword (`Versicherungsnummer`,
//!   `SVNR`) must be nearby.
//!
//! Not detected: the Steuernummer, the UID and the Stammzahl.
//!
//! Test numbers are the specification example or carry check digits computed
//! with the published weights; none belongs to a real person.

use super::validate::at as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_SVNR: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{4} ?[0-9]{6}\b").expect("svnr regex compiles"));

const SVNR_KEYWORDS: &[&str] = &[
    "Versicherungsnummer",
    "Sozialversicherungsnummer",
    "SV-Nummer",
    "SV-Nr",
    "SVNR",
    "VSNR",
    "social insurance number",
];

/// Austrian detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "at.svnr",
    country: "AT",
    category: PiiCategory::SocialSecurityId,
    candidate: &RE_SVNR,
    validate: validate::svnr,
    report: None,
    // Ten digits are a common shape for phone and order numbers and the check passes about one in eleven. ~keep
    tier: Tier::Contextual,
    keywords: SVNR_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (usize, usize, String, Option<String>, Option<String>);

    fn found(text: &str) -> Vec<Found> {
        scan_text_in(text, &[PiiCategory::SocialSecurityId], &["AT".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.start, m.end, m.text, m.country, m.identifier))
            .collect()
    }

    fn texts(text: &str) -> Vec<String> {
        found(text).into_iter().map(|(_, _, t, _, _)| t).collect()
    }

    fn none() -> Vec<String> {
        Vec::new()
    }

    fn at(start: usize, end: usize, text: &str) -> Found {
        (
            start,
            end,
            text.to_string(),
            Some("AT".to_string()),
            Some("at.svnr".to_string()),
        )
    }

    #[test]
    fn svnr_matches_after_a_keyword_compact_and_spaced() {
        assert_eq!(
            found("Versicherungsnummer: 1680250250, SVNR 1237 010180."),
            vec![at(21, 31, "1680250250"), at(38, 49, "1237 010180")]
        );
        assert_eq!(found("3285171076 ist die SV-Nummer."), vec![at(0, 10, "3285171076")]);
    }

    #[test]
    fn svnr_without_a_keyword_does_not_match() {
        assert_eq!(texts("Bestellung 1680250250 versandt."), none());
    }

    #[test]
    fn svnr_with_a_wrong_check_digit_does_not_match() {
        assert_eq!(texts("SVNR 1681250250"), none());
        assert_eq!(texts("Versicherungsnummer 1237 010181"), none());
        assert_eq!(texts("SVNR 1000010180"), none());
    }

    #[test]
    fn svnr_of_the_wrong_length_or_grouping_does_not_match() {
        assert_eq!(texts("SVNR 168025025"), none());
        assert_eq!(texts("SVNR 16802502500"), none());
        assert_eq!(texts("SVNR 16 80250250"), none());
        assert_eq!(texts("SVNR 1680  250250"), none());
        assert_eq!(texts("SVNR 1680-250250"), none());
    }

    #[test]
    fn ordinary_numbers_next_to_a_keyword_in_a_paragraph_do_not_match() {
        assert_eq!(
            texts(
                "SVNR bitte angeben. Tel. +43 1 5878 3210, geboren am 25.02.1950, Rechnung 20240315, PLZ 1010 Wien, IBAN AT61 1904 3002 3457 3201."
            ),
            none()
        );
    }
}
