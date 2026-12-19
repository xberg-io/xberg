//! Estonian identifier detectors.
//!
//! - `ee.personal_code`: isikukood, eleven digits with a century digit, a birth date and a modulus 11
//!   check digit. A keyword (`isikukood`) must be nearby.
//!
//! Test numbers carry check digits computed with the published rule; none belongs to a real person.

use super::validate::ee as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_PERSONAL_CODE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[1-8][0-9]{10}\b").expect("personal code regex compiles"));

const PERSONAL_CODE_KEYWORDS: &[&str] = &["isikukood", "personal identification code"];

/// Estonian detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "ee.personal_code",
    country: "EE",
    category: PiiCategory::NationalId,
    candidate: &RE_PERSONAL_CODE,
    validate: validate::personal_code,
    report: None,
    tier: Tier::Contextual,
    keywords: PERSONAL_CODE_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (String, Option<String>, Option<String>);

    fn found(text: &str) -> Vec<Found> {
        scan_text_in(text, &[PiiCategory::NationalId], &["EE".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.country, m.identifier))
            .collect()
    }

    fn texts(text: &str) -> Vec<String> {
        found(text).into_iter().map(|(t, _, _)| t).collect()
    }

    #[test]
    fn personal_code_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("Isikukood: 37501010120"), vec!["37501010120"]);
        assert_eq!(texts("isikukood 50001011232."), vec!["50001011232"]);
        assert_eq!(
            found("Isikukood: 37501010120"),
            vec![(
                "37501010120".to_string(),
                Some("EE".to_string()),
                Some("ee.personal_code".to_string())
            )]
        );
    }

    #[test]
    fn personal_code_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("Ref 37501010120").is_empty(), "Ref 37501010120");
        assert!(texts("Isikukood 37501010121").is_empty(), "Isikukood 37501010121");
    }
}
