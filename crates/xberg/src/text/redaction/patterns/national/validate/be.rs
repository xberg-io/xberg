//! Belgian identifier validators.

use super::days_in_month;

/// Identification number of the National Register, eleven digits, per instruction T.I. 000
/// "Le numéro d'identification" of the SPF Intérieur: the birth date `YYMMDD`, an order number
/// (001 to 998) and a check number. The check number is 97 minus the first nine digits modulo 97;
/// for births from 2000 a `2` is written before those nine digits first. The century is not part of
/// the number, so the computation that matches gives it. The date must exist in that century. Month
/// and day are `00` when they are not known; with month `00` the day may also exceed 31, which the
/// KSZ/BCSS page "Rijksregister/KSZ-registers" gives for an unknown birth date. Punctuation and
/// spaces are ignored.
pub(crate) fn national_number(raw: &str) -> bool {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if digits.len() != 11 {
        return false;
    }
    let field = |range: std::ops::Range<usize>| digits[range].parse::<u64>().ok();
    let (Some(year), Some(month), Some(day), Some(order), Some(base), Some(check)) = (
        field(0..2),
        field(2..4),
        field(4..6),
        field(6..9),
        field(0..9),
        field(9..11),
    ) else {
        return false;
    };
    let Some((_, century)) = [(base, 1900), (2_000_000_000 + base, 2000)]
        .into_iter()
        .find(|(n, _)| 97 - n % 97 == check)
    else {
        return false;
    };
    let date_is_possible =
        month == 0 || (month <= 12 && day <= u64::from(days_in_month(century + year as u32, month as u32)));
    date_is_possible && (1..=998).contains(&order)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn national_number_accepts_the_instruction_examples_and_both_centuries() {
        assert!(national_number("42.01.22.051-81"));
        assert!(national_number("40 00 01 001-33"));
        assert!(national_number("85.07.30-033.28"));
        // 2005-03-01: the check number is computed with the leading 2. ~keep
        assert!(national_number("05030112302"));
        assert!(national_number("05030112370"));
    }

    #[test]
    fn national_number_rejects_a_wrong_check_number_and_wrong_length() {
        assert!(!national_number("42012205182"));
        assert!(!national_number("4201220518"));
        assert!(!national_number("420122051810"));
    }

    #[test]
    fn national_number_rejects_impossible_fields_despite_a_valid_check_number() {
        // Month 13, day 32, order numbers 000 and 999. ~keep
        for raw in ["85133003370", "85073203365", "85073000061", "85073099932"] {
            assert!(!national_number(raw), "{raw}");
        }
    }

    #[test]
    fn national_number_rejects_a_day_past_the_end_of_its_month() {
        // 31 February, 31 April, 29 February 1985 and 29 February 1900 (computed without the 2). ~keep
        for raw in ["85023103360", "85043103374", "85022903323", "00022903381"] {
            assert!(!national_number(raw), "{raw}");
        }
        // 29 February 1984, and 29 February 2000 (computed with the 2). ~keep
        assert!(national_number("84022903302"));
        assert!(national_number("00022903313"));
    }

    #[test]
    fn national_number_accepts_a_day_above_31_only_without_a_birth_month() {
        assert!(national_number("40.00.32-001.73"));
        assert!(!national_number("40.01.32-001.80"));
    }
}
