//! New Zealand identifier validators.

use super::checksum::digits_of;
use super::helpers_e3::weighted_sum;

/// IRD number, per Inland Revenue: eight or nine digits (eight are padded with a leading zero)
/// between 10,000,000 and 150,000,000. The check digit is 11 minus the first eight digits weighted
/// 3,2,7,6,5,4,3,2 modulo 11 (0 when the remainder is 0); when that is 10 the weights 7,4,3,2,5,2,7,6
/// are used instead, and a second 10 makes the number invalid.
pub(crate) fn ird(raw: &str) -> bool {
    let digits = digits_of(raw);
    if !(8..=9).contains(&digits.len()) {
        return false;
    }
    let mut padded = vec![0; 9 - digits.len()];
    padded.extend(&digits);
    let value = padded.iter().fold(0u32, |n, d| n * 10 + d);
    if !(10_000_000..=150_000_000).contains(&value) {
        return false;
    }
    let check_digit = |weights: &[u32; 8]| match weighted_sum(&padded[..8], weights) % 11 {
        0 => 0,
        remainder => 11 - remainder,
    };
    let mut check = check_digit(&[3, 2, 7, 6, 5, 4, 3, 2]);
    if check == 10 {
        check = check_digit(&[7, 4, 3, 2, 5, 2, 7, 6]);
    }
    check < 10 && check == padded[8]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ird_accepts_numbers_with_the_primary_and_zero_remainder() {
        assert!(ird("49-091-850"));
        assert!(ird("35-901-981"));
        assert!(ird("49091850"));
    }

    #[test]
    fn ird_rejects_a_wrong_check_digit_and_out_of_range_values() {
        assert!(!ird("49-091-851"));
        assert!(!ird("09-091-850"));
        assert!(!ird("4909185"));
        assert!(!ird("151-000-000"));
    }
}
