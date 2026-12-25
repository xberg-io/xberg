//! Redaction & anonymisation output types.
//!
//! Produced by the redaction post-processor
//! (`crates/xberg/src/text/redaction/`) and attached to
//! [`ExtractedDocument::redaction_report`](super::extraction::ExtractedDocument::redaction_report).
//!
//! Redaction is a **Late-stage** post-processor: it always runs after NER,
//! summarisation, translation, page classification, and captioning have populated
//! their own fields. The processor rewrites `result.content`, `result.formatted_content`,
//! every `result.chunks[i].content`, and the textual fields of `result.entities`,
//! `summary`, `translation`, `page_classifications`. Image bytes and map keys are left as
//! they are, and a step that calls a model before redaction receives the original text; see
//! [`RedactionConfig`](crate::core::config::redaction::RedactionConfig). This struct is the
//! audit trail of what was found.

use serde::{Deserialize, Serialize};

/// Audit report describing what the redaction processor found and how it replaced it.
///
/// The redactor returns this alongside the rewritten content so compliance, replay, and
/// audit-log consumers can see exactly what fired. Offsets are relative to the *original*
/// pre-redaction `content` and are intended for audit reconstruction only — the original
/// bytes are dropped at the end of the pipeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct RedactionReport {
    /// Individual redaction findings in original-source byte order.
    pub findings: Vec<RedactionFinding>,
    /// Total number of redactions applied across the document.
    pub total_redacted: u32,
}

/// One redaction event: which span was rewritten, why, and with what.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct RedactionFinding {
    /// Byte-offset start in the original (pre-redaction) `ExtractedDocument::content`.
    pub start: u32,
    /// Byte-offset end (exclusive) in the original `ExtractedDocument::content`.
    pub end: u32,
    /// PII category that fired this redaction.
    pub category: PiiCategory,
    /// Strategy applied to this finding (mask, hash, token-replace, drop).
    pub strategy: RedactionStrategy,
    /// String that replaced the original mention. Always present; for `Drop` the
    /// replacement is the empty string.
    pub replacement_token: String,
    /// ISO 3166-1 alpha-2 code of the country whose identifier fired, for the
    /// national identifier categories (e.g. `"DE"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "alef-meta", alef(since = "1.6.0"))]
    pub country: Option<String>,
    /// Identifier that fired, for the national identifier categories (e.g. `"de.tax_id"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "alef-meta", alef(since = "1.6.0"))]
    pub identifier: Option<String>,
}

/// Strategy applied when a PII match is rewritten.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum RedactionStrategy {
    /// Replace the matched span with a fixed mask token (default `"[REDACTED]"`).
    #[default]
    Mask,
    /// Replace with a SHA-256 hash of the original value (truncated to 16 hex chars).
    /// Lets downstream consumers do equality joins without recovering the source.
    Hash,
    /// Replace with a per-category running token (`"[PERSON_1]"`, `"[PERSON_2]"`, …)
    /// so the same person referenced twice gets the same token within the document.
    TokenReplace,
    /// Delete the matched span entirely.
    Drop,
}

/// PII categories the pattern engine recognises.
///
/// Variants are append-only: generated FFI bindings number them by position, so a
/// new variant goes after the last one, never between existing ones.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum PiiCategory {
    /// Email address (e.g. `user@example.com`).
    Email,
    /// Phone number in any common format.
    Phone,
    /// US Social Security Number.
    Ssn,
    /// Payment card number (Visa, Mastercard, Amex, etc.).
    CreditCard,
    /// Postal / ZIP code.
    PostalCode,
    /// IPv4 or IPv6 address.
    IpAddress,
    /// International Bank Account Number.
    Iban,
    /// SWIFT / BIC bank identifier code.
    SwiftBic,
    /// Date of birth.
    DateOfBirth,
    /// Person name, surfaced by the optional NER backend.
    Person,
    /// Organization name, surfaced by the optional NER backend.
    Organization,
    /// Location, surfaced by the optional NER backend.
    Location,
    /// Caller-supplied custom category (e.g. internal employee IDs).
    ///
    /// Surfaced by the redaction engine when a hit comes from
    /// [`RedactionConfig::custom_terms`](crate::core::config::redaction::RedactionConfig::custom_terms)
    /// or [`RedactionConfig::custom_patterns`](crate::core::config::redaction::RedactionConfig::custom_patterns).
    /// The string is the label passed alongside the term/pattern. Use those
    /// fields rather than constructing `Custom` directly via the
    /// `categories` filter — the pattern engine cannot detect arbitrary text
    /// from a category name alone.
    Custom(String),
    /// National identity or citizen number. Opt-in; narrowed by `RedactionConfig::countries`.
    #[cfg_attr(feature = "alef-meta", alef(since = "1.6.0"))]
    NationalId,
    /// Personal tax identification number (e.g. the German Steuer-IdNr). Opt-in.
    #[cfg_attr(feature = "alef-meta", alef(since = "1.6.0"))]
    TaxId,
    /// Social security or pension insurance number. Opt-in.
    #[cfg_attr(feature = "alef-meta", alef(since = "1.6.0"))]
    SocialSecurityId,
    /// Health insurance number. Opt-in.
    #[cfg_attr(feature = "alef-meta", alef(since = "1.6.0"))]
    HealthInsuranceId,
    /// Identity card or other identity document number. Opt-in.
    #[cfg_attr(feature = "alef-meta", alef(since = "1.6.0"))]
    IdentityDocument,
    /// Passport number. Opt-in.
    #[cfg_attr(feature = "alef-meta", alef(since = "1.6.0"))]
    PassportNumber,
    /// Driving licence number. Opt-in. Detected for GB, ES, FR, IE and BR.
    #[cfg_attr(feature = "alef-meta", alef(since = "1.6.0"))]
    DriverLicense,
    /// VAT identification number. Opt-in. Detected for the 27 EU member states and GB, with
    /// the country prefix.
    #[cfg_attr(feature = "alef-meta", alef(since = "1.6.0"))]
    VatId,
}

impl Default for PiiCategory {
    fn default() -> Self {
        Self::Custom(String::new())
    }
}

impl From<String> for PiiCategory {
    fn from(s: String) -> Self {
        match s.as_str() {
            "email" => Self::Email,
            "phone" => Self::Phone,
            "ssn" => Self::Ssn,
            "credit_card" => Self::CreditCard,
            "postal_code" => Self::PostalCode,
            "ip_address" => Self::IpAddress,
            "iban" => Self::Iban,
            "swift_bic" => Self::SwiftBic,
            "date_of_birth" => Self::DateOfBirth,
            "person" => Self::Person,
            "organization" => Self::Organization,
            "location" => Self::Location,
            "national_id" => Self::NationalId,
            "tax_id" => Self::TaxId,
            "social_security_id" => Self::SocialSecurityId,
            "health_insurance_id" => Self::HealthInsuranceId,
            "identity_document" => Self::IdentityDocument,
            "passport_number" => Self::PassportNumber,
            "driver_license" => Self::DriverLicense,
            "vat_id" => Self::VatId,
            other => Self::Custom(other.to_string()),
        }
    }
}

impl std::str::FromStr for PiiCategory {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self::from(s.to_string()))
    }
}

impl TryFrom<&str> for RedactionStrategy {
    type Error = crate::XbergError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        match value {
            "mask" => Ok(Self::Mask),
            "hash" => Ok(Self::Hash),
            "token_replace" => Ok(Self::TokenReplace),
            "drop" => Ok(Self::Drop),
            _ => Err(crate::XbergError::validation(format!(
                "invalid RedactionStrategy value `{value}`; expected one of: mask, hash, token_replace, drop"
            ))),
        }
    }
}

impl std::str::FromStr for RedactionStrategy {
    type Err = crate::XbergError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::try_from(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_redaction_strategy_parsing_accepts_every_wire_value() {
        for (value, expected) in [
            ("mask", RedactionStrategy::Mask),
            ("hash", RedactionStrategy::Hash),
            ("token_replace", RedactionStrategy::TokenReplace),
            ("drop", RedactionStrategy::Drop),
        ] {
            assert_eq!(
                RedactionStrategy::try_from(value).expect("known strategies must parse"),
                expected
            );
        }
    }

    #[test]
    fn strict_redaction_strategy_parsing_rejects_unknown_values() {
        let error = RedactionStrategy::try_from("erase").expect_err("unknown strategies must be rejected");

        assert_eq!(
            error.to_string(),
            "Validation error: invalid RedactionStrategy value `erase`; expected one of: mask, hash, token_replace, drop"
        );
    }

    #[test]
    fn should_reject_unknown_redaction_strategy_when_parsing_with_from_str() {
        let error = "erase"
            .parse::<RedactionStrategy>()
            .expect_err("unknown strategies must not fall back to a default");

        assert_eq!(
            error.to_string(),
            "Validation error: invalid RedactionStrategy value `erase`; expected one of: mask, hash, token_replace, drop"
        );
        assert_eq!(
            "drop"
                .parse::<RedactionStrategy>()
                .expect("known strategies must parse"),
            RedactionStrategy::Drop
        );
    }

    #[test]
    fn redaction_config_deserialization_rejects_unknown_strategy() {
        let error = serde_json::from_str::<crate::RedactionConfig>(r#"{"strategy":"erase"}"#)
            .expect_err("unknown strategies must not cross the JSON configuration boundary");

        assert!(error.to_string().contains("unknown variant `erase`"));
    }
}
