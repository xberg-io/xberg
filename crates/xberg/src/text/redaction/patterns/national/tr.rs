//! Turkish identifier detectors.
//!
//! - `tr.tc_kimlik`: the 11-digit T.C. Kimlik No with both check digits. Contextual: one random
//!   11-digit run in a hundred passes, and phone numbers are 11 digits too.
//!
//! Test numbers are the commonly published example; none belongs to a real person.

use super::validate::tr as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_TC_KIMLIK: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?-u:\b)[1-9][0-9]{10}(?-u:\b)").expect("tc kimlik regex compiles"));

const TC_KIMLIK_KEYWORDS: &[&str] = &[
    "T.C. Kimlik",
    "TC Kimlik",
    "kimlik numarası",
    "kimlik no",
    "TCKN",
    "TC No",
    "T.C. No",
];

/// Turkish detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "tr.tc_kimlik",
    country: "TR",
    category: PiiCategory::NationalId,
    candidate: &RE_TC_KIMLIK,
    validate: validate::tc_kimlik,
    report: None,
    tier: Tier::Contextual,
    keywords: TC_KIMLIK_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn texts(text: &str) -> Vec<String> {
        scan_text_in(text, &[PiiCategory::NationalId], &["TR".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| m.text)
            .collect()
    }

    #[test]
    fn tc_kimlik_matches_beside_a_turkish_keyword() {
        assert_eq!(texts("T.C. Kimlik No: 10000000146"), vec!["10000000146"]);
        assert_eq!(texts("TCKN 10000000146"), vec!["10000000146"]);
    }

    #[test]
    fn tc_kimlik_without_a_keyword_or_with_a_wrong_check_does_not_match() {
        assert_eq!(texts("Telefon 10000000146"), Vec::<String>::new());
        assert_eq!(texts("TCKN 10000000147"), Vec::<String>::new());
    }
}
