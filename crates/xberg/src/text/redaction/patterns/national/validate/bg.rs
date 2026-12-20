//! Bulgarian identifier validators.

use super::helpers_e1::{compact_digits, pair, valid_date, weighted_sum};

/// EGN (единен граждански номер), per the Civil Registration and Administrative Services Act: ten
/// digits `YYMMDDRRRC`. The month carries 20 for births in the 1800s and 40 for the 2000s. The
/// check digit is the sum of the first nine digits weighted 2 4 8 5 10 9 7 3 6 modulo 11, with 10
/// read as 0.
pub(crate) fn egn(raw: &str) -> bool {
    let Some(digits) = compact_digits(raw) else {
        return false;
    };
    if digits.len() != 10 {
        return false;
    }
    let (century, month) = match pair(&digits, 2) {
        month @ 1..=12 => (1900, month),
        month @ 21..=32 => (1800, month - 20),
        month @ 41..=52 => (2000, month - 40),
        _ => return false,
    };
    if !valid_date(century + pair(&digits, 0), month, pair(&digits, 4)) {
        return false;
    }
    let weights = [2, 4, 8, 5, 10, 9, 7, 3, 6];
    let check = match weighted_sum(&digits[..9], &weights) % 11 {
        10 => 0,
        check => check,
    };
    digits[9] == check
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn egn_accepts_each_century_encoding() {
        assert!(egn("7512310019"));
        assert!(egn("0545123453"));
    }

    #[test]
    fn egn_rejects_a_wrong_check_digit_month_or_date() {
        assert!(!egn("7512310018"));
        assert!(!egn("7513310010"));
        assert!(!egn("7502300016"));
        assert!(!egn("751231001"));
    }
}
