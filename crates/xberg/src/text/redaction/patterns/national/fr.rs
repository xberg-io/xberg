//! French identifier detectors.
//!
//! - `fr.nir`: numéro d'inscription au répertoire (numéro de sécurité sociale),
//!   13 digits and a two-digit key, as issued by INSEE. The key, the sex digit
//!   and a birth month of 01-12 together make a chance match rare, so it fires
//!   without a keyword, with or without the grouping spaces.
//!
//! Not detected: the NIR without its key (13 digits, no check digit), numbers
//! of persons whose birth month is unknown, and the numéro fiscal de référence
//! of the tax authority, whose check rule is not published.
//!
//! Test numbers carry keys computed by our own validator; none belongs to a
//! real person.

use super::validate::fr as validate;
use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_NIR: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"\b[12] ?[0-9]{2} ?[0-9]{2} ?(?:[0-9]{2}|2[AB]) ?[0-9]{3} ?[0-9]{3} ?[0-9]{2}\b")
        .expect("nir regex compiles")
});

const NIR_KEYWORDS: &[&str] = &[
    "numéro de sécurité sociale",
    "numero de securite sociale",
    "sécurité sociale",
    "securite sociale",
    "NIR",
    "numéro INSEE",
    "n° INSEE",
    "carte vitale",
    "social security number",
];

/// French detectors in registry order.
pub(crate) static DETECTORS: [Detector; 1] = [Detector {
    id: "fr.nir",
    country: "FR",
    category: PiiCategory::SocialSecurityId,
    candidate: &RE_NIR,
    validate: validate::nir,
    report: None,
    // Sex digit, month 01-12 and a mod-97 key pass roughly one random 15-digit run in 4,000. ~keep
    tier: Tier::Strong,
    keywords: NIR_KEYWORDS,
}];

#[cfg(test)]
mod tests {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    type Found = (usize, usize, String, Option<String>, Option<String>);

    fn found(text: &str, category: PiiCategory, country: &str) -> Vec<Found> {
        scan_text_in(text, &[category], &[country.to_string()])
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.start, m.end, m.text, m.country, m.identifier))
            .collect()
    }

    fn texts(text: &str, category: PiiCategory, country: &str) -> Vec<String> {
        found(text, category, country)
            .into_iter()
            .map(|(_, _, t, _, _)| t)
            .collect()
    }

    fn none() -> Vec<String> {
        Vec::new()
    }

    fn fr(start: usize, end: usize, text: &str) -> Found {
        (
            start,
            end,
            text.to_string(),
            Some("FR".to_string()),
            Some("fr.nir".to_string()),
        )
    }

    fn find(text: &str) -> Vec<Found> {
        found(text, PiiCategory::SocialSecurityId, "FR")
    }

    #[test]
    fn nir_matches_grouped_and_compact_without_a_keyword() {
        assert_eq!(
            find("NIR 1 85 05 78 006 084 91 et 255081416802538."),
            vec![fr(4, 25, "1 85 05 78 006 084 91"), fr(29, 44, "255081416802538")]
        );
    }

    #[test]
    fn nir_matches_a_corsican_department() {
        assert_eq!(
            find("Securite sociale 1 84 12 2A 004 071 75"),
            vec![fr(17, 38, "1 84 12 2A 004 071 75")]
        );
        assert_eq!(find("291032B01102679"), vec![fr(0, 15, "291032B01102679")]);
    }

    #[test]
    fn nir_with_a_wrong_key_does_not_match() {
        assert_eq!(texts("185057800608492", PiiCategory::SocialSecurityId, "FR"), none());
        assert_eq!(
            texts("1 85 05 78 006 084 90", PiiCategory::SocialSecurityId, "FR"),
            none()
        );
        assert_eq!(texts("184122B00407175", PiiCategory::SocialSecurityId, "FR"), none());
    }

    #[test]
    fn nir_with_an_unknown_sex_or_impossible_month_does_not_match_despite_a_valid_key() {
        assert_eq!(texts("385057800608488", PiiCategory::SocialSecurityId, "FR"), none());
        assert_eq!(texts("185137800608425", PiiCategory::SocialSecurityId, "FR"), none());
        assert_eq!(texts("185007800608411", PiiCategory::SocialSecurityId, "FR"), none());
    }

    #[test]
    fn nir_inside_a_longer_run_does_not_match() {
        assert_eq!(texts("9185057800608491", PiiCategory::SocialSecurityId, "FR"), none());
        assert_eq!(texts("1850578006084911", PiiCategory::SocialSecurityId, "FR"), none());
    }

    #[test]
    fn nir_without_its_key_does_not_match() {
        assert_eq!(texts("NIR 1850578006084", PiiCategory::SocialSecurityId, "FR"), none());
    }
}
