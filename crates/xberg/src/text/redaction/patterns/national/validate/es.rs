//! Spanish identifier validators.

use super::checksum::cross_sum;

const CONTROL_LETTERS: &[u8; 23] = b"TRWAGMYFPDXBNJZSQVHLCKE";

/// Control letter of an eight-digit number, per the Ministerio del Interior "Cálculo del dígito de
/// control del NIF/NIE": the remainder of the number divided by 23 indexes `TRWAGMYFPDXBNJZSQVHLCKE`.
fn control_letter(number: u32) -> u8 {
    CONTROL_LETTERS[(number % 23) as usize]
}

/// `raw` without the single space or hyphen allowed before the control character and after a leading letter.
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

/// NIF of a legal person or entity without legal personality (formerly CIF), per Orden EHA/451/2008
/// art. 2-5 and the AEAT description of its composition: a letter for the legal form (`A`-`H`, `J`,
/// `P`-`S`, `U`, `V`), a foreign entity (`N`) or a permanent establishment (`W`), seven digits and a
/// control character. The control is a digit for Spanish entities (`A`-`H`, `J`, `U`, `V`) and a letter
/// from `A`-`J` for the rest.
///
/// Its value is computed over the seven digits: those in the second, fourth and sixth positions are
/// added; those in the first, third, fifth and seventh are doubled and the digits of each product
/// added; the control value is 10 minus the units digit of the total, `0` when that is `10`. A letter
/// control spells the value as `JABCDEFGHI` (`J` for `0`, `A` for `1`). The order does not set out
/// this computation; it reproduces the control characters of entity NIFs that Spanish public bodies
/// publish for themselves and their suppliers.
pub(crate) fn cif(raw: &str) -> bool {
    let bytes = compact(raw);
    if bytes.len() != 9 {
        return false;
    }
    let letter_control = match bytes[0] {
        b'A'..=b'H' | b'J' | b'U' | b'V' => false,
        b'N' | b'P' | b'Q' | b'R' | b'S' | b'W' => true,
        _ => return false,
    };
    let mut total = 0;
    for (i, b) in bytes[1..8].iter().enumerate() {
        if !b.is_ascii_digit() {
            return false;
        }
        let digit = u32::from(b - b'0');
        total += if i % 2 == 0 { cross_sum(2 * digit) } else { digit };
    }
    let value = (10 - total % 10) % 10;
    let expected = if letter_control {
        b"JABCDEFGHI"[value as usize]
    } else {
        b'0' + value as u8
    };
    bytes[8] == expected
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

    #[test]
    fn cif_takes_a_digit_control_for_spanish_companies() {
        // Doubled 1, 3, 5, 7 give 2 + 6 + 1 + 5 = 14, plus 2 + 4 + 6 = 26, and 10 - 6 = 4. ~keep
        assert!(cif("B12345674"));
        assert!(cif("A31415920"));
        assert!(cif("J2850019-7"));
        assert!(!cif("B12345675"));
        assert!(!cif("B1234567D"));
    }

    #[test]
    fn cif_takes_a_letter_control_for_public_bodies_and_foreign_entities() {
        assert!(cif("Q2850019G"));
        assert!(cif("P5000000I"));
        assert!(cif("S3141592J"));
        assert!(cif("N1234567D"));
        assert!(!cif("Q28500197"));
        assert!(!cif("Q2850019H"));
    }

    #[test]
    fn cif_rejects_unassigned_letters_and_wrong_lengths() {
        assert!(!cif("I12345674"));
        assert!(!cif("K12345674"));
        assert!(!cif("X1234567D"));
        assert!(!cif("B1234567"));
        assert!(!cif("B123456744"));
    }
}
