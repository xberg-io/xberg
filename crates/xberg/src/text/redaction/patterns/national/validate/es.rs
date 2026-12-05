//! Spanish identifier validators.

const CONTROL_LETTERS: &[u8; 23] = b"TRWAGMYFPDXBNJZSQVHLCKE";

/// Control letter of an eight-digit number, per the Ministerio del Interior "Cálculo del dígito de
/// control del NIF/NIE": the remainder of the number divided by 23 indexes `TRWAGMYFPDXBNJZSQVHLCKE`.
fn control_letter(number: u32) -> u8 {
    CONTROL_LETTERS[(number % 23) as usize]
}

/// `raw` without the single space or hyphen allowed before the control letter and after the NIE prefix.
fn compact(raw: &str) -> Vec<u8> {
    raw.bytes().filter(|b| *b != b' ' && *b != b'-').collect()
}

fn seven_digits(bytes: &[u8]) -> Option<u32> {
    bytes.iter().try_fold(0u32, |acc, b| match b {
        b'0'..=b'9' => Some(acc * 10 + u32::from(b - b'0')),
        _ => None,
    })
}

/// DNI: eight digits and the control letter.
pub(crate) fn dni(raw: &str) -> bool {
    let bytes = compact(raw);
    if bytes.len() != 9 {
        return false;
    }
    let (digits, letter) = bytes.split_at(8);
    let Some(number) = seven_digits(digits) else {
        return false;
    };
    letter[0] == control_letter(number)
}

/// NIE: `X`, `Y` or `Z`, seven digits and the control letter. The prefix stands for `0`, `1` or `2`
/// in front of the seven digits, and the DNI algorithm applies.
pub(crate) fn nie(raw: &str) -> bool {
    let bytes = compact(raw);
    if bytes.len() != 9 {
        return false;
    }
    let prefix = match bytes[0] {
        b'X' => 0,
        b'Y' => 1,
        b'Z' => 2,
        _ => return false,
    };
    let Some(serial) = seven_digits(&bytes[1..8]) else {
        return false;
    };
    bytes[8] == control_letter(prefix * 10_000_000 + serial)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dni_matches_the_ministry_example() {
        assert!(dni("12345678Z"));
        assert!(dni("12345678-Z"));
        assert!(dni("00000000T"));
        assert!(!dni("12345678A"));
        assert!(!dni("1234567Z"));
        assert!(!dni("12345678z"));
    }

    #[test]
    fn nie_replaces_the_prefix_by_a_digit() {
        assert!(nie("X1234567L"));
        assert!(nie("Y1234567X"));
        assert!(nie("Z1234567R"));
        assert!(!nie("X1234567R"));
        assert!(!nie("A1234567L"));
        assert!(!nie("X123456L"));
    }
}
