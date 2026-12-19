//! Japanese identifier detectors.
//!
//! - `jp.my_number`: Individual Number (My Number), twelve digits with a modulo 11 check.
//!   Contextual: one random twelve-digit run in eleven passes the check. Keywords are matched
//!   as whole words, so a keyword set directly against other Japanese text without a separator
//!   (`私のマイナンバー`) is not recognised, while `マイナンバー：` and `マイナンバー 1234…` are.
//!
//! Test numbers carry check digits computed with the published rule; none belongs to a real person.

use super::validate::jp as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_MY_NUMBER: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?-u:\b)[0-9]{4}[- ]?[0-9]{4}[- ]?[0-9]{4}(?-u:\b)").expect("my number regex compiles"));

const MY_NUMBER_KEYWORDS: &[&str] = &["マイナンバー", "個人番号", "my number", "individual number"];

/// Japanese detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "jp.my_number",
    country: "JP",
    category: PiiCategory::NationalId,
    candidate: &RE_MY_NUMBER,
    validate: validate::my_number,
    report: None,
    tier: Tier::Contextual,
    keywords: MY_NUMBER_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn texts(text: &str) -> Vec<String> {
        scan_text_in(text, &[PiiCategory::NationalId], &["JP".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| m.text)
            .collect()
    }

    #[test]
    fn my_number_matches_beside_a_japanese_keyword() {
        assert_eq!(texts("マイナンバー：1234 5678 9018"), vec!["1234 5678 9018"]);
        assert_eq!(texts("マイナンバー：123456789018です"), vec!["123456789018"]);
        assert_eq!(texts("1234-5678-9018 （個人番号）"), vec!["1234-5678-9018"]);
    }

    #[test]
    fn my_number_matches_beside_an_english_keyword() {
        assert_eq!(texts("My Number 123456789018"), vec!["123456789018"]);
    }

    #[test]
    fn my_number_without_a_keyword_or_with_a_wrong_check_does_not_match() {
        assert_eq!(texts("注文番号 123456789018"), Vec::<String>::new());
        assert_eq!(texts("マイナンバー：1234 5678 9019"), Vec::<String>::new());
    }
}
