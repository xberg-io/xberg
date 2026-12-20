//! Chilean identifier detectors.
//!
//! - `cl.rut`: Rol Único Tributario, which a person also holds as the RUN.
//!   `12.345.678-5` is strong; a number without dots needs a keyword.
//!
//! Test numbers carry computed check characters; none belongs to a real person.

use super::validate::cl as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_RUT_GROUPED: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{1,2}\.[0-9]{3}\.[0-9]{3}-[0-9Kk]\b").expect("grouped rut regex compiles"));

static RE_RUT_COMPACT: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{7,8}-[0-9Kk]\b").expect("compact rut regex compiles"));

const RUT_KEYWORDS: &[&str] = &[
    "RUT",
    "RUN",
    "rol único tributario",
    "rol unico tributario",
    "rol único nacional",
];

/// Chilean detectors in registry order.
pub(crate) static DETECTORS: [Detector; 2] = [
    Detector {
        id: "cl.rut",
        country: "CL",
        category: PiiCategory::TaxId,
        candidate: &RE_RUT_GROUPED,
        validate: validate::rut,
        report: None,
        // Dotted thousands, a hyphen and a mod-11 character rarely occur by chance. ~keep
        tier: Tier::Strong,
        keywords: RUT_KEYWORDS,
    },
    Detector {
        id: "cl.rut",
        country: "CL",
        category: PiiCategory::TaxId,
        candidate: &RE_RUT_COMPACT,
        validate: validate::rut,
        report: None,
        // Digits, a hyphen and one check character match one in eleven of such references. ~keep
        tier: Tier::Contextual,
        keywords: RUT_KEYWORDS,
    },
];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn texts(text: &str) -> Vec<String> {
        scan_text_in(text, &[PiiCategory::TaxId], &["CL".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| m.text)
            .collect()
    }

    #[test]
    fn dotted_rut_matches_without_a_keyword() {
        assert_eq!(
            texts("12.345.678-5 y 14.000.006-K"),
            vec!["12.345.678-5", "14.000.006-K"]
        );
    }

    #[test]
    fn undotted_rut_needs_a_keyword() {
        assert_eq!(texts("RUT 12345678-5"), vec!["12345678-5"]);
        assert!(texts("pedido 12345678-5").is_empty());
    }

    #[test]
    fn rut_with_a_wrong_check_character_does_not_match() {
        assert!(texts("12.345.678-4").is_empty());
        assert!(texts("RUT 12345678-4").is_empty());
    }
}
