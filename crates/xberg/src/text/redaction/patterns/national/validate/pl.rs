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
}
