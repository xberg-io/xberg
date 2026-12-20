//! Colombian identifier validators.

use super::helpers_e2::weighted_sum;

/// Número de Identificación Tributaria, per the DIAN: eight to ten body digits, optionally grouped
/// with dots, a hyphen and a verification digit. The body is weighted from the right by the primes
/// 3,7,13,17,19,23,29,37,41,43; with `r = S mod 11` the digit is `r` when `r` is 0 or 1, else `11 - r`.
pub(crate) fn nit(raw: &str) -> bool {
    let Some((body, check)) = raw.split_once('-') else {
        return false;
    };
    let body: Vec<u32> = body
        .chars()
        .filter(|&c| c != '.')
        .filter_map(|c| c.to_digit(10))
        .collect();
    let clean = raw.chars().filter(|&c| c != '.' && c != '-').count();
    if !(8..=10).contains(&body.len()) || body.len() + 1 != clean || body[0] == 0 {
        return false;
    }
    let Some(check) = check
        .chars()
        .next()
        .and_then(|c| c.to_digit(10))
        .filter(|_| check.len() == 1)
    else {
        return false;
    };
    let reversed: Vec<u32> = body.iter().rev().copied().collect();
    let r = weighted_sum(&reversed, &[3, 7, 13, 17, 19, 23, 29, 37, 41, 43]) % 11;
    check == if r < 2 { r } else { 11 - r }
}

/// Cédula de ciudadanía: six to ten digits, optionally grouped with dots, without a leading zero.
/// The number carries no check digit.
pub(crate) fn cedula(raw: &str) -> bool {
    if !raw.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return false;
    }
    let digits: Vec<u32> = raw.chars().filter_map(|c| c.to_digit(10)).collect();
    (6..=10).contains(&digits.len()) && digits[0] != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nit_accepts_the_dian_own_number_and_computed_ones() {
        assert!(nit("800.197.268-4"));
        assert!(nit("800197268-4"));
        assert!(nit("900.123.456-8"));
        assert!(nit("123456789-6"));
    }

    #[test]
    fn nit_rejects_a_wrong_digit_length_and_shape() {
        assert!(!nit("800.197.268-5"));
        assert!(!nit("800.197.268"));
        assert!(!nit("800197268-44"));
        assert!(!nit("0800197268-4"));
        assert!(!nit("8001972-4"));
        assert!(!nit("800.197.26x-4"));
    }

    #[test]
    fn cedula_accepts_six_to_ten_digits_with_or_without_dots() {
        assert!(cedula("1.234.567.890"));
        assert!(cedula("79123456"));
        assert!(cedula("123456"));
    }

    #[test]
    fn cedula_rejects_other_lengths_and_a_leading_zero() {
        assert!(!cedula("12345"));
        assert!(!cedula("12345678901"));
        assert!(!cedula("0123456"));
        assert!(!cedula("123-456"));
    }
}
