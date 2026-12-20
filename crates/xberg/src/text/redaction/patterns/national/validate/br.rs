//! Brazilian identifier validators.

use super::checksum::digits_of;
use super::helpers_e2::{all_same, weighted_sum};

/// Check digit of a modulo-11 sum as the Receita Federal defines it: the remainder below 2 gives 0,
/// any other remainder `r` gives `11 - r`.
fn check_digit(sum: u32) -> u32 {
    match sum % 11 {
        0 | 1 => 0,
        r => 11 - r,
    }
}

fn only_digits_and_marks(raw: &str) -> bool {
    raw.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '/'))
}

/// Cadastro de Pessoas Físicas: eleven digits whose last two are modulo-11 check digits, weights 10
/// down to 2 over the first nine and 11 down to 2 over the first ten. A run of one repeated digit
/// passes the arithmetic but is not issued.
pub(crate) fn cpf(raw: &str) -> bool {
    let digits = digits_of(raw);
    if !only_digits_and_marks(raw) || digits.len() != 11 || all_same(&digits) {
        return false;
    }
    let first = check_digit(weighted_sum(&digits[..9], &[10, 9, 8, 7, 6, 5, 4, 3, 2]));
    let second = check_digit(weighted_sum(&digits[..10], &[11, 10, 9, 8, 7, 6, 5, 4, 3, 2]));
    digits[9] == first && digits[10] == second
}

/// Cadastro Nacional da Pessoa Jurídica: fourteen digits whose last two are modulo-11 check digits,
/// weights 5,4,3,2,9,...,2 over the first twelve and 6,5,4,3,2,9,...,2 over the first thirteen.
pub(crate) fn cnpj(raw: &str) -> bool {
    let digits = digits_of(raw);
    if !only_digits_and_marks(raw) || digits.len() != 14 || all_same(&digits) {
        return false;
    }
    let first = check_digit(weighted_sum(&digits[..12], &[5, 4, 3, 2, 9, 8, 7, 6, 5, 4, 3, 2]));
    let second = check_digit(weighted_sum(&digits[..13], &[6, 5, 4, 3, 2, 9, 8, 7, 6, 5, 4, 3, 2]));
    digits[12] == first && digits[13] == second
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpf_accepts_numbers_with_computed_check_digits() {
        assert!(cpf("111.444.777-35"));
        assert!(cpf("11144477735"));
        assert!(cpf("529.982.247-25"));
    }

    #[test]
    fn cpf_rejects_wrong_check_digits_repeats_and_length() {
        assert!(!cpf("111.444.777-36"));
        assert!(!cpf("111.444.777-45"));
        assert!(!cpf("111.111.111-11"));
        assert!(!cpf("1114447773"));
        assert!(!cpf("111444777355"));
        assert!(!cpf("111 444 777 35"));
    }

    #[test]
    fn cnpj_accepts_numbers_with_computed_check_digits() {
        assert!(cnpj("11.222.333/0001-81"));
        assert!(cnpj("11222333000181"));
        assert!(cnpj("11.444.777/0001-61"));
    }

    #[test]
    fn cnpj_rejects_wrong_check_digits_repeats_and_length() {
        assert!(!cnpj("11.222.333/0001-82"));
        assert!(!cnpj("11.222.333/0001-91"));
        assert!(!cnpj("00.000.000/0000-00"));
        assert!(!cnpj("1122233300018"));
    }
}
