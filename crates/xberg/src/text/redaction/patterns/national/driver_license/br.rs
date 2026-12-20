//! Brazil: the CNH registration number (Carteira Nacional de Habilitação).
//!
//! Eleven digits; the tenth and eleventh are the DENATRAN check digits. The first is the sum of the
//! first nine digits weighted 9 down to 1, modulo 11, with a remainder of 10 giving 0 and lowering
//! the second sum's result by 2. The second weights the same digits 1 up to 9, modulo 11, minus that
//! adjustment, wrapped into 0..=10 with 10 giving 0. The algorithm is the one circulated for
//! validating the number; no specimen from DENATRAN is available to confirm it.
//!
//! Source for the length: CONTRAN Resolution 511/2014, art. 2, I (revoked by 598/2016; the same
//! structure appeared in 192/2006) defines the Registro Nacional as 9 characters plus 2 check
//! digits, <https://www.legisweb.com.br/legislacao/?id=286555>. The check-digit algorithm is not
//! in that text.

use once_cell::sync::Lazy;
use regex::Regex;

pub(super) static CANDIDATE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{11}\b").expect("br cnh regex compiles"));

/// The matcher folds ASCII case only, so the capitals of accented keywords are spelled out.
pub(super) const KEYWORDS: &[&str] = &[
    "CNH",
    "Carteira Nacional de Habilitação",
    "Carteira Nacional de Habilitacao",
    "habilitação",
    "HABILITAÇÃO",
    "CARTEIRA NACIONAL DE HABILITAÇÃO",
    "habilitacao",
    "carteira de motorista",
    "registro CNH",
];

pub(super) fn validate(raw: &str) -> bool {
    let digits: Vec<u32> = raw.chars().filter_map(|c| c.to_digit(10)).collect();
    if digits.len() != 11 || digits.windows(2).all(|pair| pair[0] == pair[1]) {
        return false;
    }
    let descending: u32 = digits[..9].iter().zip((1..=9).rev()).map(|(d, w)| d * w).sum();
    let ascending: u32 = digits[..9].iter().zip(1..=9).map(|(d, w)| d * w).sum();
    let (first, adjustment) = match descending % 11 {
        10 => (0, 2),
        r => (r, 0),
    };
    let second = match (ascending % 11 + 11 - adjustment) % 11 {
        10 => 0,
        r => r,
    };
    digits[9] == first && digits[10] == second
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{found, one};
    use super::validate;

    #[test]
    fn accepts_the_widely_cited_test_number() {
        assert!(validate("02650306461"));
    }

    #[test]
    fn rejects_a_changed_check_digit_a_changed_body_and_repeated_digits() {
        assert!(!validate("02650306460"));
        assert!(!validate("02650306471"));
        assert!(!validate("12650306461"));
        assert!(!validate("00000000000"));
        assert!(!validate("0265030646"));
    }

    #[test]
    fn matches_only_after_a_keyword() {
        assert_eq!(found("CNH: 02650306461", "BR"), one("02650306461", "br.driver_license"));
        assert_eq!(found("Número 02650306461", "BR"), vec![]);
        assert_eq!(found("CNH: 02650306460", "BR"), vec![]);
    }

    // Vectors below are computed from the algorithm documented above, not from a DENATRAN specimen,
    // so they share its "no specimen" caveat: they pin each branch of this implementation.
    #[test]
    fn accepts_a_first_remainder_of_ten_as_zero_with_the_second_sum_adjusted() {
        // First weighted sum is 10 modulo 11; second sum is 6, so 6 + 11 - 2 = 15 gives 4.
        assert!(validate("00000012304"));
        assert!(!validate("00000012314"));
        assert!(!validate("00000012305"));
    }

    #[test]
    fn wraps_the_adjusted_second_sum_into_range() {
        // Adjusted case with a second sum of 0: 0 + 11 - 2 = 9.
        assert!(validate("00009812309"));
        // Adjusted case with a second sum of 1: 1 + 11 - 2 = 10, which reads as 0.
        assert!(validate("00002312300"));
        assert!(!validate("00002312301"));
    }

    #[test]
    fn reads_a_second_remainder_of_ten_as_zero_and_zero_remainders_as_they_are() {
        // Unadjusted case with a second sum of 10.
        assert!(validate("00000812390"));
        assert!(!validate("00000812391"));
        // Unadjusted case with a second sum of 0.
        assert!(validate("00001012340"));
    }

    #[test]
    fn rejects_a_number_longer_than_eleven_digits_even_with_valid_check_digits() {
        assert!(!validate("026503064610"));
        assert!(!validate("0265030646100"));
    }

    #[test]
    fn an_eleven_digit_cpf_is_not_a_licence() {
        assert_eq!(found("CPF 02650306461", "BR"), vec![]);
        assert_eq!(found("CPF: 02650306461", "BR"), vec![]);
    }

    #[test]
    fn each_brazilian_keyword_matches_in_either_case() {
        for keyword in [
            "CNH",
            "cnh",
            "Carteira Nacional de Habilitação",
            "CARTEIRA NACIONAL DE HABILITAÇÃO",
            "Carteira Nacional de Habilitacao",
            "habilitação",
            "HABILITAÇÃO",
            "habilitacao",
            "carteira de motorista",
            "Carteira de Motorista",
            "registro CNH",
        ] {
            assert_eq!(
                found(&format!("{keyword}: 02650306461"), "BR"),
                one("02650306461", "br.driver_license"),
                "{keyword}"
            );
        }
    }
}
