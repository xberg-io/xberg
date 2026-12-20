//! Bulgarian identifier detectors.
//!
//! - `bg.egn`: единен граждански номер, ten digits with a birth date (the month shifted by 20 or 40
//!   outside the 1900s) and a modulus 11 check digit. One random ten-digit run in eleven passes the
//!   check, so a keyword (`ЕГН`) must be nearby.
//!
//! Test numbers carry check digits computed with the published rule; none belongs to a real person.

use super::validate::bg as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_EGN: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{10}\b").expect("egn regex compiles"));

const EGN_KEYWORDS: &[&str] = &["EGN", "ЕГН", "егн", "единен граждански номер"];

/// Bulgarian detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "bg.egn",
    country: "BG",
    category: PiiCategory::NationalId,
    candidate: &RE_EGN,
    validate: validate::egn,
    report: None,
    tier: Tier::Contextual,
    keywords: EGN_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (String, Option<String>, Option<String>);

    fn found(text: &str) -> Vec<Found> {
        scan_text_in(text, &[PiiCategory::NationalId], &["BG".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.country, m.identifier))
            .collect()
    }

    fn texts(text: &str) -> Vec<String> {
        found(text).into_iter().map(|(t, _, _)| t).collect()
    }

    #[test]
    fn egn_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("EGN 7512310019"), vec!["7512310019"]);
        assert_eq!(texts("ЕГН: 0545123453"), vec!["0545123453"]);
        assert_eq!(
            found("EGN 7512310019"),
            vec![(
                "7512310019".to_string(),
                Some("BG".to_string()),
                Some("bg.egn".to_string())
            )]
        );
    }

    #[test]
    fn egn_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("Ref 7512310019").is_empty(), "Ref 7512310019");
        assert!(texts("EGN 7512310018").is_empty(), "EGN 7512310018");
    }
}
