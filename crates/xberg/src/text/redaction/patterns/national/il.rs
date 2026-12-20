//! Israeli identifier detectors.
//!
//! - `il.teudat_zehut`: the nine-digit identity number with its check digit. Contextual: one
//!   random nine-digit run in ten passes the check. A Hebrew keyword may carry an attached
//!   prefix letter (`בתעודת זהות`).
//!
//! Test numbers carry check digits computed with the published rule; none belongs to a real person.

use super::validate::il as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_TEUDAT_ZEHUT: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?-u:\b)[0-9]{9}(?-u:\b)").expect("teudat zehut regex compiles"));

const TEUDAT_ZEHUT_KEYWORDS: &[&str] = &["תעודת זהות", "ת.ז", "מספר זהות", "teudat zehut", "israeli id"];

/// Israeli detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "il.teudat_zehut",
    country: "IL",
    category: PiiCategory::NationalId,
    candidate: &RE_TEUDAT_ZEHUT,
    validate: validate::teudat_zehut,
    report: None,
    tier: Tier::Contextual,
    keywords: TEUDAT_ZEHUT_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn texts(text: &str) -> Vec<String> {
        scan_text_in(text, &[PiiCategory::NationalId], &["IL".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| m.text)
            .collect()
    }

    #[test]
    fn teudat_zehut_matches_beside_a_hebrew_or_latin_keyword() {
        assert_eq!(texts("תעודת זהות: 123456782"), vec!["123456782"]);
        assert_eq!(texts("123456782 :ת.ז."), vec!["123456782"]);
        assert_eq!(texts("בתעודת זהות 123456782"), vec!["123456782"]);
        assert_eq!(texts("Teudat Zehut 123456782"), vec!["123456782"]);
    }

    #[test]
    fn teudat_zehut_without_a_keyword_or_with_a_wrong_check_does_not_match() {
        assert_eq!(texts("מספר הזמנה 123456782"), Vec::<String>::new());
        assert_eq!(texts("תעודת זהות: 123456783"), Vec::<String>::new());
    }
}
