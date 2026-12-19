//! Portuguese identifier validators.

use super::helpers_e1::{compact_digits, weighted_sum};

/// NIF (número de identificação fiscal), per the Autoridade Tributária e Aduaneira: nine digits, the
/// first eight weighted 9 down to 2; the check digit is 11 minus the sum modulo 11, with 10 and 11
/// read as 0. The first digits allocated are 1-3 (persons), 45, 5, 6, 70-72, 74, 75, 77-79, 8, 90, 91,
/// 98 and 99.
pub(crate) fn nif(raw: &str) -> bool {
    let Some(digits) = compact_digits(raw) else {
        return false;
    };
    if digits.len() != 9 {
        return false;
    }
    let prefix = digits[0] * 10 + digits[1];
    let allocated = match digits[0] {
        1..=3 | 5 | 6 | 8 => true,
        4 => prefix == 45,
        7 => matches!(prefix, 70..=72 | 74 | 75 | 77..=79),
        9 => matches!(prefix, 90 | 91 | 98 | 99),
        _ => false,
    };
    if !allocated {
        return false;
    }
    let weights = [9, 8, 7, 6, 5, 4, 3, 2];
    let check = match 11 - weighted_sum(&digits[..8], &weights) % 11 {
        10 | 11 => 0,
        check => check,
    };
    digits[8] == check
}

/// NISS (número de identificação da segurança social): eleven digits starting with 1 (persons) or
/// 2 (entities). The Segurança Social does not publish its check digit rule, so only the shape is
/// validated.
pub(crate) fn niss(raw: &str) -> bool {
    compact_digits(raw).is_some_and(|digits| digits.len() == 11 && matches!(digits[0], 1 | 2))
}

/// Cartão de Cidadão document number `NNNNNNNN C XX N`: the eight-digit civil identification
/// number, its check digit, two letters or digits of the document version and a final check digit.
/// The check digits' rule is not published as a specification, so only the shape is validated; the
/// version pair must hold a letter, which excludes a plain twelve-digit run.
pub(crate) fn citizen_card(raw: &str) -> bool {
    let bytes: Vec<u8> = raw.bytes().filter(|b| *b != b' ').collect();
    bytes.len() == 12
        && bytes[..9].iter().all(u8::is_ascii_digit)
        && bytes[9..11]
            .iter()
            .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
        && bytes[9..11].iter().any(u8::is_ascii_uppercase)
        && bytes[11].is_ascii_digit()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nif_accepts_numbers_with_a_correct_check_digit() {
        assert!(nif("123456789"));
        assert!(nif("123 456 789"));
        assert!(nif("501234560"));
        assert!(nif("501964843"));
    }

    #[test]
    fn nif_rejects_a_wrong_check_digit_an_unallocated_prefix_and_a_wrong_length() {
        assert!(!nif("123456788"));
        assert!(!nif("501964842"));
        assert!(!nif("12345678"));
        assert!(!nif("423456781"));
        assert!(!nif("013456789"));
    }

    #[test]
    fn niss_requires_eleven_digits_starting_with_one_or_two() {
        assert!(niss("12345678901"));
        assert!(niss("22345678901"));
        assert!(!niss("32345678901"));
        assert!(!niss("1234567890"));
    }

    #[test]
    fn citizen_card_has_a_fixed_layout() {
        assert!(citizen_card("12345678 9 ZZ4"));
        assert!(citizen_card("123456789ZZ4"));
        assert!(citizen_card("1234567890A4"));
        assert!(!citizen_card("123456789014"));
        assert!(!citizen_card("12345678 9 zz4"));
        assert!(!citizen_card("12345678 9 ZZ"));
    }
}
