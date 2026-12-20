//! South African identifier validators.

use super::checksum::{cross_sum, digits_of};
use super::helpers_e3::{two_digits, valid_date};

/// Luhn checksum over all of `digits`, the last being the check digit.
fn luhn(digits: &[u32]) -> bool {
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &d)| if i % 2 == 1 { cross_sum(d * 2) } else { d })
        .sum();
    sum.is_multiple_of(10)
}

/// Identity number, per the Department of Home Affairs: `YYMMDDSSSSCAZ`, the birth date, a
/// four-digit sequence (5000 and above for males), `C` the citizenship (0 citizen, 1 permanent
/// resident), `A` a historical digit and `Z` a Luhn check digit over all thirteen digits. The
/// year has no century, so the date is accepted if it exists in either.
pub(crate) fn id_number(raw: &str) -> bool {
    let digits = digits_of(raw);
    if digits.len() != 13 || digits[10] > 1 {
        return false;
    }
    let b: Vec<u8> = digits[..6].iter().map(|&d| d as u8 + b'0').collect();
    let (year, month, day) = (two_digits(&b[0..2]), two_digits(&b[2..4]), two_digits(&b[4..6]));
    (valid_date(1900 + year, month, day) || valid_date(2000 + year, month, day)) && luhn(&digits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_number_accepts_the_commonly_published_example() {
        assert!(id_number("8001015009087"));
        assert!(id_number("800101 5009 087"));
    }

    #[test]
    fn id_number_rejects_a_wrong_check_a_bad_date_and_a_bad_citizenship_digit() {
        assert!(!id_number("8001015009088"));
        assert!(!id_number("8013015009087"));
        assert!(!id_number("8001015009285"));
        assert!(!id_number("800101500908"));
    }

    #[test]
    fn id_number_accepts_a_leap_day_of_either_century() {
        // 29 February 00 exists in 2000 although not in 1900; the check digit makes it pass the Luhn sum. ~keep
        let body = [0, 0, 0, 2, 2, 9, 5, 0, 0, 0, 0, 8];
        let check = (0..10)
            .find(|c| {
                let mut all = body.to_vec();
                all.push(*c);
                luhn(&all)
            })
            .expect("one check digit completes the number");
        let text: String = body
            .iter()
            .chain(&[check])
            .map(|d| char::from(b'0' + *d as u8))
            .collect();
        assert!(id_number(&text));
    }
}
