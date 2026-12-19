//! Lithuanian identifier validators.

use super::helpers_e1::{compact_digits, lt_ee_check_digit, pair, valid_date};

/// Asmens kodas (personal code), per the Register of Residents: eleven digits `GYYMMDDNNNC`. `G` is the
/// sex and century (1-2 the 1800s, 3-4 the 1900s, 5-6 the 2000s), the date must exist and the check
/// digit is the 1-9-1 weighted sum modulo 11 of the first ten digits, redone with the weights
/// 3-9-1-2-3 when that is 10.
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
        _ => return false,
    };
    valid_date(century + pair(&digits, 1), pair(&digits, 3), pair(&digits, 5))
        && lt_ee_check_digit(&digits[..10]) == digits[10]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_code_accepts_a_check_digit_from_either_weight_set() {
        assert!(personal_code("38503151239"));
        assert!(personal_code("38503151243"));
        assert!(personal_code("38503150080"));
    }

    #[test]
    fn personal_code_rejects_a_wrong_check_digit_century_or_date() {
        assert!(!personal_code("38503151238"));
        assert!(!personal_code("78503151239"));
        assert!(!personal_code("38502301239"));
        assert!(!personal_code("3850315123"));
    }
}
