//! Japanese identifier validators.

use super::checksum::digits_of;

/// Individual Number (My Number), per the Ministry of Internal Affairs and Communications
/// (Order for Enforcement of the My Number Act, article 5): twelve digits. Numbering the first
/// eleven from the right as `n` = 1..11, each is weighted `n + 1` for `n` up to 6 and `n - 5`
/// above; the check digit is 0 when the sum modulo 11 is 0 or 1, otherwise 11 minus it.
pub(crate) fn my_number(raw: &str) -> bool {
    let digits = digits_of(raw);
    if digits.len() != 12 {
        return false;
    }
    let sum: u32 = digits[..11]
        .iter()
        .rev()
        .zip(1u32..)
        .map(|(d, n)| d * if n <= 6 { n + 1 } else { n - 5 })
        .sum();
    let check = match sum % 11 {
        0 | 1 => 0,
        remainder => 11 - remainder,
    };
    digits[11] == check
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn my_number_accepts_a_valid_check_digit() {
        assert!(my_number("1234 5678 9018"));
        assert!(my_number("123456789018"));
    }

    #[test]
    fn my_number_rejects_a_changed_digit_or_length() {
        assert!(!my_number("1234 5678 9019"));
        assert!(!my_number("1234 5678 901"));
        assert!(!my_number("1234 5678 9018 0"));
    }

    #[test]
    fn my_number_check_is_zero_for_a_remainder_of_zero_or_one() {
        // Eleven zeros sum to 0; a 6 at n = 1 (weight 2) sums to 12, a remainder of 1. ~keep
        assert!(my_number("000000000000"));
        assert!(my_number("000000000060"));
    }
}
