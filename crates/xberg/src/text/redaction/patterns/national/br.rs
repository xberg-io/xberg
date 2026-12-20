//! Brazilian identifier detectors.
//!
//! - `br.cpf`: Cadastro de Pessoas Físicas, `ddd.ddd.ddd-dd` is strong; eleven
//!   bare digits need a keyword.
//! - `br.cnpj`: Cadastro Nacional da Pessoa Jurídica, `dd.ddd.ddd/dddd-dd` is
//!   strong; fourteen bare digits need a keyword.
//!
//! Not detected: the alphanumeric CNPJ introduced for 2026 registrations.
//!
//! Test numbers carry computed check digits; none belongs to a real person or
//! company.

use super::validate::br as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_CPF_GROUPED: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{3}\.[0-9]{3}\.[0-9]{3}-[0-9]{2}\b").expect("grouped cpf regex compiles"));

static RE_CPF_COMPACT: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{11}\b").expect("compact cpf regex compiles"));

static RE_CNPJ_GROUPED: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"\b[0-9]{2}\.[0-9]{3}\.[0-9]{3}/[0-9]{4}-[0-9]{2}\b").expect("grouped cnpj regex compiles")
});

static RE_CNPJ_COMPACT: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[0-9]{14}\b").expect("compact cnpj regex compiles"));

const CPF_KEYWORDS: &[&str] = &["CPF", "cadastro de pessoas físicas", "cadastro de pessoas fisicas"];

const CNPJ_KEYWORDS: &[&str] = &[
    "CNPJ",
    "cadastro nacional da pessoa jurídica",
    "cadastro nacional da pessoa juridica",
];

/// Brazilian detectors in registry order.
pub(crate) static DETECTORS: [Detector; 4] = [
    Detector {
        id: "br.cpf",
        country: "BR",
        category: PiiCategory::TaxId,
        candidate: &RE_CPF_GROUPED,
        validate: validate::cpf,
        report: None,
        // The 3-3-3-2 punctuation and two mod-11 digits rarely occur by chance. ~keep
        tier: Tier::Strong,
        keywords: CPF_KEYWORDS,
    },
    Detector {
        id: "br.cpf",
        country: "BR",
        category: PiiCategory::TaxId,
        candidate: &RE_CPF_COMPACT,
        validate: validate::cpf,
        report: None,
        // A bare 11-digit run is a common shape for phone, account and order numbers. ~keep
        tier: Tier::Contextual,
        keywords: CPF_KEYWORDS,
    },
    Detector {
        id: "br.cnpj",
        country: "BR",
        category: PiiCategory::TaxId,
        candidate: &RE_CNPJ_GROUPED,
        validate: validate::cnpj,
        report: None,
        // The 2-3-3-4-2 punctuation and two mod-11 digits rarely occur by chance. ~keep
        tier: Tier::Strong,
        keywords: CNPJ_KEYWORDS,
    },
    Detector {
        id: "br.cnpj",
        country: "BR",
        category: PiiCategory::TaxId,
        candidate: &RE_CNPJ_COMPACT,
        validate: validate::cnpj,
        report: None,
        // A bare 14-digit run is a common shape for order and account numbers. ~keep
        tier: Tier::Contextual,
        keywords: CNPJ_KEYWORDS,
    },
];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn found(text: &str) -> Vec<(String, Option<String>)> {
        scan_text_in(text, &[PiiCategory::TaxId], &["BR".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.identifier))
            .collect()
    }

    fn hit(text: &str, id: &str) -> (String, Option<String>) {
        (text.to_string(), Some(id.to_string()))
    }

    #[test]
    fn grouped_numbers_match_without_a_keyword() {
        assert_eq!(
            found("111.444.777-35 e 11.222.333/0001-81"),
            vec![hit("111.444.777-35", "br.cpf"), hit("11.222.333/0001-81", "br.cnpj")]
        );
    }

    #[test]
    fn compact_numbers_need_a_keyword() {
        assert_eq!(found("CPF 11144477735"), vec![hit("11144477735", "br.cpf")]);
        assert_eq!(found("CNPJ: 11222333000181"), vec![hit("11222333000181", "br.cnpj")]);
        assert!(found("pedido 11144477735").is_empty());
        assert!(found("pedido 11222333000181").is_empty());
    }

    #[test]
    fn wrong_check_digits_and_repeats_do_not_match() {
        assert!(found("111.444.777-36").is_empty());
        assert!(found("11.222.333/0001-82").is_empty());
        assert!(found("CPF 111.111.111-11").is_empty());
    }
}
