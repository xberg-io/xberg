//! Canadian identifier detectors.
//!
//! - `ca.sin`: Social Insurance Number, nine digits grouped 3-3-3 or compact,
//!   with a Luhn check digit. One random nine-digit number in ten passes, so a
//!   keyword is required, in English or French.
//!
//! Test numbers are the government's specimen or carry computed check digits;
//! none belongs to a real person.

use super::validate::ca as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_SIN: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"\b(?:[0-9]{3} [0-9]{3} [0-9]{3}|[0-9]{3}-[0-9]{3}-[0-9]{3}|[0-9]{9})\b").expect("sin regex compiles")
});

const SIN_KEYWORDS: &[&str] = &[
    "SIN number",
    "SIN no",
    "SIN #",
    "NAS number",
    "social insurance number",
    "social insurance no",
    "numéro d'assurance sociale",
    "numero d'assurance sociale",
];

/// Canadian detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "ca.sin",
    country: "CA",
    category: PiiCategory::SocialSecurityId,
    candidate: &RE_SIN,
    validate: validate::sin,
    report: None,
    // A single Luhn digit over a bare nine-digit shape passes one number in ten. ~keep
    tier: Tier::Contextual,
    keywords: SIN_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn texts(text: &str) -> Vec<String> {
        scan_text_in(text, &[PiiCategory::SocialSecurityId], &["CA".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| m.text)
            .collect()
    }

    #[test]
    fn sin_matches_every_grouping_next_to_a_keyword() {
        assert_eq!(texts("SIN number 130 692 544"), vec!["130 692 544"]);
        assert_eq!(texts("SIN number: 130-692-544"), vec!["130-692-544"]);
        assert_eq!(texts("Numéro d'assurance sociale 130692544"), vec!["130692544"]);
    }

    #[test]
    fn sin_without_a_keyword_or_a_valid_check_digit_does_not_match() {
        assert!(texts("reference 130 692 544").is_empty());
        assert!(texts("SIN number 130 692 545").is_empty());
        assert!(texts("SIN number 130-692 544").is_empty());
    }

    #[test]
    fn spanish_sin_and_a_leading_zero_specimen_do_not_match() {
        assert!(texts("sin 130 692 544").is_empty());
        assert!(texts("SIN number 046 454 286").is_empty());
    }
}
