//! Check-digit helpers for the Asia-Pacific and other validators.

/// Multiplication table of the dihedral group D5 used by the Verhoeff algorithm.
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

/// Position permutations of the Verhoeff algorithm.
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

/// Whether `digits`, check digit last, satisfy the Verhoeff check.
pub(crate) fn verhoeff_valid(digits: &[u32]) -> bool {
    let mut c = 0usize;
    for (i, &digit) in digits.iter().rev().enumerate() {
        if digit > 9 {
            return false;
        }
        c = usize::from(VERHOEFF_D[c][usize::from(VERHOEFF_P[i % 8][digit as usize])]);
    }
    c == 0
}

/// Sum of `digits[i] * weights[i]` over the shorter of the two.
pub(crate) fn weighted_sum(digits: &[u32], weights: &[u32]) -> u32 {
    digits.iter().zip(weights).map(|(d, w)| d * w).sum()
}

/// Whether `day` exists in `month` of `year`.
pub(crate) fn valid_date(year: u32, month: u32, day: u32) -> bool {
    (1..=12).contains(&month) && (1..=super::days_in_month(year, month)).contains(&day)
}

/// Value of two ASCII digits.
pub(crate) fn two_digits(bytes: &[u8]) -> u32 {
    u32::from(bytes[0] - b'0') * 10 + u32::from(bytes[1] - b'0')
}

#[cfg(test)]
mod tests {
    use super::super::checksum::digits_of;
    use super::*;

    #[test]
    fn verhoeff_accepts_the_published_example_and_rejects_changes() {
        // Verhoeff's worked example: the check digit of 236 is 3. ~keep
        assert!(verhoeff_valid(&digits_of("2363")));
        assert!(!verhoeff_valid(&digits_of("2364")));
        assert!(!verhoeff_valid(&digits_of("2633")));
    }

    #[test]
    fn weighted_sum_stops_at_the_shorter_input() {
        assert_eq!(weighted_sum(&[1, 2, 3], &[4, 5]), 14);
    }

    #[test]
    fn valid_date_knows_leap_years() {
        assert!(valid_date(2000, 2, 29));
        assert!(!valid_date(1900, 2, 29));
        assert!(!valid_date(2001, 13, 1));
        assert!(!valid_date(2001, 4, 31));
    }

    #[test]
    fn two_digits_reads_decimal() {
        assert_eq!(two_digits(b"07"), 7);
        assert_eq!(two_digits(b"99"), 99);
    }
}
