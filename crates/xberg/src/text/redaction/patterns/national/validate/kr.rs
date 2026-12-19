//! South Korean identifier validators.

use super::checksum::digits_of;
use super::helpers_e3::{two_digits, valid_date, weighted_sum};

/// Digits of a resident registration number whose birth date exists. The seventh digit gives the
/// century and sex: 1-2 born 1900-1999, 3-4 born 2000-2099 (5-8 the same for foreign residents).
fn dated_digits(raw: &str) -> Option<Vec<u32>> {
    let digits = digits_of(raw);
    if digits.len() != 13 {
        return None;
    }
    let century = match digits[6] {
        1 | 2 | 5 | 6 => 1900,
        3 | 4 | 7 | 8 => 2000,
        _ => return None,
    };
    let b: Vec<u8> = digits[..6].iter().map(|&d| d as u8 + b'0').collect();
    valid_date(
        century + two_digits(&b[0..2]),
        two_digits(&b[2..4]),
        two_digits(&b[4..6]),
    )
    .then_some(digits)
}

/// Resident registration number with its check digit, per the Ministry of the Interior and
/// Safety: `YYMMDD-GNNNNNC`. The first twelve digits weighted 2,3,4,5,6,7,8,9,2,3,4,5 give a check
/// digit of `(11 - sum % 11) % 10`.
pub(crate) fn resident_registration_number(raw: &str) -> bool {
    let Some(digits) = dated_digits(raw) else {
        return false;
    };
    (11 - weighted_sum(&digits[..12], &[2, 3, 4, 5, 6, 7, 8, 9, 2, 3, 4, 5]) % 11) % 10 == digits[12]
}

/// Resident registration number by structure alone: numbers issued since October 2020 carry a
/// random last digit instead of a check digit.
pub(crate) fn resident_registration_number_structure(raw: &str) -> bool {
    dated_digits(raw).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rrn_accepts_a_number_with_a_computed_check_digit() {
        assert!(resident_registration_number("900101-1234568"));
        assert!(resident_registration_number("9001011234568"));
    }

    #[test]
    fn rrn_rejects_a_wrong_check_digit_an_impossible_date_and_a_bad_century_digit() {
        assert!(!resident_registration_number("900101-1234567"));
        assert!(!resident_registration_number("901301-1234568"));
        assert!(!resident_registration_number("900230-1234568"));
        assert!(!resident_registration_number("900101-9234568"));
        assert!(!resident_registration_number("900101-123456"));
    }

    #[test]
    fn structure_ignores_the_last_digit_but_not_the_date() {
        assert!(resident_registration_number_structure("900101-1234567"));
        assert!(resident_registration_number_structure("000229-4000000"));
        assert!(!resident_registration_number_structure("000229-2000000"));
        assert!(!resident_registration_number_structure("901301-1234567"));
    }
}
