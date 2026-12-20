//! Cypriot identifier validators.

/// Values of the digits `0`-`9` in the odd positions (first, third, ...), per the Department of
/// Taxation's TIC specification.
const ODD_VALUES: [u32; 10] = [1, 0, 5, 7, 9, 13, 15, 17, 19, 21];

/// Control letter of the eight digits `body`: the digits in odd positions are replaced through
/// [`ODD_VALUES`], the others keep their value, and the sum modulo 26 is the alphabet position.
pub(crate) fn control_letter(body: &[u8]) -> Option<u8> {
    if body.len() != 8 || !body.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let sum: u32 = body
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let digit = u32::from(b - b'0');
            if i % 2 == 0 { ODD_VALUES[digit as usize] } else { digit }
        })
        .sum();
    Some(b'A' + (sum % 26) as u8)
}

/// Tax identification code (TIC), per the Department of Taxation: eight digits and a control letter.
/// The first two digits are never 12.
pub(crate) fn tax_id(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() == 9 && &bytes[..2] != b"12" && control_letter(&bytes[..8]) == Some(bytes[8])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tax_id_accepts_a_correct_control_letter() {
        assert!(tax_id("00532445O"));
        assert!(tax_id("10259033P"));
        assert!(tax_id("30123456N"));
    }

    #[test]
    fn tax_id_rejects_a_wrong_letter_a_reserved_prefix_and_a_wrong_shape() {
        assert!(!tax_id("00532445P"));
        assert!(!tax_id("0053244O"));
        assert!(!tax_id("0053244A5"));
        let reserved = control_letter(b"12345678").map(char::from).expect("eight digits");
        assert!(!tax_id(&format!("12345678{reserved}")));
    }
}
