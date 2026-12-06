//! Polish identifier validators.

/// PESEL, eleven digits, per the Ministerstwo Cyfryzacji description and the ustawa o ewidencji
/// ludności: `YYMMDD`, four serial digits and a check digit. The month carries the century as an
/// offset (+80 for 1800-1899, +0 for 1900-1999, +20 for 2000-2099). The first ten digits are
/// weighted 1,3,7,9,1,3,7,9,1,3, and the check digit is 10 minus the last digit of the sum, `0`
/// when that is `10`. The day must exist in that month and year.
pub(crate) fn pesel(raw: &str) -> bool {
    const WEIGHTS: [u32; 10] = [1, 3, 7, 9, 1, 3, 7, 9, 1, 3];
    let digits: Vec<u32> = raw.chars().filter_map(|c| c.to_digit(10)).collect();
    if digits.len() != 11 || raw.len() != 11 {
        return false;
    }
    let sum: u32 = digits.iter().zip(WEIGHTS).map(|(d, w)| d * w).sum();
    if (10 - sum % 10) % 10 != digits[10] {
        return false;
    }
    let year = digits[0] * 10 + digits[1];
    let coded_month = digits[2] * 10 + digits[3];
    let day = digits[4] * 10 + digits[5];
    let (century, month) = match coded_month {
        1..=12 => (1900, coded_month),
        21..=32 => (2000, coded_month - 20),
        81..=92 => (1800, coded_month - 80),
        _ => return false,
    };
    (1..=days_in_month(century + year, month)).contains(&day)
}

/// NIP (numer identyfikacji podatkowej), ten digits, per the Ministerstwo Finansów description of the
/// TIN structure: the first nine digits weighted 6, 5, 7, 2, 3, 4, 5, 6, 7 are summed, and the
/// remainder modulo 11 is the check digit. A remainder of 10 makes the number invalid. The hyphens
/// or spaces of the printed groups are ignored.
pub(crate) fn nip(raw: &str) -> bool {
    const WEIGHTS: [u32; 9] = [6, 5, 7, 2, 3, 4, 5, 6, 7];
    let compact: Vec<u8> = raw.bytes().filter(|b| *b != b'-' && *b != b' ').collect();
    if compact.len() != 10 || !compact.iter().all(u8::is_ascii_digit) {
        return false;
    }
    let digits: Vec<u32> = compact.iter().map(|b| u32::from(b - b'0')).collect();
    let remainder = digits.iter().zip(WEIGHTS).map(|(d, w)| d * w).sum::<u32>() % 11;
    remainder != 10 && remainder == digits[9]
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pesel_matches_the_gov_pl_example_and_each_century() {
        assert!(pesel("02070803628"));
        assert!(pesel("85021501233"));
        assert!(pesel("05231509878"));
        assert!(pesel("50841001232"));
        assert!(pesel("00222901239"));
    }

    #[test]
    fn pesel_rejects_a_wrong_check_digit() {
        assert!(!pesel("02070803629"));
        assert!(!pesel("85021501230"));
    }

    #[test]
    fn pesel_rejects_impossible_dates_despite_a_valid_check_digit() {
        // 1999-02-29, 2002-03-32, 1902-04-31 and the unassigned month code 40. ~keep
        assert!(!pesel("99022900120"));
        assert!(!pesel("02233201234"));
        assert!(!pesel("02043101232"));
        assert!(!pesel("02400101233"));
    }

    #[test]
    fn nip_matches_the_ministry_sample_and_its_printed_groups() {
        assert!(nip("2234567895"));
        assert!(nip("1234563218"));
        assert!(nip("123-456-32-18"));
        assert!(nip("123-45-63-218"));
        assert!(nip("526 104 99 82"));
    }

    #[test]
    fn nip_rejects_a_wrong_check_digit_and_a_wrong_length() {
        assert!(!nip("2234567896"));
        assert!(!nip("1234563219"));
        assert!(!nip("123456321"));
        assert!(!nip("12345632180"));
    }

    #[test]
    fn nip_rejects_every_check_digit_when_the_remainder_is_ten() {
        // 1*6 + 2*5 + 3*7 + 4*2 + 5*3 + 6*4 + 3*5 + 0*6 + 3*7 = 120, and 120 % 11 = 10. ~keep
        for check in 0..=9 {
            assert!(!nip(&format!("123456303{check}")), "{check}");
        }
    }
}
