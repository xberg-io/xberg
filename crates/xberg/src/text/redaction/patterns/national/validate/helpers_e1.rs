//! Helpers shared by the UK and remaining EU validators.

use super::days_in_month;

/// Decimal digits of `raw`, ignoring spaces, hyphens, slashes and dots; `None` on any other character.
pub(crate) fn compact_digits(raw: &str) -> Option<Vec<u32>> {
    let mut digits = Vec::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '0'..='9' => digits.push(u32::from(c as u8 - b'0')),
            ' ' | '-' | '/' | '.' => {}
            _ => return None,
        }
    }
    Some(digits)
}

/// Sum of `digits[i] * weights[i]` over the shorter of the two slices.
pub(crate) fn weighted_sum(digits: &[u32], weights: &[u32]) -> u32 {
    digits.iter().zip(weights).map(|(digit, weight)| digit * weight).sum()
}

/// The Luhn check digit that follows `body`.
pub(crate) fn luhn_check_digit(body: &[u32]) -> u32 {
    let sum: u32 = body
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &digit)| {
            if i % 2 == 0 {
                let doubled = digit * 2;
                if doubled > 9 { doubled - 9 } else { doubled }
            } else {
                digit
            }
        })
        .sum();
    (10 - sum % 10) % 10
}

/// Whether the last digit of `digits` is the Luhn check digit of the rest.
pub(crate) fn luhn_valid(digits: &[u32]) -> bool {
    digits
        .split_last()
        .is_some_and(|(&check, body)| luhn_check_digit(body) == check)
}

const VERHOEFF_D: [[u8; 10]; 10] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
    [1, 2, 3, 4, 0, 6, 7, 8, 9, 5],
    [2, 3, 4, 0, 1, 7, 8, 9, 5, 6],
    [3, 4, 0, 1, 2, 8, 9, 5, 6, 7],
    [4, 0, 1, 2, 3, 9, 5, 6, 7, 8],
    [5, 9, 8, 7, 6, 0, 4, 3, 2, 1],
    [6, 5, 9, 8, 7, 1, 0, 4, 3, 2],
    [7, 6, 5, 9, 8, 2, 1, 0, 4, 3],
    [8, 7, 6, 5, 9, 3, 2, 1, 0, 4],
    [9, 8, 7, 6, 5, 4, 3, 2, 1, 0],
];

const VERHOEFF_P: [[u8; 10]; 8] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
    [1, 5, 7, 6, 2, 8, 3, 0, 9, 4],
    [5, 8, 0, 3, 7, 9, 6, 1, 4, 2],
    [8, 9, 1, 6, 0, 4, 3, 5, 2, 7],
    [9, 4, 5, 3, 1, 2, 6, 8, 7, 0],
    [4, 2, 8, 6, 5, 7, 3, 9, 0, 1],
    [2, 7, 9, 3, 8, 0, 6, 4, 1, 5],
    [7, 0, 4, 6, 9, 1, 3, 2, 5, 8],
];

const VERHOEFF_INV: [u8; 10] = [0, 4, 3, 2, 1, 5, 6, 7, 8, 9];

/// The Verhoeff check digit that follows `body`.
pub(crate) fn verhoeff_check_digit(body: &[u32]) -> u32 {
    let mut c = 0usize;
    for (i, &digit) in body.iter().rev().enumerate() {
        c = usize::from(VERHOEFF_D[c][usize::from(VERHOEFF_P[(i + 1) % 8][digit as usize])]);
    }
    u32::from(VERHOEFF_INV[c])
}

/// The control digit of the Lithuanian and Estonian personal codes for their first ten digits:
/// the sum with weights 1-9 and 1 modulo 11, or, when that is 10, with weights 3-9, 1, 2, 3
/// modulo 11, where a second 10 stands for 0.
pub(crate) fn lt_ee_check_digit(body: &[u32]) -> u32 {
    let sum = |shift: usize| -> u32 {
        body.iter()
            .enumerate()
            .map(|(i, &digit)| digit * (((i + shift) % 9) as u32 + 1))
            .sum::<u32>()
            % 11
    };
    match sum(0) {
        10 => match sum(2) {
            10 => 0,
            check => check,
        },
        check => check,
    }
}

/// Whether `year`-`month`-`day` is a date of the Gregorian calendar.
pub(crate) fn valid_date(year: u32, month: u32, day: u32) -> bool {
    (1..=12).contains(&month) && (1..=days_in_month(year, month)).contains(&day)
}

/// The two-digit number `digits[at]..digits[at + 1]`.
pub(crate) fn pair(digits: &[u32], at: usize) -> u32 {
    digits[at] * 10 + digits[at + 1]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_digits_skips_separators_and_rejects_letters() {
        assert_eq!(compact_digits("12 3-4/5.6"), Some(vec![1, 2, 3, 4, 5, 6]));
        assert_eq!(compact_digits("12A"), None);
    }

    #[test]
    fn luhn_matches_the_iso_7812_example() {
        assert_eq!(luhn_check_digit(&[7, 9, 9, 2, 7, 3, 9, 8, 7, 1]), 3);
        assert!(luhn_valid(&[7, 9, 9, 2, 7, 3, 9, 8, 7, 1, 3]));
        assert!(!luhn_valid(&[7, 9, 9, 2, 7, 3, 9, 8, 7, 1, 4]));
        assert!(!luhn_valid(&[]));
    }

    #[test]
    fn verhoeff_matches_the_published_examples() {
        assert_eq!(verhoeff_check_digit(&[2, 3, 6]), 3);
        assert_eq!(verhoeff_check_digit(&[1, 2, 3, 4, 5]), 1);
    }

    #[test]
    fn lt_ee_check_digit_uses_the_second_weights_on_a_remainder_of_ten() {
        assert_eq!(lt_ee_check_digit(&[3, 8, 5, 0, 3, 1, 5, 1, 2, 3]), 9);
        assert_eq!(lt_ee_check_digit(&[3, 8, 5, 0, 3, 1, 5, 1, 2, 4]), 3);
        assert_eq!(lt_ee_check_digit(&[3, 8, 5, 0, 3, 1, 5, 0, 0, 8]), 0);
        assert_eq!(lt_ee_check_digit(&[3, 0, 1, 0, 1, 0, 1, 0, 0, 1]), 8);
    }

    #[test]
    fn valid_date_checks_the_month_length() {
        assert!(valid_date(2004, 2, 29));
        assert!(!valid_date(1900, 2, 29));
        assert!(!valid_date(2000, 13, 1));
        assert!(!valid_date(2000, 4, 31));
        assert!(!valid_date(2000, 1, 0));
    }
}
