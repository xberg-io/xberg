//! Canadian identifier validators.

use super::checksum::digits_of;
use super::helpers_e2::luhn_valid;

/// Social Insurance Number, per Employment and Social Development Canada: nine digits, optionally
/// grouped 3-3-3 with spaces or hyphens, that pass the Luhn check. The first digit is never 0 or 8
/// (0 is unassigned, 8 is not issued); 9 marks a temporary resident, which is still a valid number.
pub(crate) fn sin(raw: &str) -> bool {
    if !raw.chars().all(|c| c.is_ascii_digit() || c == ' ' || c == '-') {
        return false;
    }
    let digits = digits_of(raw);
    digits.len() == 9 && !matches!(digits[0], 0 | 8) && luhn_valid(&digits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sin_accepts_a_luhn_valid_number_in_every_grouping() {
        assert!(sin("130 692 544"));
        assert!(sin("130-692-544"));
        assert!(sin("130692544"));
    }

    #[test]
    fn sin_rejects_the_government_specimen_by_its_leading_zero() {
        assert!(!sin("046 454 286"));
    }

    #[test]
    fn sin_rejects_a_wrong_check_digit_length_and_leading_digit() {
        assert!(!sin("130 692 545"));
        assert!(!sin("30 692 544"));
        assert!(!sin("1306925441"));
        assert!(!sin("a30692544"));
        // Luhn-valid but the first digit is 8 or 0. ~keep
        assert!(!sin("800000002"));
        assert!(!sin("000000000"));
    }
}
