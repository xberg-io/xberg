//! Swedish identifier validators.

use super::days_in_month;

/// Personnummer and samordningsnummer, per Skatteverket's brochure SKV 704 "Personnummer": `YYMMDD`,
/// an individual number from 001 to 999 and a check digit, with `-` (or `+` from the age of 100)
/// before the last four digits and optionally the century in front. The check digit is the
/// modulus-10 method with weights 2 and 1 over the nine digits before it. A samordningsnummer adds
/// 60 to the day. Without the century, 29 February is accepted for any year divisible by four.
pub(crate) fn personal_number(raw: &str) -> bool {
    let compact: Vec<u8> = raw.bytes().filter(|b| *b != b'-' && *b != b'+').collect();
    if !matches!(compact.len(), 10 | 12) || !compact.iter().all(u8::is_ascii_digit) {
        return false;
    }
    let number = |digits: &[u8]| digits.iter().fold(0, |n, b| n * 10 + u32::from(b - b'0'));
    let (century, short) = compact.split_at(compact.len() - 10);
    // 2000 is a leap year, so a two-digit year `00` without its century keeps 29 February. ~keep
    let year = if century.is_empty() {
        2000
    } else {
        number(century) * 100
    } + number(&short[..2]);
    let month = number(&short[2..4]);
    let coded_day = number(&short[4..6]);
    let day = if coded_day > 60 { coded_day - 60 } else { coded_day };
    if !(1..=12).contains(&month) || !(1..=days_in_month(year, month)).contains(&day) || number(&short[6..9]) == 0 {
        return false;
    }
    let sum: u32 = short
        .iter()
        .zip([2, 1].into_iter().cycle())
        .map(|(b, weight)| {
            let product = u32::from(b - b'0') * weight;
            product / 10 + product % 10
        })
        .sum();
    sum.is_multiple_of(10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_number_accepts_the_specification_example_in_each_written_form() {
        assert!(personal_number("640823-3234"));
        assert!(personal_number("640823+3234"));
        assert!(personal_number("6408233234"));
        assert!(personal_number("196408233234"));
        // Coordination number: the day 23 written as 83. ~keep
        assert!(personal_number("640883-3231"));
    }

    #[test]
    fn personal_number_rejects_a_wrong_check_digit_and_length() {
        assert!(!personal_number("640823-3235"));
        assert!(!personal_number("640823-323"));
        assert!(!personal_number("1964082332340"));
    }

    #[test]
    fn personal_number_rejects_impossible_fields_despite_a_valid_check_digit() {
        // 31 April, month 13, individual number 000, 29 February 1900. ~keep
        assert!(!personal_number("640431-0010"));
        assert!(!personal_number("641301-0015"));
        assert!(!personal_number("640823-0008"));
        assert!(!personal_number("19000229-0013"));
        assert!(personal_number("000229-0013"));
    }
}
