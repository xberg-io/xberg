//! Italian identifier validators.

/// Values of `0`-`9` and `A`-`Z` in the odd positions (first, third, ..., fifteenth), D.M. 23
/// dicembre 1976 art. 7. A digit takes the value of the letter at the same index (`0` as `A`).
const ODD_VALUES: [u32; 26] = [
    1, 0, 5, 7, 9, 13, 15, 17, 19, 21, 2, 4, 18, 20, 11, 3, 6, 8, 12, 14, 16, 10, 22, 25, 24, 23,
];

/// Letters that replace the digits `0`-`9` in a code issued to resolve a homocode, art. 6.
const HOMOCODE_LETTERS: &[u8; 10] = b"LMNPQRSTUV";

/// Month letters for January to December, art. 5.
const MONTH_LETTERS: &[u8; 12] = b"ABCDEHLMPRST";

/// Positions of the seven digits (year, day, place number), in left-to-right order.
const DIGIT_POSITIONS: [usize; 7] = [6, 7, 9, 10, 12, 13, 14];

/// The digit at a digit position, reading a homocode letter as the digit it replaces.
fn digit_at(byte: u8) -> Option<u32> {
    match byte {
        b'0'..=b'9' => Some(u32::from(byte - b'0')),
        _ => HOMOCODE_LETTERS.iter().position(|&l| l == byte).map(|i| i as u32),
    }
}

/// Value of a character in an odd or even position, art. 7; `None` outside `0`-`9` and `A`-`Z`.
fn position_value(byte: u8, odd: bool) -> Option<u32> {
    let index = match byte {
        b'0'..=b'9' => usize::from(byte - b'0'),
        b'A'..=b'Z' => usize::from(byte - b'A'),
        _ => return None,
    };
    Some(if odd { ODD_VALUES[index] } else { index as u32 })
}

/// Codice fiscale of a natural person, sixteen characters, per the D.M. 23 dicembre 1976 "Sistemi di
/// codificazione dei soggetti da iscrivere all'anagrafe tributaria" (Ministero delle Finanze,
/// Agenzia delle Entrate): three letters of the surname, three of the name, two year digits, a month
/// letter from `ABCDEHLMPRST`, the birth day (plus 40 for women), a place code of a letter and three
/// digits, and a control letter. The fifteen values of the first characters, taken from the odd- or
/// even-position table, are summed and the remainder modulo 26 indexes `A`-`Z`.
///
/// Where two persons would share a code, the Agenzia replaces digits by `LMNPQRSTUV`, starting from
/// the rightmost, so the replaced positions are always the last ones; the day is read after undoing
/// the replacement and must exist in that month (29 February is accepted, the century is not coded).
pub(crate) fn codice_fiscale(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() != 16 {
        return false;
    }
    if !bytes[..6].iter().all(u8::is_ascii_uppercase) || !bytes[11].is_ascii_uppercase() {
        return false;
    }
    let mut digits = [0u32; 7];
    let mut replaced = false;
    for (slot, &position) in digits.iter_mut().zip(&DIGIT_POSITIONS) {
        let Some(digit) = digit_at(bytes[position]) else {
            return false;
        };
        let is_letter = !bytes[position].is_ascii_digit();
        if replaced && !is_letter {
            return false;
        }
        replaced |= is_letter;
        *slot = digit;
    }
    let Some(month) = MONTH_LETTERS.iter().position(|&l| l == bytes[8]) else {
        return false;
    };
    let coded_day = digits[2] * 10 + digits[3];
    let day = if coded_day > 40 { coded_day - 40 } else { coded_day };
    if !(1..=days_in_month(month + 1)).contains(&day) {
        return false;
    }
    let mut sum = 0;
    for (i, &byte) in bytes[..15].iter().enumerate() {
        let Some(value) = position_value(byte, i % 2 == 0) else {
            return false;
        };
        sum += value;
    }
    bytes[15] == b'A' + (sum % 26) as u8
}

fn days_in_month(month: usize) -> u32 {
    match month {
        2 => 29,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codice_fiscale_checks_the_control_letter() {
        // R8+S12+R8+8:19+T14+0:1+5:13+2:5 = 80 odd, S18+M12+A0+5+1+A0+6 = 42 even, 122 % 26 = 18 -> S. ~keep
        assert!(codice_fiscale("RSSMRA85T10A562S"));
        assert!(codice_fiscale("BNCGLI92E52F205X"));
        assert!(!codice_fiscale("RSSMRA85T10A562T"));
        assert!(!codice_fiscale("BNCGLI92E52F205S"));
    }

    #[test]
    fn codice_fiscale_accepts_homocodes_replaced_from_the_right() {
        assert!(codice_fiscale("RSSMRA85T10A56NH"));
        assert!(codice_fiscale("RSSMRA85T10A5SNT"));
        // `S` replaces the 6 while the 2 to its right stays a digit. ~keep
        assert!(!codice_fiscale("RSSMRA85T10A5S2E"));
    }

    #[test]
    fn codice_fiscale_rejects_impossible_dates_despite_a_valid_control_letter() {
        // Month letter `F`, day 32, 31 April and 30 February. ~keep
        assert!(!codice_fiscale("RSSMRA85F10A562R"));
        assert!(!codice_fiscale("RSSMRA85T32A562Y"));
        assert!(!codice_fiscale("RSSMRA85D31A562M"));
        assert!(!codice_fiscale("VRDLCU01B30H501S"));
        assert!(codice_fiscale("VRDLCU00B29H501K"));
    }

    #[test]
    fn codice_fiscale_rejects_wrong_length_and_lower_case() {
        assert!(!codice_fiscale("RSSMRA85T10A562"));
        assert!(!codice_fiscale("RSSMRA85T10A562SS"));
        assert!(!codice_fiscale("rssmra85t10a562s"));
    }
}
