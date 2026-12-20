//! Hong Kong identifier validators.

/// Hong Kong identity card number, per the Immigration Department: one or two letters, six digits
/// and a check character in optional parentheses. Letters count 10-35 (`A` = 10); a single letter
/// is preceded by a blank counted as 36. The letters and digits are weighted 9 down to 2, summed
/// and the check is `(11 - sum % 11) % 11`, with 10 written `A`.
pub(crate) fn hkid(raw: &str) -> bool {
    let compact: Vec<u8> = raw.bytes().filter(|&b| b != b'(' && b != b')').collect();
    let letters = compact.iter().take_while(|b| b.is_ascii_uppercase()).count();
    if !(1..=2).contains(&letters) || compact.len() != letters + 7 {
        return false;
    }
    let (body, check) = compact.split_at(letters + 6);
    let mut values: Vec<u32> = Vec::with_capacity(8);
    if letters == 1 {
        values.push(36);
    }
    for (i, &b) in body.iter().enumerate() {
        match b {
            b'A'..=b'Z' if i < letters => values.push(u32::from(b - b'A') + 10),
            b'0'..=b'9' if i >= letters => values.push(u32::from(b - b'0')),
            _ => return false,
        }
    }
    let sum: u32 = values.iter().zip((2..=9).rev()).map(|(v, w)| v * w).sum();
    let expected = match (11 - sum % 11) % 11 {
        10 => b'A',
        digit => b'0' + digit as u8,
    };
    check[0] == expected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hkid_accepts_one_and_two_letter_numbers_with_or_without_parentheses() {
        assert!(hkid("A123456(3)"));
        assert!(hkid("A1234563"));
        assert!(hkid("AB123456(9)"));
    }

    #[test]
    fn hkid_writes_a_check_of_ten_as_a_letter() {
        assert!(hkid("A123458(A)"));
        assert!(!hkid("A123458(0)"));
    }

    #[test]
    fn hkid_rejects_a_wrong_check_and_a_wrong_shape() {
        assert!(!hkid("A123456(4)"));
        assert!(!hkid("A12345(3)"));
        assert!(!hkid("ABC123456(3)"));
        assert!(!hkid("A12B456(3)"));
    }
}
