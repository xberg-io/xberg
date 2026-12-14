//! Belgian identifier validators.

/// Identification number of the National Register, eleven digits, per instruction T.I. 000
/// "Le numéro d'identification" of the SPF Intérieur: the birth date `YYMMDD`, an order number
/// (001 to 998) and a check number. The check number is 97 minus the first nine digits modulo 97;
/// for births from 2000 a `2` is written before those nine digits first. The century is not part of
/// the number, so either computation is accepted. Month and day are `00` when the birth date is not
/// known. Punctuation and spaces are ignored.
pub(crate) fn national_number(raw: &str) -> bool {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if digits.len() != 11 {
        return false;
    }
    let field = |range: std::ops::Range<usize>| digits[range].parse::<u64>().ok();
    let (Some(month), Some(day), Some(order), Some(base), Some(check)) =
        (field(2..4), field(4..6), field(6..9), field(0..9), field(9..11))
    else {
        return false;
    };
    month <= 12
        && day <= 31
        && (1..=998).contains(&order)
        && [base, 2_000_000_000 + base].iter().any(|n| 97 - n % 97 == check)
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
}
