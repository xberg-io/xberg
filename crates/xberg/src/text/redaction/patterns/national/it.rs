//! Italian identifier detectors.
//!
//! - `it.codice_fiscale`: codice fiscale of a natural person, sixteen
//!   characters of letters and digits in a fixed layout with a birth month
//!   letter, a plausible birth day and a control letter. The layout and the
//!   one-in-26 control letter together make a chance match rare, so it fires
//!   without a keyword, also when digits were replaced by letters to resolve
//!   a homocode.
//!
//! Not detected: the eleven-digit codice fiscale of entities and provisional
//! codes, which share their layout and check digit with the partita IVA, and
//! codes written in lower case or with spaces inside.
//!
//! Test codes carry control letters computed by our own validator; none
//! belongs to a real person.

use super::validate::it as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_CODICE_FISCALE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"\b[A-Z]{6}[0-9LMNPQRSTUV]{2}[ABCDEHLMPRST][0-9LMNPQRSTUV]{2}[A-Z][0-9LMNPQRSTUV]{3}[A-Z]\b")
        .expect("codice fiscale regex compiles")
});

const CODICE_FISCALE_KEYWORDS: &[&str] = &[
    "codice fiscale",
    "cod. fiscale",
    "cod. fisc.",
    "C.F.",
    "CF",
    "tessera sanitaria",
    "tax code",
];

/// Italian detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "it.codice_fiscale",
    country: "IT",
    category: PiiCategory::TaxId,
    candidate: &RE_CODICE_FISCALE,
    validate: validate::codice_fiscale,
    report: None,
    // Six letters, a month letter, a day of 1-31 or 41-71 and a control letter rarely occur by chance. ~keep
    tier: Tier::Strong,
    keywords: CODICE_FISCALE_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (usize, usize, String, Option<String>, Option<String>);

    fn found(text: &str) -> Vec<Found> {
        scan_text_in(text, &[PiiCategory::TaxId], &["IT".to_string()])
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

    fn it(start: usize, end: usize, text: &str) -> Found {
        (
            start,
            end,
            text.to_string(),
            Some("IT".to_string()),
            Some("it.codice_fiscale".to_string()),
        )
    }

    #[test]
    fn codice_fiscale_matches_without_a_keyword() {
        assert_eq!(
            found("Intestatario RSSMRA85T10A562S, cointestataria BNCGLI92E52F205X."),
            vec![it(13, 29, "RSSMRA85T10A562S"), it(46, 62, "BNCGLI92E52F205X")]
        );
        assert_eq!(
            found("Codice fiscale: RSSMRA85T10A562S"),
            vec![it(16, 32, "RSSMRA85T10A562S")]
        );
    }

    #[test]
    fn codice_fiscale_matches_a_homocode() {
        assert_eq!(
            found("C.F. RSSMRA85T10A56NH e RSSMRA85T10A5SNT"),
            vec![it(5, 21, "RSSMRA85T10A56NH"), it(24, 40, "RSSMRA85T10A5SNT")]
        );
    }

    #[test]
    fn codice_fiscale_with_a_wrong_control_letter_does_not_match() {
        assert_eq!(texts("Codice fiscale RSSMRA85T10A562T"), none());
        assert_eq!(texts("Codice fiscale RSSMRA85T10A5S2E"), none());
    }

    #[test]
    fn codice_fiscale_with_an_impossible_date_does_not_match_despite_a_valid_control_letter() {
        assert_eq!(texts("RSSMRA85T32A562Y RSSMRA85D31A562M VRDLCU01B30H501S"), none());
    }

    #[test]
    fn codice_fiscale_of_the_wrong_length_or_split_does_not_match() {
        assert_eq!(texts("Codice fiscale RSSMRA85T10A562"), none());
        assert_eq!(texts("Codice fiscale RSSMRA85T10A562SS"), none());
        assert_eq!(texts("Codice fiscale XRSSMRA85T10A562S"), none());
        assert_eq!(texts("Codice fiscale RSS MRA 85T10 A562S"), none());
        assert_eq!(texts("Codice fiscale rssmra85t10a562s"), none());
    }
}
