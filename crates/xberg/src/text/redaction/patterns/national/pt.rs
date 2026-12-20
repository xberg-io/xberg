//! Portuguese identifier detectors.
//!
//! - `pt.nif`: número de identificação fiscal, nine digits with a modulus 11 check digit. One random
//!   nine-digit run in eleven passes, so a keyword (`NIF`) must be nearby.
//! - `pt.niss`: número de identificação da segurança social, eleven digits starting with 1 or 2. The
//!   Segurança Social publishes no check digit rule, so only a nearby keyword makes it fire.
//! - `pt.citizen_card`: Cartão de Cidadão document number, `12345678 9 ZZ4`. Its check digits are not
//!   validated, so only a nearby keyword makes it fire.
//!
//! Not detected: the older Bilhete de Identidade number, eight digits without a check rule.
//!
//! Test numbers carry check digits computed with the published rule; none belongs to a real person.

use super::validate::pt as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_NIF: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{3} ?[0-9]{3} ?[0-9]{3}\b").expect("nif regex compiles"));

const NIF_KEYWORDS: &[&str] = &["NIF", "NIPC", "contribuinte", "número de identificação fiscal"];

static RE_NISS: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[12][0-9]{10}\b").expect("niss regex compiles"));

const NISS_KEYWORDS: &[&str] = &["NISS", "segurança social", "seguranca social"];

static RE_CITIZEN_CARD: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{8} ?[0-9] ?[A-Z0-9]{2}[0-9]\b").expect("citizen card regex compiles"));

const CITIZEN_CARD_KEYWORDS: &[&str] = &[
    "cartão de cidadão",
    "cartao de cidadao",
    "número de identificação civil",
    "numero de identificacao civil",
    "bilhete de identidade",
];

/// Portuguese detectors in registry order.
pub(crate) static DETECTORS: [Detector; 3] = [
    Detector {
        id: "pt.nif",
        country: "PT",
        category: PiiCategory::TaxId,
        candidate: &RE_NIF,
        validate: validate::nif,
        report: None,
        tier: Tier::Contextual,
        keywords: NIF_KEYWORDS,
    },
    Detector {
        id: "pt.niss",
        country: "PT",
        category: PiiCategory::SocialSecurityId,
        candidate: &RE_NISS,
        validate: validate::niss,
        report: None,
        tier: Tier::Contextual,
        keywords: NISS_KEYWORDS,
    },
    Detector {
        id: "pt.citizen_card",
        country: "PT",
        category: PiiCategory::IdentityDocument,
        candidate: &RE_CITIZEN_CARD,
        validate: validate::citizen_card,
        report: None,
        tier: Tier::Contextual,
        keywords: CITIZEN_CARD_KEYWORDS,
    },
];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (String, Option<String>, Option<String>);

    fn found(text: &str) -> Vec<Found> {
        scan_text_in(
            text,
            &[
                PiiCategory::TaxId,
                PiiCategory::SocialSecurityId,
                PiiCategory::IdentityDocument,
            ],
            &["PT".to_string()],
        )
        .expect("country is supported")
        .into_iter()
        .map(|m| (m.text, m.country, m.identifier))
        .collect()
    }

    fn texts(text: &str) -> Vec<String> {
        found(text).into_iter().map(|(t, _, _)| t).collect()
    }

    #[test]
    fn nif_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("NIF 123456789"), vec!["123456789"]);
        assert_eq!(texts("NIF: 501 964 843."), vec!["501 964 843"]);
        assert_eq!(
            found("NIF 123456789"),
            vec![(
                "123456789".to_string(),
                Some("PT".to_string()),
                Some("pt.nif".to_string())
            )]
        );
    }

    #[test]
    fn nif_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("Ref 123456789").is_empty(), "Ref 123456789");
        assert!(texts("NIF 123456788").is_empty(), "NIF 123456788");
    }

    #[test]
    fn niss_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("NISS 12345678901"), vec!["12345678901"]);
        assert_eq!(
            found("NISS 12345678901"),
            vec![(
                "12345678901".to_string(),
                Some("PT".to_string()),
                Some("pt.niss".to_string())
            )]
        );
    }

    #[test]
    fn niss_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("Ref 12345678901").is_empty(), "Ref 12345678901");
        assert!(texts("NISS 32345678901").is_empty(), "NISS 32345678901");
    }

    #[test]
    fn citizen_card_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("Cartão de Cidadão 12345678 9 ZZ4"), vec!["12345678 9 ZZ4"]);
        assert_eq!(
            found("Cartão de Cidadão 12345678 9 ZZ4"),
            vec![(
                "12345678 9 ZZ4".to_string(),
                Some("PT".to_string()),
                Some("pt.citizen_card".to_string())
            )]
        );
    }

    #[test]
    fn citizen_card_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("Ref 12345678 9 ZZ4").is_empty(), "Ref 12345678 9 ZZ4");
    }
}
