//! Australian identifier detectors.
//!
//! - `au.tax_file_number`: tax file number, nine digits with a weighted check.
//! - `au.business_number`: Australian Business Number, eleven digits, modulo 89.
//! - `au.medicare`: Medicare card number with its issue number.
//!
//! All three are contextual: a nine, ten or eleven digit run passes the check often enough in
//! ordinary text that a keyword is required.
//!
//! Test numbers are the issuing authorities' published examples or carry check digits computed
//! with the published rule; none belongs to a real person or business.

use super::validate::au as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_TFN: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?-u:\b)[0-9]{3} ?[0-9]{3} ?[0-9]{3}(?-u:\b)").expect("tfn regex compiles"));

static RE_ABN: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?-u:\b)[0-9]{2} ?[0-9]{3} ?[0-9]{3} ?[0-9]{3}(?-u:\b)").expect("abn regex compiles"));

static RE_MEDICARE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?-u:\b)[2-6][0-9]{3} ?[0-9]{5} ?[0-9]( ?[0-9])?(?-u:\b)").expect("medicare regex compiles")
});

const TFN_KEYWORDS: &[&str] = &["TFN", "tax file number"];
const ABN_KEYWORDS: &[&str] = &["ABN", "Australian Business Number"];
const MEDICARE_KEYWORDS: &[&str] = &["Medicare", "Medicare card", "Medicare number"];

/// Australian detectors in registry order.
pub(crate) static DETECTORS: [Detector; 3] = [
    Detector {
        id: "au.tax_file_number",
        country: "AU",
        category: PiiCategory::TaxId,
        candidate: &RE_TFN,
        validate: validate::tfn,
        report: None,
        tier: Tier::Contextual,
        keywords: TFN_KEYWORDS,
    },
    Detector {
        id: "au.business_number",
        country: "AU",
        category: PiiCategory::TaxId,
        candidate: &RE_ABN,
        validate: validate::abn,
        report: None,
        tier: Tier::Contextual,
        keywords: ABN_KEYWORDS,
    },
    Detector {
        id: "au.medicare",
        country: "AU",
        category: PiiCategory::HealthInsuranceId,
        candidate: &RE_MEDICARE,
        validate: validate::medicare,
        report: None,
        tier: Tier::Contextual,
        keywords: MEDICARE_KEYWORDS,
    },
];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn found(text: &str, category: PiiCategory) -> Vec<(String, String)> {
        scan_text_in(text, &[category], &["AU".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.identifier.unwrap_or_default()))
            .collect()
    }

    fn hit(text: &str, id: &str) -> Vec<(String, String)> {
        vec![(text.to_string(), id.to_string())]
    }

    #[test]
    fn tax_file_number_needs_a_keyword() {
        assert_eq!(
            found("TFN: 123 456 782", PiiCategory::TaxId),
            hit("123 456 782", "au.tax_file_number")
        );
        assert_eq!(found("Ref 123 456 782", PiiCategory::TaxId), vec![]);
        assert_eq!(found("TFN: 123 456 783", PiiCategory::TaxId), vec![]);
    }

    #[test]
    fn business_number_is_found_next_to_its_keyword_only_as_an_abn() {
        assert_eq!(
            found("ABN 51 824 753 556", PiiCategory::TaxId),
            hit("51 824 753 556", "au.business_number")
        );
        assert_eq!(found("ABN 51 824 753 557", PiiCategory::TaxId), vec![]);
        assert_eq!(found("Order 51 824 753 556", PiiCategory::TaxId), vec![]);
    }

    #[test]
    fn medicare_number_matches_with_its_issue_number() {
        assert_eq!(
            found("Medicare card 2123 45670 1", PiiCategory::HealthInsuranceId),
            hit("2123 45670 1", "au.medicare")
        );
        assert_eq!(found("Medicare 2123 45671 1", PiiCategory::HealthInsuranceId), vec![]);
    }
}
