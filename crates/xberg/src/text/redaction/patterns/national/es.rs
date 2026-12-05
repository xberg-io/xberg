//! Spanish identifier detectors.
//!
//! - `es.dni`: Documento Nacional de Identidad, eight digits and a control
//!   letter. One random digits-plus-letter code in 23 passes, so a keyword
//!   (`DNI`, `NIF`) must be nearby.
//! - `es.nie`: Número de Identidad de Extranjero, `X`, `Y` or `Z`, seven
//!   digits and a control letter. The prefix makes the shape distinctive enough
//!   to fire alone.
//! - `es.cif`: NIF of a legal person or entity (formerly CIF), a legal-form
//!   letter, seven digits and a control digit or letter. A letter plus eight
//!   digits is a common reference-number shape and one in ten passes the
//!   control, so a keyword (`CIF`, `NIF`) must be nearby.
//!
//! A single space or hyphen is accepted before the control character and after
//! the leading letter. Not detected: the NIF of persons without a DNI or NIE
//! (`K`, `L`, `M`) and the CIF with the `ES` prefix of a VAT number.
//!
//! Test numbers are the Ministerio del Interior examples or carry control
//! characters computed by our own validators; none belongs to a real person or
//! entity.

use super::validate::es as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_DNI: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{8}[- ]?[A-Z]\b").expect("dni regex compiles"));

static RE_NIE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[XYZ][- ]?[0-9]{7}[- ]?[A-Z]\b").expect("nie regex compiles"));

static RE_CIF: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[A-HJNP-SUVW][- ]?[0-9]{7}[- ]?[0-9A-J]\b").expect("cif regex compiles"));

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

const CIF_KEYWORDS: &[&str] = &[
    "CIF",
    "C.I.F.",
    "NIF",
    "N.I.F.",
    "código de identificación fiscal",
    "codigo de identificacion fiscal",
    "número de identificación fiscal",
    "numero de identificacion fiscal",
];

/// Spanish detectors in registry order.
pub(crate) static DETECTORS: [Detector; 3] = [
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
    Detector {
        id: "es.cif",
        country: "ES",
        category: PiiCategory::TaxId,
        candidate: &RE_CIF,
        validate: validate::cif,
        report: None,
        // A letter and eight digits is a common reference shape and the control passes one in ten. ~keep
        tier: Tier::Contextual,
        keywords: CIF_KEYWORDS,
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

    fn find_cif(text: &str) -> Vec<Found> {
        found(text, PiiCategory::TaxId, "ES")
    }

    fn cif_texts(text: &str) -> Vec<String> {
        texts(text, PiiCategory::TaxId, "ES")
    }

    #[test]
    fn cif_matches_after_a_keyword() {
        assert_eq!(
            find_cif("CIF: B12345674 y Q2850019G"),
            vec![es(5, 14, "B12345674", "es.cif"), es(17, 26, "Q2850019G", "es.cif")]
        );
        assert_eq!(find_cif("C.I.F. B-1234567-4"), vec![es(7, 18, "B-1234567-4", "es.cif")]);
        assert_eq!(find_cif("S3141592J es el NIF."), vec![es(0, 9, "S3141592J", "es.cif")]);
    }

    #[test]
    fn cif_without_a_keyword_does_not_match() {
        assert_eq!(cif_texts("Referencia B12345674 enviada."), none());
    }

    #[test]
    fn cif_with_a_wrong_control_or_control_type_does_not_match() {
        assert_eq!(cif_texts("CIF B12345675"), none());
        assert_eq!(cif_texts("CIF B1234567D"), none());
        assert_eq!(cif_texts("CIF Q28500197"), none());
    }

    #[test]
    fn cif_with_an_unassigned_letter_or_the_wrong_length_does_not_match() {
        assert_eq!(cif_texts("CIF K12345674"), none());
        assert_eq!(cif_texts("CIF B1234567"), none());
        assert_eq!(cif_texts("CIF B123456744"), none());
        assert_eq!(cif_texts("CIF ESB12345674"), none());
    }

    #[test]
    fn cif_is_not_reported_as_a_national_id() {
        assert_eq!(texts_of("CIF B12345674"), none());
    }
}
