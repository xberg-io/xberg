//! Luxembourg identifier validators.

use super::helpers_e1::{compact_digits, luhn_check_digit, valid_date, verhoeff_check_digit};

/// Matricule national (national identification number), per the Luxembourg social security
/// authority (CCSS): thirteen digits `YYYYMMDDNNNLV`, the birth date, a serial, a Luhn check digit over the
/// first eleven digits and a Verhoeff check digit. Sources disagree on whether the Verhoeff digit covers
/// the first eleven digits or the first twelve (Luhn digit included); either is accepted.
pub(crate) fn matricule(raw: &str) -> bool {
    let Some(digits) = compact_digits(raw) else {
        return false;
    };
    if digits.len() != 13 {
        return false;
    }
    let year = digits[..4].iter().fold(0, |n, &d| n * 10 + d);
    let month = digits[4] * 10 + digits[5];
    let day = digits[6] * 10 + digits[7];
    valid_date(year, month, day)
        && luhn_check_digit(&digits[..11]) == digits[11]
        && (verhoeff_check_digit(&digits[..12]) == digits[12] || verhoeff_check_digit(&digits[..11]) == digits[12])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matricule_accepts_both_check_digits() {
        assert!(matricule("1993081512320"));
        assert!(matricule("1975030204592"));
        assert!(matricule("1960112000174"));
    }

    #[test]
    fn matricule_accepts_a_verhoeff_digit_over_eleven_or_twelve_digits() {
        assert!(matricule("1993081512324"));
        assert!(matricule("1993081512320"));
        assert!(matricule("1975030204599"));
        assert!(matricule("1975030204592"));
    }

    #[test]
    fn matricule_rejects_a_wrong_check_digit_or_date() {
        assert!(!matricule("1993081512321"));
        assert!(!matricule("1993081512330"));
        assert!(!matricule("1993081512325"));
        assert!(!matricule("1993023012320"));
        assert!(!matricule("199308151232"));
    }
}
