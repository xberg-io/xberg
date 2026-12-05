//! Polish identifier detectors.
//!
//! - `pl.pesel`: Powszechny Elektroniczny System Ewidencji Ludności number,
//!   eleven digits with a weighted check digit and a birth date whose month
//!   carries the century. A random eleven-digit run passes in a few percent of
//!   cases, so the keyword `PESEL` must be nearby.
//! - `pl.nip`: numer identyfikacji podatkowej, ten digits with a weighted
//!   check digit modulo 11, compact or in the printed groups `123-456-32-18`
//!   and `123-45-63-218`. About one random ten-digit run in eleven passes, so a
//!   keyword (`NIP`) must be nearby.
//!
//! Not detected: the REGON number, the NIP with the `PL` prefix of a VAT
//! number, and PESEL numbers of persons born from 2100 on, whose month offset
//! is not yet in use.
//!
//! Test numbers carry check digits that satisfy the published weighting; none belongs to a real person.

use super::validate::pl as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_PESEL: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{11}\b").expect("pesel regex compiles"));

static RE_NIP: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"\b[0-9]{3}[- ]?(?:[0-9]{3}[- ]?[0-9]{2}[- ]?[0-9]{2}|[0-9]{2}[- ]?[0-9]{2}[- ]?[0-9]{3})\b")
        .expect("nip regex compiles")
});

const PESEL_KEYWORDS: &[&str] = &["PESEL"];

const NIP_KEYWORDS: &[&str] = &[
    "NIP",
    "numer identyfikacji podatkowej",
    "numeru identyfikacji podatkowej",
    "numerze identyfikacji podatkowej",
    "tax identification number",
];

/// Polish detectors in registry order.
pub(crate) static DETECTORS: [Detector; 2] = [
    Detector {
        id: "pl.pesel",
        country: "PL",
        category: PiiCategory::NationalId,
        candidate: &RE_PESEL,
        validate: validate::pesel,
        report: None,
        // A bare 11-digit run is a common shape for phone, account and order numbers. ~keep
        tier: Tier::Contextual,
        keywords: PESEL_KEYWORDS,
    },
    Detector {
        id: "pl.nip",
        country: "PL",
        category: PiiCategory::TaxId,
        candidate: &RE_NIP,
        validate: validate::nip,
        report: None,
        // Ten digits are a common shape for phone and order numbers and the check passes about one in eleven. ~keep
        tier: Tier::Contextual,
        keywords: NIP_KEYWORDS,
    },
];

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

    fn nip(start: usize, end: usize, text: &str) -> Found {
        (
            start,
            end,
            text.to_string(),
            Some("PL".to_string()),
            Some("pl.nip".to_string()),
        )
    }

    fn find_nip(text: &str) -> Vec<Found> {
        found(text, PiiCategory::TaxId, "PL")
    }

    fn nip_texts(text: &str) -> Vec<String> {
        texts(text, PiiCategory::TaxId, "PL")
    }

    #[test]
    fn nip_matches_after_a_keyword_compact_and_grouped() {
        assert_eq!(
            find_nip("NIP: 1234563218 oraz 123-456-32-18"),
            vec![nip(5, 15, "1234563218"), nip(21, 34, "123-456-32-18")]
        );
        assert_eq!(find_nip("NIP 123-45-63-218"), vec![nip(4, 17, "123-45-63-218")]);
        assert_eq!(find_nip("2234567895 to nasz NIP."), vec![nip(0, 10, "2234567895")]);
    }

    #[test]
    fn nip_without_a_keyword_does_not_match() {
        assert_eq!(nip_texts("Zamówienie 1234563218 wysłane."), none());
    }

    #[test]
    fn nip_with_a_wrong_check_digit_or_a_remainder_of_ten_does_not_match() {
        assert_eq!(nip_texts("NIP 1234563219"), none());
        assert_eq!(nip_texts("NIP 123-456-32-19"), none());
        assert_eq!(nip_texts("NIP 1234563030"), none());
    }

    #[test]
    fn nip_of_the_wrong_length_or_grouping_does_not_match() {
        assert_eq!(nip_texts("NIP 12345632180"), none());
        assert_eq!(nip_texts("NIP 123456321"), none());
        assert_eq!(nip_texts("NIP 1234-563-218"), none());
        assert_eq!(nip_texts("NIP PL1234563218"), none());
    }
}
