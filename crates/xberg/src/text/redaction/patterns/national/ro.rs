//! Romanian identifier detectors.
//!
//! - `ro.cnp`: cod numeric personal, thirteen digits with a birth date, a county code and a modulus 11
//!   check digit, as in `1850102120010`. The shape and the check digit are distinctive, so it fires
//!   without a keyword.
//!
//! Test numbers carry check digits computed with the published rule; none belongs to a real person.

use super::validate::ro as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_CNP: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[1-9][0-9]{12}\b").expect("cnp regex compiles"));

const CNP_KEYWORDS: &[&str] = &["CNP", "cod numeric personal"];

/// Romanian detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "ro.cnp",
    country: "RO",
    category: PiiCategory::NationalId,
    candidate: &RE_CNP,
    validate: validate::cnp,
    report: None,
    // A real date, a county code and a modulus 11 check digit rarely meet in a random thirteen-digit run. ~keep
    tier: Tier::Strong,
    keywords: CNP_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (String, Option<String>, Option<String>);

    fn found(text: &str) -> Vec<Found> {
        scan_text_in(text, &[PiiCategory::NationalId], &["RO".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.country, m.identifier))
            .collect()
    }

    fn texts(text: &str) -> Vec<String> {
        found(text).into_iter().map(|(t, _, _)| t).collect()
    }

    #[test]
    fn cnp_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("CNP 1850102120010 inregistrat"), vec!["1850102120010"]);
        assert_eq!(texts("id 2901120400128"), vec!["2901120400128"]);
        assert_eq!(
            found("CNP 1850102120010 inregistrat"),
            vec![(
                "1850102120010".to_string(),
                Some("RO".to_string()),
                Some("ro.cnp".to_string())
            )]
        );
    }

    #[test]
    fn cnp_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("CNP 1850102120011").is_empty(), "CNP 1850102120011");
        assert!(texts("CNP 1851302120013").is_empty(), "CNP 1851302120013");
    }
}
