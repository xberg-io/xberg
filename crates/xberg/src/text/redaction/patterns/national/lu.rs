//! Luxembourg identifier detectors.
//!
//! - `lu.matricule`: matricule national, thirteen digits `YYYYMMDDNNNLV` with a birth date, a Luhn
//!   check digit and a Verhoeff check digit, as in `1993081512320`. A keyword (`matricule`) must be
//!   nearby.
//!
//! Test numbers carry check digits computed with the published rule; none belongs to a real person.

use super::validate::lu as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_MATRICULE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b(?:19|20)[0-9]{11}\b").expect("matricule regex compiles"));

const MATRICULE_KEYWORDS: &[&str] = &[
    "matricule",
    "numéro d'identification",
    "numero d'identification",
    "Sozialversicherungsnummer",
    "Identifikatiounsnummer",
];

/// Luxembourg detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "lu.matricule",
    country: "LU",
    category: PiiCategory::NationalId,
    candidate: &RE_MATRICULE,
    validate: validate::matricule,
    report: None,
    tier: Tier::Contextual,
    keywords: MATRICULE_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (String, Option<String>, Option<String>);

    fn found(text: &str) -> Vec<Found> {
        scan_text_in(text, &[PiiCategory::NationalId], &["LU".to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.country, m.identifier))
            .collect()
    }

    fn texts(text: &str) -> Vec<String> {
        found(text).into_iter().map(|(t, _, _)| t).collect()
    }

    #[test]
    fn matricule_matches_a_valid_number_and_reports_its_identifier() {
        assert_eq!(texts("Matricule 1993081512320 inscrit"), vec!["1993081512320"]);
        assert_eq!(texts("Matricule 1975030204592"), vec!["1975030204592"]);
        assert_eq!(texts("Matricule 1993081512324"), vec!["1993081512324"]);
        assert_eq!(texts("Matricule 1975030204599"), vec!["1975030204599"]);
        assert_eq!(
            found("Matricule 1993081512320 inscrit"),
            vec![(
                "1993081512320".to_string(),
                Some("LU".to_string()),
                Some("lu.matricule".to_string())
            )]
        );
    }

    #[test]
    fn matricule_does_not_match_a_wrong_check_or_without_its_keyword() {
        assert!(texts("Matricule 1993081512321").is_empty(), "Matricule 1993081512321");
        assert!(texts("Matricule 1993023012320").is_empty(), "Matricule 1993023012320");
        assert!(texts("Ref 1993081512320").is_empty(), "Ref 1993081512320");
    }
}
