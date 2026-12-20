//! Argentine identifier detectors.
//!
//! - `ar.cuit`: CUIT and CUIL, `20-12345678-6` is strong; eleven bare digits
//!   need a keyword. The two share one format and one check digit.
//! - `ar.dni`: Documento Nacional de Identidad, seven or eight digits with no
//!   check digit, so it needs a keyword.
//!
//! Test numbers carry computed check digits; none belongs to a real person or
//! company.

use super::validate::ar as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_CUIT_GROUPED: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{2}-[0-9]{8}-[0-9]\b").expect("grouped cuit regex compiles"));

static RE_CUIT_COMPACT: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{11}\b").expect("compact cuit regex compiles"));

static RE_DNI: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b(?:[0-9]{1,2}\.[0-9]{3}\.[0-9]{3}|[0-9]{7,8})\b").expect("dni regex compiles"));

const CUIT_KEYWORDS: &[&str] = &[
    "CUIT",
    "CUIL",
    "clave única de identificación tributaria",
    "clave única de identificación laboral",
];

const DNI_KEYWORDS: &[&str] = &["DNI", "documento nacional de identidad", "documento de identidad"];

/// Argentine detectors in registry order.
pub(crate) static DETECTORS: [Detector; 3] = [
    Detector {
        id: "ar.cuit",
        country: "AR",
        category: PiiCategory::TaxId,
        candidate: &RE_CUIT_GROUPED,
        validate: validate::cuit,
        report: None,
        // A listed prefix, the 2-8-1 hyphenation and a mod-11 digit rarely occur by chance. ~keep
        tier: Tier::Strong,
        keywords: CUIT_KEYWORDS,
    },
    Detector {
        id: "ar.cuit",
        country: "AR",
        category: PiiCategory::TaxId,
        candidate: &RE_CUIT_COMPACT,
        validate: validate::cuit,
        report: None,
        // A bare 11-digit run is a common shape for phone, account and order numbers. ~keep
        tier: Tier::Contextual,
        keywords: CUIT_KEYWORDS,
    },
    Detector {
        id: "ar.dni",
        country: "AR",
        category: PiiCategory::NationalId,
        candidate: &RE_DNI,
        validate: validate::dni,
        report: None,
        // No check digit exists; any seven or eight digits qualify. ~keep
        tier: Tier::Contextual,
        keywords: DNI_KEYWORDS,
    },
];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn found(text: &str, category: PiiCategory) -> Vec<(String, Option<String>)> {
        scan_text_in(text, &[category], &["AR".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.identifier))
            .collect()
    }

    fn hit(text: &str, id: &str) -> Vec<(String, Option<String>)> {
        vec![(text.to_string(), Some(id.to_string()))]
    }

    #[test]
    fn grouped_cuit_matches_without_a_keyword_and_compact_needs_one() {
        assert_eq!(
            found("20-12345678-6", PiiCategory::TaxId),
            hit("20-12345678-6", "ar.cuit")
        );
        assert_eq!(
            found("CUIL 20123456786", PiiCategory::TaxId),
            hit("20123456786", "ar.cuit")
        );
        assert!(found("pedido 20123456786", PiiCategory::TaxId).is_empty());
        assert!(found("20-12345678-7", PiiCategory::TaxId).is_empty());
    }

    #[test]
    fn dni_needs_a_keyword() {
        assert_eq!(
            found("DNI 12.345.678", PiiCategory::NationalId),
            hit("12.345.678", "ar.dni")
        );
        assert_eq!(
            found("DNI: 12345678", PiiCategory::NationalId),
            hit("12345678", "ar.dni")
        );
        assert!(found("pedido 12345678", PiiCategory::NationalId).is_empty());
    }
}
