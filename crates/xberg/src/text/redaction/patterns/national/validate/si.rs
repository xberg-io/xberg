//! Slovenian identifier validators.

use super::helpers_e1::{compact_digits, pair, valid_date, weighted_sum};

/// EMŠO (enotna matična številka občana), per the Central Population Register: thirteen digits
/// `DDMMYYYRRBBBK`, the date with the last three digits of the year (9xx for the 1900s, 0xx for the
/// 2000s), a region, a serial and a check digit. The check digit is 11 minus the first twelve digits
/// weighted 7 6 5 4 3 2 7 6 5 4 3 2 modulo 11, with 11 read as 0; 10 is never issued.
pub(crate) fn emso(raw: &str) -> bool {
    let Some(digits) = compact_digits(raw) else {
        return false;
    };
    if digits.len() != 13 {
        return false;
    }
    let tail = digits[4] * 100 + pair(&digits, 5);
    let year = if tail >= 800 { 1000 + tail } else { 2000 + tail };
    if !valid_date(year, pair(&digits, 2), pair(&digits, 0)) {
        return false;
    }
    let weights = [7, 6, 5, 4, 3, 2, 7, 6, 5, 4, 3, 2];
    match 11 - weighted_sum(&digits[..12], &weights) % 11 {
        11 => digits[12] == 0,
        10 => false,
        check => digits[12] == check,
    }
}

/// Davčna številka (tax number), per FURS: eight digits, the first not 0, whose last is 11 minus
/// the first seven weighted 8 down to 2 modulo 11, with 10 read as 0; 11 is never issued.
pub(crate) fn tax_number(raw: &str) -> bool {
    let Some(digits) = compact_digits(raw) else {
        return false;
    };
    if digits.len() != 8 || digits[0] == 0 {
        return false;
    }
    match 11 - weighted_sum(&digits[..7], &[8, 7, 6, 5, 4, 3, 2]) % 11 {
        10 => digits[7] == 0,
        11 => false,
        check => digits[7] == check,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emso_accepts_dates_of_both_centuries() {
        assert!(emso("0101995500001"));
        assert!(emso("1511988501237"));
        assert!(emso("2502000502319"));
    }

    #[test]
    fn emso_rejects_a_wrong_check_digit_date_or_length() {
        assert!(!emso("0101995500002"));
        assert!(!emso("3002995500001"));
        assert!(!emso("010199550000"));
    }

    #[test]
    fn tax_number_accepts_a_correct_check_digit() {
        assert!(tax_number("12345679"));
        assert!(tax_number("51234564"));
        assert!(tax_number("15012557"));
    }

    #[test]
    fn tax_number_rejects_a_wrong_check_digit_or_a_leading_zero() {
        assert!(!tax_number("12345678"));
        assert!(!tax_number("02345679"));
        assert!(!tax_number("1234567"));
    }
}
