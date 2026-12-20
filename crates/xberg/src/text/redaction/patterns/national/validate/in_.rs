//! Indian identifier validators.

use super::checksum::digits_of;
use super::helpers_e3::verhoeff_valid;

/// Aadhaar number, per UIDAI: twelve digits, the first 2-9, the last a Verhoeff check digit.
pub(crate) fn aadhaar(raw: &str) -> bool {
    let digits = digits_of(raw);
    digits.len() == 12 && digits[0] >= 2 && verhoeff_valid(&digits)
}

/// Permanent Account Number, per the Income Tax Department: five letters, four digits and a
/// letter; the fourth letter is the holder type (`A` association, `B` body of individuals, `C`
/// company, `F` firm, `G` government, `H` Hindu undivided family, `J` artificial juridical
/// person, `L` local authority, `P` individual, `T` trust). The last letter is a check character
/// whose algorithm is not published, so it is not verified.
pub(crate) fn pan(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() == 10
        && b[..5].iter().all(u8::is_ascii_uppercase)
        && b"ABCFGHLJPT".contains(&b[3])
        && b[5..9].iter().all(u8::is_ascii_digit)
        && b[9].is_ascii_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aadhaar_checks_verhoeff_and_the_first_digit() {
        assert!(aadhaar("2000 0000 0009"));
        assert!(aadhaar("200000000009"));
        assert!(!aadhaar("2000 0000 0008"));
        assert!(!aadhaar("2000 0000 000"));
    }

    #[test]
    fn aadhaar_rejects_a_leading_zero_or_one_even_with_a_valid_check() {
        // 0 and 1 are never issued as the first digit. ~keep
        let mut digits = vec![1u32, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let check = (0..10)
            .find(|c| {
                let mut all = digits.clone();
                all.push(*c);
                verhoeff_valid(&all)
            })
            .expect("one check digit completes the number");
        digits.push(check);
        let text: String = digits.iter().map(|d| char::from(b'0' + *d as u8)).collect();
        assert!(!aadhaar(&text));
    }

    #[test]
    fn pan_checks_structure_and_the_holder_type_letter() {
        assert!(pan("ABCPD1234E"));
        assert!(pan("AAACB1234F"));
        assert!(!pan("ABCXD1234E"));
        assert!(!pan("ABCPD12345"));
        assert!(!pan("ABCPD1234"));
        assert!(!pan("abcpd1234e"));
    }
}
