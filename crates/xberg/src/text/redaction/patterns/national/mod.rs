//! National identifier detection: tax IDs, social security, health insurance,
//! identity documents and passports, per country.
//!
//! Each [`Detector`] pairs a candidate regex with a validator written from the
//! issuing authority's published specification. A [`Tier::Strong`] detector
//! fires on its own; a [`Tier::Contextual`] one only when one of its keywords
//! occurs as a whole word within [`KEYWORD_WINDOW`] bytes before the candidate,
//! or within [`KEYWORD_WINDOW`] bytes after it on the same line. The national
//! categories are opt-in and never part of the default category set.

pub(crate) mod ar;
pub(crate) mod at;
pub(crate) mod au;
pub(crate) mod be;
pub(crate) mod bg;
pub(crate) mod br;
pub(crate) mod ca;
pub(crate) mod cl;
pub(crate) mod cn;
pub(crate) mod co;
mod context;
pub(crate) mod cy;
pub(crate) mod cz;
pub(crate) mod de;
pub(crate) mod dk;
pub(crate) mod driver_license;
pub(crate) mod ee;
pub(crate) mod es;
pub(crate) mod fi;
pub(crate) mod fr;
pub(crate) mod gb;
pub(crate) mod gr;
pub(crate) mod hk;
pub(crate) mod hr;
pub(crate) mod hu;
pub(crate) mod ie;
pub(crate) mod il;
pub(crate) mod in_;
pub(crate) mod it;
pub(crate) mod jp;
pub(crate) mod kr;
mod language;
pub(crate) mod lt;
pub(crate) mod lu;
pub(crate) mod lv;
pub(crate) mod mrz;
pub(crate) mod mt;
pub(crate) mod mx;
pub(crate) mod nl;
pub(crate) mod nz;
pub(crate) mod pl;
pub(crate) mod pt;
pub(crate) mod ro;
pub(crate) mod se;
pub(crate) mod sg;
pub(crate) mod si;
pub(crate) mod sk;
pub(crate) mod tr;
pub(crate) mod tw;
pub(crate) mod us;
pub(crate) mod validate;
pub(crate) mod vat;
pub(crate) mod za;

use super::BorrowedMatch;
use crate::types::redaction::PiiCategory;
use context::KeywordContext;
use once_cell::sync::Lazy;
use regex::Regex;
use std::mem::size_of;
use std::ops::Range;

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
    /// Byte range of the candidate that is reported, when the candidate holds
    /// more than the identifier (a machine-readable zone line); the validator
    /// still sees the whole candidate.
    pub report: Option<Range<usize>>,
    /// Whether a keyword is required.
    pub tier: Tier,
    /// Keywords matched ASCII-case-insensitively as whole words; they also rank
    /// a detector above others that match the same span.
    pub keywords: &'static [&'static str],
}

/// Country of a detector that names no state itself, as a machine-readable zone: it runs under
/// every `countries` filter and is not a supported country.
pub(crate) const ANY_COUNTRY: &str = "XX";

/// Every country's detector table, in registry order.
static REGISTRY: &[&[Detector]] = &[
    &de::DETECTORS,
    &fr::DETECTORS,
    &es::DETECTORS,
    &it::DETECTORS,
    &nl::DETECTORS,
    &pl::DETECTORS,
    &at::DETECTORS,
    &be::DETECTORS,
    &fi::DETECTORS,
    &se::DETECTORS,
    &gb::DETECTORS,
    &pt::DETECTORS,
    &ie::DETECTORS,
    &dk::DETECTORS,
    &cz::DETECTORS,
    &sk::DETECTORS,
    &hu::DETECTORS,
    &ro::DETECTORS,
    &bg::DETECTORS,
    &gr::DETECTORS,
    &hr::DETECTORS,
    &si::DETECTORS,
    &lt::DETECTORS,
    &lv::DETECTORS,
    &ee::DETECTORS,
    &lu::DETECTORS,
    &mt::DETECTORS,
    &cy::DETECTORS,
    &vat::DETECTORS,
    &us::DETECTORS,
    &ca::DETECTORS,
    &mx::DETECTORS,
    &br::DETECTORS,
    &ar::DETECTORS,
    &cl::DETECTORS,
    &co::DETECTORS,
    &au::DETECTORS,
    &nz::DETECTORS,
    &in_::DETECTORS,
    &cn::DETECTORS,
    &hk::DETECTORS,
    &tw::DETECTORS,
    &jp::DETECTORS,
    &kr::DETECTORS,
    &sg::DETECTORS,
    &za::DETECTORS,
    &il::DETECTORS,
    &tr::DETECTORS,
    &driver_license::DETECTORS,
    &mrz::DETECTORS,
];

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
            && (countries.is_empty()
                || detector.country == ANY_COUNTRY
                || countries.iter().any(|code| code == detector.country))
    })
}

/// Country codes that have at least one detector, sorted and deduplicated.
pub fn supported_countries() -> Vec<&'static str> {
    let mut codes: Vec<&'static str> = registry()
        .map(|(_, detector)| detector.country)
        .filter(|country| *country != ANY_COUNTRY)
        .collect();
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

/// Append `item` to `items`, first passing `scratch` the bytes of any capacity
/// the push has to allocate.
fn push_charged<T, E>(items: &mut Vec<T>, item: T, scratch: &mut impl FnMut(usize) -> Result<(), E>) -> Result<(), E> {
    if items.len() == items.capacity() {
        let additional = items.capacity().max(4);
        scratch(additional.saturating_mul(size_of::<T>()))?;
        items.reserve_exact(additional);
    }
    items.push(item);
    Ok(())
}

struct Hit {
    start: usize,
    end: usize,
    keyword: bool,
    language_rank: u8,
    country_rank: usize,
    index: usize,
    detector: &'static Detector,
}

/// Visit every candidate and every eligible national identifier of `category`.
///
/// When several detectors validate the same span one wins: a detector whose
/// keyword matched, then one the surrounding language does not contradict (Czech
/// against Slovak rodné číslo), then the detector whose country comes first in
/// `countries`, then registry order.
///
/// The keyword hits and validated spans buffered until then are passed to
/// `scratch` in bytes before each allocation, so a caller can bound them.
pub(super) fn visit_matches<'s, E>(
    text: &'s str,
    category: &PiiCategory,
    countries: &[String],
    candidate: &mut impl FnMut(BorrowedMatch<'s>) -> Result<(), E>,
    eligible: &mut impl FnMut(BorrowedMatch<'s>) -> Result<(), E>,
    scratch: &mut impl FnMut(usize) -> Result<(), E>,
) -> Result<(), E> {
    let mut context = KeywordContext::new(text);
    let mut hits = Vec::new();
    for (index, detector) in detectors(category, countries) {
        for m in detector.candidate.find_iter(text) {
            let validated = (detector.validate)(m.as_str());
            let (start, end) = match &detector.report {
                Some(range) => (m.start() + range.start, m.start() + range.end),
                None => (m.start(), m.end()),
            };
            let matched = BorrowedMatch {
                start,
                end,
                text: &text[start..end],
                detector: None,
            };
            candidate(matched)?;
            if !validated {
                continue;
            }
            let keyword = context.has_keyword(index, detector.keywords, (matched.start, matched.end), scratch)?;
            if detector.tier == Tier::Contextual && !keyword {
                continue;
            }
            let hit = Hit {
                start: matched.start,
                end: matched.end,
                keyword,
                language_rank: language::mismatch(detector.country, text, matched.start, matched.end),
                country_rank: countries
                    .iter()
                    .position(|code| code == detector.country)
                    .unwrap_or(countries.len()),
                index,
                detector,
            };
            push_charged(&mut hits, hit, scratch)?;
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

/// One hit per span in source order: a detector whose keyword matched, then one
/// the surrounding language does not contradict, then the earliest requested
/// country, then registry order.
fn winners(mut hits: Vec<Hit>) -> Vec<Hit> {
    // Keys are unique (one detector never yields one span twice), so the unstable in-place
    // sort is deterministic and needs no scratch buffer. ~keep
    hits.sort_unstable_by_key(|hit| {
        (
            hit.start,
            hit.end,
            !hit.keyword,
            hit.language_rank,
            hit.country_rank,
            hit.index,
        )
    });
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
        let icelandic = vec!["IS".to_string()];
        assert!(detectors(&PiiCategory::TaxId, &german).count() > 0);
        assert!(detectors(&PiiCategory::TaxId, &[]).count() > 0);
        assert_eq!(detectors(&PiiCategory::TaxId, &icelandic).count(), 0);
        assert_eq!(streams(&PiiCategory::TaxId, &icelandic), 0);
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
            language_rank: 0,
            country_rank,
            index,
            detector: &de::DETECTORS[index],
        }
    }

    fn ranked(keyword: bool, language_rank: u8, country_rank: usize, index: usize) -> Hit {
        Hit {
            language_rank,
            ..hit(keyword, country_rank, index)
        }
    }

    #[test]
    fn same_span_precedence_is_keyword_then_language_then_country_then_registry() {
        let order = |hits: Vec<Hit>| {
            let kept = winners(hits);
            assert_eq!(kept.len(), 1);
            kept[0].index
        };
        assert_eq!(order(vec![ranked(false, 0, 0, 0), ranked(true, 1, 1, 3)]), 3);
        assert_eq!(order(vec![ranked(false, 0, 1, 2), ranked(false, 1, 0, 1)]), 2);
        assert_eq!(order(vec![ranked(false, 1, 0, 1), ranked(false, 0, 1, 2)]), 2);
        assert_eq!(order(vec![ranked(false, 0, 1, 1), ranked(false, 0, 0, 2)]), 2);
        assert_eq!(order(vec![ranked(false, 0, 0, 2), ranked(false, 0, 0, 1)]), 1);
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

    fn charged_scan(text: &str, limit: usize) -> (Result<usize, usize>, usize) {
        let mut charged = 0usize;
        let mut found = 0usize;
        let result = visit_matches(
            text,
            &PiiCategory::TaxId,
            &[],
            &mut |_| Ok(()),
            &mut |_| {
                found += 1;
                Ok(())
            },
            &mut |bytes| {
                charged += bytes;
                if charged > limit { Err(charged) } else { Ok(()) }
            },
        );
        (result.map(|()| found), charged)
    }

    #[test]
    fn keyword_hits_and_buffered_spans_are_charged_before_they_are_allocated() {
        let lines = 10_000;
        let text = format!("{}IdNr 65938214002", "IdNr\n".repeat(lines));
        let (result, charged) = charged_scan(&text, usize::MAX);
        assert_eq!(result, Ok(1));
        assert!(charged >= (lines + 1) * size_of::<(usize, usize)>(), "{charged}");
        assert!(charged >= size_of::<Hit>());
    }

    #[test]
    fn a_scratch_budget_error_stops_the_scan() {
        let text = format!("{}IdNr 65938214002", "IdNr\n".repeat(10_000));
        let (result, charged) = charged_scan(&text, 4096);
        assert!(matches!(result, Err(total) if total > 4096), "{result:?}");
        // Buffers grow by doubling, so the refused growth is at most the budget again. ~keep
        assert!(charged <= 2 * 4096, "{charged}");
    }

    #[test]
    fn detectors_sharing_a_keyword_list_scan_and_charge_it_once() {
        let flood = "IdNr\n".repeat(10_000);
        // The grouped and the compact tax ID detectors share one keyword list. ~keep
        let (one, compact_only) = charged_scan(&format!("{flood}IdNr 65938214002"), usize::MAX);
        let (both, shared) = charged_scan(&format!("{flood}IdNr 65938214002 und 27 253 248 901"), usize::MAX);
        assert_eq!((one, both), (Ok(1), Ok(2)));
        assert!(compact_only >= 10_000 * size_of::<(usize, usize)>(), "{compact_only}");
        assert_eq!(shared, compact_only);
    }

    #[test]
    fn a_text_without_a_valid_candidate_charges_nothing() {
        let text = format!("{}IdNr 65938214003", "IdNr\n".repeat(10_000));
        assert_eq!(charged_scan(&text, usize::MAX), (Ok(0), 0));
    }

    #[test]
    fn supported_countries_lists_every_country_with_detectors() {
        assert_eq!(
            supported_countries(),
            vec![
                "AR", "AT", "AU", "BE", "BG", "BR", "CA", "CL", "CN", "CO", "CY", "CZ", "DE", "DK", "EE", "ES", "FI",
                "FR", "GB", "GR", "HK", "HR", "HU", "IE", "IL", "IN", "IT", "JP", "KR", "LT", "LU", "LV", "MT", "MX",
                "NL", "NZ", "PL", "PT", "RO", "SE", "SG", "SI", "SK", "TR", "TW", "US", "ZA"
            ]
        );
    }
}
