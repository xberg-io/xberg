//! Belgian identifier detectors.
//!
//! - `be.national_number`: identification number of the National Register
//!   (Rijksregisternummer, numéro national), eleven digits: the birth date
//!   `YYMMDD`, a three-digit order number and a two-digit check number. The
//!   punctuated forms `85.07.30-033.28` and `85.07.30.033-28` are strong; a
//!   bare or space-grouped run needs a keyword.
//!
//! Not detected: the BIS numbers of persons outside the National Register
//! (month raised by 20 or 40), the enterprise number and the VAT number.
//!
//! Test numbers are the register's instruction example or carry check numbers
//! computed with the published rule; none belongs to a real person.

use super::validate::be as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_NATIONAL_NUMBER_PUNCTUATED: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"\b[0-9]{2}\.[0-9]{2}\.[0-9]{2}(?:-[0-9]{3}\.|\.[0-9]{3}-)[0-9]{2}\b")
        .expect("punctuated national number regex compiles")
});

static RE_NATIONAL_NUMBER_PLAIN: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"\b(?:[0-9]{11}|[0-9]{2} [0-9]{2} [0-9]{2} [0-9]{3}[ -][0-9]{2})\b")
        .expect("plain national number regex compiles")
});

const NATIONAL_NUMBER_KEYWORDS: &[&str] = &[
    "Rijksregisternummer",
    "rijksregisternr",
    "numéro de registre national",
    "numéro national",
    // Keyword matching folds ASCII case only, so `É` needs its own spelling. ~keep
    "numÉro de registre national",
    "numÉro national",
    "registre national",
    "Nationalregisternummer",
    "NISS",
    "INSZ",
    "national register number",
];

/// Belgian detectors in registry order.
pub(crate) static DETECTORS: [Detector; 2] = [
    Detector {
        id: "be.national_number",
        country: "BE",
        category: PiiCategory::NationalId,
        candidate: &RE_NATIONAL_NUMBER_PUNCTUATED,
        validate: validate::national_number,
        report: None,
        tier: Tier::Strong,
        keywords: NATIONAL_NUMBER_KEYWORDS,
    },
    Detector {
        id: "be.national_number",
        country: "BE",
        category: PiiCategory::NationalId,
        candidate: &RE_NATIONAL_NUMBER_PLAIN,
        validate: validate::national_number,
        report: None,
        // Eleven digits are a common shape and two check numbers out of 97 pass. ~keep
        tier: Tier::Contextual,
        keywords: NATIONAL_NUMBER_KEYWORDS,
    },
];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (usize, usize, String, Option<String>, Option<String>);

    fn found(text: &str) -> Vec<Found> {
        scan_text_in(text, &[PiiCategory::NationalId], &["BE".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.start, m.end, m.text, m.country, m.identifier))
            .collect()
    }

    fn texts(text: &str) -> Vec<String> {
        found(text).into_iter().map(|(_, _, t, _, _)| t).collect()
    }

    fn none() -> Vec<String> {
        Vec::new()
    }

    fn hit(start: usize, end: usize, text: &str) -> Found {
        (
            start,
            end,
            text.to_string(),
            Some("BE".to_string()),
            Some("be.national_number".to_string()),
        )
    }

    #[test]
    fn punctuated_national_number_matches_without_a_keyword() {
        assert_eq!(
            found("42.01.22.051-81 en 85.07.30-033.28."),
            vec![hit(0, 15, "42.01.22.051-81"), hit(19, 34, "85.07.30-033.28")]
        );
    }

    #[test]
    fn plain_national_number_matches_only_after_a_keyword() {
        assert_eq!(found("NISS 85073003328"), vec![hit(5, 16, "85073003328")]);
        assert_eq!(found("INSZ 42 01 22 051-81"), vec![hit(5, 20, "42 01 22 051-81")]);
        assert_eq!(texts("Bestelling 85073003328 verzonden."), none());
    }

    #[test]
    fn national_number_with_a_wrong_check_or_length_does_not_match() {
        assert_eq!(texts("42.01.22.051-82"), none());
        assert_eq!(texts("NISS 85073003329"), none());
        assert_eq!(texts("NISS 850730033280"), none());
        assert_eq!(texts("42.01.22-051-81"), none());
    }

    #[test]
    fn plain_national_number_matches_after_an_upper_case_accented_keyword() {
        assert_eq!(texts("NUMÉRO NATIONAL 85073003328"), vec!["85073003328"]);
        assert_eq!(texts("NUMÉRO DE REGISTRE NATIONAL: 85073003328"), vec!["85073003328"]);
        assert_eq!(texts("Numéro national 85073003328"), vec!["85073003328"]);
    }

    #[test]
    fn national_number_with_an_unknown_birth_date_day_matches_in_both_forms() {
        assert_eq!(texts("40.00.32-001.73"), vec!["40.00.32-001.73"]);
        assert_eq!(texts("NISS 40003200173"), vec!["40003200173"]);
    }
}
