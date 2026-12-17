//! Swedish identifier detectors.
//!
//! - `se.personal_number`: personnummer and samordningsnummer, `YYMMDD-NNNC`
//!   with `+` from the age of 100, optionally without the separator or with the
//!   century written out (`196408233234`). One random run in ten with a
//!   plausible date passes the check digit, so a keyword (`personnummer`,
//!   `samordningsnummer`) must be nearby.
//!
//! Not detected: the organisationsnummer.
//!
//! Test numbers are the specification example or carry check digits computed
//! with the published method; none belongs to a real person.

use super::validate::se as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_PERSONAL_NUMBER: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"\b(?:(?:18|19|20)?[0-9]{6}[-+][0-9]{4}|(?:18|19|20)?[0-9]{10})\b")
        .expect("personal number regex compiles")
});

const PERSONAL_NUMBER_KEYWORDS: &[&str] = &[
    "personnummer",
    "personnr",
    "pers.nr",
    "samordningsnummer",
    "personal identity number",
];

/// Swedish detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "se.personal_number",
    country: "SE",
    category: PiiCategory::NationalId,
    candidate: &RE_PERSONAL_NUMBER,
    validate: validate::personal_number,
    report: None,
    // Ten digits are a common shape and the modulus-10 check passes one in ten. ~keep
    tier: Tier::Contextual,
    keywords: PERSONAL_NUMBER_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (usize, usize, String, Option<String>, Option<String>);

    fn found(text: &str) -> Vec<Found> {
        scan_text_in(text, &[PiiCategory::NationalId], &["SE".to_string()])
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

    fn hit(start: usize, end: usize, text: &str) -> Found {
        (
            start,
            end,
            text.to_string(),
            Some("SE".to_string()),
            Some("se.personal_number".to_string()),
        )
    }

    #[test]
    fn personal_number_matches_after_a_keyword_in_each_written_form() {
        assert_eq!(
            found("Personnummer 640823-3234, personnr 196408233234."),
            vec![hit(13, 24, "640823-3234"), hit(35, 47, "196408233234")]
        );
        assert_eq!(found("Samordningsnummer: 6408833231"), vec![hit(19, 29, "6408833231")]);
    }

    #[test]
    fn personal_number_without_a_keyword_does_not_match() {
        assert_eq!(texts("Order 640823-3234 skickad."), none());
    }

    #[test]
    fn personal_number_with_a_wrong_check_digit_or_length_does_not_match() {
        assert_eq!(texts("Personnummer 640823-3235"), none());
        assert_eq!(texts("Personnummer 640823-32340"), none());
        assert_eq!(texts("Personnummer 640823 3234"), none());
        assert_eq!(texts("Personnummer 21640823-3234"), none());
    }
}
