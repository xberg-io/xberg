//! National identifier detection: tax IDs, social security, health insurance,
//! identity documents and passports, per country.
//!
//! Each [`Detector`] pairs a candidate regex with a validator written from the
//! issuing authority's published specification. A [`Tier::Strong`] detector
//! fires on its own; a [`Tier::Contextual`] one only when one of its keywords
//! occurs as a whole word within [`KEYWORD_WINDOW`] bytes before the candidate,
//! or within [`KEYWORD_WINDOW`] bytes after it on the same line. The national
//! categories are opt-in and never part of the default category set.

mod context;
pub(crate) mod de;
pub(crate) mod validate;

use super::BorrowedMatch;
use crate::types::redaction::PiiCategory;
use context::KeywordContext;
use once_cell::sync::Lazy;
use regex::Regex;

/// Bytes before and after a candidate searched for a keyword of a contextual detector.
pub const KEYWORD_WINDOW: usize = 48;

/// Whether a detector's validator alone is enough to report a match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// The format and check digit are distinctive enough to fire alone.
    Strong,
    /// Random text passes the validator too often; a keyword must be nearby.
    Contextual,
}

/// One national identifier format.
pub struct Detector {
    /// Stable identifier reported in findings, `<country>.<name>` in lower case.
    pub id: &'static str,
    /// ISO 3166-1 alpha-2 code of the issuing country, upper case.
    pub country: &'static str,
    /// Category the identifier is reported under.
    pub category: PiiCategory,
    /// Regex locating candidate spans.
    pub candidate: &'static Lazy<Regex>,
    /// Validator run on each candidate span.
    pub validate: fn(&str) -> bool,
    /// Whether a keyword is required.
    pub tier: Tier,
    /// Keywords matched ASCII-case-insensitively as whole words; they also rank
    /// a detector above others that match the same span.
    pub keywords: &'static [&'static str],
}

/// Every country's detector table, in registry order.
static REGISTRY: &[&[Detector]] = &[&de::DETECTORS];

/// Every detector with its registry position.
pub(crate) fn registry() -> impl Iterator<Item = (usize, &'static Detector)> {
    REGISTRY.iter().flat_map(|table| table.iter()).enumerate()
}

/// Whether `category` is served by the detectors in this module.
pub fn is_national(category: &PiiCategory) -> bool {
    matches!(
        category,
        PiiCategory::NationalId
            | PiiCategory::TaxId
            | PiiCategory::SocialSecurityId
            | PiiCategory::HealthInsuranceId
            | PiiCategory::IdentityDocument
            | PiiCategory::PassportNumber
            | PiiCategory::DriverLicense
            | PiiCategory::VatId
    )
}

/// Detectors for `category` limited to `countries` (normalised upper-case
/// alpha-2 codes; empty means every country), in registry order.
pub fn detectors<'c>(
    category: &'c PiiCategory,
    countries: &'c [String],
) -> impl Iterator<Item = (usize, &'static Detector)> + 'c {
    registry().filter(move |(_, detector)| {
        &detector.category == category
            && (countries.is_empty() || countries.iter().any(|code| code == detector.country))
    })
}

/// Country codes that have at least one detector, sorted and deduplicated.
pub fn supported_countries() -> Vec<&'static str> {
    let mut codes: Vec<&'static str> = registry().map(|(_, detector)| detector.country).collect();
    codes.sort_unstable();
    codes.dedup();
    codes
}

/// Text passes made over the input for `category`: one per detector regex plus
/// one per keyword index scan.
pub(crate) fn streams(category: &PiiCategory, countries: &[String]) -> usize {
    detectors(category, countries)
        .map(|(_, detector)| 1 + usize::from(!detector.keywords.is_empty()))
        .sum()
}

struct Hit {
    start: usize,
    end: usize,
    keyword: bool,
    country_rank: usize,
    index: usize,
    detector: &'static Detector,
}

/// Visit every candidate and every eligible national identifier of `category`.
///
/// When several detectors validate the same span one wins: a detector whose
/// keyword matched, then the detector whose country comes first in
/// `countries`, then registry order.
pub(super) fn visit_matches<'s, E>(
    text: &'s str,
    category: &PiiCategory,
    countries: &[String],
    candidate: &mut impl FnMut(BorrowedMatch<'s>) -> Result<(), E>,
    eligible: &mut impl FnMut(BorrowedMatch<'s>) -> Result<(), E>,
) -> Result<(), E> {
    let mut context = KeywordContext::new(text);
    let mut hits = Vec::new();
    for (index, detector) in detectors(category, countries) {
        for m in detector.candidate.find_iter(text) {
            let matched = BorrowedMatch {
                start: m.start(),
                end: m.end(),
                text: m.as_str(),
                detector: None,
            };
            candidate(matched)?;
            if !(detector.validate)(matched.text) {
                continue;
            }
            let keyword = context.has_keyword(index, detector.keywords, matched.start, matched.end);
            if detector.tier == Tier::Contextual && !keyword {
                continue;
            }
            hits.push(Hit {
                start: matched.start,
                end: matched.end,
                keyword,
                country_rank: countries.iter().position(|code| code == detector.country).unwrap_or(0),
                index,
                detector,
            });
        }
    }
    for hit in winners(hits) {
        eligible(BorrowedMatch {
            start: hit.start,
            end: hit.end,
            text: &text[hit.start..hit.end],
            detector: Some(hit.detector),
        })?;
    }
    Ok(())
}

/// One hit per span in source order: a detector whose keyword matched, then
/// the earliest requested country, then registry order.
fn winners(mut hits: Vec<Hit>) -> Vec<Hit> {
    hits.sort_by_key(|hit| (hit.start, hit.end, !hit.keyword, hit.country_rank, hit.index));
    hits.dedup_by_key(|hit| (hit.start, hit.end));
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_ids_are_prefixed_by_their_lower_case_country() {
        for (_, detector) in registry() {
            let prefix = format!("{}.", detector.country.to_ascii_lowercase());
            assert!(detector.id.starts_with(&prefix), "{}", detector.id);
            assert_eq!(detector.country.len(), 2, "{}", detector.id);
            assert!(
                detector.country.bytes().all(|b| b.is_ascii_uppercase()),
                "{}",
                detector.id
            );
            assert!(is_national(&detector.category), "{}", detector.id);
        }
    }

    #[test]
    fn contextual_detectors_have_keywords() {
        for (_, detector) in registry() {
            if detector.tier == Tier::Contextual {
                assert!(!detector.keywords.is_empty(), "{}", detector.id);
            }
        }
    }

    #[test]
    fn detectors_are_filtered_by_country() {
        let german = vec!["DE".to_string()];
        let french = vec!["FR".to_string()];
        assert!(detectors(&PiiCategory::TaxId, &german).count() > 0);
        assert!(detectors(&PiiCategory::TaxId, &[]).count() > 0);
        assert_eq!(detectors(&PiiCategory::TaxId, &french).count(), 0);
        assert_eq!(streams(&PiiCategory::TaxId, &french), 0);
        assert!(streams(&PiiCategory::TaxId, &german) > 0);
    }

    #[test]
    fn national_categories_are_absent_from_the_default_set() {
        let defaults = super::super::default_pattern_categories();
        assert!(!defaults.is_empty());
        assert!(!defaults.iter().any(is_national), "{defaults:?}");
    }

    fn hit(keyword: bool, country_rank: usize, index: usize) -> Hit {
        Hit {
            start: 4,
            end: 15,
            keyword,
            country_rank,
            index,
            detector: &de::DETECTORS[index],
        }
    }

    fn winner(hits: Vec<Hit>) -> (bool, usize, usize) {
        let kept = winners(hits);
        assert_eq!(kept.len(), 1);
        (kept[0].keyword, kept[0].country_rank, kept[0].index)
    }

    #[test]
    fn same_span_prefers_a_keyword_then_country_order_then_registry_order() {
        assert_eq!(winner(vec![hit(false, 0, 0), hit(true, 1, 3)]), (true, 1, 3));
        assert_eq!(winner(vec![hit(false, 1, 0), hit(false, 0, 3)]), (false, 0, 3));
        assert_eq!(winner(vec![hit(false, 0, 3), hit(false, 0, 1)]), (false, 0, 1));
    }

    #[test]
    fn different_spans_are_all_kept_in_source_order() {
        let mut later = hit(false, 0, 0);
        later.start = 20;
        later.end = 31;
        let kept = winners(vec![later, hit(false, 0, 1)]);
        assert_eq!(
            kept.iter().map(|hit| (hit.start, hit.index)).collect::<Vec<_>>(),
            vec![(4, 1), (20, 0)]
        );
    }

    #[test]
    fn supported_countries_lists_germany() {
        assert_eq!(supported_countries(), vec!["DE"]);
    }
}
