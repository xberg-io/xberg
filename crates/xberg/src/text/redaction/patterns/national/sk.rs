//! Slovak identifier detectors.
//!
//! - `sk.birth_number`: rodné číslo, `YYMMDD/SSSC`, nine or ten digits with a valid birth date; a
//!   ten-digit number is divisible by 11. A keyword (`rodné číslo`, `RČ`) must be nearby.
//!
//! Test numbers are made up with valid dates and check digits computed with the published rule; none
//! belongs to a real person.

use super::validate::sk as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_BIRTH_NUMBER: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{6}/?[0-9]{3,4}\b").expect("birth number regex compiles"));

const BIRTH_NUMBER_KEYWORDS: &[&str] = &["rodné číslo", "RODNÉ ČÍSLO", "rodne cislo", "RČ", "rč", "birth number"];

/// Slovak detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "sk.birth_number",
    country: "SK",
    category: PiiCategory::NationalId,
    candidate: &RE_BIRTH_NUMBER,
    validate: validate::birth_number,
    report: None,
    tier: Tier::Contextual,
    keywords: BIRTH_NUMBER_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (String, Option<String>, Option<String>);

    fn found(text: &str) -> Vec<Found> {
        scan_text_in(text, &[PiiCategory::NationalId], &["SK".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.country, m.identifier))
            .collect()
    }

    fn texts(text: &str) -> Vec<String> {
        found(text).into_iter().map(|(t, _, _)| t).collect()
    }

    #[test]
    fn birth_number_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("Rodné číslo: 850512/3451"), vec!["850512/3451"]);
        assert_eq!(texts("RČ 855512/3456."), vec!["855512/3456"]);
        assert_eq!(
            found("Rodné číslo: 850512/3451"),
            vec![(
                "850512/3451".to_string(),
                Some("SK".to_string()),
                Some("sk.birth_number".to_string())
            )]
        );
    }

    #[test]
    fn birth_number_keyword_matches_in_capitals() {
        for text in [
            "RODNÉ ČÍSLO: 850512/3451",
            "RODNE CISLO: 850512/3451",
            "Rč 850512/3451",
            "rč 850512/3451",
        ] {
            assert_eq!(texts(text), vec!["850512/3451"], "{text}");
        }
    }

    #[test]
    fn birth_number_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("Ref 850512/3451").is_empty(), "Ref 850512/3451");
        assert!(texts("RČ 850512/3452").is_empty(), "RČ 850512/3452");
    }

    fn country_of(text: &str, countries: &[&str]) -> Option<String> {
        let countries: Vec<String> = countries.iter().map(|c| (*c).to_string()).collect();
        let all = scan_text_in(text, &[PiiCategory::NationalId], &countries).expect("countries are supported");
        assert_eq!(all.len(), 1, "{text} {countries:?}");
        all[0].country.clone()
    }

    #[test]
    fn a_slovak_context_reports_sk_whatever_the_country_order() {
        let orders: [&[&str]; 3] = [&[], &["CZ", "SK"], &["SK", "CZ"]];
        for countries in orders {
            for text in [
                "Priezvisko Novák, RČ 850512/3451",
                "RČ 850512/3451 Priezvisko Novák",
                "Priezvisko Novák 850512/3451 RČ",
            ] {
                assert_eq!(
                    country_of(text, countries).as_deref(),
                    Some("SK"),
                    "{text} {countries:?}"
                );
            }
        }
    }

    #[test]
    fn language_evidence_outranks_the_keyword_side_and_the_country_order() {
        // The keyword hits both detectors alike, so only the surname label decides.
        assert_eq!(
            country_of("Příjmení Novák 850512/3451 RČ", &["SK", "CZ"]).as_deref(),
            Some("CZ")
        );
        assert_eq!(
            country_of("RČ 850512/3451 Priezvisko Novák", &["CZ", "SK"]).as_deref(),
            Some("SK")
        );
    }
}
