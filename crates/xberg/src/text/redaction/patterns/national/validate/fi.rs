//! Finnish identifier validators.

use super::days_in_month;

/// Control characters by the remainder modulo 31.
const CONTROL_CHARACTERS: &[u8; 31] = b"0123456789ABCDEFHJKLMNPRSTUVWXY";

/// Henkilötunnus, per the Digital and Population Data Services Agency (DVV): `ddmmyy`, a century
/// separator (`+` for the 1800s, `-` or `U`-`Y` for the 1900s, `A`-`F` for the 2000s), an individual
/// number from 002 to 899 and a control character. The control character is the nine digits of date
/// and individual number modulo 31, looked up in `0123456789ABCDEFHJKLMNPRSTUVWXY`. The date must
/// exist in that century.
pub(crate) fn personal_identity_code(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() != 11 || !bytes[..6].iter().chain(&bytes[7..10]).all(u8::is_ascii_digit) {
        return false;
    }
    let number = |at: std::ops::Range<usize>| bytes[at].iter().fold(0, |n, b| n * 10 + u32::from(b - b'0'));
    let century = match bytes[6] {
        b'+' => 1800,
        b'-' | b'U'..=b'Y' => 1900,
        b'A'..=b'F' => 2000,
        _ => return false,
    };
    let (day, month, year, individual) = (number(0..2), number(2..4), century + number(4..6), number(7..10));
    let nine_digits = number(0..6) * 1000 + individual;
    (1..=12).contains(&month)
        && (1..=days_in_month(year, month)).contains(&day)
        && (2..=899).contains(&individual)
        && bytes[10] == CONTROL_CHARACTERS[(nine_digits % 31) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_identity_code_accepts_the_agency_example_and_every_century_separator() {
        assert!(personal_identity_code("131052-308T"));
        for separator in "+-UVWXYABCDEF".chars() {
            assert!(personal_identity_code(&format!("131052{separator}308T")), "{separator}");
        }
        assert!(personal_identity_code("290204A002D"));
    }

    #[test]
    fn personal_identity_code_rejects_a_wrong_control_character_separator_or_length() {
        assert!(!personal_identity_code("131052-308U"));
        assert!(!personal_identity_code("131052G308T"));
        assert!(!personal_identity_code("131052-308"));
        assert!(!personal_identity_code("13105X-308T"));
    }

    #[test]
    fn personal_identity_code_rejects_impossible_dates_and_reserved_numbers() {
        // 29 February 1900, 31 April, individual numbers 001 and 900. ~keep
        assert!(!personal_identity_code("290200-002C"));
        assert!(personal_identity_code("290200A002C"));
        assert!(!personal_identity_code("310499-123R"));
        assert!(!personal_identity_code("010100-001F"));
        assert!(!personal_identity_code("010100-900F"));
    }
}
