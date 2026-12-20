//! Chilean identifier validators.

/// Rol Único Tributario (RUT, equal to the RUN of a person), per the SII: a body of seven or eight
/// digits, optionally grouped with dots, a hyphen and a modulo-11 check character. The body digits
/// are weighted 2 to 7 from the right, repeating; `11 - S mod 11` gives the check, `11` becoming `0`
/// and `10` becoming `K`.
pub(crate) fn rut(raw: &str) -> bool {
    let Some((body, check)) = raw.split_once('-') else {
        return false;
    };
    let body: String = body.chars().filter(|&c| c != '.').collect();
    if !(7..=8).contains(&body.len()) || !body.bytes().all(|b| b.is_ascii_digit()) || body.starts_with('0') {
        return false;
    }
    let sum: u32 = body
        .bytes()
        .rev()
        .enumerate()
        .map(|(i, b)| u32::from(b - b'0') * (2 + (i as u32 % 6)))
        .sum();
    let expected = match 11 - sum % 11 {
        11 => '0',
        10 => 'K',
        n => char::from(b'0' + n as u8),
    };
    check.chars().eq([expected]) || check.chars().eq([expected.to_ascii_lowercase()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rut_accepts_computed_numbers_in_both_spellings() {
        assert!(rut("12.345.678-5"));
        assert!(rut("12345678-5"));
        assert!(rut("7.654.321-6"));
        assert!(rut("76.086.428-5"));
    }

    #[test]
    fn rut_accepts_k_in_either_case() {
        // 14.000.006 sums to remainder 1, so the check character is K. ~keep
        assert!(rut("14.000.006-K"));
        assert!(rut("14000006-k"));
    }

    #[test]
    fn rut_rejects_a_wrong_check_character_length_and_shape() {
        assert!(!rut("12.345.678-4"));
        assert!(!rut("12.345.678"));
        assert!(!rut("123456-5"));
        assert!(!rut("123456789-5"));
        assert!(!rut("02345678-5"));
        assert!(!rut("12.345.67a-5"));
    }
}
