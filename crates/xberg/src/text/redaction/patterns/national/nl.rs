//! Dutch identifier detectors.
//!
//! - `nl.bsn`: burgerservicenummer, nine digits with the 11-proef. About one
//!   random nine-digit run in eleven passes, so a keyword (`BSN`,
//!   `burgerservicenummer`, `sofinummer`) must be nearby.
//!
//! Not detected: the eight-digit form of older numbers, the number as it is
//! sometimes printed with dots, and the btw-id of the tax authority.
//!
//! Test numbers are examples published by the Belastingdienst and Logius or
//! fail the 11-proef on purpose; none belongs to a real person.

use super::validate::nl as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_BSN: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{9}\b").expect("bsn regex compiles"));

const BSN_KEYWORDS: &[&str] = &[
    "BSN",
    "burgerservicenummer",
    "burgerservicenr",
    "sofinummer",
    "sofi-nummer",
    "citizen service number",
];

/// Dutch detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "nl.bsn",
    country: "NL",
    category: PiiCategory::NationalId,
    candidate: &RE_BSN,
    validate: validate::bsn,
    report: None,
    // Nine digits are a common shape and the 11-proef passes about one in eleven. ~keep
    tier: Tier::Contextual,
    keywords: BSN_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (usize, usize, String, Option<String>, Option<String>);

    fn found(text: &str, category: PiiCategory, country: &str) -> Vec<Found> {
        scan_text_in(text, &[category], &[country.to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.start, m.end, m.text, m.country, m.identifier))
            .collect()
    }

    fn texts(text: &str, category: PiiCategory, country: &str) -> Vec<String> {
        found(text, category, country)
            .into_iter()
            .map(|(_, _, t, _, _)| t)
            .collect()
    }

    fn none() -> Vec<String> {
        Vec::new()
    }

    fn find(text: &str) -> Vec<Found> {
        found(text, PiiCategory::NationalId, "NL")
    }

    fn texts_of(text: &str) -> Vec<String> {
        texts(text, PiiCategory::NationalId, "NL")
    }

    #[test]
    fn bsn_matches_after_a_keyword() {
        assert_eq!(
            find("BSN: 129598938 en burgerservicenummer 999991425"),
            vec![
                (
                    5,
                    14,
                    "129598938".to_string(),
                    Some("NL".to_string()),
                    Some("nl.bsn".to_string())
                ),
                (
                    38,
                    47,
                    "999991425".to_string(),
                    Some("NL".to_string()),
                    Some("nl.bsn".to_string())
                ),
            ]
        );
    }

    #[test]
    fn bsn_without_a_keyword_does_not_match() {
        assert_eq!(texts_of("Factuur 129598938 betaald."), none());
    }

    #[test]
    fn bsn_failing_the_11_proef_does_not_match() {
        assert_eq!(texts_of("BSN 129598939"), none());
        assert_eq!(texts_of("BSN 125998938"), none());
        assert_eq!(texts_of("BSN 000000000"), none());
    }

    #[test]
    fn bsn_inside_a_longer_run_does_not_match() {
        assert_eq!(texts_of("BSN 1295989380"), none());
        assert_eq!(texts_of("BSN 12959893"), none());
    }
}
