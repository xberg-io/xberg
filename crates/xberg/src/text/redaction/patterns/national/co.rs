//! Colombian identifier detectors.
//!
//! - `co.nit`: Número de Identificación Tributaria. `800.197.268-4` is strong;
//!   a number without dots needs a keyword.
//! - `co.cedula`: cédula de ciudadanía, six to ten digits with no check digit,
//!   so it needs a keyword.
//!
//! Test numbers are the tax authority's own or carry computed verification
//! digits; none belongs to a real person.

use super::validate::co as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_NIT_GROUPED: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{3}\.[0-9]{3}\.[0-9]{3}-[0-9]\b").expect("grouped nit regex compiles"));

static RE_NIT_COMPACT: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{8,10}-[0-9]\b").expect("compact nit regex compiles"));

static RE_CEDULA: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b(?:[0-9]{1,3}(?:\.[0-9]{3}){1,3}|[0-9]{6,10})\b").expect("cedula regex compiles"));

const NIT_KEYWORDS: &[&str] = &["NIT", "número de identificación tributaria"];

const CEDULA_KEYWORDS: &[&str] = &[
    "cédula",
    "cedula",
    "cédula de ciudadanía",
    "cedula de ciudadania",
    "C.C.",
];

/// Colombian detectors in registry order.
pub(crate) static DETECTORS: [Detector; 3] = [
    Detector {
        id: "co.nit",
        country: "CO",
        category: PiiCategory::TaxId,
        candidate: &RE_NIT_GROUPED,
        validate: validate::nit,
        report: None,
        // Dotted thousands, a hyphen and a mod-11 digit rarely occur by chance. ~keep
        tier: Tier::Strong,
        keywords: NIT_KEYWORDS,
    },
    Detector {
        id: "co.nit",
        country: "CO",
        category: PiiCategory::TaxId,
        candidate: &RE_NIT_COMPACT,
        validate: validate::nit,
        report: None,
        // Digits, a hyphen and one verification digit match about one in ten such references. ~keep
        tier: Tier::Contextual,
        keywords: NIT_KEYWORDS,
    },
    Detector {
        id: "co.cedula",
        country: "CO",
        category: PiiCategory::NationalId,
        candidate: &RE_CEDULA,
        validate: validate::cedula,
        report: None,
        // No check digit exists; any six to ten digits qualify. ~keep
        tier: Tier::Contextual,
        keywords: CEDULA_KEYWORDS,
    },
];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn texts(text: &str, category: PiiCategory) -> Vec<String> {
        scan_text_in(text, &[category], &["CO".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| m.text)
            .collect()
    }

    #[test]
    fn dotted_nit_matches_without_a_keyword_and_compact_needs_one() {
        assert_eq!(texts("800.197.268-4", PiiCategory::TaxId), vec!["800.197.268-4"]);
        assert_eq!(texts("NIT 900123456-8", PiiCategory::TaxId), vec!["900123456-8"]);
        assert!(texts("pedido 900123456-8", PiiCategory::TaxId).is_empty());
        assert!(texts("800.197.268-5", PiiCategory::TaxId).is_empty());
    }

    #[test]
    fn cedula_needs_a_keyword() {
        assert_eq!(
            texts("Cédula 1.234.567.890", PiiCategory::NationalId),
            vec!["1.234.567.890"]
        );
        assert_eq!(texts("C.C. 79123456", PiiCategory::NationalId), vec!["79123456"]);
        assert!(texts("pedido 79123456", PiiCategory::NationalId).is_empty());
    }
}
