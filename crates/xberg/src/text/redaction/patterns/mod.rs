//! Pure-Rust regex pattern engine for PII detection.
//!
//! Each submodule owns one [`PiiCategory`]
//! and exposes a `find_all(text) -> Vec<PatternMatch>` function. The dispatcher
//! [`scan_text`] selects the requested patterns and returns merged matches.
//!
//! Patterns are intentionally conservative: false positives are worse than a
//! missed match because downstream callers will display the redacted text to
//! end users. Where format validation is feasible (Luhn for credit cards, ISO
//! prefix for IBAN, area lookup for SSN) it is applied here so the engine only
//! reports verifiable PII.
//!
//! Pattern source attribution: regex shapes are derived from `censgate/redact`
//! (Apache-2.0) and adapted to the Rust `regex` crate (no look-around) while
//! keeping the same coverage envelope.

pub mod credit_card;
pub mod date_of_birth;
pub mod email;
pub mod iban;
pub mod ip_address;
pub(crate) mod national;
pub mod phone;
pub mod postal_code;
pub mod ssn;
pub mod swift_bic;

use crate::types::redaction::PiiCategory;
use std::convert::Infallible;

#[derive(Clone, Copy)]
pub(super) struct BorrowedMatch<'s> {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) text: &'s str,
    /// National identifier detector that validated the span, if any.
    pub(super) detector: Option<&'static national::Detector>,
}

/// One detected PII span in the input text.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PatternMatch {
    /// Inclusive byte-offset start of the match in the source text.
    pub start: usize,
    /// Exclusive byte-offset end of the match.
    pub end: usize,
    /// Category the match belongs to.
    pub category: PiiCategory,
    /// Matched substring (owned copy — pattern engine returns owned data so the
    /// caller can free the original text if needed before replacement).
    pub text: String,
    /// ISO 3166-1 alpha-2 country of a national identifier match (e.g. `"DE"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    /// Identifier of a national identifier match (e.g. `"de.tax_id"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
}

impl PatternMatch {
    pub(super) fn from_borrowed(matched: BorrowedMatch<'_>, category: &PiiCategory) -> Self {
        Self {
            start: matched.start,
            end: matched.end,
            category: category.clone(),
            text: matched.text.to_string(),
            country: matched.detector.map(|detector| detector.country.to_string()),
            identifier: matched.detector.map(|detector| detector.id.to_string()),
        }
    }
}

/// Scan `text` for every PII category in `categories` and return all matches
/// in source-byte order.
///
/// When `categories` is empty the default set is scanned: email, phone, SSN, credit card,
/// postal code, IP address, IBAN and SWIFT/BIC. Date of birth and the national identifier
/// categories are opt-in and run only when listed.
/// Person / Organization / Location are *not* covered by the pattern engine —
/// they must be supplied by a NER backend through the redaction engine.
pub fn scan_text(text: &str, categories: &[PiiCategory]) -> Vec<PatternMatch> {
    scan_text_normalized(text, categories, &[])
}

/// [`scan_text`] with the national identifier categories narrowed to
/// `countries`, ISO 3166-1 alpha-2 codes read as `RedactionConfig::countries`
/// is: case-insensitive, `UK` as `GB` and `EL` as `GR`; empty means every
/// country.
///
/// # Errors
///
/// A malformed code, or one with no detectors, is the validation error
/// `RedactionConfig::validate` reports for it.
pub fn scan_text_in(text: &str, categories: &[PiiCategory], countries: &[String]) -> crate::Result<Vec<PatternMatch>> {
    let countries = crate::core::config::redaction::normalize_countries(countries)?;
    Ok(scan_text_normalized(text, categories, &countries))
}

/// Country codes with at least one national, phone, postal-code or date-of-birth
/// table, sorted and deduplicated.
pub(crate) fn supported_countries() -> Vec<&'static str> {
    let mut codes = national::supported_countries();
    codes.extend(phone::supported_countries());
    codes.extend(postal_code::supported_countries());
    codes.extend(date_of_birth::supported_countries());
    codes.sort_unstable();
    codes.dedup();
    codes
}

/// [`scan_text_in`] for `countries` already normalised by
/// `RedactionConfig::normalized_countries`.
pub(super) fn scan_text_normalized(text: &str, categories: &[PiiCategory], countries: &[String]) -> Vec<PatternMatch> {
    let active: Vec<PiiCategory> = if categories.is_empty() {
        default_pattern_categories()
    } else {
        categories.to_vec()
    };

    let mut all = Vec::new();
    for category in &active {
        all.extend(collect_matches_in(text, category, countries));
    }
    all.sort_by_key(|m| m.start);
    all
}

fn collect_matches(text: &str, category: &PiiCategory) -> Vec<PatternMatch> {
    collect_matches_in(text, category, &[])
}

fn collect_matches_in(text: &str, category: &PiiCategory, countries: &[String]) -> Vec<PatternMatch> {
    let mut matches = Vec::new();
    let result = visit_category_in(
        text,
        category,
        countries,
        &mut |_| Ok::<_, Infallible>(()),
        &mut |matched| {
            matches.push(PatternMatch::from_borrowed(matched, category));
            Ok(())
        },
        &mut |_| Ok(()),
    );
    match result {
        Ok(()) => matches,
        Err(never) => match never {},
    }
}

#[cfg(test)]
pub(super) fn visit_category<'s, E>(
    text: &'s str,
    category: &PiiCategory,
    candidate: &mut impl FnMut(BorrowedMatch<'s>) -> Result<(), E>,
    eligible: &mut impl FnMut(BorrowedMatch<'s>) -> Result<(), E>,
) -> Result<(), E> {
    visit_category_in(text, category, &[], candidate, eligible, &mut |_| Ok(()))
}

/// Visit the candidates and eligible matches of `category`. `scratch` is passed
/// the bytes of each allocation a national identifier scan buffers before it
/// reports its matches; the other categories buffer nothing.
pub(super) fn visit_category_in<'s, E>(
    text: &'s str,
    category: &PiiCategory,
    countries: &[String],
    candidate: &mut impl FnMut(BorrowedMatch<'s>) -> Result<(), E>,
    eligible: &mut impl FnMut(BorrowedMatch<'s>) -> Result<(), E>,
    scratch: &mut impl FnMut(usize) -> Result<(), E>,
) -> Result<(), E> {
    match category {
        PiiCategory::CreditCard => credit_card::visit_matches(text, candidate, eligible),
        PiiCategory::Email => email::visit_matches(text, candidate, eligible),
        PiiCategory::Phone => phone::visit_matches(text, countries, candidate, eligible),
        PiiCategory::Ssn => ssn::visit_matches(text, candidate, eligible),
        PiiCategory::IpAddress => ip_address::visit_matches(text, candidate, eligible),
        PiiCategory::Iban => iban::visit_matches(text, candidate, eligible),
        PiiCategory::SwiftBic => swift_bic::visit_matches(text, candidate, eligible),
        PiiCategory::PostalCode => postal_code::visit_matches(text, countries, candidate, eligible),
        PiiCategory::NationalId
        | PiiCategory::TaxId
        | PiiCategory::SocialSecurityId
        | PiiCategory::HealthInsuranceId
        | PiiCategory::IdentityDocument
        | PiiCategory::PassportNumber
        | PiiCategory::DriverLicense
        | PiiCategory::VatId => national::visit_matches(text, category, countries, candidate, eligible, scratch),
        PiiCategory::DateOfBirth => date_of_birth::visit_matches(text, countries, candidate, eligible),
        PiiCategory::Person | PiiCategory::Organization | PiiCategory::Location | PiiCategory::Custom(_) => Ok(()),
    }
}

/// Default set of pattern-detectable categories — used when callers leave the
/// configured category set empty. The national identifier categories are opt-in.
pub(super) fn default_pattern_categories() -> Vec<PiiCategory> {
    vec![
        PiiCategory::Email,
        PiiCategory::Phone,
        PiiCategory::Ssn,
        PiiCategory::CreditCard,
        PiiCategory::PostalCode,
        PiiCategory::IpAddress,
        PiiCategory::Iban,
        PiiCategory::SwiftBic,
    ]
}

#[cfg(test)]
mod owned_output_tests;

#[cfg(test)]
mod borrowed_visitor_tests;
