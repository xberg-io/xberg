//! Taiwanese identifier validators.

use super::helpers_e3::weighted_sum;

/// Two-digit value of the leading letter. The ministry numbers `I`, `O` and `W` out of
/// alphabetical order: `W` is 32 after `Y`, then `I` is 34 and `O` is 35.
fn letter_value(letter: u8) -> Option<u32> {
    const VALUES: &[u8; 26] = b"ABCDEFGHJKLMNPQRSTUVXYWZIO";
    let index = VALUES.iter().position(|&l| l == letter)?;
    Some(index as u32 + 10)
}

/// National identification card and resident certificate number, per the Ministry of the
/// Interior: a letter for the registering office, a digit 1 or 2 for sex (8 or 9 on the resident
/// certificate) and eight digits ending in a check digit. The letter becomes a two-digit value
/// (`A` = 10 ... `Z` = 33, in the ministry's order); the first of the two counts once, the second
/// nine times, the digits 8 down to 1 and the check digit once, and the sum is divisible by 10.
pub(crate) fn national_id(raw: &str) -> bool {
    let b = raw.as_bytes();
    if b.len() != 10 || !b[1..].iter().all(u8::is_ascii_digit) || !matches!(b[1], b'1' | b'2' | b'8' | b'9') {
        return false;
    }
    let Some(value) = letter_value(b[0]) else {
        return false;
    };
    let digits: Vec<u32> = b[1..].iter().map(|d| u32::from(d - b'0')).collect();
    (value / 10 + (value % 10) * 9 + weighted_sum(&digits, &[8, 7, 6, 5, 4, 3, 2, 1, 1])).is_multiple_of(10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn national_id_accepts_the_commonly_published_example() {
        assert!(national_id("A123456789"));
        assert!(national_id("A223456781"));
    }

    #[test]
    fn national_id_rejects_a_wrong_check_sex_digit_or_letter() {
        assert!(!national_id("A123456788"));
        assert!(!national_id("A323456789"));
        assert!(!national_id("a123456789"));
        assert!(!national_id("A12345678"));
    }

    #[test]
    fn letter_values_follow_the_ministry_order() {
        assert_eq!(letter_value(b'A'), Some(10));
        assert_eq!(letter_value(b'H'), Some(17));
        assert_eq!(letter_value(b'I'), Some(34));
        assert_eq!(letter_value(b'O'), Some(35));
        assert_eq!(letter_value(b'W'), Some(32));
        assert_eq!(letter_value(b'Z'), Some(33));
        assert_eq!(letter_value(b'1'), None);
    }
}
