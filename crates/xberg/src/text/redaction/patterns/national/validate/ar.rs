//! Argentine identifier validators.

use super::checksum::digits_of;
use super::helpers_e2::weighted_sum;

/// CUIT or CUIL, per AFIP: eleven digits, a two-digit type prefix (20, 23, 24 or 27 for people, 30,
/// 33 or 34 for companies), the eight-digit document number and a modulo-11 check digit, weights
/// 5,4,3,2,7,6,5,4,3,2 over the first ten. A remainder of 11 gives check digit 0; AFIP never issues
/// a number whose check digit would be 10.
pub(crate) fn cuit(raw: &str) -> bool {
    if !raw.chars().all(|c| c.is_ascii_digit() || c == '-') {
        return false;
    }
    let digits = digits_of(raw);
    if digits.len() != 11 || !matches!(digits[0] * 10 + digits[1], 20 | 23 | 24 | 27 | 30 | 33 | 34) {
        return false;
    }
    let check = match 11 - weighted_sum(&digits[..10], &[5, 4, 3, 2, 7, 6, 5, 4, 3, 2]) % 11 {
        11 => 0,
        10 => return false,
        n => n,
    };
    digits[10] == check
}

/// Documento Nacional de Identidad: seven or eight digits, optionally grouped with dots, without a
/// leading zero. The number carries no check digit.
pub(crate) fn dni(raw: &str) -> bool {
    if !raw.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return false;
    }
    let digits = digits_of(raw);
    (7..=8).contains(&digits.len()) && digits[0] != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuit_accepts_computed_numbers_for_people_and_companies() {
        assert!(cuit("20-12345678-6"));
        assert!(cuit("20123456786"));
        assert!(cuit("30-71234567-1"));
        assert!(cuit("27-12345678-0"));
    }

    #[test]
    fn cuit_rejects_a_wrong_check_digit_prefix_and_length() {
        assert!(!cuit("20-12345678-7"));
        assert!(!cuit("21-12345678-6"));
        assert!(!cuit("20-1234567-6"));
        assert!(!cuit("20 12345678 6"));
    }

    #[test]
    fn dni_accepts_seven_and_eight_digits_with_or_without_dots() {
        assert!(dni("12.345.678"));
        assert!(dni("12345678"));
        assert!(dni("1.234.567"));
    }

    #[test]
    fn dni_rejects_other_lengths_and_a_leading_zero() {
        assert!(!dni("123456"));
        assert!(!dni("123456789"));
        assert!(!dni("01234567"));
        assert!(!dni("12-345-678"));
    }
}
