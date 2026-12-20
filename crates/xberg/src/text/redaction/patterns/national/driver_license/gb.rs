//! Great Britain: the DVLA driver number.
//!
//! Source: DVLA INS57P "Information on driving licences" ("How to check your driver number"),
//! <https://assets.publishing.service.gov.uk/media/688c6e8f6c7eb66caea94e04/ins57p-information-on-driving-licences.pdf>,
//! and GOV.UK Basic check ID checking guidelines, section 10.3,
//! <https://www.gov.uk/government/publications/basic-check-guidance-and-policies/basic-check-id-checking-guidelines-from-22-april-2025>:
//! "This is the first 5 letters of your surname. If your surname has fewer than 5 letters, the
//! remaining spaces will be made up using the number 9"; "The first and last numbers are the year of
//! birth; the second and third numbers are the month of birth. (If you are a female, '5' is added to
//! the second number and the total used as the second digit...); the fourth and fifth digits show
//! the day of your birth"; "The first 2 initials of your first names. If you have only one initial
//! then the second character will be a '9'"; "Computer check digits randomly generated as a secure
//! measure"; "This is the licence issue number... This is not part of the driver number."
//!
//! The computer check letters are not published, so every letter passes; a 16-character string with
//! a valid surname and date shape matches even when its check letters are wrong.

use super::super::validate::days_in_month;
use once_cell::sync::Lazy;
use regex::Regex;

pub(super) static CANDIDATE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"\b[A-Z9]{5} ?[0-9]{6} ?[A-Z9]{2}[0-9][A-Z]{2}\b").expect("gb driver number regex compiles")
});

/// The printed number: the sixteen characters, compact, followed by the two issue digits.
pub(super) static CANDIDATE_WITH_ISSUE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"\b[A-Z9]{5}[0-9]{6}[A-Z9]{2}[0-9][A-Z]{2}[0-9]{2}\b").expect("gb printed driver number regex compiles")
});

pub(super) const KEYWORDS: &[&str] = &[
    "driving licence",
    "driving license",
    "driver number",
    "driver licence",
    "licence number",
    "DVLA",
];

pub(super) fn validate(raw: &str) -> bool {
    let bytes: Vec<u8> = raw.bytes().filter(|b| *b != b' ').collect();
    if bytes.len() != 16 {
        return false;
    }
    let surname = &bytes[..5];
    let letters = surname.iter().take_while(|b| b.is_ascii_uppercase()).count();
    if letters == 0 || surname[letters..].iter().any(|b| *b != b'9') {
        return false;
    }
    let digits_at = |range: std::ops::Range<usize>| bytes[range].iter().all(u8::is_ascii_digit);
    if !digits_at(5..11) || !digits_at(13..14) || !bytes[14..].iter().all(u8::is_ascii_uppercase) {
        return false;
    }
    let digit = |i: usize| u32::from(bytes[i] - b'0');
    let (decade, year_digit) = (digit(5), digit(10));
    let month = digit(6) * 10 + digit(7);
    let day = digit(8) * 10 + digit(9);
    let month = match month {
        1..=12 => month,
        51..=62 => month - 50,
        _ => return false,
    };
    let year = 2000 + decade * 10 + year_digit;
    (1..=days_in_month(year, month)).contains(&day)
        && bytes[11].is_ascii_uppercase()
        && (bytes[12].is_ascii_uppercase() || bytes[12] == b'9')
}

/// The printed form: a valid sixteen-character number and two issue digits.
pub(super) fn validate_with_issue(raw: &str) -> bool {
    raw.len() == 18 && validate(&raw[..16])
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{found, one};
    use super::{validate, validate_with_issue};

    #[test]
    fn accepts_a_full_number_a_padded_surname_and_a_spaced_form() {
        assert!(validate("MORGA657054SM9IJ"));
        assert!(validate("LEE99710239AB9XY"));
        assert!(validate("SMITH710239A99XY"));
        assert!(validate("MORGA 657054 SM9IJ"));
    }

    #[test]
    fn rejects_an_impossible_date_or_an_offset_month() {
        assert!(!validate("MORGA657324SM9IJ"));
        assert!(!validate("MORGA613054SM9IJ"));
        assert!(!validate("MORGA663054SM9IJ"));
        assert!(!validate("MORGA650054SM9IJ"));
    }

    #[test]
    fn accepts_the_boundary_months_and_rejects_the_ones_beside_them() {
        // Layout: five surname characters, decade, month (two digits), day, year digit.
        assert!(validate("MORGA601054SM9IJ"));
        assert!(validate("MORGA612054SM9IJ"));
        assert!(!validate("MORGA600054SM9IJ"));
        assert!(!validate("MORGA613054SM9IJ"));
        assert!(validate("MORGA651054SM9IJ"));
        assert!(validate("MORGA662054SM9IJ"));
        assert!(!validate("MORGA650054SM9IJ"));
        assert!(!validate("MORGA663054SM9IJ"));
        assert!(!validate("MORGA664054SM9IJ"));
    }

    #[test]
    fn rejects_a_wrong_length_or_a_day_one_past_the_month() {
        assert!(!validate("MORGA657054SM9I"));
        assert!(!validate("MORGA657054SM9IJX"));
        assert!(validate("MORGA601314SM9IJ"));
        assert!(!validate("MORGA604314SM9IJ"));
        assert!(validate("MORGA604304SM9IJ"));
    }

    #[test]
    fn rejects_a_29_february_in_a_non_leap_year_and_accepts_it_in_a_leap_year() {
        assert!(!validate("SMITH702299AB9XY"));
        assert!(validate("SMITH702292AB9XY"));
    }

    #[test]
    fn rejects_broken_padding() {
        assert!(!validate("LE9EE710239AB9XY"));
        assert!(!validate("99999710239AB9XY"));
        assert!(!validate("SMITH710239A9BXY"));
        assert!(!validate("SMITH7102391B9XY"));
    }

    #[test]
    fn matches_without_a_keyword_in_a_sentence() {
        assert_eq!(
            found("Licence MORGA657054SM9IJ issued.", "GB"),
            one("MORGA657054SM9IJ", "gb.driver_license")
        );
    }

    #[test]
    fn does_not_match_a_number_inside_a_longer_token_or_with_a_bad_date() {
        assert_eq!(found("XMORGA657054SM9IJ", "GB"), vec![]);
        assert_eq!(found("MORGA657324SM9IJ", "GB"), vec![]);
    }

    #[test]
    fn matches_the_spaced_form_through_the_scanner() {
        assert_eq!(
            found("Licence MORGA 657054 SM9IJ issued.", "GB"),
            one("MORGA 657054 SM9IJ", "gb.driver_license")
        );
        assert_eq!(
            found("Licence MORGA657054 SM9IJ issued.", "GB"),
            one("MORGA657054 SM9IJ", "gb.driver_license")
        );
    }

    #[test]
    fn the_printed_number_with_issue_digits_reports_only_the_sixteen_characters() {
        assert!(validate_with_issue("MORGA657054SM9IJ01"));
        assert!(!validate_with_issue("MORGA657324SM9IJ01"));
        assert_eq!(
            found("Driving licence MORGA657054SM9IJ01", "GB"),
            one("MORGA657054SM9IJ", "gb.driver_license")
        );
        assert_eq!(
            found("Licence MORGA657054SM9IJ 01", "GB"),
            one("MORGA657054SM9IJ", "gb.driver_license")
        );
    }

    #[test]
    fn issue_digits_of_the_wrong_count_or_a_bad_date_do_not_match() {
        assert_eq!(found("MORGA657054SM9IJ0", "GB"), vec![]);
        assert_eq!(found("MORGA657054SM9IJ012", "GB"), vec![]);
        assert_eq!(found("MORGA657324SM9IJ01", "GB"), vec![]);
    }
}
