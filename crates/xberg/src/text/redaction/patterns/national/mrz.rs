//! Machine-readable zone detectors (ICAO Doc 9303), independent of the issuing state.
//!
//! - `xx.mrz_td3`: the document number in the second line of a TD3 zone (passport, two lines of
//!   44 characters), reported as a passport number.
//! - `xx.mrz_td2`: the document number in the second line of a TD2 zone (two lines of 36
//!   characters), reported as an identity document.
//! - `xx.mrz_td1`: the document number in the first line of a TD1 zone (identity card, three lines
//!   of 30 characters), reported as an identity document.
//!
//! Every check digit of the layout is verified with the 7-3-1 weighting (document number, birth
//! date, expiry date, personal number where the layout has one, and the composite digit), so a zone
//! with one misread character is not reported. Only the document number is reported, not its
//! check digit.
//!
//! The country is `XX` ([`super::ANY_COUNTRY`]) because a detector carries one static country and a
//! zone names its state in the data; it runs under every `countries` filter. Each zone line must
//! start its own line; trailing blanks and `\r` are allowed.
//!
//! Not detected:
//! - visa zones (MRV-A and MRV-B): their second line has no composite digit and the layout is
//!   told apart from a passport only by the first line;
//! - TD1 document numbers longer than nine characters, whose check digit field is `<` and whose
//!   remaining characters continue in the optional data;
//! - zones whose lines are joined on one line or split by other text.
//!
//! Test numbers are the public ICAO 9303 specimen or invented, with check digits computed by an
//! independent script; none belongs to a real person.

use super::validate::mrz as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

// Document number, check digit, nationality, birth date and check digit, sex, expiry date and
// check digit, personal number, its check digit and the composite digit. ~keep
static RE_TD3_LINE_2: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?m:^)[A-Z0-9][A-Z0-9<]{8}[0-9][A-Z<]{3}[0-9]{7}[MFX<][0-9]{7}[A-Z0-9<]{14}[0-9<][0-9][ \t]*\r?(?m:$)")
        .expect("td3 mrz regex compiles")
});

static RE_TD2_LINE_2: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?m:^)[A-Z0-9][A-Z0-9<]{8}[0-9][A-Z<]{3}[0-9]{7}[MFX<][0-9]{7}[A-Z0-9<]{7}[0-9][ \t]*\r?(?m:$)")
        .expect("td2 mrz regex compiles")
});

static RE_TD1: Lazy<Regex> = Lazy::new(|| {
    Regex::new(concat!(
        r"(?m:^)[ACI][A-Z0-9<][A-Z<]{3}[A-Z0-9][A-Z0-9<]{8}[0-9][A-Z0-9<]{15}[ \t]*\r?\n",
        r"[0-9]{7}[MFX<][0-9]{7}[A-Z<]{3}[A-Z0-9<]{11}[0-9][ \t]*\r?\n",
        r"[A-Z<]{30}[ \t]*\r?(?m:$)",
    ))
    .expect("td1 mrz regex compiles")
});

/// Machine-readable zone detectors in registry order.
pub(crate) static DETECTORS: [Detector; 3] = [
    Detector {
        id: "xx.mrz_td3",
        country: super::ANY_COUNTRY,
        category: PiiCategory::PassportNumber,
        candidate: &RE_TD3_LINE_2,
        validate: validate::td3_line_2,
        report: Some(0..9),
        // Four check digits over a fixed 44-character layout leave about one random line in ten
        // thousand. ~keep
        tier: Tier::Strong,
        keywords: &[],
    },
    Detector {
        id: "xx.mrz_td2",
        country: super::ANY_COUNTRY,
        category: PiiCategory::IdentityDocument,
        candidate: &RE_TD2_LINE_2,
        validate: validate::td2_line_2,
        report: Some(0..9),
        // Four check digits over a fixed 36-character layout. ~keep
        tier: Tier::Strong,
        keywords: &[],
    },
    Detector {
        id: "xx.mrz_td1",
        country: super::ANY_COUNTRY,
        category: PiiCategory::IdentityDocument,
        candidate: &RE_TD1,
        validate: validate::td1,
        report: Some(5..14),
        // Four check digits over three fixed 30-character lines. ~keep
        tier: Tier::Strong,
        keywords: &[],
    },
];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (usize, usize, String, Option<String>, Option<String>);

    fn found(text: &str, category: PiiCategory) -> Vec<Found> {
        scan_text_in(text, &[category], &[])
            .expect("no country filter")
            .into_iter()
            .map(|m| (m.start, m.end, m.text, m.country, m.identifier))
            .collect()
    }

    fn zone(start: usize, end: usize, text: &str, country: &str, identifier: &str) -> Found {
        (
            start,
            end,
            text.to_string(),
            Some(country.to_string()),
            Some(identifier.to_string()),
        )
    }

    fn xx(start: usize, end: usize, text: &str, identifier: &str) -> Found {
        zone(start, end, text, "XX", identifier)
    }

    fn none() -> Vec<Found> {
        Vec::new()
    }

    const TD3_LINE_1: &str = "P<UTOERIKSSON<<ANNA<MARIA<<<<<<<<<<<<<<<<<<<";
    const TD3_LINE_2: &str = "L898902C36UTO7408122F1204159ZE184226B<<<<<10";
    const TD3_EMPTY_PERSONAL: &str = "AB12345671UTO8501019M3001019<<<<<<<<<<<<<<<0";
    const TD3_PERSONAL_ZERO: &str = "AB12345671UTO8501019M3001019<<<<<<<<<<<<<<00";
    const TD1_OPT: &str =
        "I<UTOD231458907ABC123456789012\n7408122F1204159UTOXYZ987654323\nERIKSSON<<ANNA<MARIA<<<<<<<<<<";
    const TD2_LINE_2: &str = "D231458907UTO7408122F1204159<<<<<<<6";
    const TD1: &str = "I<UTOD231458907<<<<<<<<<<<<<<<\n7408122F1204159UTO<<<<<<<<<<<6\nERIKSSON<<ANNA<MARIA<<<<<<<<<<";

    #[test]
    fn fixtures_have_the_layout_lengths() {
        assert_eq!(TD3_LINE_1.len(), 44);
        assert_eq!(TD3_LINE_2.len(), 44);
        assert_eq!(TD3_EMPTY_PERSONAL.len(), 44);
        assert_eq!(TD3_PERSONAL_ZERO.len(), 44);
        assert!(TD1_OPT.split('\n').all(|line| line.len() == 30));
        assert_eq!(TD2_LINE_2.len(), 36);
        assert!(TD1.split('\n').all(|line| line.len() == 30));
    }

    #[test]
    fn td3_specimen_number_is_reported_without_its_check_digit() {
        let text = format!("{TD3_LINE_1}\n{TD3_LINE_2}\n");
        let start = TD3_LINE_1.len() + 1;
        assert_eq!(
            found(&text, PiiCategory::PassportNumber),
            vec![xx(start, start + 9, "L898902C3", "xx.mrz_td3")]
        );
        assert_eq!(found(&text, PiiCategory::IdentityDocument), none());
    }

    #[test]
    fn td3_matches_with_an_empty_personal_number_windows_line_ends_and_trailing_blanks() {
        assert_eq!(
            found(TD3_EMPTY_PERSONAL, PiiCategory::PassportNumber),
            vec![xx(0, 9, "AB1234567", "xx.mrz_td3")]
        );
        let text = format!("Zone:\r\n{TD3_LINE_1}\r\n{TD3_LINE_2}  \r\nEnd");
        let start = "Zone:\r\n".len() + TD3_LINE_1.len() + 2;
        assert_eq!(
            found(&text, PiiCategory::PassportNumber),
            vec![xx(start, start + 9, "L898902C3", "xx.mrz_td3")]
        );
    }

    #[test]
    fn td3_with_one_wrong_check_digit_or_changed_character_does_not_match() {
        for (from, to) in [
            ("L898902C36", "L898902C37"),
            ("L898902C3", "L898902C4"),
            ("7408122F", "7408123F"),
            ("1204159Z", "1204158Z"),
            ("ZE184226B<<<<<1", "ZE184226B<<<<<2"),
            ("<<<<<10", "<<<<<11"),
        ] {
            assert_eq!(
                found(&TD3_LINE_2.replacen(from, to, 1), PiiCategory::PassportNumber),
                none(),
                "{from}"
            );
        }
    }

    #[test]
    fn td3_with_an_impossible_birth_date_does_not_match() {
        assert_eq!(
            found(
                "X9Z8Y7W6V1UTO9102309M3001019<<<<<<<<<<<<<<<8",
                PiiCategory::PassportNumber
            ),
            none()
        );
    }

    #[test]
    fn td3_line_inside_other_text_does_not_match() {
        assert_eq!(found(&format!("see {TD3_LINE_2}"), PiiCategory::PassportNumber), none());
        assert_eq!(found(&format!("{TD3_LINE_2} see"), PiiCategory::PassportNumber), none());
    }

    #[test]
    fn td3_line_is_not_read_as_a_td2_line() {
        assert_eq!(found(TD3_EMPTY_PERSONAL, PiiCategory::IdentityDocument), none());
    }

    #[test]
    fn td2_number_is_reported_as_an_identity_document() {
        let text = format!("IDUTOERIKSSON<<ANNA<MARIA<<<<<<<<<<<\n{TD2_LINE_2}\n");
        let start = 37;
        assert_eq!(
            found(&text, PiiCategory::IdentityDocument),
            vec![xx(start, start + 9, "D23145890", "xx.mrz_td2")]
        );
        assert_eq!(found(&text, PiiCategory::PassportNumber), none());
    }

    #[test]
    fn td2_with_optional_data_matches_and_a_wrong_composite_does_not() {
        let line = "D231458907UTO7408122F1204159ABC12345";
        assert_eq!(
            found(line, PiiCategory::IdentityDocument),
            vec![xx(0, 9, "D23145890", "xx.mrz_td2")]
        );
        assert_eq!(
            found("D231458907UTO7408122F1204159ABC12346", PiiCategory::IdentityDocument),
            none()
        );
    }

    #[test]
    fn td1_number_comes_from_the_first_line() {
        let text = format!("Card:\n{TD1}\n");
        let start = "Card:\n".len() + 5;
        assert_eq!(
            found(&text, PiiCategory::IdentityDocument),
            vec![xx(start, start + 9, "D23145890", "xx.mrz_td1")]
        );
        let crlf = TD1.replace('\n', "\r\n");
        assert_eq!(
            found(&crlf, PiiCategory::IdentityDocument),
            vec![xx(5, 14, "D23145890", "xx.mrz_td1")]
        );
    }

    #[test]
    fn td1_with_one_wrong_check_digit_does_not_match() {
        for (from, to) in [
            ("D231458907", "D231458906"),
            ("7408122F", "7408123F"),
            ("1204159UTO", "1204158UTO"),
            ("UTO<<<<<<<<<<<6", "UTO<<<<<<<<<<<7"),
        ] {
            assert_eq!(
                found(&TD1.replacen(from, to, 1), PiiCategory::IdentityDocument),
                none(),
                "{from}"
            );
        }
    }

    #[test]
    fn td1_with_a_missing_third_line_does_not_match() {
        let two_lines = TD1.rsplit_once('\n').expect("three lines").0;
        assert_eq!(found(two_lines, PiiCategory::IdentityDocument), none());
    }

    // Each variant changes one field's check digit and recomputes the composite over the changed
    // line, so only that single check fails. Vectors computed with an independent 7-3-1 script. ~keep
    #[test]
    fn td3_single_failing_check_digit_per_field_does_not_match() {
        for (line, field) in [
            ("L898902C37UTO7408122F1204159ZE184226B<<<<<17", "document number"),
            ("L898902C36UTO7408123F1204159ZE184226B<<<<<13", "birth date"),
            ("L898902C36UTO7408122F1204150ZE184226B<<<<<11", "expiry date"),
            ("L898902C36UTO7408122F1204159ZE184226B<<<<<21", "personal number"),
        ] {
            assert_eq!(line.len(), 44, "{field}");
            assert_eq!(found(line, PiiCategory::PassportNumber), none(), "{field}");
        }
    }

    #[test]
    fn td3_empty_personal_number_accepts_a_zero_check_digit_and_rejects_a_digit() {
        assert_eq!(
            found(TD3_PERSONAL_ZERO, PiiCategory::PassportNumber),
            vec![xx(0, 9, "AB1234567", "xx.mrz_td3")]
        );
        // Check digit 5 with the composite recomputed: only the personal number check fails. ~keep
        assert_eq!(
            found(
                "AB12345671UTO8501019M3001019<<<<<<<<<<<<<<55",
                PiiCategory::PassportNumber
            ),
            none()
        );
    }

    #[test]
    fn td1_with_optional_data_in_both_lines_reports_the_document_number() {
        assert_eq!(
            found(TD1_OPT, PiiCategory::IdentityDocument),
            vec![xx(5, 14, "D23145890", "xx.mrz_td1")]
        );
        for (from, to) in [("ABC1234", "ABD1234"), ("XYZ9876", "XYZ9877")] {
            assert_eq!(
                found(&TD1_OPT.replacen(from, to, 1), PiiCategory::IdentityDocument),
                none(),
                "{from}"
            );
        }
    }

    #[test]
    fn td1_with_an_impossible_expiry_date_does_not_match() {
        // Month 13 with a valid expiry check digit 3 and a valid composite. ~keep
        let line = "I<UTOD231458907<<<<<<<<<<<<<<<\n7408122F1213153UTO<<<<<<<<<<<2\nERIKSSON<<ANNA<MARIA<<<<<<<<<<";
        assert_eq!(found(line, PiiCategory::IdentityDocument), none());
    }

    #[test]
    fn country_filter_keeps_the_country_independent_zone_and_rejects_xx() {
        let text = format!("{TD3_LINE_1}\n{TD3_LINE_2}\n");
        let start = TD3_LINE_1.len() + 1;
        let countries = vec!["FR".to_string()];
        let matches = scan_text_in(&text, &[PiiCategory::PassportNumber], &countries).expect("FR is supported");
        let got: Vec<_> = matches
            .into_iter()
            .map(|m| (m.start, m.end, m.country, m.identifier))
            .collect();
        assert_eq!(
            got,
            vec![(start, start + 9, Some("XX".to_string()), Some("xx.mrz_td3".to_string()))]
        );
        // `XX` is the marker of country-independent detectors, not a selectable country. ~keep
        let error = scan_text_in(&text, &[PiiCategory::PassportNumber], &["XX".to_string()])
            .expect_err("XX is not a supported country")
            .to_string();
        assert!(error.contains("`XX` has no country-specific detectors"), "{error}");
    }

    #[test]
    fn german_passport_zone_is_reported_once_under_the_german_detector() {
        assert_eq!(
            found(
                "CZ6311T472D<<6408125F2702283<<<<<<<<<<<<<<06",
                PiiCategory::PassportNumber
            ),
            vec![zone(0, 9, "CZ6311T47", "DE", "de.passport_mrz")]
        );
    }
}
