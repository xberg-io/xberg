//! German identifier validators.

use super::checksum::{cross_sum, digits_of, icao9303, iso7064_mod_11_10, letter_position};

/// Steuerliche Identifikationsnummer, per BZSt (§ 139b AO, StIdV) and ISO/IEC 7064 MOD 11,10:
/// no leading zero, exactly one digit occurs two or three times among the first ten, a digit
/// occurring three times never stands three in a row, and the eleventh digit is the check digit.
pub(crate) fn tax_id(raw: &str) -> bool {
    let digits = digits_of(raw);
    if digits.len() != 11 || digits[0] == 0 {
        return false;
    }
    let body = &digits[..10];
    let mut counts = [0u8; 10];
    for &d in body {
        counts[d as usize] += 1;
    }
    let mut repeated = counts.iter().copied().filter(|&n| n > 1);
    let (Some(times), None) = (repeated.next(), repeated.next()) else {
        return false;
    };
    if times > 3 || (times == 3 && body.windows(3).any(|w| w[0] == w[1] && w[1] == w[2])) {
        return false;
    }
    iso7064_mod_11_10(body) == digits[10]
}

/// Rentenversicherungsnummer, per VKVV § 2: area number from the VKVV Anlage, birth date `DDMMYY`,
/// the surname's initial, a serial and a check digit. Per § 2 (6) the letter becomes its two-digit
/// alphabet position, the twelve digits are weighted 2,1,2,5,7,1,2,1,2,1,2,1, each product is
/// reduced to its cross-sum and the total modulo 10 is the check digit.
pub(crate) fn pension_insurance(raw: &str) -> bool {
    const WEIGHTS: [u32; 12] = [2, 1, 2, 5, 7, 1, 2, 1, 2, 1, 2, 1];
    let compact: Vec<char> = raw.chars().filter(|c| *c != ' ').collect();
    if compact.len() != 12 {
        return false;
    }
    let pair = |i: usize| Some(compact[i].to_digit(10)? * 10 + compact[i + 1].to_digit(10)?);
    let (Some(area), Some(day), Some(month)) = (pair(0), pair(2), pair(4)) else {
        return false;
    };
    if !is_area_number(area) || !(1..=31).contains(&day) || !(1..=12).contains(&month) {
        return false;
    }
    let Some(letter) = letter_position(compact[8]) else {
        return false;
    };
    let mut digits: Vec<u32> = compact[..8].iter().filter_map(|c| c.to_digit(10)).collect();
    digits.extend([letter / 10, letter % 10]);
    digits.extend(compact[9..11].iter().filter_map(|c| c.to_digit(10)));
    if digits.len() != WEIGHTS.len() {
        return false;
    }
    let sum: u32 = digits.iter().zip(WEIGHTS).map(|(d, w)| cross_sum(d * w)).sum();
    compact[11].to_digit(10) == Some(sum % 10)
}

/// Bereichsnummer per the VKVV Anlage (zu § 2 Abs. 2): a regional carrier, the Zentrale
/// Zulagenstelle (40), the federal Deutsche Rentenversicherung (40 plus a regional carrier's
/// number) or Knappschaft-Bahn-See (38, 39, 80, 81, 82, 89).
fn is_area_number(area: u32) -> bool {
    const REGIONAL: [u32; 23] = [
        2, 3, 4, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 23, 24, 25, 26, 28, 29,
    ];
    REGIONAL.contains(&area)
        || area == 40
        || area
            .checked_sub(40)
            .is_some_and(|regional| REGIONAL.contains(&regional))
        || matches!(area, 38 | 39 | 80 | 81 | 82 | 89)
}

/// Krankenversichertennummer, unchangeable part, per the GKV-Spitzenverband "Richtlinie zum Aufbau
/// und zur Vergabe einer Krankenversichertennummer ... nach § 290 SGB V" (Stand 21.10.2025) and its
/// Anlage 1 "Prüfziffernberechnung für die Krankenversichertennummer nach § 290 SGB V" (Stand
/// 02.01.2023). An upper-case letter, eight digits and a check digit. The Richtlinie excludes digit
/// sequences with more than three equal digits in a row or containing `666`; this is applied to the
/// eight allocated digits. Per Anlage 1 the letter becomes its two-digit alphabet position (A = 01),
/// the ten digits are weighted 1,2,1,2,..., each product is reduced to its cross-sum, and the sum
/// modulo 10 is the check digit.
pub(crate) fn health_insurance(raw: &str) -> bool {
    let mut chars = raw.chars();
    let Some(position) = chars.next().and_then(letter_position) else {
        return false;
    };
    let rest = chars.as_str();
    if rest.len() != 9 || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let serial = digits_of(rest);
    let allocated = &serial[..8];
    if allocated.windows(4).any(|w| w.iter().all(|&d| d == w[0])) || allocated.windows(3).any(|w| w == [6, 6, 6]) {
        return false;
    }
    let mut digits = vec![position / 10, position % 10];
    digits.extend(allocated);
    let sum: u32 = digits
        .iter()
        .enumerate()
        .map(|(i, d)| cross_sum(d * if i % 2 == 0 { 1 } else { 2 }))
        .sum();
    sum % 10 == serial[8]
}

/// Personalausweis and Reisepass document number, per ICAO Doc 9303 Part 3 section 4.9: nine
/// characters followed by their 7-3-1 check digit, as printed in the machine-readable zone.
pub(crate) fn icao_document_number(raw: &str) -> bool {
    if raw.len() != 10 || !raw.is_ascii() {
        return false;
    }
    let (field, check) = raw.split_at(9);
    check
        .chars()
        .next()
        .and_then(|c| c.to_digit(10))
        .is_some_and(|c| icao9303(field) == Some(c))
}

/// Personalausweis and Reisepass serial as printed on the document, without the check digit:
/// nine characters from the 27-symbol alphabet `0-9 C F G H J K L M N P R T V W X Y Z` of the BMI
/// serial number sheet, the first a letter.
pub(crate) fn document_serial(raw: &str) -> bool {
    const ALPHABET: &[u8] = b"0123456789CFGHJKLMNPRTVWXYZ";
    raw.len() == 9 && raw.as_bytes()[0].is_ascii_uppercase() && raw.bytes().all(|b| ALPHABET.contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pension_insurance_weights_the_last_serial_digit_by_one() {
        // VKVV § 2 (6) weights the twelfth digit by 1; under a weight of 7 the second vector of
        // each pair would pass instead. ~keep
        assert!(pension_insurance("21150685K425"));
        assert!(!pension_insurance("21150685K428"));
        assert!(pension_insurance("65010190M122"));
        assert!(!pension_insurance("65010190M125"));
    }

    #[test]
    fn document_serial_accepts_only_the_document_number_alphabet() {
        assert!(document_serial("LZ6311T47"));
        assert!(document_serial("CZ6311T47"));
        assert!(!document_serial("LA6311T47"));
        assert!(!document_serial("1Z6311T47"));
        assert!(!document_serial("LZ6311T4"));
        assert!(!document_serial("LZ6311T475"));
    }

    #[test]
    fn health_insurance_matches_the_anlage_1_examples() {
        assert!(health_insurance("A000500015"));
        assert!(health_insurance("C000500021"));
    }

    #[test]
    fn health_insurance_rejects_excluded_digit_sequences_despite_valid_checksum() {
        assert!(!health_insurance("A111123451"));
        assert!(!health_insurance("A123666786"));
        assert!(health_insurance("A111234569"));
        assert!(health_insurance("B660123458"));
    }

    #[test]
    fn pension_insurance_accepts_only_the_vkvv_annex_area_numbers() {
        assert!(pension_insurance("40010270M506"));
        assert!(pension_insurance("89010270M504"));
        assert!(!pension_insurance("99010270M506"));
        assert!(!pension_insurance("22010270M504"));
        assert!(!pension_insurance("62010270M503"));
        assert!(!pension_insurance("00010270M508"));
    }

    #[test]
    fn pension_insurance_accepts_a_zero_serial_digit_under_either_weight() {
        assert!(pension_insurance("12010270M502"));
        assert!(pension_insurance("12 010270 M 502"));
    }
}
