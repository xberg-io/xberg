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

/// Rentenversicherungsnummer, per VKVV § 2: area number, birth date `DDMMYY`, the surname's
/// initial, a serial and a check digit. Per § 2 (6) the letter becomes its two-digit alphabet
/// position, the twelve digits are weighted 2,1,2,5,7,1,2,1,2,1,2,1, each product is reduced to its
/// cross-sum and the total modulo 10 is the check digit.
///
/// The area number is not checked. The VKVV Anlage lists only the carriers' current Bereichsnummern
/// (as replaced in BGBl. I 2004, 3290), while a number keeps its area for life, so numbers assigned
/// under earlier carrier lists would be rejected.
///
/// Per § 2 (3) positions three to eight are the two-digit day, the two-digit month and the last two
/// digits of the birth year, so day 01-31 and month 01-12 are accepted. For a birth date that is not
/// proven, § 2 (3) leaves those positions, or the whole number, to an agreement between the health
/// and care insurance associations, the federal pension insurance carrier and the federal employment
/// agency, and § 2 defines no encoding of its own, so such numbers are not matched.
pub(crate) fn pension_insurance(raw: &str) -> bool {
    const WEIGHTS: [u32; 12] = [2, 1, 2, 5, 7, 1, 2, 1, 2, 1, 2, 1];
    let compact: Vec<char> = raw.chars().filter(|c| *c != ' ').collect();
    if compact.len() != 12 {
        return false;
    }
    let pair = |i: usize| Some(compact[i].to_digit(10)? * 10 + compact[i + 1].to_digit(10)?);
    let (Some(_), Some(day), Some(month)) = (pair(0), pair(2), pair(4)) else {
        return false;
    };
    if !(1..=31).contains(&day) || !(1..=12).contains(&month) {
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

/// Passport machine-readable zone, second line, first 28 characters, per ICAO Doc 9303 Part 4
/// (TD3) and Part 6 (TD2): document number (9), its check digit, nationality `D<<`, birth date
/// and check digit, sex, expiry date and check digit. Only the document number is verified here,
/// by its 7-3-1 check digit; the date fields are matched by shape so that OCR noise in them does
/// not hide the number.
pub(crate) fn passport_mrz_line(raw: &str) -> bool {
    const LEN: usize = 44;
    let line = raw.trim_end();
    line.len() == LEN && line.is_ascii() && icao_document_number(&line[..10])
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
    fn tax_id_rejects_a_leading_zero_despite_valid_checksum() {
        // Valid check digit and exactly one repeated digit; only the leading zero disqualifies it. ~keep
        assert!(!tax_id("02476291358"));
        assert!(tax_id("65929970489"));
    }

    #[test]
    fn passport_mrz_line_checks_length_and_the_document_number_check_digit() {
        assert!(passport_mrz_line("CZ6311T472D<<6408125F2702283<<<<<<<<<<<<<<06"));
        assert!(!passport_mrz_line("CZ6311T473D<<6408125F2702283<<<<<<<<<<<<<<06"));
        assert!(!passport_mrz_line("CZ6311T472D<<6408125F2702283<<<<<<<<<<<<<<0"));
        assert!(!passport_mrz_line("CZ6311T472D<<6408125F2702283<<<<<<<<<<<<<<066"));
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
    fn pension_insurance_accepts_any_two_digit_area_number() {
        // The VKVV Anlage lists only current Bereichsnummern; numbers assigned earlier keep theirs. ~keep
        for number in [
            "00010270M508",
            "22010270M504",
            "40010270M506",
            "62010270M503",
            "99010270M506",
        ] {
            assert!(pension_insurance(number), "{number}");
        }
        assert!(!pension_insurance("A2010270M504"));
    }

    #[test]
    fn pension_insurance_birth_date_is_a_calendar_day_and_month() {
        // Check digits are valid in every vector, so only the § 2 (3) date rule decides. ~keep
        assert!(pension_insurance("12010100M506"));
        assert!(pension_insurance("12311299M508"));
        assert!(!pension_insurance("12000170M506"));
        assert!(!pension_insurance("12320170M503"));
        assert!(!pension_insurance("12010070M500"));
        assert!(!pension_insurance("12011370M500"));
    }

    #[test]
    fn pension_insurance_accepts_a_zero_serial_digit_under_either_weight() {
        assert!(pension_insurance("12010270M502"));
        assert!(pension_insurance("12 010270 M 502"));
    }
}
