//! Driver-licence number detectors.
//!
//! - `gb.driver_license`: the 16-character DVLA number derived from surname, birth date and
//!   initials. Strong: the padding rules and the date fields leave few random matches.
//!   The printed form that appends the two issue digits is a second detector that reports only the
//!   sixteen characters.
//! - `es.driver_license`: the DNI or NIE of the holder, mod-23 letter checked, behind a keyword.
//! - `br.driver_license`: the CNH registration number, two modulo-11 check digits, behind a keyword.
//! - `fr`, `it`, `nl`, `pl`, `ie`: structure only, no public check digit; always behind a keyword.
//!
//! Not detected: Australian, Canadian and United States numbers, which are issued per state or
//! province with no national layout, and the Danish, Finnish, Norwegian, Swedish and German numbers,
//! whose layout is not published by the issuing authority.

mod br;
mod es;
mod fr;
mod gb;
mod ie;
mod it;
mod nl;
mod pl;

use super::{Detector, Tier};
use crate::types::redaction::PiiCategory;

/// Driver-licence detectors in registry order.
pub(crate) static DETECTORS: [Detector; 9] = [
    Detector {
        id: "gb.driver_license",
        country: "GB",
        category: PiiCategory::DriverLicense,
        candidate: &gb::CANDIDATE,
        validate: gb::validate,
        report: None,
        // Padded surname, consistent decade and year digits, a real date and a letter-digit-letter tail. ~keep
        tier: Tier::Strong,
        keywords: gb::KEYWORDS,
    },
    Detector {
        id: "gb.driver_license",
        country: "GB",
        category: PiiCategory::DriverLicense,
        candidate: &gb::CANDIDATE_WITH_ISSUE,
        validate: gb::validate_with_issue,
        report: Some(0..16),
        // Same sixteen characters as above followed by the two issue digits. ~keep
        tier: Tier::Strong,
        keywords: gb::KEYWORDS,
    },
    Detector {
        id: "es.driver_license",
        country: "ES",
        category: PiiCategory::DriverLicense,
        candidate: &es::CANDIDATE,
        validate: es::validate,
        report: None,
        // The holder's DNI or NIE: one random shape in 23 passes the letter check. ~keep
        tier: Tier::Contextual,
        keywords: es::KEYWORDS,
    },
    Detector {
        id: "fr.driver_license",
        country: "FR",
        category: PiiCategory::DriverLicense,
        candidate: &fr::CANDIDATE,
        validate: fr::validate,
        report: None,
        // Twelve plain digits with no check digit. ~keep
        tier: Tier::Contextual,
        keywords: fr::KEYWORDS,
    },
    Detector {
        id: "it.driver_license",
        country: "IT",
        category: PiiCategory::DriverLicense,
        candidate: &it::CANDIDATE,
        validate: it::validate,
        report: None,
        // The closing letter is not verified, so any letter-digits-letter code passes. ~keep
        tier: Tier::Contextual,
        keywords: it::KEYWORDS,
    },
    Detector {
        id: "nl.driver_license",
        country: "NL",
        category: PiiCategory::DriverLicense,
        candidate: &nl::CANDIDATE,
        validate: nl::validate,
        report: None,
        // Ten plain digits with no check digit. ~keep
        tier: Tier::Contextual,
        keywords: nl::KEYWORDS,
    },
    Detector {
        id: "pl.driver_license",
        country: "PL",
        category: PiiCategory::DriverLicense,
        candidate: &pl::CANDIDATE,
        validate: pl::validate,
        report: None,
        // The slash layout also fits case and reference numbers. ~keep
        tier: Tier::Contextual,
        keywords: pl::KEYWORDS,
    },
    Detector {
        id: "ie.driver_license",
        country: "IE",
        category: PiiCategory::DriverLicense,
        candidate: &ie::CANDIDATE,
        validate: ie::validate,
        report: None,
        // Nine plain digits with no check digit. ~keep
        tier: Tier::Contextual,
        keywords: ie::KEYWORDS,
    },
    Detector {
        id: "br.driver_license",
        country: "BR",
        category: PiiCategory::DriverLicense,
        candidate: &br::CANDIDATE,
        validate: br::validate,
        report: None,
        // Two modulo-11 digits leave about one random 11-digit run in 100, a shape shared with the CPF. ~keep
        tier: Tier::Contextual,
        keywords: br::KEYWORDS,
    },
];

#[cfg(test)]
mod test_support {
    use super::super::super::scan_text_in;
    use crate::types::redaction::PiiCategory;

    /// `(text, identifier)` of every driver-licence match for `country`.
    pub(super) fn found(text: &str, country: &str) -> Vec<(String, String)> {
        let countries = vec![country.to_string()];
        scan_text_in(text, &[PiiCategory::DriverLicense], &countries)
            .expect("country is supported")
            .into_iter()
            .map(|m| (m.text, m.identifier.expect("national match carries its identifier")))
            .collect()
    }

    pub(super) fn one(text: &str, id: &str) -> Vec<(String, String)> {
        vec![(text.to_string(), id.to_string())]
    }
}
