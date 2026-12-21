//! Spain: the holder's DNI or NIE as printed on the permiso de conducir.
//!
//! Source: Ministerio del Interior, "Cálculo del dígito de control del NIF/NIE",
//! <https://www.interior.gob.es/opencms/es/servicios-al-ciudadano/tramites-y-gestiones/dni/calculo-del-digito-de-control-del-nif-nie/>
//! (citing Real Decreto 255/2025, art. 12): "Se divide el número entre 23 y el resto se sustituye
//! por una letra que se determina por inspección mediante la siguiente tabla" and "Los NIE de
//! extranjeros residentes en España tienen una letra (X, Y, Z), 7 números y dígito de control. Para
//! el cálculo del dígito de control se sustituye: X → 0, Y → 1, Z → 2 y se aplica el mismo
//! algoritmo que para el NIF." The older provincial licence numbers have no published layout and
//! are not detected.

use once_cell::sync::Lazy;
use regex::Regex;

pub(super) static CANDIDATE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b(?:[0-9]{8}|[XYZ][0-9]{7})-?[A-Z]\b").expect("es driver licence regex compiles"));

/// The matcher folds ASCII case only, so the capitals of accented keywords are spelled out.
pub(super) const KEYWORDS: &[&str] = &[
    "permiso de conducir",
    "permiso de conducción",
    "PERMISO DE CONDUCCIÓN",
    "carnet de conducir",
    "carné de conducir",
    "CARNÉ DE CONDUCIR",
    "licencia de conducir",
    "licencia de conducción",
    "LICENCIA DE CONDUCCIÓN",
    "carnet de conductor",
];

const CONTROL_LETTERS: &[u8; 23] = b"TRWAGMYFPDXBNJZSQVHLCKE";

pub(super) fn validate(raw: &str) -> bool {
    let compact: Vec<u8> = raw.bytes().filter(|b| *b != b'-').collect();
    let [body @ .., letter] = compact.as_slice() else {
        return false;
    };
    if body.len() != 8 {
        return false;
    }
    let mut number = match body[0] {
        b'X' => 0,
        b'Y' => 10_000_000,
        b'Z' => 20_000_000,
        b'0'..=b'9' => u32::from(body[0] - b'0') * 10_000_000,
        _ => return false,
    };
    let mut place = 1_000_000;
    for b in &body[1..] {
        if !b.is_ascii_digit() {
            return false;
        }
        number += u32::from(b - b'0') * place;
        place /= 10;
    }
    *letter == CONTROL_LETTERS[(number % 23) as usize]
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{found, one};
    use super::validate;

    #[test]
    fn accepts_the_published_dni_and_nie_examples() {
        assert!(validate("12345678Z"));
        assert!(validate("12345678-Z"));
        assert!(validate("X1234567L"));
        assert!(validate("Y1234567X"));
        assert!(validate("Z1234567R"));
    }

    #[test]
    fn rejects_a_wrong_control_letter_or_prefix() {
        assert!(!validate("12345678A"));
        assert!(!validate("X1234567A"));
        assert!(!validate("W1234567L"));
    }

    #[test]
    fn matches_only_after_a_keyword() {
        assert_eq!(
            found("Permiso de conducir: 12345678Z", "ES"),
            one("12345678Z", "es.driver_license")
        );
        assert_eq!(
            found("Licencia de conducir NIE X1234567L", "ES"),
            one("X1234567L", "es.driver_license")
        );
        assert_eq!(found("Referencia 12345678Z", "ES"), vec![]);
    }

    #[test]
    fn each_spanish_keyword_matches_in_either_case() {
        for keyword in [
            "permiso de conducir",
            "PERMISO DE CONDUCIR",
            "Permiso de conducción",
            "PERMISO DE CONDUCCIÓN",
            "carnet de conducir",
            "Carné de conducir",
            "CARNÉ DE CONDUCIR",
            "licencia de conducir",
            "Licencia de conducción",
            "LICENCIA DE CONDUCCIÓN",
            "carnet de conductor",
        ] {
            assert_eq!(
                found(&format!("{keyword}: 12345678Z"), "ES"),
                one("12345678Z", "es.driver_license"),
                "{keyword}"
            );
        }
    }

    #[test]
    fn matches_the_hyphenated_dni_and_nie_forms() {
        assert_eq!(
            found("permiso de conducir 12345678-Z", "ES"),
            one("12345678-Z", "es.driver_license")
        );
        assert_eq!(
            found("permiso de conducir X1234567-L", "ES"),
            one("X1234567-L", "es.driver_license")
        );
        assert_eq!(found("permiso de conducir 12345678-A", "ES"), vec![]);
    }

    #[test]
    fn does_not_match_a_wrong_control_letter_after_a_keyword() {
        assert_eq!(found("Carnet de conducir 12345678A", "ES"), vec![]);
    }
}
