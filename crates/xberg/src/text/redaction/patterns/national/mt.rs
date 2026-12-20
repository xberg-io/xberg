//! Maltese identifier detectors.
//!
//! - `mt.id_card`: identity card number, seven digits and a letter from `MGAPLHBZ`. It has no check
//!   digit, so a keyword (`ID card`) must be nearby.
//!
//! Test numbers are made up; none belongs to a real person.

use super::validate::mt as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_ID_CARD: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{7}[MGAPLHBZ]\b").expect("id card regex compiles"));

const ID_CARD_KEYWORDS: &[&str] = &["ID card", "identity card", "karta tal-identità", "karta tal-identita"];

/// Maltese detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "mt.id_card",
    country: "MT",
    category: PiiCategory::IdentityDocument,
    candidate: &RE_ID_CARD,
    validate: validate::id_card,
    report: None,
    tier: Tier::Contextual,
    keywords: ID_CARD_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (String, Option<String>, Option<String>);

    fn found(text: &str) -> Vec<Found> {
        scan_text_in(text, &[PiiCategory::IdentityDocument], &["MT".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.country, m.identifier))
            .collect()
    }

    fn texts(text: &str) -> Vec<String> {
        found(text).into_iter().map(|(t, _, _)| t).collect()
    }

    #[test]
    fn id_card_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("ID card 1234567M"), vec!["1234567M"]);
        assert_eq!(texts("Identity card no. 0012345G."), vec!["0012345G"]);
        assert_eq!(
            found("ID card 1234567M"),
            vec![(
                "1234567M".to_string(),
                Some("MT".to_string()),
                Some("mt.id_card".to_string())
            )]
        );
    }

    #[test]
    fn id_card_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("Ref 1234567M").is_empty(), "Ref 1234567M");
        assert!(texts("ID card 1234567X").is_empty(), "ID card 1234567X");
    }
}
