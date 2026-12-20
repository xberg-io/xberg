//! Irish identifier validators.

use super::helpers_e1::weighted_sum;

const CHECK_LETTERS: &[u8; 23] = b"WABCDEFGHIJKLMNOPQRSTUV";

/// PPS number (Personal Public Service number), per the Department of Social Protection and Revenue
/// "Format of the PPS number / VAT number": seven digits and a check letter, optionally followed by
/// a second letter for numbers issued to several persons. The digits are weighted 8 down to 2, the
/// second letter adds its alphabet position times 9, and the sum modulo 23 indexes `WABC...UV`.
pub(crate) fn pps(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if !(8..=9).contains(&bytes.len()) || !bytes[..7].iter().all(u8::is_ascii_digit) {
        return false;
    }
    if !bytes[7..].iter().all(u8::is_ascii_uppercase) {
        return false;
    }
    let digits: Vec<u32> = bytes[..7].iter().map(|b| u32::from(b - b'0')).collect();
    let mut sum = weighted_sum(&digits, &[8, 7, 6, 5, 4, 3, 2]);
    if let Some(second) = bytes.get(8) {
        sum += 9 * (u32::from(second - b'A') + 1);
    }
    bytes[7] == CHECK_LETTERS[(sum % 23) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pps_accepts_a_check_letter_and_a_second_letter() {
        assert!(pps("6433435F"));
        assert!(pps("1234567T"));
        assert!(pps("1234567FA"));
        assert!(pps("1234567TW"));
    }

    #[test]
    fn pps_rejects_a_wrong_letter_a_wrong_second_letter_and_a_wrong_shape() {
        assert!(!pps("6433435G"));
        assert!(!pps("1234567FB"));
        assert!(!pps("6433435f"));
        assert!(!pps("643343F"));
        assert!(!pps("6433435FAA"));
    }
}
