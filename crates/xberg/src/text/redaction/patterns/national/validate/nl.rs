//! Dutch identifier validators.

/// Burgerservicenummer, nine digits, per the Belastingdienst description of the 11-proef: the first
/// eight digits weighted 9, 8, 7, 6, 5, 4, 3, 2 leave a remainder modulo 11 equal to the last digit.
/// Equivalently the ninth digit carries weight -1 and the sum is divisible by 11. A number of zeros
/// passes the sum and is not a number.
pub(crate) fn bsn(raw: &str) -> bool {
    const WEIGHTS: [i32; 9] = [9, 8, 7, 6, 5, 4, 3, 2, -1];
    let digits: Vec<i32> = raw.chars().filter_map(|c| c.to_digit(10)).map(|d| d as i32).collect();
    if digits.len() != 9 || raw.len() != 9 || digits.iter().all(|&d| d == 0) {
        return false;
    }
    digits.iter().zip(WEIGHTS).map(|(d, w)| d * w).sum::<i32>() % 11 == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bsn_matches_the_published_examples() {
        assert!(bsn("129598938"));
        assert!(bsn("999991425"));
    }

    #[test]
    fn bsn_rejects_a_wrong_last_digit_a_swap_and_zeros() {
        assert!(!bsn("129598939"));
        assert!(!bsn("125998938"));
        assert!(!bsn("000000000"));
        assert!(!bsn("12959893"));
        assert!(!bsn("1295989380"));
    }
}
