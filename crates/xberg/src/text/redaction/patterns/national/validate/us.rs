//! United States identifier validators.

/// Individual Taxpayer Identification Number, per IRS Publication 1915: `9NN-GG-SSSS` where the
/// group `GG` is 50-65, 70-88, 90-92 or 94-99.
pub(crate) fn itin(raw: &str) -> bool {
    let b = raw.as_bytes();
    if b.len() != 11 || b[3] != b'-' || b[6] != b'-' || b[0] != b'9' {
        return false;
    }
    if !b
        .iter()
        .enumerate()
        .all(|(i, c)| i == 3 || i == 6 || c.is_ascii_digit())
    {
        return false;
    }
    let group = u32::from(b[4] - b'0') * 10 + u32::from(b[5] - b'0');
    matches!(group, 50..=65 | 70..=88 | 90..=92 | 94..=99)
}

/// Employer Identification Number, `NN-NNNNNNN`, whose prefix is one the IRS assigns: 01-06,
/// 10-16, 20-27, 30-48, 50-68, 71-77, 80-88, 90-95, 98 or 99.
pub(crate) fn ein(raw: &str) -> bool {
    let b = raw.as_bytes();
    if b.len() != 10 || b[2] != b'-' || !b.iter().enumerate().all(|(i, c)| i == 2 || c.is_ascii_digit()) {
        return false;
    }
    let prefix = u32::from(b[0] - b'0') * 10 + u32::from(b[1] - b'0');
    matches!(prefix, 1..=6 | 10..=16 | 20..=27 | 30..=48 | 50..=68 | 71..=77 | 80..=88 | 90..=95 | 98 | 99)
}

/// Passport book number: nine digits, or since 2021 a letter followed by eight digits. No check digit
/// is published, so a run of one repeated digit is the only structural rejection.
pub(crate) fn passport(raw: &str) -> bool {
    let b = raw.as_bytes();
    let digits = match b {
        [first, rest @ ..] if b.len() == 9 && first.is_ascii_uppercase() => rest,
        _ if b.len() == 9 => b,
        _ => return false,
    };
    digits.iter().all(u8::is_ascii_digit) && digits.windows(2).any(|pair| pair[0] != pair[1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn itin_accepts_every_valid_group_range_edge() {
        for group in ["50", "65", "70", "88", "90", "92", "94", "99"] {
            assert!(itin(&format!("912-{group}-1234")), "{group}");
        }
    }

    #[test]
    fn itin_rejects_unassigned_groups_wrong_lead_and_shape() {
        for group in ["49", "66", "69", "89", "93", "00"] {
            assert!(!itin(&format!("912-{group}-1234")), "{group}");
        }
        assert!(!itin("812-70-1234"));
        assert!(!itin("912701234"));
        assert!(!itin("912-70-123"));
    }

    #[test]
    fn ein_accepts_assigned_prefixes_and_rejects_the_rest() {
        for prefix in [
            "01", "06", "10", "16", "20", "27", "30", "48", "50", "68", "71", "77", "80", "88", "90", "95", "98", "99",
        ] {
            assert!(ein(&format!("{prefix}-1234567")), "{prefix}");
        }
        for prefix in [
            "00", "07", "09", "17", "19", "28", "29", "49", "69", "70", "78", "79", "89", "96", "97",
        ] {
            assert!(!ein(&format!("{prefix}-1234567")), "{prefix}");
        }
        assert!(!ein("12-345678"));
        assert!(!ein("121234567"));
    }

    #[test]
    fn passport_accepts_nine_digits_or_a_letter_and_eight_digits() {
        assert!(passport("123456789"));
        assert!(passport("A12345678"));
    }

    #[test]
    fn passport_rejects_repeated_digits_and_other_shapes() {
        assert!(!passport("111111111"));
        assert!(!passport("A11111111"));
        assert!(!passport("12345678"));
        assert!(!passport("AB1234567"));
        assert!(!passport("a12345678"));
    }
}
