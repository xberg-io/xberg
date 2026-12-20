//! Romanian identifier validators.

use super::helpers_e1::{compact_digits, pair, valid_date, weighted_sum};

/// CNP (cod numeric personal), per HG 1375/2006 and Law 119/1996: thirteen digits `S YYMMDD JJ NNN C`.
/// `S` is the sex and century (1-2 the 1900s, 3-4 the 1800s, 5-6 the 2000s, 7-9 residents without a
/// stated century), `JJ` the county code 01-52 or 99 and `NNN` a serial 001-999. The check digit is
/// the sum of the first twelve digits weighted 2 7 9 1 4 6 3 5 8 2 7 9 modulo 11, with 10 read as 1.
pub(crate) fn cnp(raw: &str) -> bool {
    let Some(digits) = compact_digits(raw) else {
        return false;
    };
    if digits.len() != 13 {
        return false;
    }
    let century = match digits[0] {
        1 | 2 => 1900,
        3 | 4 => 1800,
        5..=9 => 2000,
        _ => return false,
    };
    let county = pair(&digits, 7);
    if !matches!(county, 1..=52 | 99) || (digits[9], digits[10], digits[11]) == (0, 0, 0) {
        return false;
    }
    if !valid_date(century + pair(&digits, 1), pair(&digits, 3), pair(&digits, 5)) {
        return false;
    }
    let weights = [2, 7, 9, 1, 4, 6, 3, 5, 8, 2, 7, 9];
    let check = match weighted_sum(&digits[..12], &weights) % 11 {
        10 => 1,
        check => check,
    };
    digits[12] == check
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cnp_accepts_each_century_group() {
        assert!(cnp("1850102120010"));
        assert!(cnp("2901120400128"));
        assert!(cnp("5100315401233"));
    }

    #[test]
    fn cnp_rejects_a_wrong_check_digit_date_county_or_serial() {
        assert!(!cnp("1850102120011"));
        assert!(!cnp("1851302120013"));
        assert!(!cnp("1850230120012"));
        assert!(!cnp("1850102530010"));
        assert!(!cnp("0850102120010"));
        assert!(!cnp("185010212001"));
    }
}
