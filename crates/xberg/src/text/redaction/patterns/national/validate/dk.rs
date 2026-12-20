//! Danish identifier validators.

use super::helpers_e1::{compact_digits, pair, valid_date};

/// CPR number (Det Centrale Personregister), per the CPR-kontoret: `DDMMYY-SSSS`. The seventh digit
/// and the year select the century: 0-3 is the 1900s; 4 and 9 the 2000s up to year 36 and the 1900s
/// after it; 5-8 the 2000s up to year 57 and the 1800s after it. The date must exist. The modulus 11
/// check has not been enforced since 2007, when numbers started to be issued without it, so the
/// number is validated by its date only.
pub(crate) fn cpr(raw: &str) -> bool {
    let Some(digits) = compact_digits(raw) else {
        return false;
    };
    if digits.len() != 10 {
        return false;
    }
    let year = pair(&digits, 4);
    let century = match digits[6] {
        0..=3 => 1900,
        4 | 9 if year <= 36 => 2000,
        4 | 9 => 1900,
        _ if year <= 57 => 2000,
        _ => 1800,
    };
    valid_date(century + year, pair(&digits, 2), pair(&digits, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpr_accepts_real_dates_with_or_without_the_hyphen() {
        assert!(cpr("010150-1234"));
        assert!(cpr("0101501234"));
        assert!(cpr("290204-4123"));
        assert!(cpr("290280-5123"));
    }

    #[test]
    fn cpr_rejects_impossible_dates_by_the_century_of_the_seventh_digit() {
        assert!(!cpr("290200-1234"));
        assert!(cpr("290200-4234"));
        assert!(!cpr("310499-1234"));
        assert!(!cpr("321299-1234"));
        assert!(!cpr("011399-1234"));
        assert!(!cpr("010150-123"));
    }
}
