//! United Kingdom identifier detectors.
//!
//! - `gb.nino`: National Insurance number, two letters, six digits and a suffix letter `A`-`D`, as in
//!   `AB 12 34 56 C`. HMRC publishes no check digit; the allocated prefixes and the suffix make the
//!   shape distinctive, so it fires without a keyword.
//! - `gb.nhs_number`: NHS number, ten digits with a modulus 11 check digit, written `943 476 5919`.
//!   One random ten-digit run in eleven passes, so a keyword (`NHS`) must be nearby.
//! - `gb.utr`: Unique Taxpayer Reference, ten digits written `12345 67890`. HMRC publishes no check
//!   digit rule, so only a nearby keyword (`UTR`) makes it fire.
//!
//! Not detected: the Scottish CHI number, whose date-based layout overlaps ordinary digit runs.
//!
//! Test numbers are the NHS Data Dictionary example or carry check digits computed with the
//! published rule; none belongs to a real person.

use super::validate::gb as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_NINO: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[A-Z]{2} ?[0-9]{2} ?[0-9]{2} ?[0-9]{2} ?[A-D]\b").expect("nino regex compiles"));

const NINO_KEYWORDS: &[&str] = &["national insurance", "NINO", "NI number", "NI no"];

static RE_NHS_NUMBER: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{3} ?[0-9]{3} ?[0-9]{4}\b").expect("nhs number regex compiles"));

const NHS_NUMBER_KEYWORDS: &[&str] = &["NHS"];

static RE_UTR: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{5} ?[0-9]{5}\b").expect("utr regex compiles"));

const UTR_KEYWORDS: &[&str] = &["UTR", "unique taxpayer reference", "unique tax reference"];

/// United Kingdom detectors in registry order.
pub(crate) static DETECTORS: [Detector; 3] = [
    Detector {
        id: "gb.nino",
        country: "GB",
        category: PiiCategory::SocialSecurityId,
        candidate: &RE_NINO,
        validate: validate::nino,
        report: None,
        // Two letters from the allocated prefixes, six digits and a suffix of A-D rarely occur by chance. ~keep
        tier: Tier::Strong,
        keywords: NINO_KEYWORDS,
    },
    Detector {
        id: "gb.nhs_number",
        country: "GB",
        category: PiiCategory::HealthInsuranceId,
        candidate: &RE_NHS_NUMBER,
        validate: validate::nhs_number,
        report: None,
        tier: Tier::Contextual,
        keywords: NHS_NUMBER_KEYWORDS,
    },
    Detector {
        id: "gb.utr",
        country: "GB",
        category: PiiCategory::TaxId,
        candidate: &RE_UTR,
        validate: validate::utr,
        report: None,
        tier: Tier::Contextual,
        keywords: UTR_KEYWORDS,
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
            &[
                PiiCategory::SocialSecurityId,
                PiiCategory::HealthInsuranceId,
                PiiCategory::TaxId,
            ],
            &["GB".to_string()],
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
    fn nino_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("Employee AB 12 34 56 C joined in May."), vec!["AB 12 34 56 C"]);
        assert_eq!(texts("NINO: AB123456C."), vec!["AB123456C"]);
        assert_eq!(
            found("Employee AB 12 34 56 C joined in May."),
            vec![(
                "AB 12 34 56 C".to_string(),
                Some("GB".to_string()),
                Some("gb.nino".to_string())
            )]
        );
    }

    #[test]
    fn nino_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("Code BG123456C").is_empty(), "Code BG123456C");
        assert!(texts("Code AB123456E").is_empty(), "Code AB123456E");
        assert!(texts("Code DA123456C").is_empty(), "Code DA123456C");
    }

    #[test]
    fn nhs_number_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("NHS number 943 476 5919 recorded."), vec!["943 476 5919"]);
        assert_eq!(texts("NHS no: 9434765919"), vec!["9434765919"]);
        assert_eq!(
            found("NHS number 943 476 5919 recorded."),
            vec![(
                "943 476 5919".to_string(),
                Some("GB".to_string()),
                Some("gb.nhs_number".to_string())
            )]
        );
    }

    #[test]
    fn nhs_number_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("Order 943 476 5919").is_empty(), "Order 943 476 5919");
        assert!(texts("NHS number 943 476 5910").is_empty(), "NHS number 943 476 5910");
    }

    #[test]
    fn utr_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("UTR: 12345 67890"), vec!["12345 67890"]);
        assert_eq!(
            found("UTR: 12345 67890"),
            vec![(
                "12345 67890".to_string(),
                Some("GB".to_string()),
                Some("gb.utr".to_string())
            )]
        );
    }

    #[test]
    fn utr_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("Ref 12345 67890").is_empty(), "Ref 12345 67890");
        assert!(texts("UTR 12345 6789").is_empty(), "UTR 12345 6789");
    }
}
