//! Latvian identifier validators.

use super::helpers_e1::{compact_digits, pair, valid_date};

/// Personas kods (personal code), per the Office of Citizenship and Migration Affairs. Codes issued
/// until 2017 are `DDMMYY-CNNNN`: the birth date, a century digit (0 the 1800s, 1 the 1900s, 2 the
/// 2000s) and a serial with a check digit whose rule is not published as a specification, so only the
/// date is validated. Codes issued since July 2017 start with `32` and carry no personal data, so only
/// their shape is validated.
pub(crate) fn personal_code(raw: &str) -> bool {
    let Some(digits) = compact_digits(raw) else {
        return false;
    };
    if digits.len() != 11 {
        return false;
    }
    if digits[0] == 3 && digits[1] == 2 {
        return true;
    }
    let century = match digits[6] {
        0 => 1800,
        1 => 1900,
        2 => 2000,
        _ => return false,
    };
    valid_date(century + pair(&digits, 4), pair(&digits, 2), pair(&digits, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_code_accepts_a_dated_code_and_a_new_style_code() {
        assert!(personal_code("010190-12345"));
        assert!(personal_code("01019012345"));
        assert!(personal_code("010100-21234"));
        assert!(personal_code("321234-12345"));
    }

    #[test]
    fn personal_code_rejects_an_impossible_date_century_digit_or_length() {
        assert!(!personal_code("310490-12345"));
        assert!(!personal_code("010190-32345"));
        assert!(!personal_code("010190-1234"));
    }
}
