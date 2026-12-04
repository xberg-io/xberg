//! Check-digit algorithms shared by the national identifier validators.

/// Decimal digits of `raw`, skipping every other character.
pub(crate) fn digits_of(raw: &str) -> Vec<u32> {
    raw.chars().filter_map(|c| c.to_digit(10)).collect()
}

/// Sum of the decimal digits of a product below 100.
pub(crate) fn cross_sum(n: u32) -> u32 {
    n / 10 + n % 10
}

/// Position of an uppercase ASCII letter in the alphabet (`A` = 1).
pub(crate) fn letter_position(c: char) -> Option<u32> {
    c.is_ascii_uppercase().then(|| u32::from(c as u8 - b'A') + 1)
}

/// ISO/IEC 7064:2003, MOD 11,10 hybrid system: the check digit for `body`.
pub(crate) fn iso7064_mod_11_10(body: &[u32]) -> u32 {
    let mut product = 10;
    for &digit in body {
        let mut sum = (digit + product) % 10;
        if sum == 0 {
            sum = 10;
        }
        product = (sum * 2) % 11;
    }
    match 11 - product {
        10 => 0,
        check => check,
    }
}

/// ICAO Doc 9303 Part 3, section 4.9: the 7-3-1 check digit over `field`,
/// where digits keep their value, `A`-`Z` count 10-35 and the filler `<` is 0.
pub(crate) fn icao9303(field: &str) -> Option<u32> {
    const WEIGHTS: [u32; 3] = [7, 3, 1];
    let mut sum = 0;
    for (i, c) in field.chars().enumerate() {
        let value = match c {
            '0'..='9' => u32::from(c as u8 - b'0'),
            'A'..='Z' => u32::from(c as u8 - b'A') + 10,
            '<' => 0,
            _ => return None,
        };
        sum += value * WEIGHTS[i % 3];
    }
    Some(sum % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icao9303_matches_the_specimen_document_number() {
        // The specimen German identity card number `T22000129` carries check digit 3. ~keep
        assert_eq!(icao9303("T22000129"), Some(3));
        assert_eq!(icao9303("T2200012a"), None);
    }

    #[test]
    fn iso7064_mod_11_10_computes_the_check_digit() {
        assert_eq!(iso7064_mod_11_10(&digits_of("6593821400")), 2);
        assert_eq!(iso7064_mod_11_10(&digits_of("2725324890")), 1);
    }

    #[test]
    fn letter_position_rejects_lower_case() {
        assert_eq!(letter_position('A'), Some(1));
        assert_eq!(letter_position('Z'), Some(26));
        assert_eq!(letter_position('a'), None);
    }
}
