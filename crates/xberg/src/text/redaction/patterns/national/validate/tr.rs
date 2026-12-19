//! Turkish identifier validators.

use super::checksum::digits_of;

/// T.C. Kimlik No, per the General Directorate of Civil Registration and Nationality: eleven
/// digits, the first not zero. The tenth is seven times the sum of the odd-position digits one,
/// three, five, seven and nine, minus the sum of the even-position digits two, four, six and
/// eight, modulo 10; the eleventh is the sum of the first ten modulo 10.
pub(crate) fn tc_kimlik(raw: &str) -> bool {
    let d = digits_of(raw);
    if d.len() != 11 || d[0] == 0 {
        return false;
    }
    let odd = d[0] + d[2] + d[4] + d[6] + d[8];
    let even = d[1] + d[3] + d[5] + d[7];
    (odd * 7 + 10 * even - even) % 10 == d[9] && d[..10].iter().sum::<u32>() % 10 == d[10]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tc_kimlik_accepts_a_number_with_both_check_digits() {
        assert!(tc_kimlik("10000000146"));
    }

    #[test]
    fn tc_kimlik_rejects_wrong_check_digits_a_leading_zero_and_a_bad_length() {
        assert!(!tc_kimlik("10000000147"));
        assert!(!tc_kimlik("10000000156"));
        assert!(!tc_kimlik("00000000000"));
        assert!(!tc_kimlik("1000000014"));
    }
}
