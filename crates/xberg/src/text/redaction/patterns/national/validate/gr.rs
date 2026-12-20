//! Greek identifier validators.

use super::helpers_e1::{compact_digits, luhn_valid, pair, valid_date};

/// AFM (αριθμός φορολογικού μητρώου), per the Independent Authority for Public Revenue: nine digits;
/// the first eight are weighted by the powers of two from 2^8 down to 2^1, and the check digit is
/// that sum modulo 11 modulo 10. All zeros is not issued.
pub(crate) fn afm(raw: &str) -> bool {
    let Some(digits) = compact_digits(raw) else {
        return false;
    };
    if digits.len() != 9 || digits.iter().all(|&d| d == 0) {
        return false;
    }
    let sum: u32 = digits[..8].iter().enumerate().map(|(i, &d)| d << (8 - i)).sum();
    sum % 11 % 10 == digits[8]
}

/// AMKA (αριθμός μητρώου κοινωνικής ασφάλισης), per the Ministry of Labour and e-EFKA: eleven
/// digits, the birth date `DDMMYY` and five more digits, the last being the Luhn check digit of the
/// first ten. The century is not coded, so 29 February is accepted.
pub(crate) fn amka(raw: &str) -> bool {
    let Some(digits) = compact_digits(raw) else {
        return false;
    };
    digits.len() == 11 && valid_date(2000, pair(&digits, 2), pair(&digits, 0)) && luhn_valid(&digits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn afm_accepts_a_correct_check_digit() {
        assert!(afm("123456783"));
        assert!(afm("045678904"));
        assert!(afm("094259216"));
    }

    #[test]
    fn afm_rejects_a_wrong_check_digit_all_zeros_and_a_wrong_length() {
        assert!(!afm("123456780"));
        assert!(!afm("000000000"));
        assert!(!afm("12345678"));
    }

    #[test]
    fn amka_accepts_a_date_and_a_luhn_check_digit() {
        assert!(amka("01017012343"));
        assert!(amka("15038512347"));
    }

    #[test]
    fn amka_rejects_a_wrong_check_digit_or_an_impossible_date() {
        assert!(!amka("01017012344"));
        assert!(!amka("31047012340"));
        assert!(!amka("0101701234"));
    }
}
