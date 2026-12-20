//! South Korean identifier detectors.
//!
//! - `kr.resident_registration_number`: `YYMMDD-GNNNNNC` with an existing birth date and the
//!   check digit, distinctive enough to fire alone.
//! - `kr.resident_registration_number_unchecked`: the same shape, hyphen optional, without the
//!   check digit, contextual. Numbers issued since October 2020 end in a random digit, so the
//!   check cannot be required of them.
//!
//! Both share their keywords, so a number that passes the check is reported as the first.
//!
//! Test numbers carry check digits computed with the published rule; none belongs to a real person.

use super::validate::kr as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_RRN: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?-u:\b)[0-9]{6}-[1-8][0-9]{6}(?-u:\b)").expect("rrn regex compiles"));

static RE_RRN_UNCHECKED: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?-u:\b)[0-9]{6}-?[1-8][0-9]{6}(?-u:\b)").expect("unchecked rrn regex compiles"));

const RRN_KEYWORDS: &[&str] = &["주민등록번호", "주민번호", "resident registration number", "RRN"];

/// South Korean detectors in registry order.
pub(crate) static DETECTORS: [Detector; 2] = [
    Detector {
        id: "kr.resident_registration_number",
        country: "KR",
        category: PiiCategory::NationalId,
        candidate: &RE_RRN,
        validate: validate::resident_registration_number,
        report: None,
        tier: Tier::Strong,
        keywords: RRN_KEYWORDS,
    },
    Detector {
        id: "kr.resident_registration_number_unchecked",
        country: "KR",
        category: PiiCategory::NationalId,
        candidate: &RE_RRN_UNCHECKED,
        validate: validate::resident_registration_number_structure,
        report: None,
        tier: Tier::Contextual,
        keywords: RRN_KEYWORDS,
    },
];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn found(text: &str) -> Vec<(String, String)> {
        scan_text_in(text, &[PiiCategory::NationalId], &["KR".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.identifier.unwrap_or_default()))
            .collect()
    }

    fn hit(text: &str, id: &str) -> Vec<(String, String)> {
        vec![(text.to_string(), id.to_string())]
    }

    #[test]
    fn a_hyphenated_number_with_a_valid_check_matches_without_a_keyword() {
        assert_eq!(
            found("RRN list: 900101-1234568."),
            hit("900101-1234568", "kr.resident_registration_number")
        );
        assert_eq!(
            found("900101-1234568"),
            hit("900101-1234568", "kr.resident_registration_number")
        );
    }

    #[test]
    fn a_keyword_does_not_change_which_detector_reports_a_checked_number() {
        assert_eq!(
            found("주민등록번호: 900101-1234568"),
            hit("900101-1234568", "kr.resident_registration_number")
        );
    }

    #[test]
    fn a_number_without_a_valid_check_needs_a_korean_keyword() {
        assert_eq!(
            found("주민등록번호: 900101-1234567"),
            hit("900101-1234567", "kr.resident_registration_number_unchecked")
        );
        assert_eq!(
            found("주민번호 9001011234567"),
            hit("9001011234567", "kr.resident_registration_number_unchecked")
        );
        assert_eq!(found("Order 900101-1234567"), vec![]);
    }

    #[test]
    fn a_hangul_keyword_set_against_a_particle_still_counts() {
        assert_eq!(
            found("주민등록번호는 900101-1234567 입니다"),
            hit("900101-1234567", "kr.resident_registration_number_unchecked")
        );
        assert_eq!(
            found("내주민번호900101-1234567"),
            hit("900101-1234567", "kr.resident_registration_number_unchecked")
        );
    }

    #[test]
    fn an_impossible_date_does_not_match_even_with_a_keyword() {
        assert_eq!(found("주민등록번호: 901301-1234567"), vec![]);
    }
}
