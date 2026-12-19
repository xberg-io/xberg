//! Australian identifier validators.

use super::checksum::digits_of;
use super::helpers_e3::weighted_sum;

/// Tax file number, per the Australian Taxation Office: nine digits whose weighted sum with
/// weights 1,4,3,7,5,8,6,9,10 is divisible by 11.
pub(crate) fn tfn(raw: &str) -> bool {
    let digits = digits_of(raw);
    digits.len() == 9 && weighted_sum(&digits, &[1, 4, 3, 7, 5, 8, 6, 9, 10]).is_multiple_of(11)
}

/// Australian Business Number, per the Australian Business Register: eleven digits; after
/// subtracting 1 from the first, the sum weighted 10,1,3,5,7,9,11,13,15,17,19 is divisible by 89.
pub(crate) fn abn(raw: &str) -> bool {
    let mut digits = digits_of(raw);
    if digits.len() != 11 || digits[0] == 0 {
        return false;
    }
    digits[0] -= 1;
    weighted_sum(&digits, &[10, 1, 3, 5, 7, 9, 11, 13, 15, 17, 19]).is_multiple_of(89)
}

/// Medicare card number, per Services Australia: a first digit 2-6, seven more digits, a check
/// digit (the first eight digits weighted 1,3,7,9,1,3,7,9, modulo 10), an issue number 1-9 and an
/// optional individual reference number 1-9.
pub(crate) fn medicare(raw: &str) -> bool {
    let digits = digits_of(raw);
    if !(10..=11).contains(&digits.len()) || !(2..=6).contains(&digits[0]) {
        return false;
    }
    weighted_sum(&digits[..8], &[1, 3, 7, 9, 1, 3, 7, 9]) % 10 == digits[8] && digits[9..].iter().all(|&d| d != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tfn_accepts_the_ato_example_and_rejects_a_changed_digit() {
        assert!(tfn("123 456 782"));
        assert!(tfn("123456782"));
        assert!(!tfn("123 456 783"));
        assert!(!tfn("12345678"));
    }

    #[test]
    fn abn_accepts_the_abr_example_and_rejects_changes() {
        assert!(abn("51 824 753 556"));
        assert!(!abn("51 824 753 557"));
        assert!(!abn("01 824 753 556"));
        assert!(!abn("51 824 753 55"));
    }

    #[test]
    fn medicare_checks_the_check_digit_issue_number_and_first_digit() {
        assert!(medicare("2123 45670 1"));
        assert!(medicare("2123456701 2"));
        assert!(!medicare("2123 45671 1"));
        assert!(!medicare("2123 45670 0"));
        assert!(!medicare("1123 45670 1"));
        assert!(!medicare("2123 45670"));
    }
}
