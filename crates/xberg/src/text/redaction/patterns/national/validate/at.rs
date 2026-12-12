//! Austrian identifier validators.

/// Versicherungsnummer (SVNR), ten digits, per the Hauptverband der österreichischen
/// Sozialversicherungsträger's data exchange specification (DVP, Kapitel D, "Versicherungsnummer"): a
/// three-digit serial, a check digit and the birth date `TTMMJJ`. The nine digits other than the check
/// digit, weighted 3, 7, 9 for the serial and 5, 8, 4, 2, 1, 6 for the date, sum to a value whose
/// remainder modulo 11 is the check digit. A remainder of 10 is never issued. The rule also holds for a
/// fictitious birth date, so the date is not checked. One space after the fourth digit, as printed, is
/// ignored.
pub(crate) fn svnr(raw: &str) -> bool {
    const WEIGHTS: [u32; 10] = [3, 7, 9, 0, 5, 8, 4, 2, 1, 6];
    let bytes = raw.as_bytes();
    let compact: Vec<u8> = match bytes.len() {
        10 => bytes.to_vec(),
        11 if bytes[4] == b' ' => [&bytes[..4], &bytes[5..]].concat(),
        _ => return false,
    };
    if !compact.iter().all(u8::is_ascii_digit) {
        return false;
    }
    let digits: Vec<u32> = compact.iter().map(|b| u32::from(b - b'0')).collect();
    let remainder = digits.iter().zip(WEIGHTS).map(|(d, w)| d * w).sum::<u32>() % 11;
    remainder != 10 && remainder == digits[3]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svnr_matches_the_specification_example_and_a_spaced_number() {
        assert!(svnr("1680250250"));
        assert!(svnr("1680 250250"));
        assert!(svnr("3285171076"));
        assert!(svnr("1237010180"));
    }

    #[test]
    fn svnr_rejects_a_wrong_check_digit_a_remainder_of_ten_and_a_wrong_length() {
        assert!(!svnr("1681250250"));
        assert!(!svnr("1237010181"));
        // Serial 100 with date 010180 leaves a remainder of 10, which is never issued. ~keep
        assert!(!svnr("1000010180"));
        assert!(!svnr("168025025"));
        assert!(!svnr("16802502500"));
        assert!(!svnr("16 80250250"));
    }
}
