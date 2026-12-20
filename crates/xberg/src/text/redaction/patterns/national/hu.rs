//! Hungarian identifier detectors.
//!
//! - `hu.tax_id`: adóazonosító jel, ten digits starting with 8 and a modulus 11 check digit. A keyword
//!   (`adóazonosító`) must be nearby.
//! - `hu.taj`: TAJ number, nine digits written `123 456 788` with a modulus 10 check digit. A keyword
//!   (`TAJ szám`) must be nearby.
//!
//! Test numbers carry check digits computed with the published rule; none belongs to a real person.

use super::validate::hu as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_TAX_ID: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b8[0-9]{9}\b").expect("tax id regex compiles"));

const TAX_ID_KEYWORDS: &[&str] = &["adóazonosító", "adoazonosito", "tax identification"];

static RE_TAJ: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{3}[ -]?[0-9]{3}[ -]?[0-9]{3}\b").expect("taj regex compiles"));

const TAJ_KEYWORDS: &[&str] = &[
    "TAJ szám",
    "TAJ-szám",
    "TAJ szam",
    "TAJ-szam",
    "társadalombiztosítási azonosító",
    "tarsadalombiztositasi azonosito",
];

/// Hungarian detectors in registry order.
pub(crate) static DETECTORS: [Detector; 2] = [
    Detector {
        id: "hu.tax_id",
        country: "HU",
        category: PiiCategory::TaxId,
        candidate: &RE_TAX_ID,
        validate: validate::tax_id,
        report: None,
        tier: Tier::Contextual,
        keywords: TAX_ID_KEYWORDS,
    },
    Detector {
        id: "hu.taj",
        country: "HU",
        category: PiiCategory::HealthInsuranceId,
        candidate: &RE_TAJ,
        validate: validate::taj,
        report: None,
        tier: Tier::Contextual,
        keywords: TAJ_KEYWORDS,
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
            &[PiiCategory::TaxId, PiiCategory::HealthInsuranceId],
            &["HU".to_string()],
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
    fn tax_id_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("Adóazonosító jel: 8123456786"), vec!["8123456786"]);
        assert_eq!(
            found("Adóazonosító jel: 8123456786"),
            vec![(
                "8123456786".to_string(),
                Some("HU".to_string()),
                Some("hu.tax_id".to_string())
            )]
        );
    }

    #[test]
    fn tax_id_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("Ref 8123456786").is_empty(), "Ref 8123456786");
        assert!(
            texts("Adóazonosító jel: 8123456787").is_empty(),
            "Adóazonosító jel: 8123456787"
        );
    }

    #[test]
    fn taj_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("TAJ szám: 123 456 788"), vec!["123 456 788"]);
        assert_eq!(texts("TAJ-szám 123-456-788"), vec!["123-456-788"]);
        assert_eq!(
            found("TAJ szám: 123 456 788"),
            vec![(
                "123 456 788".to_string(),
                Some("HU".to_string()),
                Some("hu.taj".to_string())
            )]
        );
    }

    #[test]
    fn taj_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("Ref 123 456 788").is_empty(), "Ref 123 456 788");
        assert!(texts("TAJ szám 123 456 789").is_empty(), "TAJ szám 123 456 789");
        assert!(texts("Taj Mahal 123 456 788").is_empty(), "Taj Mahal 123 456 788");
    }
}
