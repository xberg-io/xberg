//! Hong Kong identifier detectors.
//!
//! - `hk.identity_card`: HKID with its check character in parentheses, `A123456(3)`; the
//!   parenthesised check makes the shape distinctive enough to fire alone.
//! - `hk.identity_card_bare`: the same number without parentheses, contextual.
//!
//! Test numbers carry check characters computed with the published rule; none belongs to a
//! real person.

use super::validate::hk as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_HKID: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?-u:\b)[A-Z]{1,2}[0-9]{6}\([0-9A]\)").expect("hkid regex compiles"));

static RE_HKID_BARE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?-u:\b)[A-Z]{1,2}[0-9]{6}[0-9A](?-u:\b)").expect("bare hkid regex compiles"));

const HKID_KEYWORDS: &[&str] = &[
    "HKID",
    "Hong Kong identity card",
    "HK identity card",
    "身份證",
    "香港身份證",
];

/// Hong Kong detectors in registry order.
pub(crate) static DETECTORS: [Detector; 2] = [
    Detector {
        id: "hk.identity_card",
        country: "HK",
        category: PiiCategory::NationalId,
        candidate: &RE_HKID,
        validate: validate::hkid,
        report: None,
        tier: Tier::Strong,
        keywords: HKID_KEYWORDS,
    },
    Detector {
        id: "hk.identity_card_bare",
        country: "HK",
        category: PiiCategory::NationalId,
        candidate: &RE_HKID_BARE,
        validate: validate::hkid,
        report: None,
        tier: Tier::Contextual,
        keywords: HKID_KEYWORDS,
    },
];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn found(text: &str) -> Vec<(String, String)> {
        scan_text_in(text, &[PiiCategory::NationalId], &["HK".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.identifier.unwrap_or_default()))
            .collect()
    }

    fn hit(text: &str, id: &str) -> Vec<(String, String)> {
        vec![(text.to_string(), id.to_string())]
    }

    #[test]
    fn parenthesised_number_matches_without_a_keyword() {
        assert_eq!(found("ID A123456(3) issued"), hit("A123456(3)", "hk.identity_card"));
        assert_eq!(found("AB123456(9)"), hit("AB123456(9)", "hk.identity_card"));
        assert_eq!(found("A123458(A)"), hit("A123458(A)", "hk.identity_card"));
    }

    #[test]
    fn bare_number_needs_a_keyword_in_either_script() {
        assert_eq!(found("HKID A1234563"), hit("A1234563", "hk.identity_card_bare"));
        assert_eq!(found("香港身份證：A1234563"), hit("A1234563", "hk.identity_card_bare"));
        assert_eq!(found("Part A1234563"), vec![]);
    }

    #[test]
    fn a_wrong_check_character_does_not_match() {
        assert_eq!(found("A123456(4)"), vec![]);
        assert_eq!(found("HKID A1234564"), vec![]);
    }
}
