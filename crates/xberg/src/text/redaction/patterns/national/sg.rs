//! Singaporean identifier detectors.
//!
//! - `sg.nric`: NRIC and FIN, a prefix `S`, `T`, `F` or `G`, seven digits and a check letter.
//!   The fixed prefix and the check letter make it distinctive enough to fire alone. The
//!   `M`-prefixed FINs issued since 2022 are not detected.
//!
//! Test numbers carry check letters computed with the published rule; none belongs to a real person.

use super::validate::sg as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_NRIC: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?-u:\b)[STFG][0-9]{7}[A-Z](?-u:\b)").expect("nric regex compiles"));

const NRIC_KEYWORDS: &[&str] = &["NRIC", "FIN", "identity card", "IC number"];

/// Singaporean detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "sg.nric",
    country: "SG",
    category: PiiCategory::NationalId,
    candidate: &RE_NRIC,
    validate: validate::nric,
    report: None,
    tier: Tier::Strong,
    keywords: NRIC_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn texts(text: &str) -> Vec<String> {
        scan_text_in(text, &[PiiCategory::NationalId], &["SG".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| m.text)
            .collect()
    }

    #[test]
    fn nric_matches_each_prefix_without_a_keyword() {
        assert_eq!(
            texts("S1234567D, T1234567J, F1234567N and G1234567X"),
            vec!["S1234567D", "T1234567J", "F1234567N", "G1234567X"]
        );
    }

    #[test]
    fn nric_with_a_wrong_letter_or_embedded_in_a_word_does_not_match() {
        assert_eq!(texts("S1234567E"), Vec::<String>::new());
        assert_eq!(texts("XS1234567D"), Vec::<String>::new());
        assert_eq!(texts("S1234567DX"), Vec::<String>::new());
    }
}
