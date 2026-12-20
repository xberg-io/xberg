//! Latvian identifier detectors.
//!
//! - `lv.personal_code`: personas kods, `DDMMYY-CNNNN` with a birth date and a century digit, or the
//!   undated `32` codes issued since 2017. The check digit is not validated, so a keyword
//!   (`personas kods`) must be nearby.
//!
//! Test numbers are made up with valid dates; none belongs to a real person.

use super::validate::lv as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_PERSONAL_CODE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{6}-?[0-9]{5}\b").expect("personal code regex compiles"));

const PERSONAL_CODE_KEYWORDS: &[&str] = &["personas kods", "personas koda"];

/// Latvian detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "lv.personal_code",
    country: "LV",
    category: PiiCategory::NationalId,
    candidate: &RE_PERSONAL_CODE,
    validate: validate::personal_code,
    report: None,
    tier: Tier::Contextual,
    keywords: PERSONAL_CODE_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (String, Option<String>, Option<String>);

    fn found(text: &str) -> Vec<Found> {
        scan_text_in(text, &[PiiCategory::NationalId], &["LV".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.country, m.identifier))
            .collect()
    }

    fn texts(text: &str) -> Vec<String> {
        found(text).into_iter().map(|(t, _, _)| t).collect()
    }

    #[test]
    fn personal_code_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("Personas kods 010190-12345"), vec!["010190-12345"]);
        assert_eq!(texts("Personas kods: 321234-12345."), vec!["321234-12345"]);
        assert_eq!(
            found("Personas kods 010190-12345"),
            vec![(
                "010190-12345".to_string(),
                Some("LV".to_string()),
                Some("lv.personal_code".to_string())
            )]
        );
    }

    #[test]
    fn personal_code_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("Ref 010190-12345").is_empty(), "Ref 010190-12345");
        assert!(
            texts("Personas kods 310490-12345").is_empty(),
            "Personas kods 310490-12345"
        );
    }
}
