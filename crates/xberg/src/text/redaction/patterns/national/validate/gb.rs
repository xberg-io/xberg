//! United Kingdom identifier validators.

use super::helpers_e1::{compact_digits, weighted_sum};

/// National Insurance number, per HMRC "National Insurance numbers" (NIM39110): two prefix letters,
/// six digits and a suffix letter `A`-`D`. The first prefix letter is not `D`, `F`, `I`, `Q`, `U` or
/// `V`, the second is not `D`, `F`, `I`, `O`, `Q`, `U` or `V`, and the prefixes `BG`, `GB`, `NK`,
/// `KN`, `TN`, `NT` and `ZZ` are not allocated. There is no check digit.
pub(crate) fn nino(raw: &str) -> bool {
    let bytes: Vec<u8> = raw.bytes().filter(|b| *b != b' ').collect();
    if bytes.len() != 9 {
        return false;
    }
    let (first, second) = (bytes[0], bytes[1]);
    if !first.is_ascii_uppercase() || !second.is_ascii_uppercase() {
        return false;
    }
    if b"DFIQUV".contains(&first) || b"DFIOQUV".contains(&second) {
        return false;
    }
    if [*b"BG", *b"GB", *b"NK", *b"KN", *b"TN", *b"NT", *b"ZZ"].contains(&[first, second]) {
        return false;
    }
    bytes[2..8].iter().all(u8::is_ascii_digit) && (b'A'..=b'D').contains(&bytes[8])
}

/// NHS number, per the NHS Data Dictionary: ten digits, the first nine weighted 10 down to 2; the
/// check digit is 11 minus the sum modulo 11, where 11 stands for 0 and 10 is never issued.
pub(crate) fn nhs_number(raw: &str) -> bool {
    let Some(digits) = compact_digits(raw) else {
        return false;
    };
    if digits.len() != 10 {
        return false;
    }
    let weights = [10, 9, 8, 7, 6, 5, 4, 3, 2];
    match 11 - weighted_sum(&digits[..9], &weights) % 11 {
        11 => digits[9] == 0,
        10 => false,
        check => digits[9] == check,
    }
}

/// Unique Taxpayer Reference: ten digits, written `12345 67890`. HMRC's check digit rule is not
/// published as a specification, so only the shape is validated.
pub(crate) fn utr(raw: &str) -> bool {
    compact_digits(raw).is_some_and(|digits| digits.len() == 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nino_accepts_allocated_prefixes_with_or_without_spaces() {
        assert!(nino("AB123456C"));
        assert!(nino("AB 12 34 56 C"));
        assert!(nino("JG103759A"));
    }

    #[test]
    fn nino_rejects_unallocated_prefixes_suffixes_and_lengths() {
        assert!(!nino("BG123456C"));
        assert!(!nino("QQ123456C"));
        assert!(!nino("DA123456C"));
        assert!(!nino("AO123456C"));
        assert!(!nino("AB123456E"));
        assert!(!nino("AB12345C"));
        assert!(!nino("ab123456c"));
    }

    #[test]
    fn nhs_number_accepts_the_published_example() {
        assert!(nhs_number("9434765919"));
        assert!(nhs_number("943 476 5919"));
    }

    #[test]
    fn nhs_number_rejects_a_wrong_check_digit_and_a_remainder_of_ten() {
        assert!(!nhs_number("9434765910"));
        assert!(!nhs_number("943476591"));
        // A body whose weighted sum is 1 modulo 11 would need the check digit 10, which is never issued.
        assert!(!nhs_number("0000000060"));
        assert!(nhs_number("0000000019"));
    }

    #[test]
    fn utr_requires_ten_digits() {
        assert!(utr("12345 67890"));
        assert!(!utr("12345 6789"));
        assert!(!utr("12345 6789A"));
    }
}
