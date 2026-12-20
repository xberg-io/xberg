//! Brazil: the CNH registration number (Carteira Nacional de Habilitação).
//!
//! Source: CONTRAN Resolution No. 886/2021, art. 4, I,
//! <https://www.in.gov.br/en/web/dou/-/resolucao-contran-n-886-de-13-de-dezembro-de-2021-*-369791135>,
//! defines the Número do Registro Nacional as nine characters plus two security check digits:
//! "9 (nove) ... mais 2 (dois) dígitos verificadores de segurança". No public specification states
//! the check-digit algorithm (the widely circulated weights are a community algorithm), so only the
//! eleven-digit shape is checked, behind a keyword. That means any eleven-digit run after `CNH` is
//! redacted even when it is not a CNH number; a CNH number without the keyword is missed.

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
    raw.len() == 11 && raw.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{found, one};
    use super::validate;

    #[test]
    fn accepts_the_widely_cited_test_number_and_only_checks_the_eleven_digit_shape() {
        assert!(validate("02650306461"));
        assert!(validate("02650306460"));
        assert!(validate("00000000000"));
        assert!(!validate("0265030646"));
        assert!(!validate("026503064610"));
        assert!(!validate("0265030646A"));
    }

    #[test]
    fn matches_only_after_a_keyword() {
        assert_eq!(found("CNH: 02650306461", "BR"), one("02650306461", "br.driver_license"));
        assert_eq!(found("CNH: 02650306460", "BR"), one("02650306460", "br.driver_license"));
        assert_eq!(found("Número 02650306461", "BR"), vec![]);
        assert_eq!(found("CNH: 0265030646", "BR"), vec![]);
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
