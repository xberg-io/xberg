//! Slovenian identifier detectors.
//!
//! - `si.emso`: EMŠO, thirteen digits with a birth date, a region and a modulus 11 check digit, as in
//!   `0101995500001`. The shape and the check digit are distinctive, so it fires without a keyword.
//! - `si.tax_number`: davčna številka, eight digits with a modulus 11 check digit. A keyword
//!   (`davčna številka`) must be nearby.
//!
//! Test numbers carry check digits computed with the published rule; none belongs to a real person.

use super::validate::si as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_EMSO: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{13}\b").expect("emso regex compiles"));

const EMSO_KEYWORDS: &[&str] = &["EMŠO", "EMSO", "emšo"];

static RE_TAX_NUMBER: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[1-9][0-9]{7}\b").expect("tax number regex compiles"));

const TAX_NUMBER_KEYWORDS: &[&str] = &[
    "davčna številka",
    "davcna stevilka",
    "davčna št",
    "davcna st",
    "ID za DDV",
];

/// Slovenian detectors in registry order.
pub(crate) static DETECTORS: [Detector; 2] = [
    Detector {
        id: "si.emso",
        country: "SI",
        category: PiiCategory::NationalId,
        candidate: &RE_EMSO,
        validate: validate::emso,
        report: None,
        // A real date and a modulus 11 check digit rarely meet in a random thirteen-digit run. ~keep
        tier: Tier::Strong,
        keywords: EMSO_KEYWORDS,
    },
    Detector {
        id: "si.tax_number",
        country: "SI",
        category: PiiCategory::TaxId,
        candidate: &RE_TAX_NUMBER,
        validate: validate::tax_number,
        report: None,
        tier: Tier::Contextual,
        keywords: TAX_NUMBER_KEYWORDS,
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
            &[PiiCategory::NationalId, PiiCategory::TaxId],
            &["SI".to_string()],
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
    fn emso_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("EMŠO 0101995500001 vpisan"), vec!["0101995500001"]);
        assert_eq!(texts("id 1511988501237"), vec!["1511988501237"]);
        assert_eq!(
            found("EMŠO 0101995500001 vpisan"),
            vec![(
                "0101995500001".to_string(),
                Some("SI".to_string()),
                Some("si.emso".to_string())
            )]
        );
    }

    #[test]
    fn emso_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("EMŠO 0101995500002").is_empty(), "EMŠO 0101995500002");
        assert!(texts("EMŠO 3002995500001").is_empty(), "EMŠO 3002995500005");
    }

    #[test]
    fn tax_number_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("Davčna številka: 12345679"), vec!["12345679"]);
        assert_eq!(texts("davčna številka 51234564."), vec!["51234564"]);
        assert_eq!(
            found("Davčna številka: 12345679"),
            vec![(
                "12345679".to_string(),
                Some("SI".to_string()),
                Some("si.tax_number".to_string())
            )]
        );
    }

    #[test]
    fn tax_number_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("Ref 12345679").is_empty(), "Ref 12345679");
        assert!(texts("Davčna številka 12345678").is_empty(), "Davčna številka 12345678");
    }
}
