//! Chinese identifier validators.

use super::checksum::digits_of;
use super::helpers_e3::{two_digits, valid_date, weighted_sum};

const ID_WEIGHTS: [u32; 17] = [7, 9, 10, 5, 8, 4, 2, 1, 6, 3, 7, 9, 10, 5, 8, 4, 2];
const ID_CHECK: &[u8; 11] = b"10X98765432";

/// Resident identity card number, per GB 11643-1999 (ISO 7064 MOD 11-2): a six-digit region code,
/// the birth date `YYYYMMDD`, a three-digit sequence number and a check character, the 17 digits
/// weighted 7,9,10,5,8,4,2,1,6,3,7,9,10,5,8,4,2 and reduced modulo 11 to `10X98765432`.
pub(crate) fn resident_id(raw: &str) -> bool {
    let b = raw.as_bytes();
    if b.len() != 18 || !b[..17].iter().all(u8::is_ascii_digit) {
        return false;
    }
    let year = two_digits(&b[6..8]) * 100 + two_digits(&b[8..10]);
    if !valid_date(year, two_digits(&b[10..12]), two_digits(&b[12..14])) || b[0] == b'0' {
        return false;
    }
    let digits = digits_of(&raw[..17]);
    ID_CHECK[(weighted_sum(&digits, &ID_WEIGHTS) % 11) as usize] == b[17].to_ascii_uppercase()
}

/// Characters of a unified social credit code, without `I`, `O`, `S`, `V` and `Z`.
const USCC_ALPHABET: &[u8; 31] = b"0123456789ABCDEFGHJKLMNPQRTUWXY";
const USCC_WEIGHTS: [u32; 17] = [1, 3, 9, 27, 19, 26, 16, 17, 20, 29, 25, 13, 8, 24, 10, 30, 28];

/// Unified social credit code, per GB 32100-2015: 18 characters of [`USCC_ALPHABET`], a register
/// code, an organisation type code, a six-digit administrative region code, a nine-character
/// organisation code and a check character equal to `31 - (sum % 31)` (0 when 31) over the first
/// 17 character values weighted by powers of three modulo 31. A code with no letter is rejected:
/// the check alone passes about one all-digit string in thirty-one.
pub(crate) fn uscc(raw: &str) -> bool {
    let b = raw.as_bytes();
    if b.len() != 18 || !b[2..8].iter().all(u8::is_ascii_digit) || !b.iter().any(u8::is_ascii_alphabetic) {
        return false;
    }
    let mut values = [0u32; 17];
    for (value, &c) in values.iter_mut().zip(&b[..17]) {
        match USCC_ALPHABET.iter().position(|&a| a == c) {
            Some(index) => *value = index as u32,
            None => return false,
        }
    }
    let check = (31 - weighted_sum(&values, &USCC_WEIGHTS) % 31) % 31;
    USCC_ALPHABET[check as usize] == b[17]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resident_id_accepts_the_standard_example_with_an_x_check() {
        assert!(resident_id("11010519491231002X"));
        assert!(resident_id("11010519491231002x"));
    }

    #[test]
    fn resident_id_rejects_a_wrong_check_a_bad_date_and_a_bad_length() {
        assert!(!resident_id("110105194912310021"));
        assert!(!resident_id("11010519491331002X"));
        assert!(!resident_id("11010519490231002X"));
        assert!(!resident_id("11010519491231002"));
        assert!(!resident_id("0101051949123100 2"));
    }

    #[test]
    fn uscc_accepts_a_code_with_a_valid_check_character() {
        assert!(uscc("91350100M000100Y43"));
    }

    #[test]
    fn uscc_rejects_a_wrong_check_a_forbidden_letter_and_a_non_numeric_region() {
        assert!(!uscc("91350100M000100Y44"));
        assert!(!uscc("91350100M000100Z43"));
        assert!(!uscc("91A50100M000100Y43"));
        assert!(!uscc("91350100M000100Y4"));
        assert!(!uscc("913501001234567800"));
    }
}
