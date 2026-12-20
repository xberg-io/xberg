//! Mexican identifier validators.

use super::days_in_month;
use super::helpers_e2::weighted_sum;

const STATES: &[&str] = &[
    "AS", "BC", "BS", "CC", "CL", "CM", "CS", "CH", "DF", "DG", "GT", "GR", "HG", "JC", "MC", "MN", "MS", "NT", "NL",
    "OC", "PL", "QT", "QR", "SP", "SL", "SR", "TC", "TS", "TL", "VZ", "YN", "ZS", "NE",
];

/// Value of a character in the SAT check-character alphabet: digits are 0-9, `A`-`N` are 10-23,
/// `&` is 24 and `O`-`Z` are 25-36. RENAPO's CURP alphabet has the same values for the characters a
/// CURP can hold (`Ñ` sits at 24 there but is written `X` in a CURP).
fn value(c: char) -> Option<u32> {
    match c {
        '0'..='9' => Some(u32::from(c as u8 - b'0')),
        'A'..='N' => Some(u32::from(c as u8 - b'A') + 10),
        '&' => Some(24),
        'O'..='Z' => Some(u32::from(c as u8 - b'A') + 11),
        _ => None,
    }
}

fn two_digits(bytes: &[u8]) -> u32 {
    u32::from(bytes[0] - b'0') * 10 + u32::from(bytes[1] - b'0')
}

/// A `YYMMDD` date held in `bytes` that exists in the given century.
fn real_date(bytes: &[u8], century: u32) -> bool {
    if !bytes.iter().all(u8::is_ascii_digit) {
        return false;
    }
    let (year, month, day) = (
        century + two_digits(&bytes[0..2]),
        two_digits(&bytes[2..4]),
        two_digits(&bytes[4..6]),
    );
    (1..=12).contains(&month) && (1..=days_in_month(year, month)).contains(&day)
}

/// Clave Única de Registro de Población, per RENAPO: four letters, the birth date `YYMMDD`, the sex
/// (`H`, `M` or `X`), a two-letter state code, three internal consonants, a homoclave (a digit for
/// births before 2000, a letter after) and a check digit. The check digit is
/// `(10 - S mod 10) mod 10` where `S` weights the first 17 characters 18 down to 2.
pub(crate) fn curp(raw: &str) -> bool {
    let b = raw.as_bytes();
    if b.len() != 18 || !b[..4].iter().all(u8::is_ascii_uppercase) || !b[17].is_ascii_digit() {
        return false;
    }
    let century = match b[16] {
        b'0'..=b'9' => 1900,
        b'A'..=b'Z' => 2000,
        _ => return false,
    };
    if !real_date(&b[4..10], century) || !matches!(b[10], b'H' | b'M' | b'X') {
        return false;
    }
    if !STATES.iter().any(|state| state.as_bytes() == &b[11..13]) || !b[13..16].iter().all(u8::is_ascii_uppercase) {
        return false;
    }
    let Some(values) = b[..17]
        .iter()
        .map(|&c| value(char::from(c)))
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    let weights: Vec<u32> = (2..=18).rev().collect();
    let check = (10 - weighted_sum(&values, &weights) % 10) % 10;
    u32::from(b[17] - b'0') == check
}

/// Registro Federal de Contribuyentes, per SAT: a company has three letters, an individual four
/// (`Ñ` and `&` allowed), then the date `YYMMDD`, a two-character homoclave and a check character.
/// The check character is `11 - S mod 11` (`11` becomes `0`, `10` becomes `A`) where `S` weights
/// the first twelve characters 13 down to 2, a company's name left-padded with a space.
pub(crate) fn rfc(raw: &str) -> bool {
    let chars: Vec<char> = raw.chars().collect();
    let letters = match chars.len() {
        12 => 3,
        13 => 4,
        _ => return false,
    };
    if !chars[..letters].iter().all(|c| matches!(c, 'A'..='Z' | 'Ñ' | '&')) {
        return false;
    }
    let date: Vec<u8> = chars[letters..letters + 6].iter().map(|&c| c as u32 as u8).collect();
    if !chars[letters..letters + 6].iter().all(char::is_ascii_digit) || !real_date(&date, 2000) {
        return false;
    }
    let rest = &chars[letters + 6..];
    if !rest[..2].iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) {
        return false;
    }
    let body: Vec<char> = if letters == 3 {
        std::iter::once(' ').chain(chars[..11].iter().copied()).collect()
    } else {
        chars[..12].to_vec()
    };
    let Some(values) = body
        .iter()
        .map(|&c| match c {
            ' ' => Some(37),
            'Ñ' => Some(38),
            _ => value(c),
        })
        .collect::<Option<Vec<u32>>>()
    else {
        return false;
    };
    let weights: Vec<u32> = (2..=13).rev().collect();
    let check = match 11 - weighted_sum(&values, &weights) % 11 {
        11 => '0',
        10 => 'A',
        n => char::from(b'0' + n as u8),
    };
    rest[2] == check
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curp_accepts_a_number_with_a_computed_check_digit() {
        // Check digits computed with the RENAPO rule over invented identity data. ~keep
        assert!(curp("HEGG560427MVZRRL04"));
        assert!(curp("BADD110313HCMLNS98"));
        assert!(curp("AAAA000101HDFBCD01"));
    }

    #[test]
    fn curp_rejects_a_wrong_check_digit_state_sex_date_and_shape() {
        assert!(!curp("HEGG560427MVZRRL05"));
        assert!(!curp("HEGG560427MXXRRL04"));
        assert!(!curp("HEGG560427QVZRRL04"));
        assert!(!curp("HEGG561327MVZRRL04"));
        assert!(!curp("HEGG560427MVZRRL0"));
        assert!(!curp("hegg560427MVZRRL04"));
    }

    #[test]
    fn curp_uses_the_homoclave_to_pick_the_century() {
        // 29 February 1900 does not exist, 29 February 2000 does. ~keep
        assert!(!curp(&with_check("HEGG000229MVZRRL0")));
        assert!(curp(&with_check("HEGG000229MVZRRLA")));
    }

    fn with_check(body: &str) -> String {
        let values: Vec<u32> = body.chars().map(|c| value(c).expect("alphabet")).collect();
        let weights: Vec<u32> = (2..=18).rev().collect();
        format!("{body}{}", (10 - weighted_sum(&values, &weights) % 10) % 10)
    }

    #[test]
    fn rfc_accepts_the_sat_individual_and_company_examples() {
        assert!(rfc("GODE561231GR8"));
        assert!(rfc("SAT970701NN3"));
    }

    #[test]
    fn rfc_rejects_a_wrong_check_character_date_and_shape() {
        assert!(!rfc("GODE561231GR9"));
        assert!(!rfc("SAT970732NN3"));
        assert!(!rfc("GODE561331GR8"));
        assert!(!rfc("GOD561231GR8X"));
        assert!(!rfc("SAT97070"));
    }
}
