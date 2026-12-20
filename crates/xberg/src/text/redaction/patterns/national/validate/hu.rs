//! Hungarian identifier validators.

use super::helpers_e1::{compact_digits, weighted_sum};

/// Adóazonosító jel (personal tax identification number), per the NAV: ten digits, the first 8, then
/// five digits counting the days from 1 January 1867 to the birth date, three serial digits and a
/// check digit. The check digit is the sum of the first nine digits weighted 1 to 9 modulo 11 and
/// is never 10.
pub(crate) fn tax_id(raw: &str) -> bool {
    let Some(digits) = compact_digits(raw) else {
        return false;
    };
    digits.len() == 10 && digits[0] == 8 && weighted_sum(&digits[..9], &[1, 2, 3, 4, 5, 6, 7, 8, 9]) % 11 == digits[9]
}

/// TAJ number (társadalombiztosítási azonosító jel), per the Government Decree 1997 on the social
/// security card: nine digits where the ninth is the sum of the first eight, weighted 3 and 7
/// alternately starting with 3, modulo 10.
pub(crate) fn taj(raw: &str) -> bool {
    let Some(digits) = compact_digits(raw) else {
        return false;
    };
    digits.len() == 9 && weighted_sum(&digits[..8], &[3, 7, 3, 7, 3, 7, 3, 7]) % 10 == digits[8]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tax_id_accepts_a_correct_check_digit() {
        assert!(tax_id("8123456786"));
        assert!(tax_id("8321567894"));
    }

    #[test]
    fn tax_id_rejects_a_wrong_check_digit_prefix_or_length() {
        assert!(!tax_id("8123456787"));
        assert!(!tax_id("7123456786"));
        assert!(!tax_id("812345678"));
        // The first nine digits sum to 10 modulo 11, which no check digit can equal.
        assert!(!tax_id("8000000030"));
        assert!(!tax_id("8000000039"));
    }

    #[test]
    fn taj_accepts_grouped_and_compact_forms() {
        assert!(taj("123 456 788"));
        assert!(taj("123456788"));
        assert!(taj("123-456-788"));
    }

    #[test]
    fn taj_rejects_a_wrong_check_digit_or_length() {
        assert!(!taj("123 456 789"));
        assert!(!taj("123 456 78"));
    }
}
