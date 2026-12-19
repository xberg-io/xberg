//! Danish identifier detectors.
//!
//! - `dk.cpr`: CPR number, `DDMMYY-SSSS`. Numbers issued since 2007 no longer satisfy the modulus 11
//!   check, so only the birth date is validated and a keyword (`CPR-nummer`) must be nearby.
//!
//! Test numbers are made up with valid dates; none belongs to a real person.

use super::validate::dk as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_CPR: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{6}-?[0-9]{4}\b").expect("cpr regex compiles"));

const CPR_KEYWORDS: &[&str] = &["CPR-nummer", "CPR nummer", "CPR nr", "CPR-nr", "personnummer"];

/// Danish detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "dk.cpr",
    country: "DK",
    category: PiiCategory::NationalId,
    candidate: &RE_CPR,
    validate: validate::cpr,
    report: None,
    tier: Tier::Contextual,
    keywords: CPR_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (String, Option<String>, Option<String>);

    fn found(text: &str) -> Vec<Found> {
        scan_text_in(text, &[PiiCategory::NationalId], &["DK".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.country, m.identifier))
            .collect()
    }

    fn texts(text: &str) -> Vec<String> {
        found(text).into_iter().map(|(t, _, _)| t).collect()
    }

    #[test]
    fn cpr_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("CPR-nummer: 010150-1234 noted."), vec!["010150-1234"]);
        assert_eq!(texts("CPR-nr 0101501234"), vec!["0101501234"]);
        assert_eq!(
            found("CPR-nummer: 010150-1234 noted."),
            vec![(
                "010150-1234".to_string(),
                Some("DK".to_string()),
                Some("dk.cpr".to_string())
            )]
        );
    }

    #[test]
    fn cpr_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("Ref 010150-1234").is_empty(), "Ref 010150-1234");
        assert!(texts("CPR-nr 321299-1234").is_empty(), "CPR-nr 321299-1234");
        assert!(texts("CPR 010150-1234").is_empty(), "CPR 010150-1234");
    }
}
