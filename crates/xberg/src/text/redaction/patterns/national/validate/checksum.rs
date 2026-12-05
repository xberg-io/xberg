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
    fn icao9303_matches_the_specimen_document_numbers() {
        // MRZ check digits of the specimens in PAuswV Anlage 1 and PassV Anlage 2 (BGBl. 2024 I Nr. 125). ~keep
        assert_eq!(icao9303("LZ6311T47"), Some(5));
        assert_eq!(icao9303("CZ6311T47"), Some(2));
        assert_eq!(icao9303("LZ6311T4a"), None);
    }

    #[test]
    fn icao9303_matches_the_doc_9303_part_4_specimen_fields() {
        // The TD3 specimen line `L898902C36UTO7408122F1204159ZE184226B<<<<<10` of ICAO Doc 9303 Part 4:
        // document number, birth date, expiry date and optional data fields. ~keep
        assert_eq!(icao9303("L898902C3"), Some(6));
        assert_eq!(icao9303("740812"), Some(2));
        assert_eq!(icao9303("120415"), Some(9));
        assert_eq!(icao9303("ZE184226B<<<<<"), Some(1));
    }

    #[test]
    fn iso7064_mod_11_10_computes_the_check_digit() {
        // Tabelle 2-1 of the ELSTER/BZSt document "Prüfung der Steuer- und Steueridentifikationsnummer". ~keep
        for id in [
            "02476291358",
            "86095742719",
            "47036892816",
            "65929970489",
            "57549285017",
            "25768131411",
        ] {
            let digits = digits_of(id);
            assert_eq!(iso7064_mod_11_10(&digits[..10]), digits[10], "{id}");
        }
    }

    #[test]
    fn letter_position_rejects_lower_case() {
        assert_eq!(letter_position('A'), Some(1));
        assert_eq!(letter_position('Z'), Some(26));
        assert_eq!(letter_position('a'), None);
    }
}
