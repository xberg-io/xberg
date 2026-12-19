//! Cypriot identifier detectors.
//!
//! - `cy.tax_id`: tax identification code, eight digits and a control letter, as in `00532445O`. The
//!   letter is a modulus 26 check that about one random match in twenty passes, so a keyword (`TIC`)
//!   must be nearby.
//!
//! Not detected: the identity card number, which has no published check rule.
//!
//! Test numbers are the Department of Taxation examples or carry control letters computed with the
//! published rule; none belongs to a real person.

use super::validate::cy as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_TAX_ID: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{8}[A-Z]\b").expect("tax id regex compiles"));

const TAX_ID_KEYWORDS: &[&str] = &[
    "TIC",
    "tax identification code",
    "tax identification",
    "tax ID",
    "ΑΦΜ",
    "Αριθμός Φορολογικής Ταυτότητας",
];

/// Cypriot detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "cy.tax_id",
    country: "CY",
    category: PiiCategory::TaxId,
    candidate: &RE_TAX_ID,
    validate: validate::tax_id,
    report: None,
    tier: Tier::Contextual,
    keywords: TAX_ID_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (String, Option<String>, Option<String>);

    fn found(text: &str) -> Vec<Found> {
        scan_text_in(text, &[PiiCategory::TaxId], &["CY".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.country, m.identifier))
            .collect()
    }

    fn texts(text: &str) -> Vec<String> {
        found(text).into_iter().map(|(t, _, _)| t).collect()
    }

    #[test]
    fn tax_id_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("TIC 00532445O registered"), vec!["00532445O"]);
        assert_eq!(texts("TIC 10259033P"), vec!["10259033P"]);
        assert_eq!(
            found("TIC 00532445O registered"),
            vec![(
                "00532445O".to_string(),
                Some("CY".to_string()),
                Some("cy.tax_id".to_string())
            )]
        );
    }

    #[test]
    fn tax_id_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("TIC 00532445P").is_empty(), "TIC 00532445P");
        assert!(texts("Ref 00532445O").is_empty(), "Ref 00532445O");
        assert!(texts("TIC 12345678Q").is_empty(), "TIC 12345678Q");
    }
}
