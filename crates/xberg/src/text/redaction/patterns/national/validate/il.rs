//! Israeli identifier validators.

use super::checksum::{cross_sum, digits_of};

/// Identity number (Teudat Zehut), per the Population and Immigration Authority: nine digits
/// (shorter numbers are padded with leading zeros) weighted alternately 1 and 2 from the left,
/// each product reduced to its digit sum, the total divisible by 10.
pub(crate) fn teudat_zehut(raw: &str) -> bool {
    let digits = digits_of(raw);
    if digits.len() != 9 || digits.iter().all(|&d| d == 0) {
        return false;
    }
    let sum: u32 = digits
        .iter()
        .enumerate()
        .map(|(i, &d)| if i % 2 == 1 { cross_sum(d * 2) } else { d })
        .sum();
    sum.is_multiple_of(10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn teudat_zehut_accepts_a_valid_number_and_rejects_changes() {
        assert!(teudat_zehut("123456782"));
        assert!(!teudat_zehut("123456783"));
        assert!(!teudat_zehut("12345678"));
        assert!(!teudat_zehut("000000000"));
    }
}
