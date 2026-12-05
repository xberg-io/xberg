//! Spanish identifier detectors.
//!
//! - `es.dni`: Documento Nacional de Identidad, eight digits and a control
//!   letter. One random digits-plus-letter code in 23 passes, so a keyword
//!   (`DNI`, `NIF`) must be nearby.
//! - `es.nie`: Número de Identidad de Extranjero, `X`, `Y` or `Z`, seven
//!   digits and a control letter. The prefix makes the shape distinctive enough
//!   to fire alone.
//!
//! The NIF of legal persons and entities (CIF) is not detected: the issuing
//! authority does not publish its control-character rule. A single space or
//! hyphen is accepted before the control letter and after the NIE prefix.
//!
//! Test numbers are the Ministerio del Interior examples or carry control
//! letters computed by our own validators; none belongs to a real person.

use super::validate::es as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_DNI: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{8}[- ]?[A-Z]\b").expect("dni regex compiles"));

static RE_NIE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[XYZ][- ]?[0-9]{7}[- ]?[A-Z]\b").expect("nie regex compiles"));

const DNI_KEYWORDS: &[&str] = &[
    "DNI",
    "NIF",
    "documento nacional de identidad",
    "número de identificación fiscal",
];

const NIE_KEYWORDS: &[&str] = &[
    "NIE",
    "NIF",
    "número de identidad de extranjero",
    "numero de identidad de extranjero",
];

/// Spanish detectors in registry order.
pub(crate) static DETECTORS: [Detector; 2] = [
    Detector {
        id: "es.dni",
        country: "ES",
        category: PiiCategory::NationalId,
        candidate: &RE_DNI,
        validate: validate::dni,
        report: None,
        // Eight digits are a common shape and the control letter passes one in 23. ~keep
        tier: Tier::Contextual,
        keywords: DNI_KEYWORDS,
    },
    Detector {
        id: "es.nie",
        country: "ES",
        category: PiiCategory::NationalId,
        candidate: &RE_NIE,
        validate: validate::nie,
        report: None,
        // The X, Y or Z prefix with seven digits and a matching letter is rare in other text. ~keep
        tier: Tier::Strong,
        keywords: NIE_KEYWORDS,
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

    fn es(start: usize, end: usize, text: &str, identifier: &str) -> Found {
        (
            start,
            end,
            text.to_string(),
            Some("ES".to_string()),
            Some(identifier.to_string()),
        )
    }

    fn find(text: &str) -> Vec<Found> {
        found(text, PiiCategory::NationalId, "ES")
    }

    fn texts_of(text: &str) -> Vec<String> {
        texts(text, PiiCategory::NationalId, "ES")
    }

    #[test]
    fn dni_matches_after_a_keyword() {
        assert_eq!(find("DNI: 12345678Z"), vec![es(5, 14, "12345678Z", "es.dni")]);
        assert_eq!(find("DNI 12345678-Z"), vec![es(4, 14, "12345678-Z", "es.dni")]);
        assert_eq!(find("12345678Z es mi NIF."), vec![es(0, 9, "12345678Z", "es.dni")]);
    }

    #[test]
    fn dni_without_a_keyword_does_not_match() {
        assert_eq!(texts_of("Pedido 12345678Z enviado."), none());
    }

    #[test]
    fn dni_with_a_wrong_control_letter_does_not_match() {
        assert_eq!(texts_of("DNI 12345678A"), none());
        assert_eq!(texts_of("DNI 12345678z"), none());
        assert_eq!(texts_of("DNI 1234567Z"), none());
    }

    #[test]
    fn nie_matches_without_a_keyword() {
        assert_eq!(
            find("Ficha X1234567L, Y1234567X y Z-1234567-R."),
            vec![
                es(6, 15, "X1234567L", "es.nie"),
                es(17, 26, "Y1234567X", "es.nie"),
                es(29, 40, "Z-1234567-R", "es.nie"),
            ]
        );
    }

    #[test]
    fn nie_with_a_wrong_control_letter_or_prefix_does_not_match() {
        assert_eq!(texts_of("X1234567A"), none());
        assert_eq!(texts_of("A1234567L"), none());
        assert_eq!(texts_of("X1234567LL"), none());
    }
}
