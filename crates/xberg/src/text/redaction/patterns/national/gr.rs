//! Greek identifier detectors.
//!
//! - `gr.afm`: ΑΦΜ, the tax registration number, nine digits with a modulus 11 check digit. A keyword
//!   (`ΑΦΜ`, `AFM`) must be nearby.
//! - `gr.amka`: ΑΜΚΑ, the social security number, a birth date `DDMMYY` and five digits ending in a
//!   Luhn check digit. A keyword (`ΑΜΚΑ`, `AMKA`) must be nearby.
//!
//! Test numbers carry check digits computed with the published rule; none belongs to a real person.

use super::validate::gr as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_AFM: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{9}\b").expect("afm regex compiles"));

const AFM_KEYWORDS: &[&str] = &["AFM", "ΑΦΜ", "αφμ"];

static RE_AMKA: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{11}\b").expect("amka regex compiles"));

const AMKA_KEYWORDS: &[&str] = &["AMKA", "ΑΜΚΑ", "αμκα"];

/// Greek detectors in registry order.
pub(crate) static DETECTORS: [Detector; 2] = [
    Detector {
        id: "gr.afm",
        country: "GR",
        category: PiiCategory::TaxId,
        candidate: &RE_AFM,
        validate: validate::afm,
        report: None,
        tier: Tier::Contextual,
        keywords: AFM_KEYWORDS,
    },
    Detector {
        id: "gr.amka",
        country: "GR",
        category: PiiCategory::SocialSecurityId,
        candidate: &RE_AMKA,
        validate: validate::amka,
        report: None,
        tier: Tier::Contextual,
        keywords: AMKA_KEYWORDS,
    },
];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (String, Option<String>, Option<String>);

    fn found(text: &str) -> Vec<Found> {
        scan_text_in(
            text,
            &[PiiCategory::TaxId, PiiCategory::SocialSecurityId],
            &["GR".to_string()],
        )
        .expect("country is supported")
        .into_iter()
        .map(|m| (m.text, m.country, m.identifier))
        .collect()
    }

    fn texts(text: &str) -> Vec<String> {
        found(text).into_iter().map(|(t, _, _)| t).collect()
    }

    #[test]
    fn afm_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("ΑΦΜ: 123456783"), vec!["123456783"]);
        assert_eq!(texts("AFM 045678904."), vec!["045678904"]);
        assert_eq!(
            found("ΑΦΜ: 123456783"),
            vec![(
                "123456783".to_string(),
                Some("GR".to_string()),
                Some("gr.afm".to_string())
            )]
        );
    }

    #[test]
    fn afm_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("Ref 123456783").is_empty(), "Ref 123456783");
        assert!(texts("AFM 123456780").is_empty(), "AFM 123456780");
    }

    #[test]
    fn amka_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("AMKA 01017012343"), vec!["01017012343"]);
        assert_eq!(texts("ΑΜΚΑ: 15038512347"), vec!["15038512347"]);
        assert_eq!(
            found("AMKA 01017012343"),
            vec![(
                "01017012343".to_string(),
                Some("GR".to_string()),
                Some("gr.amka".to_string())
            )]
        );
    }

    #[test]
    fn amka_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("Ref 01017012343").is_empty(), "Ref 01017012343");
        assert!(texts("AMKA 01017012344").is_empty(), "AMKA 01017012344");
    }
}
