//! Finnish identifier detectors.
//!
//! - `fi.personal_identity_code`: henkilötunnus, the birth date `ddmmyy`, a
//!   century separator, a three-digit individual number and a control
//!   character, as in `131052-308T`. The shape and the check character are
//!   distinctive, so it fires without a keyword.
//!
//! Not detected: temporary codes (individual number 900-999) and lower-case
//! spellings.
//!
//! Test numbers are the agency's example or carry check characters computed
//! with the published rule; none belongs to a real person.

use super::validate::fi as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_PERSONAL_IDENTITY_CODE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[0-9]{6}[-+A-FU-Y][0-9]{3}[0-9A-Y]\b").expect("personal identity code regex compiles"));

const PERSONAL_IDENTITY_CODE_KEYWORDS: &[&str] =
    &["henkilötunnus", "hetu", "personbeteckning", "personal identity code"];

/// Finnish detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "fi.personal_identity_code",
    country: "FI",
    category: PiiCategory::NationalId,
    candidate: &RE_PERSONAL_IDENTITY_CODE,
    validate: validate::personal_identity_code,
    report: None,
    // A real date, a separator letter or sign and a mod-31 character rarely meet by chance. ~keep
    tier: Tier::Strong,
    keywords: PERSONAL_IDENTITY_CODE_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (usize, usize, String, Option<String>, Option<String>);

    fn found(text: &str) -> Vec<Found> {
        scan_text_in(text, &[PiiCategory::NationalId], &["FI".to_string()])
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
            Some("FI".to_string()),
            Some("fi.personal_identity_code".to_string()),
        )
    }

    #[test]
    fn personal_identity_code_matches_without_a_keyword() {
        assert_eq!(
            found("Anna 131052-308T, syntynyt 290200A002C."),
            vec![hit(5, 16, "131052-308T"), hit(27, 38, "290200A002C")]
        );
    }

    #[test]
    fn personal_identity_code_with_a_wrong_check_or_shape_does_not_match() {
        assert_eq!(texts("hetu 131052-308U"), none());
        assert_eq!(texts("hetu 131052G308T"), none());
        assert_eq!(texts("hetu 131052-308t"), none());
        assert_eq!(texts("hetu 9131052-308T"), none());
        assert_eq!(texts("hetu 131052-308T1"), none());
    }
}
