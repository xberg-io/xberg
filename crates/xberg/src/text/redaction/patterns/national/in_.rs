//! Indian identifier detectors.
//!
//! - `in.aadhaar`: Aadhaar number, twelve digits (grouped by four or bare) with a Verhoeff check.
//! - `in.pan`: Permanent Account Number, `AAAPA1234A`. Its structure is public but the check
//!   letter's algorithm is not, so it is not verified.
//!
//! Both are contextual: the Verhoeff check passes one random twelve-digit run in ten, and the
//! PAN shape alone also matches product and reference codes.
//!
//! Test numbers carry check digits computed with the published rule; none belongs to a real person.

use super::validate::in_ as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_AADHAAR: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?-u:\b)[2-9][0-9]{3}[- ]?[0-9]{4}[- ]?[0-9]{4}(?-u:\b)").expect("aadhaar regex compiles")
});

static RE_PAN: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?-u:\b)[A-Z]{5}[0-9]{4}[A-Z](?-u:\b)").expect("pan regex compiles"));

const AADHAAR_KEYWORDS: &[&str] = &["Aadhaar", "Aadhar", "UIDAI", "आधार"];
const PAN_KEYWORDS: &[&str] = &["PAN", "permanent account number", "income tax", "पैन"];

/// Indian detectors in registry order.
pub(crate) static DETECTORS: [Detector; 2] = [
    Detector {
        id: "in.aadhaar",
        country: "IN",
        category: PiiCategory::NationalId,
        candidate: &RE_AADHAAR,
        validate: validate::aadhaar,
        report: None,
        tier: Tier::Contextual,
        keywords: AADHAAR_KEYWORDS,
    },
    Detector {
        id: "in.pan",
        country: "IN",
        category: PiiCategory::TaxId,
        candidate: &RE_PAN,
        validate: validate::pan,
        report: None,
        tier: Tier::Contextual,
        keywords: PAN_KEYWORDS,
    },
];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn texts(text: &str, category: PiiCategory) -> Vec<String> {
        scan_text_in(text, &[category], &["IN".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| m.text)
            .collect()
    }

    #[test]
    fn aadhaar_matches_next_to_an_english_or_devanagari_keyword() {
        assert_eq!(
            texts("Aadhaar: 2000 0000 0009", PiiCategory::NationalId),
            vec!["2000 0000 0009"]
        );
        assert_eq!(
            texts("आधार 200000000009", PiiCategory::NationalId),
            vec!["200000000009"]
        );
    }

    #[test]
    fn aadhaar_without_a_keyword_or_with_a_wrong_check_does_not_match() {
        assert_eq!(
            texts("Order 2000 0000 0009", PiiCategory::NationalId),
            Vec::<String>::new()
        );
        assert_eq!(
            texts("Aadhaar 2000 0000 0008", PiiCategory::NationalId),
            Vec::<String>::new()
        );
    }

    #[test]
    fn pan_matches_next_to_a_keyword_only() {
        assert_eq!(texts("PAN ABCPD1234E", PiiCategory::TaxId), vec!["ABCPD1234E"]);
        assert_eq!(texts("Part ABCPD1234E", PiiCategory::TaxId), Vec::<String>::new());
        assert_eq!(texts("PAN ABCXD1234E", PiiCategory::TaxId), Vec::<String>::new());
    }
}
