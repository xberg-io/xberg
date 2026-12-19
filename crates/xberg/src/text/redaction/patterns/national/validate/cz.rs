//! Czech identifier validators.

use super::helpers_e1::{compact_digits, pair, valid_date};

/// Rodné číslo (birth number), per Act 133/2000 Coll. and the Ministry of the Interior: `YYMMDD/SSSC`.
/// The month carries 50 for women and, since 2004, 20 more when the serial numbers of a day ran
/// out. A nine-digit number was issued before 1954. A ten-digit number is divisible by 11, or, for
/// numbers issued until 1985, has the check digit 0 where the first nine digits leave remainder 10.
pub(crate) fn birth_number(raw: &str) -> bool {
    let Some(digits) = compact_digits(raw) else {
        return false;
    };
    if !(9..=10).contains(&digits.len()) {
        return false;
    }
    let year = pair(&digits, 0);
    let month = match pair(&digits, 2) {
        month @ (1..=12 | 21..=32 | 51..=62 | 71..=82) => month % 50 % 20,
        _ => return false,
    };
    let century = match (digits.len(), year) {
        (9, 54..) => return false,
        (9, _) => 1900,
        (_, 0..=53) => 2000,
        _ => 1900,
    };
    if !valid_date(century + year, month, pair(&digits, 4)) {
        return false;
    }
    if digits.len() == 9 {
        return true;
    }
    let number = digits.iter().fold(0u64, |n, &d| n * 10 + u64::from(d));
    number % 11 == 0 || (digits[9] == 0 && (number / 10) % 11 == 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn birth_number_accepts_men_women_and_both_lengths() {
        assert!(birth_number("850512/3451"));
        assert!(birth_number("8505123451"));
        assert!(birth_number("621130/1008"));
        assert!(birth_number("855512/3456"));
        assert!(birth_number("530101/123"));
    }

    #[test]
    fn birth_number_accepts_the_legacy_zero_check_digit() {
        assert_eq!(850_512_002 % 11, 10);
        assert!(birth_number("850512/0020"));
    }

    #[test]
    fn birth_number_rejects_a_wrong_check_digit_month_date_and_length() {
        assert!(!birth_number("850512/3452"));
        assert!(!birth_number("851312/3459"));
        assert!(!birth_number("850532/3450"));
        assert!(!birth_number("540101/123"));
        assert!(!birth_number("85051234"));
        assert!(!birth_number("8502303450"));
    }
}
