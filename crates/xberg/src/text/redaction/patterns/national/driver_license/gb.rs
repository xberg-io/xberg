//! Great Britain: the DVLA driver number.
//!
//! Sixteen characters: five of the surname padded with `9`, the decade digit of the birth year,
//! the birth month (50 added for women), the day, the last digit of the year, two initials with `9`
//! for a missing second one, an arbitrary digit and two computer check letters. The check letters
//! are not published and are not verified.

use super::super::validate::days_in_month;
use once_cell::sync::Lazy;
use regex::Regex;

pub(super) static CANDIDATE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"\b[A-Z9]{5} ?[0-9]{6} ?[A-Z9]{2}[0-9][A-Z]{2}\b").expect("gb driver number regex compiles")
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

#[cfg(test)]
mod tests {
    use super::super::test_support::{found, one};
    use super::validate;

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
}
