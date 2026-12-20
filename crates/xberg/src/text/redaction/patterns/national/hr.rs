//! Croatian identifier detectors.
//!
//! - `hr.oib`: osobni identifikacijski broj, eleven digits with an ISO 7064 MOD 11,10 check digit.
//!   One random eleven-digit run in ten passes, so a keyword (`OIB`) must be nearby.
//!
//! Test numbers are the Tax Administration example or carry check digits computed with the published
//! rule; none belongs to a real person.

use super::validate::hr as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_OIB: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{11}\b").expect("oib regex compiles"));

const OIB_KEYWORDS: &[&str] = &["OIB", "osobni identifikacijski broj"];

/// Croatian detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "hr.oib",
    country: "HR",
    category: PiiCategory::TaxId,
    candidate: &RE_OIB,
    validate: validate::oib,
    report: None,
    tier: Tier::Contextual,
    keywords: OIB_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (String, Option<String>, Option<String>);

    fn found(text: &str) -> Vec<Found> {
        scan_text_in(text, &[PiiCategory::TaxId], &["HR".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.country, m.identifier))
            .collect()
    }

    fn texts(text: &str) -> Vec<String> {
        found(text).into_iter().map(|(t, _, _)| t).collect()
    }

    #[test]
    fn oib_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("OIB: 69435151530"), vec!["69435151530"]);
        assert_eq!(texts("OIB 33392005961."), vec!["33392005961"]);
        assert_eq!(
            found("OIB: 69435151530"),
            vec![(
                "69435151530".to_string(),
                Some("HR".to_string()),
                Some("hr.oib".to_string())
            )]
        );
    }

    #[test]
    fn oib_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("Ref 69435151530").is_empty(), "Ref 69435151530");
        assert!(texts("OIB 69435151531").is_empty(), "OIB 69435151531");
    }
}
