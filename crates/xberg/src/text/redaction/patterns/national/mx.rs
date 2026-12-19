//! Mexican identifier detectors.
//!
//! - `mx.curp`: Clave Única de Registro de Población, 18 characters with a real
//!   birth date, a state code and a check digit.
//! - `mx.rfc`: Registro Federal de Contribuyentes, 12 characters for a company
//!   and 13 for an individual, with a real date and a check character.
//!
//! Both are distinctive enough to fire without a keyword. The generic RFC
//! `XAXX010101000` is reported like any other.
//!
//! Test numbers are the tax authority's examples or carry computed check
//! digits over invented data; none belongs to a real person.

use super::validate::mx as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_CURP: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"\b[A-Z]{4}[0-9]{6}[HMX][A-Z]{2}[B-DF-HJ-NP-TV-Z]{3}[0-9A-Z][0-9]\b").expect("curp regex compiles")
});

static RE_RFC: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[A-ZÑ&]{3,4}[0-9]{6}[A-Z0-9]{2}[0-9A]\b").expect("rfc regex compiles"));

const CURP_KEYWORDS: &[&str] = &[
    "CURP",
    "clave única de registro de población",
    "clave unica de registro de poblacion",
];

const RFC_KEYWORDS: &[&str] = &["RFC", "registro federal de contribuyentes"];

/// Mexican detectors in registry order.
pub(crate) static DETECTORS: [Detector; 2] = [
    Detector {
        id: "mx.curp",
        country: "MX",
        category: PiiCategory::NationalId,
        candidate: &RE_CURP,
        validate: validate::curp,
        report: None,
        // Eighteen characters with a date, a state code and a check digit rarely occur by chance. ~keep
        tier: Tier::Strong,
        keywords: CURP_KEYWORDS,
    },
    Detector {
        id: "mx.rfc",
        country: "MX",
        category: PiiCategory::TaxId,
        candidate: &RE_RFC,
        validate: validate::rfc,
        report: None,
        // Letters, a real date and a mod-11 check character together pass about one candidate in 11. ~keep
        tier: Tier::Strong,
        keywords: RFC_KEYWORDS,
    },
];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn found(text: &str, category: PiiCategory) -> Vec<(String, Option<String>)> {
        scan_text_in(text, &[category], &["MX".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.identifier))
            .collect()
    }

    #[test]
    fn curp_matches_without_a_keyword() {
        assert_eq!(
            found("CURP HEGG560427MVZRRL04.", PiiCategory::NationalId),
            vec![("HEGG560427MVZRRL04".to_string(), Some("mx.curp".to_string()))]
        );
        assert!(found("HEGG560427MVZRRL05", PiiCategory::NationalId).is_empty());
    }

    #[test]
    fn rfc_matches_individual_and_company_numbers() {
        assert_eq!(
            found("RFC GODE561231GR8 y SAT970701NN3", PiiCategory::TaxId),
            vec![
                ("GODE561231GR8".to_string(), Some("mx.rfc".to_string())),
                ("SAT970701NN3".to_string(), Some("mx.rfc".to_string())),
            ]
        );
    }

    #[test]
    fn rfc_with_a_wrong_check_character_or_date_does_not_match() {
        assert!(found("GODE561231GR9", PiiCategory::TaxId).is_empty());
        assert!(found("GODE561331GR8", PiiCategory::TaxId).is_empty());
        assert!(found("HEGG560427MVZRRL04", PiiCategory::TaxId).is_empty());
    }
}
