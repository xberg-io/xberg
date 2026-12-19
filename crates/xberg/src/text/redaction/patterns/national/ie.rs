//! Irish identifier detectors.
//!
//! - `ie.pps_number`: Personal Public Service number, seven digits, a check letter and optionally a
//!   second letter, as in `6433435F`. About one random match in twenty passes the check letter, so a
//!   keyword (`PPS`) must be nearby.
//!
//! Not detected: the Eircode, whose unique identifier part is random and has no check digit.
//!
//! Test numbers are the Revenue example or carry check letters computed with the published rule;
//! none belongs to a real person.

use super::validate::ie as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_PPS_NUMBER: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{7}[A-W][ABHWX]?\b").expect("pps number regex compiles"));

const PPS_NUMBER_KEYWORDS: &[&str] = &[
    "PPS",
    "PPSN",
    "personal public service number",
    "personal public service",
];

/// Irish detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "ie.pps_number",
    country: "IE",
    category: PiiCategory::SocialSecurityId,
    candidate: &RE_PPS_NUMBER,
    validate: validate::pps,
    report: None,
    tier: Tier::Contextual,
    keywords: PPS_NUMBER_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (String, Option<String>, Option<String>);

    fn found(text: &str) -> Vec<Found> {
        scan_text_in(text, &[PiiCategory::SocialSecurityId], &["IE".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.country, m.identifier))
            .collect()
    }

    fn texts(text: &str) -> Vec<String> {
        found(text).into_iter().map(|(t, _, _)| t).collect()
    }

    #[test]
    fn pps_number_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("PPS 6433435F on file."), vec!["6433435F"]);
        assert_eq!(texts("PPSN: 1234567FA"), vec!["1234567FA"]);
        assert_eq!(
            found("PPS 6433435F on file."),
            vec![(
                "6433435F".to_string(),
                Some("IE".to_string()),
                Some("ie.pps_number".to_string())
            )]
        );
    }

    #[test]
    fn pps_number_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("Code 6433435G").is_empty(), "Code 6433435G");
        assert!(texts("Code 6433435f").is_empty(), "Code 6433435f");
        assert!(texts("Ref 6433435F").is_empty(), "Ref 6433435F");
    }
}
