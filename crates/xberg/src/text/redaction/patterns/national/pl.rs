//! Polish identifier detectors.
//!
//! - `pl.pesel`: Powszechny Elektroniczny System Ewidencji Ludności number,
//!   eleven digits with a weighted check digit and a birth date whose month
//!   carries the century. A random eleven-digit run passes in a few percent of
//!   cases, so the keyword `PESEL` must be nearby.
//!
//! Not detected: the NIP and REGON numbers, and PESEL numbers of persons born
//! from 2100 on, whose month offset is not yet in use.
//!
//! Test numbers are the gov.pl example or carry check digits computed by our
//! own validator; none belongs to a real person.

use super::validate::pl as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_PESEL: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{11}\b").expect("pesel regex compiles"));

const PESEL_KEYWORDS: &[&str] = &["PESEL"];

/// Polish detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "pl.pesel",
    country: "PL",
    category: PiiCategory::NationalId,
    candidate: &RE_PESEL,
    validate: validate::pesel,
    report: None,
    // A bare 11-digit run is a common shape for phone, account and order numbers. ~keep
    tier: Tier::Contextual,
    keywords: PESEL_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (usize, usize, String, Option<String>, Option<String>);

    fn found(text: &str, category: PiiCategory, country: &str) -> Vec<Found> {
        scan_text_in(text, &[category], &[country.to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.start, m.end, m.text, m.country, m.identifier))
            .collect()
    }

    fn texts(text: &str, category: PiiCategory, country: &str) -> Vec<String> {
        found(text, category, country)
            .into_iter()
            .map(|(_, _, t, _, _)| t)
            .collect()
    }

    fn none() -> Vec<String> {
        Vec::new()
    }

    fn pl(start: usize, end: usize, text: &str) -> Found {
        (
            start,
            end,
            text.to_string(),
            Some("PL".to_string()),
            Some("pl.pesel".to_string()),
        )
    }

    fn find(text: &str) -> Vec<Found> {
        found(text, PiiCategory::NationalId, "PL")
    }

    fn texts_of(text: &str) -> Vec<String> {
        texts(text, PiiCategory::NationalId, "PL")
    }

    #[test]
    fn pesel_matches_after_a_keyword() {
        assert_eq!(find("PESEL: 02070803628"), vec![pl(7, 18, "02070803628")]);
        assert_eq!(
            find("Nr PESEL 85021501233 oraz 05231509878"),
            vec![pl(9, 20, "85021501233"), pl(26, 37, "05231509878")]
        );
    }

    #[test]
    fn pesel_without_a_keyword_does_not_match() {
        assert_eq!(texts_of("Zamówienie 02070803628 wysłane."), none());
    }

    #[test]
    fn pesel_with_a_wrong_check_digit_does_not_match() {
        assert_eq!(texts_of("PESEL 02070803629"), none());
        assert_eq!(texts_of("PESEL 85021501230"), none());
    }

    #[test]
    fn pesel_with_an_impossible_date_does_not_match_despite_a_valid_check_digit() {
        assert_eq!(texts_of("PESEL 99022900120"), none());
        assert_eq!(texts_of("PESEL 02233201234"), none());
        assert_eq!(texts_of("PESEL 02400101233"), none());
    }

    #[test]
    fn pesel_inside_a_longer_run_does_not_match() {
        assert_eq!(texts_of("PESEL 102070803628"), none());
        assert_eq!(texts_of("PESEL 0207080362"), none());
    }
}
