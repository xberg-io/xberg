//! Taiwanese identifier detectors.
//!
//! - `tw.national_id`: national identification card and resident certificate number, a letter,
//!   a digit 1, 2, 8 or 9 and eight digits ending in a check digit. The letter, the fixed
//!   second digit and the check make it distinctive enough to fire alone.
//!
//! Test numbers are the commonly published example or carry check digits computed with the
//! published rule; none belongs to a real person.

use super::validate::tw as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_NATIONAL_ID: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?-u:\b)[A-Z][1289][0-9]{8}(?-u:\b)").expect("national id regex compiles"));

const NATIONAL_ID_KEYWORDS: &[&str] = &["身分證", "身分證字號", "統一證號", "national identification card"];

/// Taiwanese detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "tw.national_id",
    country: "TW",
    category: PiiCategory::NationalId,
    candidate: &RE_NATIONAL_ID,
    validate: validate::national_id,
    report: None,
    tier: Tier::Strong,
    keywords: NATIONAL_ID_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn texts(text: &str) -> Vec<String> {
        scan_text_in(text, &[PiiCategory::NationalId], &["TW".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| m.text)
            .collect()
    }

    #[test]
    fn national_id_matches_without_a_keyword_and_beside_chinese_text() {
        assert_eq!(texts("ID A123456789 on file"), vec!["A123456789"]);
        assert_eq!(texts("身分證字號：A223456781。"), vec!["A223456781"]);
    }

    #[test]
    fn national_id_with_a_wrong_check_or_sex_digit_does_not_match() {
        assert_eq!(texts("A123456788"), Vec::<String>::new());
        assert_eq!(texts("A323456789"), Vec::<String>::new());
        assert_eq!(texts("XA123456789"), Vec::<String>::new());
    }
}
