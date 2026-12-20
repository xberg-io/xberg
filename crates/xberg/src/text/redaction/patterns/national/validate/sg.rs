//! Singaporean identifier validators.

use super::helpers_e3::weighted_sum;

/// NRIC and FIN, per the Immigration and Checkpoints Authority: a prefix `S`, `T`, `F` or `G`,
/// seven digits and a check letter. The digits weighted 2,7,6,5,4,3,2 are summed, `T` and `G`
/// add 4, and the remainder modulo 11 indexes `JZIHGFEDCBA` for `S`/`T` and `XWUTRQPNMLK` for
/// `F`/`G`. The `M` prefix introduced in 2022 is not detected.
pub(crate) fn nric(raw: &str) -> bool {
    let b = raw.as_bytes();
    if b.len() != 9 || !b[1..8].iter().all(u8::is_ascii_digit) {
        return false;
    }
    let (offset, table): (u32, &[u8; 11]) = match b[0] {
        b'S' => (0, b"JZIHGFEDCBA"),
        b'T' => (4, b"JZIHGFEDCBA"),
        b'F' => (0, b"XWUTRQPNMLK"),
        b'G' => (4, b"XWUTRQPNMLK"),
        _ => return false,
    };
    let digits: Vec<u32> = b[1..8].iter().map(|d| u32::from(d - b'0')).collect();
    let sum = weighted_sum(&digits, &[2, 7, 6, 5, 4, 3, 2]) + offset;
    table[(sum % 11) as usize] == b[8]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nric_accepts_each_prefix_with_its_computed_check_letter() {
        assert!(nric("S1234567D"));
        assert!(nric("T1234567J"));
        assert!(nric("F1234567N"));
        assert!(nric("G1234567X"));
    }

    #[test]
    fn nric_rejects_a_wrong_letter_prefix_or_length() {
        assert!(!nric("S1234567E"));
        assert!(!nric("T1234567D"));
        assert!(!nric("M1234567D"));
        assert!(!nric("S123456D"));
        assert!(!nric("s1234567d"));
    }
}
