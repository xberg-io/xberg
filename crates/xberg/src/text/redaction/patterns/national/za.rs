//! South African identifier detectors.
//!
//! - `za.id_number`: the 13-digit identity number with its birth date, citizenship digit and
//!   Luhn check. Contextual: one random 13-digit run in ten passes the Luhn sum.
//!
//! Test numbers are the commonly published example or carry check digits computed with the
//! Luhn rule; none belongs to a real person.

use super::validate::za as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_ID_NUMBER: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?-u:\b)[0-9]{6} ?[0-9]{4} ?[0-9]{3}(?-u:\b)").expect("id number regex compiles"));

const ID_NUMBER_KEYWORDS: &[&str] = &[
    "ID number",
    "ID no",
    "identity number",
    "identity no",
    "RSA ID",
    "SA ID",
    "Identiteitsnommer",
    "ID-nommer",
];

/// South African detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "za.id_number",
    country: "ZA",
    category: PiiCategory::NationalId,
    candidate: &RE_ID_NUMBER,
    validate: validate::id_number,
    report: None,
    tier: Tier::Contextual,
    keywords: ID_NUMBER_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn texts(text: &str) -> Vec<String> {
        scan_text_in(text, &[PiiCategory::NationalId], &["ZA".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| m.text)
            .collect()
    }

    #[test]
    fn id_number_matches_beside_an_english_or_afrikaans_keyword() {
        assert_eq!(texts("ID number: 8001015009087"), vec!["8001015009087"]);
        assert_eq!(texts("Identiteitsnommer 800101 5009 087"), vec!["800101 5009 087"]);
    }

    #[test]
    fn id_number_without_a_keyword_or_with_a_wrong_check_does_not_match() {
        assert_eq!(texts("Account 8001015009087"), Vec::<String>::new());
        assert_eq!(texts("ID number 8001015009088"), Vec::<String>::new());
    }
}
