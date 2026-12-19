//! Chinese identifier detectors.
//!
//! - `cn.resident_id`: the 18-character resident identity card number with its birth date and
//!   ISO 7064 MOD 11-2 check character.
//! - `cn.unified_social_credit_code`: the 18-character code of an organisation (GB 32100-2015).
//!
//! Both fire without a keyword; a code must start with a registration authority code of
//! GB 32100-2015 (1, 5, 9 or Y) and contain a letter, since a mod 31 check over an all-digit
//! string passes about one in thirty-one random numbers. Word boundaries are ASCII-only so that a number set directly
//! against Chinese text is still found.
//!
//! Test numbers are the standard's example or carry check characters computed with the published
//! rule; none belongs to a real person or organisation.

use super::validate::cn as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_RESIDENT_ID: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?-u:\b)[1-9][0-9]{5}(?:19|20)[0-9]{2}(?:0[1-9]|1[0-2])(?:0[1-9]|[12][0-9]|3[01])[0-9]{3}[0-9Xx](?-u:\b)",
    )
    .expect("resident id regex compiles")
});

static RE_USCC: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?-u:\b)[159Y][0-9A-HJ-NP-RT-UW-Y][0-9]{6}[0-9A-HJ-NP-RT-UW-Y]{10}(?-u:\b)")
        .expect("uscc regex compiles")
});

const RESIDENT_ID_KEYWORDS: &[&str] = &["身份证", "身份证号", "公民身份号码", "resident identity card"];
const USCC_KEYWORDS: &[&str] = &["统一社会信用代码", "社会信用代码", "unified social credit code", "USCC"];

/// Chinese detectors in registry order.
pub(crate) static DETECTORS: [Detector; 2] = [
    Detector {
        id: "cn.resident_id",
        country: "CN",
        category: PiiCategory::NationalId,
        candidate: &RE_RESIDENT_ID,
        validate: validate::resident_id,
        report: None,
        // A real birth date and a mod 11-2 check character rarely meet by chance. ~keep
        tier: Tier::Strong,
        keywords: RESIDENT_ID_KEYWORDS,
    },
    Detector {
        id: "cn.unified_social_credit_code",
        country: "CN",
        category: PiiCategory::TaxId,
        candidate: &RE_USCC,
        validate: validate::uscc,
        report: None,
        tier: Tier::Strong,
        keywords: USCC_KEYWORDS,
    },
];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn found(text: &str, category: PiiCategory) -> Vec<(String, String)> {
        scan_text_in(text, &[category], &["CN".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.identifier.unwrap_or_default()))
            .collect()
    }

    fn hit(text: &str, id: &str) -> Vec<(String, String)> {
        vec![(text.to_string(), id.to_string())]
    }

    #[test]
    fn resident_id_matches_set_against_chinese_text() {
        assert_eq!(
            found("身份证号：11010519491231002X。", PiiCategory::NationalId),
            hit("11010519491231002X", "cn.resident_id")
        );
        assert_eq!(
            found("号码11010519491231002X结束", PiiCategory::NationalId),
            hit("11010519491231002X", "cn.resident_id")
        );
    }

    #[test]
    fn resident_id_with_a_wrong_check_or_embedded_in_digits_does_not_match() {
        assert_eq!(found("身份证 110105194912310021", PiiCategory::NationalId), vec![]);
        assert_eq!(found("身份证 111010519491231002X", PiiCategory::NationalId), vec![]);
    }

    #[test]
    fn unified_social_credit_code_needs_a_registration_authority_code_and_a_letter() {
        assert_eq!(
            found("统一社会信用代码：21350100M000100Y4A", PiiCategory::TaxId),
            vec![]
        );
        assert_eq!(
            found("统一社会信用代码：913501001234567800", PiiCategory::TaxId),
            vec![]
        );
    }

    #[test]
    fn unified_social_credit_code_matches_with_a_valid_check() {
        assert_eq!(
            found("统一社会信用代码：91350100M000100Y43", PiiCategory::TaxId),
            hit("91350100M000100Y43", "cn.unified_social_credit_code")
        );
        assert_eq!(
            found("统一社会信用代码：91350100M000100Y44", PiiCategory::TaxId),
            vec![]
        );
    }
}
