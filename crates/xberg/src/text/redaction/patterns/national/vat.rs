//! EU VAT identification number detectors, one per member state and the United Kingdom.
//!
//! Each detector is `<country>.vat_id`, matches the country prefix followed by the national layout
//! (`DE136695976`, `FR 40 303 265 045`, `ATU13585627`) and validates the check digit the national tax
//! authority publishes where one is published. Bulgaria checks the nine-digit EIK and ten-digit EGN
//! only, and Latvia checks the eleven-digit legal-entity shape and the statutory personal-code shape
//! and date because their other check digits have no public specification. The prefix is part of the
//! match and is distinctive, so every detector fires without a keyword except Romania's, whose
//! number may be as short as two digits. Greece is written `EL` or `GR`; it is reported under the
//! country code `GR`.
//!
//! Not detected: Spanish NIF types `K`, `L` and `M`, French keys that contain a letter, Dutch numbers
//! issued to sole proprietors since 2020, Czech nine-digit numbers that start with 6 and the
//! Northern Ireland prefix `XI`.
//!
//! Test numbers are the European Commission and national authority examples or carry check digits
//! computed with the published rules; none belongs to a real person.

use super::validate::vat as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

macro_rules! vat_regex {
    ($name:ident, $pattern:expr) => {
        static $name: Lazy<Regex> =
            Lazy::new(|| Regex::new($pattern).expect("VAT identification number regex compiles"));
    };
}

macro_rules! vat_detector {
    ($id:expr, $country:expr, $regex:expr, $validate:expr, $tier:expr) => {
        Detector {
            id: $id,
            country: $country,
            category: PiiCategory::VatId,
            candidate: &$regex,
            validate: $validate,
            report: None,
            tier: $tier,
            keywords: VAT_KEYWORDS,
        }
    };
}

const VAT_KEYWORDS: &[&str] = &["VAT", "TVA", "IVA", "BTW", "MwSt", "USt-IdNr", "USt-ID"];

vat_regex!(RE_DE, r"\bDE ?[0-9]{3} ?[0-9]{3} ?[0-9]{3}\b");
vat_regex!(RE_FR, r"\bFR ?[0-9]{2} ?[0-9]{3} ?[0-9]{3} ?[0-9]{3}\b");
vat_regex!(RE_IT, r"\bIT ?[0-9]{11}\b");
vat_regex!(RE_ES, r"\bES ?[A-Z0-9][0-9]{7}[A-Z0-9]\b");
vat_regex!(RE_NL, r"\bNL ?[0-9]{9}B[0-9]{2}\b");
vat_regex!(RE_BE, r"\bBE ?[01][0-9]{3}[. ]?[0-9]{3}[. ]?[0-9]{3}\b");
vat_regex!(RE_AT, r"\bAT ?U[0-9]{8}\b");
vat_regex!(RE_PL, r"\bPL ?[0-9]{3}-?[0-9]{3}-?[0-9]{2}-?[0-9]{2}\b");
vat_regex!(RE_PT, r"\bPT ?[0-9]{3} ?[0-9]{3} ?[0-9]{3}\b");
vat_regex!(RE_DK, r"\bDK ?[0-9]{2} ?[0-9]{2} ?[0-9]{2} ?[0-9]{2}\b");
vat_regex!(RE_FI, r"\bFI ?[0-9]{8}\b");
vat_regex!(RE_SE, r"\bSE ?[0-9]{12}\b");
vat_regex!(RE_IE, r"\bIE ?(?:[0-9]{7}[A-W][AH]?|[0-9][A-Z+*][0-9]{5}[A-W])\b");
vat_regex!(RE_LU, r"\bLU ?[0-9]{8}\b");
vat_regex!(RE_GR, r"\b(?:EL|GR) ?[0-9]{9}\b");
vat_regex!(RE_HR, r"\bHR ?[0-9]{11}\b");
vat_regex!(RE_CZ, r"\bCZ ?[0-9]{8,10}\b");
vat_regex!(RE_SK, r"\bSK ?[0-9]{10}\b");
vat_regex!(RE_HU, r"\bHU ?[0-9]{8}\b");
vat_regex!(RE_SI, r"\bSI ?[0-9]{8}\b");
vat_regex!(RE_BG, r"\bBG ?[0-9]{9,10}\b");
vat_regex!(RE_RO, r"\bRO ?[0-9]{2,10}\b");
vat_regex!(RE_LT, r"\bLT ?[0-9]{9}(?:[0-9]{3})?\b");
vat_regex!(RE_LV, r"\bLV ?[0-9]{11}\b");
vat_regex!(RE_EE, r"\bEE ?[0-9]{9}\b");
vat_regex!(RE_MT, r"\bMT ?[0-9]{8}\b");
vat_regex!(RE_CY, r"\bCY ?[0-9]{8}[A-Z]\b");
vat_regex!(RE_GB, r"\bGB ?[0-9]{3} ?[0-9]{4} ?[0-9]{2}(?: ?[0-9]{3})?\b");

/// VAT detectors in registry order.
pub(crate) static DETECTORS: [Detector; 28] = [
    vat_detector!("de.vat_id", "DE", RE_DE, validate::de, Tier::Strong),
    vat_detector!("fr.vat_id", "FR", RE_FR, validate::fr, Tier::Strong),
    vat_detector!("it.vat_id", "IT", RE_IT, validate::it, Tier::Strong),
    vat_detector!("es.vat_id", "ES", RE_ES, validate::es, Tier::Strong),
    vat_detector!("nl.vat_id", "NL", RE_NL, validate::nl, Tier::Strong),
    vat_detector!("be.vat_id", "BE", RE_BE, validate::be, Tier::Strong),
    vat_detector!("at.vat_id", "AT", RE_AT, validate::at, Tier::Strong),
    vat_detector!("pl.vat_id", "PL", RE_PL, validate::pl, Tier::Strong),
    vat_detector!("pt.vat_id", "PT", RE_PT, validate::pt, Tier::Strong),
    vat_detector!("dk.vat_id", "DK", RE_DK, validate::dk, Tier::Strong),
    vat_detector!("fi.vat_id", "FI", RE_FI, validate::fi, Tier::Strong),
    vat_detector!("se.vat_id", "SE", RE_SE, validate::se, Tier::Strong),
    vat_detector!("ie.vat_id", "IE", RE_IE, validate::ie, Tier::Strong),
    vat_detector!("lu.vat_id", "LU", RE_LU, validate::lu, Tier::Strong),
    vat_detector!("gr.vat_id", "GR", RE_GR, validate::gr, Tier::Strong),
    vat_detector!("hr.vat_id", "HR", RE_HR, validate::hr, Tier::Strong),
    vat_detector!("cz.vat_id", "CZ", RE_CZ, validate::cz, Tier::Strong),
    vat_detector!("sk.vat_id", "SK", RE_SK, validate::sk, Tier::Strong),
    vat_detector!("hu.vat_id", "HU", RE_HU, validate::hu, Tier::Strong),
    vat_detector!("si.vat_id", "SI", RE_SI, validate::si, Tier::Strong),
    vat_detector!("bg.vat_id", "BG", RE_BG, validate::bg, Tier::Strong),
    vat_detector!("ro.vat_id", "RO", RE_RO, validate::ro, Tier::Contextual),
    vat_detector!("lt.vat_id", "LT", RE_LT, validate::lt, Tier::Strong),
    vat_detector!("lv.vat_id", "LV", RE_LV, validate::lv, Tier::Strong),
    vat_detector!("ee.vat_id", "EE", RE_EE, validate::ee, Tier::Strong),
    vat_detector!("mt.vat_id", "MT", RE_MT, validate::mt, Tier::Strong),
    vat_detector!("cy.vat_id", "CY", RE_CY, validate::cy, Tier::Strong),
    vat_detector!("gb.vat_id", "GB", RE_GB, validate::gb, Tier::Strong),
];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use super::*;

    const EXAMPLES: &[(&str, &str)] = &[
        ("DE", "DE136695976"),
        ("FR", "FR40303265045"),
        ("IT", "IT00743110157"),
        ("ES", "ESA58818501"),
        ("NL", "NL111222333B01"),
        ("BE", "BE0123.456.749"),
        ("AT", "ATU13585627"),
        ("PL", "PL526-025-02-74"),
        ("PT", "PT501964843"),
        ("DK", "DK13585628"),
        ("FI", "FI20774740"),
        ("SE", "SE556188840401"),
        ("IE", "IE6433435F"),
        ("LU", "LU15027442"),
        ("GR", "EL094259216"),
        ("HR", "HR33392005961"),
        ("CZ", "CZ25123891"),
        ("SK", "SK2022749619"),
        ("HU", "HU12892312"),
        ("SI", "SI15012557"),
        ("BG", "BG175074752"),
        ("RO", "RO18547290"),
        ("LT", "LT119511515"),
        ("LV", "LV40003521600"),
        ("EE", "EE100931558"),
        ("MT", "MT11679112"),
        ("CY", "CY10259033P"),
        ("GB", "GB980780684"),
    ];

    const WRONG_CHECKS: &[(&str, &str)] = &[
        ("DE", "DE136695977"),
        ("FR", "FR41303265045"),
        ("IT", "IT00743110158"),
        ("ES", "ESA58818502"),
        ("NL", "NL111222334B01"),
        ("BE", "BE0123456748"),
        ("AT", "ATU13585628"),
        ("PL", "PL5260250275"),
        ("PT", "PT501964842"),
        ("DK", "DK13585629"),
        ("FI", "FI20774741"),
        ("SE", "SE556188840501"),
        ("IE", "IE6433435G"),
        ("LU", "LU15027443"),
        ("GR", "EL094259217"),
        ("HR", "HR33392005962"),
        ("CZ", "CZ25123892"),
        ("SK", "SK2022749618"),
        ("HU", "HU12892313"),
        ("SI", "SI15012558"),
        ("BG", "BG175074753"),
        ("RO", "RO18547291"),
        ("LT", "LT119511516"),
        ("EE", "EE100931559"),
        ("MT", "MT11679113"),
        ("CY", "CY10259033Q"),
        ("GB", "GB980780685"),
    ];

    fn found(text: &str, country: &str) -> Vec<(String, Option<String>, Option<String>)> {
        scan_text_in(text, &[PiiCategory::VatId], &[country.to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.country, m.identifier))
            .collect()
    }

    #[test]
    fn every_member_state_has_one_detector_and_an_example() {
        assert_eq!(EXAMPLES.len(), DETECTORS.len());
        for (detector, (country, _)) in DETECTORS.iter().zip(EXAMPLES) {
            assert_eq!(detector.country, *country);
            assert_eq!(detector.id, format!("{}.vat_id", country.to_ascii_lowercase()));
        }
    }

    #[test]
    fn each_example_is_found_with_its_country_and_identifier() {
        for (country, number) in EXAMPLES {
            let expected = vec![(
                (*number).to_string(),
                Some((*country).to_string()),
                Some(format!("{}.vat_id", country.to_ascii_lowercase())),
            )];
            assert_eq!(
                found(&format!("VAT: {number} registered"), country),
                expected,
                "{number}"
            );
        }
    }

    #[test]
    fn a_wrong_check_digit_is_not_found() {
        for (country, number) in WRONG_CHECKS {
            assert!(
                found(&format!("VAT: {number} registered"), country).is_empty(),
                "{number}"
            );
        }
    }

    #[test]
    fn spaced_and_grouped_spellings_are_found() {
        assert_eq!(found("DE 136 695 976", "DE").len(), 1);
        assert_eq!(found("FR 40 303 265 045", "FR").len(), 1);
        assert_eq!(found("DK 13 58 56 28", "DK").len(), 1);
        assert_eq!(found("GB 980 7806 84", "GB").len(), 1);
        assert_eq!(found("GR094259216", "GR").len(), 1);
    }

    #[test]
    fn the_country_filter_selects_the_issuing_member_state() {
        assert!(found("DE136695976", "FR").is_empty());
        let all = scan_text_in("DE136695976 and FR40303265045", &[PiiCategory::VatId], &[]).expect("no filter");
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn personal_and_older_layouts_are_found() {
        assert_eq!(found("VAT IE8Z49389K", "IE").len(), 1);
        assert_eq!(found("VAT IE8Z49389F", "IE").len(), 0);
        assert_eq!(found("VAT IE8+49389K", "IE").len(), 1);
        assert_eq!(found("VAT IE8*49389K", "IE").len(), 1);
        assert_eq!(found("VAT IE8+49389L", "IE").len(), 0);
        assert_eq!(found("VAT IE8*49389L", "IE").len(), 0);
        assert_eq!(found("VAT CZ530101123", "CZ").len(), 1);
        assert_eq!(found("VAT CZ540101123", "CZ").len(), 0);
        assert_eq!(found("VAT CZ610101123", "CZ").len(), 0);
        assert_eq!(found("VAT BG1234567893", "BG").len(), 0);
        assert_eq!(found("VAT BG1234567892", "BG").len(), 0);
        assert_eq!(found("VAT BG1234567891", "BG").len(), 0);
        assert_eq!(found("VAT BG0000012346", "BG").len(), 0);
        assert_eq!(found("VAT BG0000012343", "BG").len(), 0);
        assert_eq!(found("VAT BG0001012346", "BG").len(), 1);
        assert_eq!(found("VAT BG0000812340", "BG").len(), 0);
        assert_eq!(found("VAT LV01019012345", "LV").len(), 1);
        assert_eq!(found("VAT LV31139012345", "LV").len(), 0);
        assert_eq!(found("VAT LV01010021234", "LV").len(), 1);
        assert_eq!(found("VAT LV29020021234", "LV").len(), 1);
        assert_eq!(found("VAT LV29020011234", "LV").len(), 0);
        assert_eq!(found("VAT LV33019012345", "LV").len(), 1);
        assert_eq!(found("VAT LV40003521600", "LV").len(), 1);
        assert_eq!(found("VAT LV40003521601", "LV").len(), 1);
    }

    #[test]
    fn romania_needs_a_keyword() {
        assert!(found("Ref RO18547290", "RO").is_empty());
        assert_eq!(found("VAT RO18547290", "RO").len(), 1);
    }
}
