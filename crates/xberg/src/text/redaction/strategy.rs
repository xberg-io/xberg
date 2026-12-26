//! Replacement strategy implementations.
//!
//! Maps each [`RedactionStrategy`] to a function that produces the replacement
//! token for a single matched span. The `TokenReplace` strategy is stateful
//! across a document — counters are stored in [`TokenCounter`] which the
//! engine threads through every match.

use crate::types::redaction::{PiiCategory, RedactionStrategy};
use ahash::AHashMap;
use sha2::{Digest, Sha256};

/// Running counter per token label for [`RedactionStrategy::TokenReplace`].
#[derive(Debug, Default, Clone)]
pub struct TokenCounter {
    counts: AHashMap<String, u32>,
    /// Memoization per token label so the same original value yields the same token
    /// twice in the same document.
    cache: AHashMap<(String, String), String>,
}

impl TokenCounter {
    /// Create a fresh counter with no previous state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Allocate the next token for `category` and `original`. If the original
    /// has been seen before under the same token label, the same token is reused.
    /// The token label is the upper-cased category name, so categories whose names
    /// differ only in case share one numbering.
    #[cfg_attr(alef, alef(skip))]
    pub fn next_token(&mut self, category: &PiiCategory, original: &str) -> String {
        let cat_label = category_label_str(category).to_ascii_uppercase();
        let key = (cat_label.clone(), original.to_string());
        if let Some(existing) = self.cache.get(&key) {
            return existing.clone();
        }
        let count = self.counts.entry(cat_label.clone()).or_insert(0);
        *count += 1;
        let token = format!("[{cat_label}_{count}]");
        self.cache.insert(key, token.clone());
        token
    }

    /// Token to original-text view of every allocation made so far. The
    /// counter's dedup cache holds exactly the `TokenReplace` substitutions
    /// (no other strategy allocates tokens), so this is the complete
    /// rehydration map for the pass that used this counter.
    #[cfg(feature = "redaction-rehydrate")]
    #[cfg_attr(alef, alef(skip))]
    pub fn rehydration_map(&self) -> super::rehydration::RehydrationMap {
        self.cache
            .iter()
            .map(|((_category, original), token)| (token.clone(), original.clone()))
            .collect()
    }
}

/// Apply `strategy` to `original` for `category` and return the replacement token.
///
/// The optional `counter` is required for [`RedactionStrategy::TokenReplace`];
/// other strategies ignore it.
#[cfg_attr(alef, alef(skip))]
pub fn apply_strategy(
    strategy: RedactionStrategy,
    original: &str,
    category: &PiiCategory,
    counter: &mut TokenCounter,
) -> String {
    match strategy {
        RedactionStrategy::Mask => "[REDACTED]".to_string(),
        RedactionStrategy::Hash => {
            let mut hasher = Sha256::new();
            hasher.update(original.as_bytes());
            let digest = hasher.finalize();
            let hex = hex::encode(digest);
            format!("[HASH:{}]", &hex[..16])
        }
        RedactionStrategy::TokenReplace => counter.next_token(category, original),
        RedactionStrategy::Drop => String::new(),
    }
}

/// A built-in category's wire name, or the custom label.
pub(super) fn category_label_str(category: &PiiCategory) -> &str {
    match category {
        PiiCategory::Email => "email",
        PiiCategory::Phone => "phone",
        PiiCategory::Ssn => "ssn",
        PiiCategory::CreditCard => "credit_card",
        PiiCategory::PostalCode => "postal_code",
        PiiCategory::IpAddress => "ip_address",
        PiiCategory::Iban => "iban",
        PiiCategory::SwiftBic => "swift_bic",
        PiiCategory::DateOfBirth => "date_of_birth",
        PiiCategory::Person => "person",
        PiiCategory::Organization => "organization",
        PiiCategory::Location => "location",
        PiiCategory::NationalId => "national_id",
        PiiCategory::TaxId => "tax_id",
        PiiCategory::SocialSecurityId => "social_security_id",
        PiiCategory::HealthInsuranceId => "health_insurance_id",
        PiiCategory::IdentityDocument => "identity_document",
        PiiCategory::PassportNumber => "passport_number",
        PiiCategory::DriverLicense => "driver_license",
        PiiCategory::VatId => "vat_id",
        PiiCategory::Custom(label) => label,
    }
}

/// Every built-in variant. The exhaustive match fails to compile when a
/// variant is added without being listed here.
#[cfg(test)]
pub(super) fn builtin_categories() -> Vec<PiiCategory> {
    let all = vec![
        PiiCategory::Email,
        PiiCategory::Phone,
        PiiCategory::Ssn,
        PiiCategory::CreditCard,
        PiiCategory::PostalCode,
        PiiCategory::IpAddress,
        PiiCategory::Iban,
        PiiCategory::SwiftBic,
        PiiCategory::DateOfBirth,
        PiiCategory::Person,
        PiiCategory::Organization,
        PiiCategory::Location,
        PiiCategory::NationalId,
        PiiCategory::TaxId,
        PiiCategory::SocialSecurityId,
        PiiCategory::HealthInsuranceId,
        PiiCategory::IdentityDocument,
        PiiCategory::PassportNumber,
        PiiCategory::DriverLicense,
        PiiCategory::VatId,
    ];
    for category in &all {
        match category {
            PiiCategory::Email
            | PiiCategory::Phone
            | PiiCategory::Ssn
            | PiiCategory::CreditCard
            | PiiCategory::PostalCode
            | PiiCategory::IpAddress
            | PiiCategory::Iban
            | PiiCategory::SwiftBic
            | PiiCategory::DateOfBirth
            | PiiCategory::Person
            | PiiCategory::Organization
            | PiiCategory::Location
            | PiiCategory::NationalId
            | PiiCategory::TaxId
            | PiiCategory::SocialSecurityId
            | PiiCategory::HealthInsuranceId
            | PiiCategory::IdentityDocument
            | PiiCategory::PassportNumber
            | PiiCategory::DriverLicense
            | PiiCategory::VatId
            | PiiCategory::Custom(_) => {}
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_labels_round_trip_through_the_wire_name() {
        for category in builtin_categories() {
            let label = category_label_str(&category).to_owned();
            assert_eq!(PiiCategory::from(label.clone()), category, "{label}");
            assert_eq!(
                serde_json::to_value(&category).expect("category serializes"),
                serde_json::Value::String(label)
            );
        }
    }

    #[test]
    fn test_mask_strategy() {
        let mut counter = TokenCounter::new();
        let token = apply_strategy(
            RedactionStrategy::Mask,
            "alice@example.com",
            &PiiCategory::Email,
            &mut counter,
        );
        assert_eq!(token, "[REDACTED]");
    }

    #[test]
    fn test_hash_strategy_is_deterministic() {
        let mut counter = TokenCounter::new();
        let a = apply_strategy(
            RedactionStrategy::Hash,
            "alice@example.com",
            &PiiCategory::Email,
            &mut counter,
        );
        let b = apply_strategy(
            RedactionStrategy::Hash,
            "alice@example.com",
            &PiiCategory::Email,
            &mut counter,
        );
        assert_eq!(a, b);
        assert!(a.starts_with("[HASH:"));
        assert_eq!(a.len(), "[HASH:0123456789abcdef]".len());
    }

    #[test]
    fn test_token_replace_reuses_for_same_value() {
        let mut counter = TokenCounter::new();
        let t1 = apply_strategy(
            RedactionStrategy::TokenReplace,
            "alice@example.com",
            &PiiCategory::Email,
            &mut counter,
        );
        let t2 = apply_strategy(
            RedactionStrategy::TokenReplace,
            "alice@example.com",
            &PiiCategory::Email,
            &mut counter,
        );
        let t3 = apply_strategy(
            RedactionStrategy::TokenReplace,
            "bob@example.com",
            &PiiCategory::Email,
            &mut counter,
        );
        assert_eq!(t1, "[EMAIL_1]");
        assert_eq!(t2, "[EMAIL_1]");
        assert_eq!(t3, "[EMAIL_2]");
    }

    #[test]
    fn should_number_labels_that_differ_only_in_case_together() {
        let mut counter = TokenCounter::new();
        let tokens: Vec<String> = [
            (PiiCategory::Email, "a@b.com"),
            (PiiCategory::Custom("Email".into()), "Project Falcon"),
            (PiiCategory::Custom("project".into()), "Osprey"),
            (PiiCategory::Custom("Project".into()), "Heron"),
            (PiiCategory::Custom("PROJECT".into()), "Osprey"),
        ]
        .iter()
        .map(|(category, original)| counter.next_token(category, original))
        .collect();
        assert_eq!(
            tokens,
            ["[EMAIL_1]", "[EMAIL_2]", "[PROJECT_1]", "[PROJECT_2]", "[PROJECT_1]"]
        );
    }

    #[test]
    fn test_drop_strategy() {
        let mut counter = TokenCounter::new();
        assert!(apply_strategy(RedactionStrategy::Drop, "x", &PiiCategory::Phone, &mut counter).is_empty());
    }
}
