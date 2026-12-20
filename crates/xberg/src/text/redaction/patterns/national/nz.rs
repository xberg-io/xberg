//! New Zealand identifier detectors.
//!
//! - `nz.ird_number`: Inland Revenue number, eight or nine digits, grouped `49-091-850` or
//!   bare. Contextual: an eight or nine digit run passes the check too often to fire alone.
//!
//! Test numbers are Inland Revenue's published examples.

use super::validate::nz as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_IRD: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?-u:\b)(?:[0-9]{2,3}[- ][0-9]{3}[- ][0-9]{3}|[0-9]{8,9})(?-u:\b)").expect("ird regex compiles")
});

const IRD_KEYWORDS: &[&str] = &["IRD", "IRD number", "Inland Revenue", "tax number"];

/// New Zealand detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "nz.ird_number",
    country: "NZ",
    category: PiiCategory::TaxId,
    candidate: &RE_IRD,
    validate: validate::ird,
    report: None,
    tier: Tier::Contextual,
    keywords: IRD_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn texts(text: &str) -> Vec<String> {
        scan_text_in(text, &[PiiCategory::TaxId], &["NZ".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| m.text)
            .collect()
    }

    #[test]
    fn ird_number_matches_grouped_and_bare_forms_next_to_a_keyword() {
        assert_eq!(texts("IRD number 49-091-850"), vec!["49-091-850"]);
        assert_eq!(texts("IRD 35 901 981"), vec!["35 901 981"]);
        assert_eq!(texts("IRD: 49091850"), vec!["49091850"]);
    }

    #[test]
    fn ird_number_without_a_keyword_or_with_a_wrong_check_does_not_match() {
        assert_eq!(texts("Invoice 49-091-850"), Vec::<String>::new());
        assert_eq!(texts("IRD 49-091-851"), Vec::<String>::new());
    }
}
