//! Estonian identifier validators.

use super::helpers_e1::{compact_digits, lt_ee_check_digit, pair, valid_date};

/// Isikukood (personal identification code), per the Population Register: eleven digits `GYYMMDDNNNC`.
/// `G` is the sex and century (1-2 the 1800s, 3-4 the 1900s, 5-6 the 2000s, 7-8 the 2100s), the date
/// must exist and the check digit is the 1-9-1 weighted sum modulo 11 of the first ten digits, redone
/// with the weights 3-9-1-2-3 when that is 10.
pub(crate) fn personal_code(raw: &str) -> bool {
    let Some(digits) = compact_digits(raw) else {
        return false;
    };
    if digits.len() != 11 {
        return false;
    }
    let century = match digits[0] {
        1 | 2 => 1800,
        3 | 4 => 1900,
        5 | 6 => 2000,
        7 | 8 => 2100,
        _ => return false,
    };
    valid_date(century + pair(&digits, 1), pair(&digits, 3), pair(&digits, 5))
        && lt_ee_check_digit(&digits[..10]) == digits[10]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_code_accepts_codes_of_the_twentieth_and_twenty_first_century() {
        assert!(personal_code("37501010120"));
        assert!(personal_code("50001011232"));
    }

    #[test]
    fn personal_code_rejects_a_wrong_check_digit_century_or_date() {
        assert!(!personal_code("37501010121"));
        assert!(!personal_code("97501010120"));
        assert!(!personal_code("37513010120"));
    }
}
