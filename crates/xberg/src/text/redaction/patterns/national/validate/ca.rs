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
    fn sin_accepts_the_government_specimen_in_every_grouping() {
        assert!(sin("046 454 286"));
        assert!(sin("046-454-286"));
        assert!(sin("046454286"));
    }

    #[test]
    fn sin_rejects_a_wrong_check_digit_length_and_leading_digit() {
        assert!(!sin("046 454 287"));
        assert!(!sin("46 454 286"));
        assert!(!sin("0464542861"));
        assert!(!sin("a46454286"));
        // Luhn-valid but the first digit is 8 or 0. ~keep
        assert!(!sin("800000002"));
        assert!(!sin("000000000"));
    }
}
