//! United States identifier detectors.
//!
//! - `us.itin`: Individual Taxpayer Identification Number, `9NN-GG-SSSS` with an
//!   assigned group; needs a keyword because the shape is a dashed nine-digit run.
//! - `us.ein`: Employer Identification Number, `NN-NNNNNNN` with an assigned
//!   prefix; needs a keyword.
//! - `us.passport`: passport book number, nine digits or a letter and eight
//!   digits; no check digit exists, so it needs a keyword.
//!
//! Not detected: driver licence numbers, whose layout differs per state and has
//! no public checksum. The Social Security Number is detected by the generic
//! `ssn` pattern.
//!
//! Test numbers are invented; none belongs to a real person or company.

use super::validate::us as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_ITIN: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b9[0-9]{2}-[0-9]{2}-[0-9]{4}\b").expect("itin regex compiles"));

static RE_EIN: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{2}-[0-9]{7}\b").expect("ein regex compiles"));

static RE_PASSPORT: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b(?:[A-Z][0-9]{8}|[0-9]{9})\b").expect("us passport regex compiles"));

const ITIN_KEYWORDS: &[&str] = &[
    "ITIN",
    "individual taxpayer identification number",
    "taxpayer identification number",
];

const EIN_KEYWORDS: &[&str] = &[
    "EIN number",
    "EIN no",
    "EIN #",
    "FEIN",
    "employer identification number",
    "federal tax id",
    "federal tax ID number",
];

const PASSPORT_KEYWORDS: &[&str] = &["passport", "passport number", "passport no", "passport #"];

/// United States detectors in registry order.
pub(crate) static DETECTORS: [Detector; 3] = [
    Detector {
        id: "us.itin",
        country: "US",
        category: PiiCategory::TaxId,
        candidate: &RE_ITIN,
        validate: validate::itin,
        report: None,
        // The group range filter is structural only; dashed 3-2-4 numbers are common. ~keep
        tier: Tier::Contextual,
        keywords: ITIN_KEYWORDS,
    },
    Detector {
        id: "us.ein",
        country: "US",
        category: PiiCategory::TaxId,
        candidate: &RE_EIN,
        validate: validate::ein,
        report: None,
        // No check digit; most 2-7 dashed numbers have an assigned prefix. ~keep
        tier: Tier::Contextual,
        keywords: EIN_KEYWORDS,
    },
    Detector {
        id: "us.passport",
        country: "US",
        category: PiiCategory::PassportNumber,
        candidate: &RE_PASSPORT,
        validate: validate::passport,
        report: None,
        // No check digit is published; any nine-digit run has the shape. ~keep
        tier: Tier::Contextual,
        keywords: PASSPORT_KEYWORDS,
    },
];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn found(text: &str, category: PiiCategory) -> Vec<(String, Option<String>)> {
        scan_text_in(text, &[category], &["US".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.identifier))
            .collect()
    }

    fn id(text: &str, identifier: &str) -> Vec<(String, Option<String>)> {
        vec![(text.to_string(), Some(identifier.to_string()))]
    }

    #[test]
    fn itin_needs_a_keyword_and_an_assigned_group() {
        assert_eq!(
            found("ITIN: 912-70-1234", PiiCategory::TaxId),
            id("912-70-1234", "us.itin")
        );
        assert!(found("ref 912-70-1234", PiiCategory::TaxId).is_empty());
        assert!(found("ITIN: 912-69-1234", PiiCategory::TaxId).is_empty());
    }

    #[test]
    fn ein_needs_a_keyword_and_an_assigned_prefix() {
        assert_eq!(
            found("EIN number 12-3456789", PiiCategory::TaxId),
            id("12-3456789", "us.ein")
        );
        assert!(found("order 12-3456789", PiiCategory::TaxId).is_empty());
        assert!(found("EIN number 07-3456789", PiiCategory::TaxId).is_empty());
    }

    #[test]
    fn passport_matches_both_shapes_next_to_a_keyword() {
        assert_eq!(
            found("Passport number 123456789", PiiCategory::PassportNumber),
            id("123456789", "us.passport")
        );
        assert_eq!(
            found("passport A12345678", PiiCategory::PassportNumber),
            id("A12345678", "us.passport")
        );
        assert!(found("account 123456789", PiiCategory::PassportNumber).is_empty());
        assert!(found("passport 111111111", PiiCategory::PassportNumber).is_empty());
    }
}
