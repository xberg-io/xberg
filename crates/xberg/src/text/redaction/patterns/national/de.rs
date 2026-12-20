//! German identifier detectors.
//!
//! - `de.tax_id`: Steuerliche Identifikationsnummer, 11 digits. The grouped
//!   `12 345 678 901` form is strong; a bare 11-digit run needs a keyword.
//! - `de.pension_insurance`: Rentenversicherungsnummer, `AA DDMMYY L NNC`.
//! - `de.health_insurance`: Krankenversichertennummer, a letter plus 9 digits.
//! - `de.id_card` and `de.passport`: Personalausweis and Reisepass numbers,
//!   nine characters from the ICAO 9303 document-number alphabet, told apart
//!   by the issuing letter. Both the machine-readable form with the 7-3-1
//!   check digit appended and the nine-character serial printed on the front
//!   are matched; the serial alone has no check digit and is validated by
//!   alphabet and issuing letter only.
//! - `de.passport_mrz`: the document-number field of the second line of a
//!   passport machine-readable zone (ICAO 9303 TD3 layout, 44 characters; the TD2 layout is
//!   `xx.mrz_td2`), where the check digit and the nationality code follow the number without a
//!   word boundary. Only the nine-character number is reported, not its check digit.
//!
//! Not detected:
//! - the Steuernummer: its layout differs per Bundesland and no checksum is
//!   public for all of them, so a pattern would match ordinary digit runs;
//! - the eight-character numbers of child passports, provisional passports and
//!   provisional identity cards, a letter plus seven digits, which ordinary
//!   reference numbers match too often;
//! - identity cards issued before November 2010, whose numbers follow an older
//!   layout.
//!
//! Test numbers are official specimens or carry check digits computed by our
//! own validators; none belongs to a real person.

use super::validate::de as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_TAX_ID_GROUPED: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{2} [0-9]{3} [0-9]{3} [0-9]{3}\b").expect("grouped tax id regex compiles"));

static RE_TAX_ID_COMPACT: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{11}\b").expect("compact tax id regex compiles"));

static RE_PENSION_INSURANCE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{2} ?[0-9]{6} ?[A-Z] ?[0-9]{3}\b").expect("pension insurance regex compiles"));

static RE_HEALTH_INSURANCE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[A-Z][0-9]{9}\b").expect("health insurance regex compiles"));

static RE_ID_CARD: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[LMNPRTVWXY][CFGHJKLMNPRTVWXYZ0-9]{8}[0-9]\b").expect("id card regex compiles"));

static RE_ID_CARD_SERIAL: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[LMNPRTVWXY][CFGHJKLMNPRTVWXYZ0-9]{8}\b").expect("id card serial regex compiles"));

static RE_PASSPORT_SERIAL: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[CFGHJK][CFGHJKLMNPRTVWXYZ0-9]{8}\b").expect("passport serial regex compiles"));

static RE_PASSPORT: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[CFGHJK][CFGHJKLMNPRTVWXYZ0-9]{8}[0-9]\b").expect("passport regex compiles"));

// Document number, its check digit, the nationality `D<<`, the birth date and its check digit,
// the sex marker and the expiry date and its check digit, then the personal number, its check
// digit and the composite digit, as laid out in the second line of a TD3 passport zone. The line
// must end after 44 characters so a 36-character TD2 line is left to `xx.mrz_td2`. The date
// fields admit letters and filler so that OCR noise there does not hide the number. ~keep
static RE_PASSPORT_MRZ: Lazy<Regex> = Lazy::new(|| {
    Regex::new(concat!(
        r"\b[CFGHJK][CFGHJKLMNPRTVWXYZ0-9]{8}[0-9]D<<[0-9A-Z<]{7}[MFX<][0-9A-Z<]{7}",
        r"[0-9A-Z<]{14}[0-9<][0-9][ \t]*\r?(?m:$)",
    ))
    .expect("passport mrz regex compiles")
});

const TAX_ID_KEYWORDS: &[&str] = &[
    "Steuer-ID",
    "Steuer-IdNr",
    "Steuer-Identifikationsnummer",
    "Steueridentifikationsnummer",
    "steuerliche Identifikationsnummer",
    "Identifikationsnummer",
    "IdNr",
    "tax id",
    "tax identification number",
];

const PENSION_INSURANCE_KEYWORDS: &[&str] = &[
    "Rentenversicherungsnummer",
    "Sozialversicherungsnummer",
    "Versicherungsnummer",
    "RVNR",
    "SV-Nummer",
    "social security",
];

const HEALTH_INSURANCE_KEYWORDS: &[&str] = &[
    "Krankenversichertennummer",
    "Krankenversicherungsnummer",
    "Versichertennummer",
    "Versicherten-Nr",
    "KVNR",
    "health insurance",
];

// Inflected forms are listed because a keyword must be a whole word. ~keep
const ID_CARD_KEYWORDS: &[&str] = &[
    "Personalausweis",
    "Personalausweises",
    "Personalausweisnummer",
    "Personalausweisnummern",
    "Ausweisnummer",
    "Ausweisnummern",
    "Ausweis-Nr",
    "Ausweis",
    "Ausweises",
    "Seriennummer",
    "Perso",
    "Dokumentennummer",
    "identity card",
    "ID card",
];

const PASSPORT_KEYWORDS: &[&str] = &[
    "Reisepass",
    "Reisepasses",
    "Passes",
    "Reisepassnummer",
    "Reisepassnummern",
    "Passnummer",
    "Passnummern",
    "Pass-Nr",
    "Dokumentennummer",
    "passport",
];

/// German detectors in registry order.
///
/// Tiers follow the share of random strings of the candidate shape that pass the
/// validator: a single mod-10 check digit on a letter-plus-digits shape common in
/// order and invoice numbers passes one in ten, so those detectors need a keyword.
pub(crate) static DETECTORS: [Detector; 9] = [
    Detector {
        id: "de.tax_id",
        country: "DE",
        category: PiiCategory::TaxId,
        candidate: &RE_TAX_ID_GROUPED,
        validate: validate::tax_id,
        report: None,
        // The 2-3-3-3 grouping plus the check digit and repetition rule rarely occur by chance. ~keep
        tier: Tier::Strong,
        keywords: TAX_ID_KEYWORDS,
    },
    Detector {
        id: "de.tax_id",
        country: "DE",
        category: PiiCategory::TaxId,
        candidate: &RE_TAX_ID_COMPACT,
        validate: validate::tax_id,
        report: None,
        // A bare 11-digit run is a common shape for phone, account and order numbers. ~keep
        tier: Tier::Contextual,
        keywords: TAX_ID_KEYWORDS,
    },
    Detector {
        id: "de.pension_insurance",
        country: "DE",
        category: PiiCategory::SocialSecurityId,
        candidate: &RE_PENSION_INSURANCE,
        validate: validate::pension_insurance,
        report: None,
        // A letter between digit groups, a plausible birth date and a check digit are distinctive. ~keep
        tier: Tier::Strong,
        keywords: PENSION_INSURANCE_KEYWORDS,
    },
    Detector {
        id: "de.health_insurance",
        country: "DE",
        category: PiiCategory::HealthInsuranceId,
        candidate: &RE_HEALTH_INSURANCE,
        validate: validate::health_insurance,
        report: None,
        // One random letter-plus-9-digit reference in ten passes the mod-10 check digit. ~keep
        tier: Tier::Contextual,
        keywords: HEALTH_INSURANCE_KEYWORDS,
    },
    Detector {
        id: "de.id_card",
        country: "DE",
        category: PiiCategory::IdentityDocument,
        candidate: &RE_ID_CARD,
        validate: validate::icao_document_number,
        report: None,
        // One random letter-plus-digits code in ten passes the 7-3-1 check digit. ~keep
        tier: Tier::Contextual,
        keywords: ID_CARD_KEYWORDS,
    },
    Detector {
        id: "de.passport",
        country: "DE",
        category: PiiCategory::PassportNumber,
        candidate: &RE_PASSPORT,
        validate: validate::icao_document_number,
        report: None,
        // Same check digit and shape as the identity card. ~keep
        tier: Tier::Contextual,
        keywords: PASSPORT_KEYWORDS,
    },
    Detector {
        id: "de.id_card",
        country: "DE",
        category: PiiCategory::IdentityDocument,
        candidate: &RE_ID_CARD_SERIAL,
        validate: validate::document_serial,
        report: None,
        // The printed serial carries no check digit. ~keep
        tier: Tier::Contextual,
        keywords: ID_CARD_KEYWORDS,
    },
    Detector {
        id: "de.passport",
        country: "DE",
        category: PiiCategory::PassportNumber,
        candidate: &RE_PASSPORT_SERIAL,
        validate: validate::document_serial,
        report: None,
        // The printed serial carries no check digit. ~keep
        tier: Tier::Contextual,
        keywords: PASSPORT_KEYWORDS,
    },
    Detector {
        id: "de.passport_mrz",
        country: "DE",
        category: PiiCategory::PassportNumber,
        candidate: &RE_PASSPORT_MRZ,
        validate: validate::passport_mrz_line,
        report: Some(0..9),
        // The check digit plus the `D<<` nationality and the date-field layout leave about one
        // random line in a thousand. ~keep
        tier: Tier::Strong,
        keywords: &[],
    },
];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (usize, usize, String, Option<String>, Option<String>);

    fn found_in(text: &str, category: PiiCategory, countries: &[&str]) -> Vec<Found> {
        let countries: Vec<String> = countries.iter().map(|code| code.to_string()).collect();
        scan_text_in(text, &[category], &countries)
            .expect("countries are supported")
            .into_iter()
            .map(|m| (m.start, m.end, m.text, m.country, m.identifier))
            .collect()
    }

    fn found(text: &str, category: PiiCategory) -> Vec<Found> {
        found_in(text, category, &[])
    }

    fn de(start: usize, end: usize, text: &str, identifier: &str) -> Found {
        (
            start,
            end,
            text.to_string(),
            Some("DE".to_string()),
            Some(identifier.to_string()),
        )
    }

    fn texts(text: &str, category: PiiCategory) -> Vec<String> {
        found(text, category).into_iter().map(|(_, _, t, _, _)| t).collect()
    }

    fn none() -> Vec<String> {
        Vec::new()
    }

    #[test]
    fn grouped_tax_id_matches_without_a_keyword() {
        assert_eq!(
            found("Nummer 27 253 248 901 laut Bescheid.", PiiCategory::TaxId),
            vec![de(7, 21, "27 253 248 901", "de.tax_id")]
        );
    }

    // Tabelle 2-1 of the ELSTER/BZSt document "Prüfung der Steuer- und Steueridentifikationsnummer",
    // Stand 16 November 2026. ~keep
    const ELSTER_TAX_IDS: [&str; 5] = [
        "86095742719",
        "47036892816",
        "65929970489",
        "57549285017",
        "25768131411",
    ];

    #[test]
    fn elster_example_tax_ids_match_grouped_and_after_a_keyword() {
        for id in ELSTER_TAX_IDS {
            let grouped = format!("{} {} {} {}", &id[..2], &id[2..5], &id[5..8], &id[8..]);
            assert_eq!(texts(&grouped, PiiCategory::TaxId), vec![grouped.clone()], "{id}");
            let keyed = format!("IdNr {id}");
            assert_eq!(texts(&keyed, PiiCategory::TaxId), vec![id.to_string()], "{id}");
        }
    }

    #[test]
    fn compact_tax_id_matches_after_a_keyword() {
        assert_eq!(
            found("Steuer-ID: 65938214002", PiiCategory::TaxId),
            vec![de(11, 22, "65938214002", "de.tax_id")]
        );
    }

    #[test]
    fn compact_tax_id_matches_with_a_keyword_later_on_the_same_line() {
        assert_eq!(
            found("65938214002 ist meine IdNr.", PiiCategory::TaxId),
            vec![de(0, 11, "65938214002", "de.tax_id")]
        );
    }

    #[test]
    fn compact_tax_id_keyword_is_case_insensitive() {
        assert_eq!(
            found("STEUER-IDNR 65938214002", PiiCategory::TaxId),
            vec![de(12, 23, "65938214002", "de.tax_id")]
        );
    }

    #[test]
    fn compact_tax_id_without_a_keyword_does_not_match() {
        assert_eq!(texts("Bestellung 65938214002 vom Montag.", PiiCategory::TaxId), none());
    }

    #[test]
    fn compact_tax_id_with_the_keyword_on_the_next_line_does_not_match() {
        assert_eq!(texts("65938214002\nSteuer-ID folgt", PiiCategory::TaxId), none());
    }

    #[test]
    fn compact_tax_id_with_the_keyword_too_far_before_does_not_match() {
        let text = format!("Steuer-ID{}65938214002", " ".repeat(49));
        assert_eq!(texts(&text, PiiCategory::TaxId), none());
        let text = format!("Steuer-ID{}65938214002", " ".repeat(48));
        assert_eq!(texts(&text, PiiCategory::TaxId), vec!["65938214002"]);
    }

    #[test]
    fn keyword_window_before_the_candidate_counts_bytes_not_characters() {
        let text = format!("Steuer-ID:{}{}65938214002", "Ä".repeat(10), "€".repeat(9));
        assert_eq!(texts(&text, PiiCategory::TaxId), vec!["65938214002"]);
        let text = format!("Steuer-ID: {}{}65938214002", "Ä".repeat(10), "€".repeat(9));
        assert_eq!(texts(&text, PiiCategory::TaxId), none());
    }

    #[test]
    fn keyword_after_the_candidate_must_start_within_the_window() {
        let text = format!("65938214002{}IdNr", " ".repeat(48));
        assert_eq!(texts(&text, PiiCategory::TaxId), vec!["65938214002"]);
        let text = format!("65938214002{}IdNr", " ".repeat(49));
        assert_eq!(texts(&text, PiiCategory::TaxId), none());
        let text = format!("65938214002 {} IdNr", "€".repeat(16));
        assert_eq!(texts(&text, PiiCategory::TaxId), none());
    }

    #[test]
    fn keyword_inside_a_longer_word_does_not_count() {
        assert_eq!(texts("Ausweise LZ6311T475", PiiCategory::IdentityDocument), none());
        assert_eq!(texts("Kinderausweis LZ6311T475", PiiCategory::IdentityDocument), none());
        assert_eq!(texts("XIdNr 65938214002", PiiCategory::TaxId), none());
        assert_eq!(
            texts("Personalausweisnummer: LZ6311T475", PiiCategory::IdentityDocument),
            vec!["LZ6311T475"]
        );
        assert_eq!(
            texts("Reisepassnummer CZ6311T472", PiiCategory::PassportNumber),
            vec!["CZ6311T472"]
        );
    }

    #[test]
    fn tax_id_with_wrong_check_digit_does_not_match() {
        assert_eq!(texts("Steuer-ID 65938214003", PiiCategory::TaxId), none());
        assert_eq!(texts("65 938 214 003", PiiCategory::TaxId), none());
    }

    #[test]
    fn tax_id_inside_a_longer_digit_run_does_not_match() {
        assert_eq!(texts("Steuer-ID 9965938214002", PiiCategory::TaxId), none());
        assert_eq!(texts("Steuer-ID 6593821400", PiiCategory::TaxId), none());
    }

    #[test]
    fn tax_id_breaking_the_repetition_rule_does_not_match_despite_valid_checksum() {
        assert_eq!(texts("Steuer-ID 65938214078", PiiCategory::TaxId), none());
        assert_eq!(texts("Steuer-ID 11123456786", PiiCategory::TaxId), none());
        assert_eq!(texts("Steuer-ID 33004567893", PiiCategory::TaxId), none());
    }

    #[test]
    fn tax_id_with_a_leading_zero_does_not_match_despite_valid_checksum() {
        // ELSTER example number with a valid MOD 11,10 digit and exactly one repeated digit. ~keep
        assert_eq!(texts("Steuer-ID 02476291358", PiiCategory::TaxId), none());
        assert_eq!(texts("02 476 291 358", PiiCategory::TaxId), none());
    }

    #[test]
    fn tax_id_with_one_digit_four_times_does_not_match_despite_valid_checksum() {
        assert_eq!(texts("Steuer-ID 12131415674", PiiCategory::TaxId), none());
        assert_eq!(texts("12 131 415 674", PiiCategory::TaxId), none());
    }

    #[test]
    fn pension_insurance_number_matches_spaced_compact_and_in_sentence_forms() {
        assert_eq!(
            found(
                "RVNR 21 150685 K 425 und 65010190M122, 12 010270 M 502.",
                PiiCategory::SocialSecurityId
            ),
            vec![
                de(5, 20, "21 150685 K 425", "de.pension_insurance"),
                de(25, 37, "65010190M122", "de.pension_insurance"),
                de(39, 54, "12 010270 M 502", "de.pension_insurance"),
            ]
        );
    }

    #[test]
    fn pension_insurance_number_with_wrong_check_digit_or_letter_does_not_match() {
        assert_eq!(texts("21150685K429", PiiCategory::SocialSecurityId), none());
        assert_eq!(texts("21150685L425", PiiCategory::SocialSecurityId), none());
        assert_eq!(texts("21150685k425", PiiCategory::SocialSecurityId), none());
    }

    #[test]
    fn pension_insurance_number_weighted_seven_on_the_last_serial_digit_does_not_match() {
        assert_eq!(texts("21150685K428", PiiCategory::SocialSecurityId), none());
        assert_eq!(texts("65010190M125", PiiCategory::SocialSecurityId), none());
    }

    #[test]
    fn pension_insurance_number_with_an_impossible_birth_date_does_not_match_despite_valid_checksum() {
        assert_eq!(texts("12011370M500", PiiCategory::SocialSecurityId), none());
        assert_eq!(texts("12320170M503", PiiCategory::SocialSecurityId), none());
    }

    #[test]
    fn pension_insurance_number_inside_a_longer_run_does_not_match() {
        assert_eq!(texts("921150685K425", PiiCategory::SocialSecurityId), none());
        assert_eq!(texts("21150685K4251", PiiCategory::SocialSecurityId), none());
    }

    #[test]
    fn health_insurance_number_matches_after_a_keyword() {
        assert_eq!(
            found(
                "KVNR A123456780, K987654329 und Z102938476",
                PiiCategory::HealthInsuranceId
            ),
            vec![
                de(5, 15, "A123456780", "de.health_insurance"),
                de(17, 27, "K987654329", "de.health_insurance"),
                de(32, 42, "Z102938476", "de.health_insurance"),
            ]
        );
    }

    #[test]
    fn gkv_richtlinie_example_health_insurance_numbers_match() {
        // Tabellen 2 and 3 of the GKV-Spitzenverband Richtlinie nach § 290 SGB V (Stand 21.10.2025). ~keep
        assert_eq!(
            found("KVNR A000500015 und C000500021", PiiCategory::HealthInsuranceId),
            vec![
                de(5, 15, "A000500015", "de.health_insurance"),
                de(20, 30, "C000500021", "de.health_insurance"),
            ]
        );
    }

    #[test]
    fn health_insurance_number_without_a_keyword_does_not_match() {
        assert_eq!(
            texts("Auftrag A123456780 versandt.", PiiCategory::HealthInsuranceId),
            none()
        );
    }

    #[test]
    fn health_insurance_number_with_wrong_check_digit_or_shape_does_not_match() {
        assert_eq!(texts("KVNR A123456781", PiiCategory::HealthInsuranceId), none());
        assert_eq!(texts("KVNR A12345678", PiiCategory::HealthInsuranceId), none());
        assert_eq!(texts("KVNR A1234567800", PiiCategory::HealthInsuranceId), none());
        assert_eq!(texts("KVNR a123456780", PiiCategory::HealthInsuranceId), none());
    }

    // Muster des Personalausweises, PAuswV Anlage 1 (BGBl. 2024 I Nr. 125): `LZ6311T47`, MRZ check digit 5. ~keep
    #[test]
    fn id_card_number_matches_after_a_keyword() {
        assert_eq!(
            found("Personalausweis LZ6311T475, L01X00T471.", PiiCategory::IdentityDocument),
            vec![
                de(16, 26, "LZ6311T475", "de.id_card"),
                de(28, 38, "L01X00T471", "de.id_card"),
            ]
        );
    }

    #[test]
    fn id_card_number_without_a_keyword_does_not_match() {
        assert_eq!(
            texts("Artikel LZ6311T475 im Lager.", PiiCategory::IdentityDocument),
            none()
        );
    }

    #[test]
    fn id_card_number_with_wrong_check_digit_or_issuer_letter_does_not_match() {
        assert_eq!(texts("Ausweis LZ6311T476", PiiCategory::IdentityDocument), none());
        assert_eq!(texts("Ausweis A220001293", PiiCategory::IdentityDocument), none());
        assert_eq!(texts("Ausweis LZ6311T4750", PiiCategory::IdentityDocument), none());
        assert_eq!(texts("Ausweis C01X00T478", PiiCategory::IdentityDocument), none());
    }

    #[test]
    fn printed_id_card_and_passport_serials_match_after_a_keyword() {
        assert_eq!(
            found("Personalausweis LZ6311T47 vom 2. Mai", PiiCategory::IdentityDocument),
            vec![de(16, 25, "LZ6311T47", "de.id_card")]
        );
        assert_eq!(
            found("Reisepass CZ6311T47 vom 2. Mai", PiiCategory::PassportNumber),
            vec![de(10, 19, "CZ6311T47", "de.passport")]
        );
    }

    #[test]
    fn inflected_document_keywords_match() {
        assert_eq!(
            texts(
                "Seriennummer des Personalausweises LZ6311T47",
                PiiCategory::IdentityDocument
            ),
            vec!["LZ6311T47"]
        );
        assert_eq!(
            texts("Nummer des Reisepasses CZ6311T47", PiiCategory::PassportNumber),
            vec!["CZ6311T47"]
        );
        assert_eq!(
            texts("Nummer des Passes CZ6311T47", PiiCategory::PassportNumber),
            vec!["CZ6311T47"]
        );
        assert_eq!(
            texts("Nummer des Ausweises LZ6311T47", PiiCategory::IdentityDocument),
            vec!["LZ6311T47"]
        );
        assert_eq!(
            texts("Personalausweisnummern: LZ6311T47", PiiCategory::IdentityDocument),
            vec!["LZ6311T47"]
        );
        assert_eq!(
            texts("Reisepassnummern: CZ6311T47", PiiCategory::PassportNumber),
            vec!["CZ6311T47"]
        );
        assert_eq!(
            texts("Perso LZ6311T47", PiiCategory::IdentityDocument),
            vec!["LZ6311T47"]
        );
        assert_eq!(texts("Personen LZ6311T47", PiiCategory::IdentityDocument), none());
    }

    #[test]
    fn printed_serial_without_a_keyword_or_outside_the_alphabet_does_not_match() {
        assert_eq!(
            texts("Artikel LZ6311T47 im Lager.", PiiCategory::IdentityDocument),
            none()
        );
        assert_eq!(texts("Ausweis LA6311T47", PiiCategory::IdentityDocument), none());
        assert_eq!(texts("Ausweis ZZ6311T47", PiiCategory::IdentityDocument), none());
        assert_eq!(texts("Reisepass LZ6311T47", PiiCategory::PassportNumber), none());
        assert_eq!(texts("Reisepass CZ6311T4", PiiCategory::PassportNumber), none());
    }

    #[test]
    fn id_card_number_starting_with_z_does_not_match_despite_valid_check_digit() {
        assert_eq!(texts("Ausweis Z01X00T479", PiiCategory::IdentityDocument), none());
    }

    #[test]
    fn passport_number_matches_after_a_keyword() {
        assert_eq!(
            found("Reisepass C01X00T478 und CFGHJK1237.", PiiCategory::PassportNumber),
            vec![
                de(10, 20, "C01X00T478", "de.passport"),
                de(25, 35, "CFGHJK1237", "de.passport"),
            ]
        );
    }

    #[test]
    fn passport_specimen_number_matches() {
        // Passmuster Reisepass, PassV Anlage 2 (BGBl. 2024 I Nr. 125): `CZ6311T47`, MRZ check digit 2. ~keep
        assert_eq!(
            found("Reisepass CZ6311T472", PiiCategory::PassportNumber),
            vec![de(10, 20, "CZ6311T472", "de.passport")]
        );
    }

    #[test]
    fn passport_number_with_wrong_check_digit_or_id_card_letter_does_not_match() {
        assert_eq!(texts("Reisepass C01X00T479", PiiCategory::PassportNumber), none());
        assert_eq!(texts("Reisepass L01X00T471", PiiCategory::PassportNumber), none());
    }

    // Second line of a TD3 zone: the PassV Anlage 2 specimen number `CZ6311T47` with check digit 2, a
    // birth and an expiry date with our own check digits and the composite digit. No real person's. ~keep
    const MRZ_LINE_1: &str = "P<D<<MUSTERMANN<<ERIKA<<<<<<<<<<<<<<<<<<<<<<";
    const MRZ_LINE_2: &str = "CZ6311T472D<<6408125F2702283<<<<<<<<<<<<<<06";

    fn mrz(line_2: &str) -> (String, usize) {
        let text = format!("{MRZ_LINE_1}\n{line_2}\n");
        let start = MRZ_LINE_1.len() + 1;
        (text, start)
    }

    #[test]
    fn mrz_fixture_lines_are_44_characters() {
        assert_eq!(MRZ_LINE_1.len(), 44);
        assert_eq!(MRZ_LINE_2.len(), 44);
    }

    #[test]
    fn mrz_passport_number_matches_without_its_check_digit_or_a_keyword() {
        let (text, start) = mrz(MRZ_LINE_2);
        assert_eq!(
            found(&text, PiiCategory::PassportNumber),
            vec![de(start, start + 9, "CZ6311T47", "de.passport_mrz")]
        );
    }

    #[test]
    fn mrz_passport_number_matches_on_a_line_of_its_own_and_with_windows_line_ends() {
        assert_eq!(
            found(MRZ_LINE_2, PiiCategory::PassportNumber),
            vec![de(0, 9, "CZ6311T47", "de.passport_mrz")]
        );
        let text = format!("{MRZ_LINE_1}\r\n{MRZ_LINE_2}\r\n");
        assert_eq!(texts(&text, PiiCategory::PassportNumber), vec!["CZ6311T47"]);
    }

    #[test]
    fn mrz_td2_second_line_is_an_identity_document_never_a_german_passport() {
        let line = "CZ6311T472D<<6408125F2702283<<<<<<<6";
        assert_eq!(line.len(), 36);
        assert_eq!(texts(line, PiiCategory::PassportNumber), none());
        assert_eq!(
            found(line, PiiCategory::IdentityDocument),
            vec![(
                0,
                9,
                "CZ6311T47".to_string(),
                Some("XX".to_string()),
                Some("xx.mrz_td2".to_string())
            )]
        );
    }

    #[test]
    fn mrz_passport_number_with_one_wrong_check_digit_does_not_match() {
        let (text, _) = mrz(&MRZ_LINE_2.replacen("T472D", "T473D", 1));
        assert_eq!(texts(&text, PiiCategory::PassportNumber), none());
    }

    #[test]
    fn mrz_passport_number_with_a_changed_character_does_not_match() {
        let (text, _) = mrz(&MRZ_LINE_2.replacen("CZ6311", "CZ6312", 1));
        assert_eq!(texts(&text, PiiCategory::PassportNumber), none());
    }

    #[test]
    fn mrz_line_cut_before_the_44th_character_does_not_match() {
        for length in [10, 13, 20, 27, 28, 36, 43] {
            assert_eq!(
                texts(&MRZ_LINE_2[..length], PiiCategory::PassportNumber),
                none(),
                "{length}"
            );
        }
        assert_eq!(texts(&format!("{MRZ_LINE_2}0"), PiiCategory::PassportNumber), none());
        assert_eq!(
            texts(&format!("{MRZ_LINE_2}  "), PiiCategory::PassportNumber),
            vec!["CZ6311T47"]
        );
    }

    #[test]
    fn mrz_line_with_a_foreign_nationality_is_not_read_as_german() {
        // The ICAO Doc 9303 Part 4 specimen: valid check digits, nationality UTO. ~keep
        let specimen = "L898902C36UTO7408122F1204159ZE184226B<<<<<10";
        let identifiers = |text: &str| -> Vec<String> {
            found(text, PiiCategory::PassportNumber)
                .into_iter()
                .filter_map(|(_, _, _, _, identifier)| identifier)
                .collect()
        };
        assert_eq!(identifiers(specimen), ["xx.mrz_td3"]);
        assert_eq!(identifiers(&MRZ_LINE_2.replacen("D<<", "UTO", 1)), ["xx.mrz_td3"]);
        assert_eq!(identifiers(MRZ_LINE_2), ["de.passport_mrz"]);
        let listed_after_another_country: Vec<_> = found_in(MRZ_LINE_2, PiiCategory::PassportNumber, &["FR", "DE"])
            .into_iter()
            .filter_map(|(_, _, _, _, identifier)| identifier)
            .collect();
        assert_eq!(listed_after_another_country, ["de.passport_mrz"]);
    }

    #[test]
    fn mrz_date_fields_with_ocr_noise_still_match() {
        let noisy = MRZ_LINE_2.replacen("6408125F2702283", "64O8I25F27O2283", 1);
        assert_eq!(texts(&noisy, PiiCategory::PassportNumber), vec!["CZ6311T47"]);
        let filler_for_sex = MRZ_LINE_2.replacen("5F2", "5<2", 1);
        assert_eq!(texts(&filler_for_sex, PiiCategory::PassportNumber), vec!["CZ6311T47"]);
    }

    #[test]
    fn mrz_document_number_with_ocr_noise_does_not_match() {
        for noisy in [
            MRZ_LINE_2.replacen("CZ6311T472", "CZ63I1T472", 1),
            MRZ_LINE_2.replacen("CZ6311T472", "cz6311t472", 1),
            MRZ_LINE_2.replacen("CZ6311T472", "CZ6311T4Z2", 1),
            MRZ_LINE_2.replacen("D<<", "D< ", 1),
            MRZ_LINE_2.replacen("D<<", "D«<", 1),
        ] {
            assert_eq!(texts(&noisy, PiiCategory::PassportNumber), none(), "{noisy}");
        }
    }

    #[test]
    fn mrz_number_glued_to_a_preceding_word_character_does_not_match() {
        assert_eq!(texts(&format!("X{MRZ_LINE_2}"), PiiCategory::PassportNumber), none());
    }

    #[test]
    fn mrz_line_is_found_under_the_passport_category_only() {
        let (text, _) = mrz(MRZ_LINE_2);
        assert_eq!(texts(&text, PiiCategory::IdentityDocument), none());
        assert_eq!(texts(&text, PiiCategory::TaxId), none());
    }

    #[test]
    fn mrz_line_does_not_disturb_the_standalone_passport_number() {
        let text = format!("Reisepass CZ6311T472\n{MRZ_LINE_2}");
        assert_eq!(
            found(&text, PiiCategory::PassportNumber),
            vec![
                de(10, 20, "CZ6311T472", "de.passport"),
                de(21, 30, "CZ6311T47", "de.passport_mrz"),
            ]
        );
    }

    #[test]
    fn scan_text_in_normalises_country_codes() {
        for countries in [&["de"][..], &[" De ", "DE"][..]] {
            assert_eq!(
                found_in("27 253 248 901", PiiCategory::TaxId, countries),
                vec![de(0, 14, "27 253 248 901", "de.tax_id")],
                "{countries:?}"
            );
        }
    }

    #[test]
    fn scan_text_in_rejects_unsupported_and_malformed_country_codes() {
        for (countries, message) in [
            (
                &["IS"][..],
                "RedactionConfig.countries[0]: `IS` has no country-specific detectors; supported: ",
            ),
            (
                &["DE", "zz"][..],
                "RedactionConfig.countries[1]: `ZZ` has no country-specific detectors",
            ),
            (&["DEU"][..], "`DEU` is not an ISO 3166-1 alpha-2 code"),
        ] {
            let countries: Vec<String> = countries.iter().map(|code| code.to_string()).collect();
            let error = scan_text_in("27 253 248 901", &[PiiCategory::TaxId], &countries)
                .expect_err("unsupported countries are rejected")
                .to_string();
            assert!(error.contains(message), "{error}");
        }
    }

    #[test]
    fn national_categories_do_not_fire_when_no_category_is_requested() {
        let source = "Steuer-ID 65938214002, KVNR A123456780, Ausweis LZ6311T475, RVNR 21150685K425";
        let matches = super::super::super::scan_text(source, &[]);
        assert!(
            matches
                .iter()
                .all(|m| !super::super::is_national(&m.category) && m.identifier.is_none()),
            "{matches:?}"
        );
    }
}
