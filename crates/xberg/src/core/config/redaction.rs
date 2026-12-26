//! Redaction & anonymisation configuration.
//!
//! When `ExtractionConfig::redaction` is `Some`, the redaction post-processor runs
//! as the Late stage of the pipeline and rewrites the text fields of the returned
//! `ExtractedDocument` using the configured strategy. Image bytes and map keys are
//! left as they are, and some stages that call a model run before it; see
//! [`RedactionConfig`].

use crate::Result;
use crate::types::redaction::{PiiCategory, RedactionStrategy};
use serde::de;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;
use std::str::FromStr;

/// Configuration for the redaction post-processor.
///
/// Redaction governs the returned result, not the traffic to a model provider. A
/// hosted LLM, VLM or embedding provider configured for the same extraction receives
/// unredacted text or images from VLM OCR, PDF region and formula reads, captioning,
/// NER (including [`ner`](Self::ner) with the LLM backend), summarisation,
/// translation, classification and the semantic chunker's embeddings. If that
/// matters, use local models, or redact in a first extraction and run the text
/// enrichment over the redacted result in a second step. Image bytes and map keys in
/// the result are not rewritten, so image steps still see the original pictures.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "alef-meta", alef(since = "1.0.0"))]
pub struct RedactionConfig {
    /// Categories to redact. Empty selects the default pattern categories, plus
    /// person, organization and location when `ner` is set. The national
    /// identifier categories are never defaults: select them explicitly. Selecting
    /// person, organization or location without `ner` is a validation error.
    #[serde(default)]
    #[cfg_attr(feature = "api", schema(value_type = Vec<PiiCategory>))]
    pub categories: HashSet<PiiCategory>,
    /// Strategy applied to every match.
    #[serde(default)]
    pub strategy: RedactionStrategy,
    /// Optional NER backend — required to redact PERSON / ORGANIZATION / LOCATION
    /// categories (the pure-Rust pattern engine only covers regex-detectable PII).
    /// Setting it in a build without the `ner` feature is a validation error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ner: Option<super::ner::NerConfig>,
    /// When `true`, chunk byte ranges are kept consistent with the rewritten content by
    /// adjusting `byte_start` / `byte_end` after replacement. When `false`, chunk byte
    /// ranges still refer to the *original* content offsets — useful when downstream
    /// consumers want to map findings back to the original document.
    #[serde(default = "default_preserve_offsets")]
    pub preserve_offsets: bool,
    /// Arbitrary user-supplied literal terms to redact.
    ///
    /// Each term is treated as a regex hit against the document, surfacing as
    /// `PiiCategory::Custom(label)` in [`RedactionFinding`](crate::types::redaction::RedactionFinding)
    /// where `label` is the per-term label. A label that contains the term's value, as
    /// [`RedactionTerm::literal`] sets it, is reported as `custom` so that the value is not
    /// written into the report or a replacement token.
    /// Case-insensitive by default; set [`RedactionTerm::case_sensitive`] for exact match.
    ///
    /// Use this when you need to redact tenant-specific tokens (employee IDs,
    /// project codes, internal product names) without writing a custom plugin.
    #[serde(default)]
    pub custom_terms: Vec<RedactionTerm>,
    /// Arbitrary user-supplied regex patterns to redact.
    ///
    /// Same surfacing semantics as [`custom_terms`](Self::custom_terms): each
    /// hit becomes a `PiiCategory::Custom(label)` finding. Patterns are validated
    /// at config-construction time via [`RedactionConfig::validate`].
    #[serde(default)]
    pub custom_patterns: Vec<RedactionPattern>,
    /// Findings supplied inline by an external inspection engine. ~keep
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<ExternalRedactionFinding>,
    /// Minimum accepted confidence for scored external findings. Findings without a score remain eligible. ~keep
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "alef-meta", alef(since = "1.3.1"))]
    pub min_score: Option<f32>,
    /// JSON array or JSON Lines file containing external findings. ~keep
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(value_type = Option<String>))]
    pub findings_path: Option<PathBuf>,
    /// Unit used by configured findings that derive their text from offsets. ~keep
    #[serde(default)]
    pub findings_offset_encoding: RedactionOffsetEncoding,
    /// ISO 3166-1 alpha-2 codes narrowing the national identifier categories
    /// (`tax_id`, `passport_number`, ...) to these countries. Empty means every
    /// country. Codes are case-insensitive; `UK` is read as `GB` and `EL` as `GR`.
    /// A code with no detectors is a validation error.
    #[serde(default)]
    #[cfg_attr(feature = "alef-meta", alef(since = "1.6.0"))]
    pub countries: Vec<String>,
}

/// One finding reported by an external content-inspection engine.
///
/// Unknown fields are ignored, so an engine's raw output can be passed as is.
/// Presidio, AWS Comprehend, Azure Language, and GCP DLP payload fields are
/// accepted as aliases. GCP's ordered likelihood buckets are normalized to
/// evenly spaced scores from `0.0` through `1.0`; `LIKELIHOOD_UNSPECIFIED`
/// maps to `0.5`, matching GCP's documented `POSSIBLE` default. ~keep
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "alef-meta", alef(since = "1.3.1"))]
pub struct ExternalRedactionFinding {
    /// Engine category, surfaced as `PiiCategory::Custom(label)`.
    pub label: String,
    /// Literal value to redact. When absent, it is read from `content` at
    /// `start..end` under the requested [`RedactionOffsetEncoding`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Start offset (inclusive) into `content`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<u32>,
    /// End offset (exclusive) into `content`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<u32>,
    /// Engine confidence in `[0.0, 1.0]`; filtered by [`RedactionConfig::min_score`] when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f32>,
}

#[derive(Deserialize)]
struct ExternalRedactionFindingWire {
    #[serde(default, alias = "entity_type", alias = "Type", alias = "category")]
    label: Option<String>,
    #[serde(default, alias = "Text")]
    text: Option<String>,
    #[serde(default, alias = "BeginOffset", alias = "offset")]
    start: Option<VendorOffset>,
    #[serde(default, alias = "EndOffset")]
    end: Option<VendorOffset>,
    #[serde(default, alias = "Score", alias = "confidenceScore")]
    score: Option<f32>,
    #[serde(default)]
    length: Option<VendorOffset>,
    #[serde(default, rename = "infoType")]
    info_type: Option<GcpInfoType>,
    #[serde(default)]
    location: Option<GcpLocation>,
    #[serde(default)]
    likelihood: Option<GcpLikelihood>,
}

#[derive(Deserialize)]
struct GcpInfoType {
    name: Option<String>,
}

#[derive(Deserialize)]
struct GcpLocation {
    #[serde(default, rename = "codepointRange")]
    codepoint_range: Option<GcpCodepointRange>,
}

#[derive(Deserialize)]
struct GcpCodepointRange {
    start: Option<VendorOffset>,
    end: Option<VendorOffset>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum VendorOffset {
    Number(u64),
    String(String),
}

impl VendorOffset {
    fn into_u32<E>(self, field: &str) -> std::result::Result<u32, E>
    where
        E: de::Error,
    {
        let value = match self {
            Self::Number(value) => value,
            Self::String(value) => value
                .parse::<u64>()
                .map_err(|_| E::custom(format!("{field} must be a non-negative integer")))?,
        };
        u32::try_from(value).map_err(|_| E::custom(format!("{field} exceeds the supported u32 range")))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum GcpLikelihood {
    LikelihoodUnspecified,
    VeryUnlikely,
    Unlikely,
    Possible,
    Likely,
    VeryLikely,
}

impl GcpLikelihood {
    fn normalized_score(self) -> f32 {
        match self {
            Self::VeryUnlikely => 0.0,
            Self::Unlikely => 0.25,
            Self::LikelihoodUnspecified | Self::Possible => 0.5,
            Self::Likely => 0.75,
            Self::VeryLikely => 1.0,
        }
    }
}

impl<'de> Deserialize<'de> for ExternalRedactionFinding {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let ExternalRedactionFindingWire {
            label,
            text,
            start,
            end,
            score,
            length,
            info_type,
            location,
            likelihood,
        } = ExternalRedactionFindingWire::deserialize(deserializer)?;
        let (nested_start, nested_end) = location
            .and_then(|location| location.codepoint_range)
            .map(|range| (range.start, range.end))
            .unwrap_or_default();

        let label = label
            .or_else(|| info_type.and_then(|info_type| info_type.name))
            .ok_or_else(|| de::Error::missing_field("label"))?;
        let start = start
            .or(nested_start)
            .map(|offset| offset.into_u32::<D::Error>("start"))
            .transpose()?;
        let mut end = end.map(|offset| offset.into_u32::<D::Error>("end")).transpose()?;

        if end.is_none()
            && let Some(length) = length
        {
            let length = length.into_u32::<D::Error>("length")?;
            let offset = start.ok_or_else(|| de::Error::custom("length requires offset"))?;
            end = Some(
                offset
                    .checked_add(length)
                    .ok_or_else(|| de::Error::custom("offset + length exceeds the supported u32 range"))?,
            );
        }
        if end.is_none() {
            end = nested_end
                .map(|offset| offset.into_u32::<D::Error>("end"))
                .transpose()?;
        }

        Ok(Self {
            label,
            text,
            start,
            end,
            score: score.or_else(|| likelihood.map(GcpLikelihood::normalized_score)),
        })
    }
}

impl ExternalRedactionFinding {
    pub(crate) fn validate(&self, location: &str) -> Result<()> {
        let invalid = |reason: &str| Err(crate::XbergError::validation(format!("{location}: {reason}")));
        if self.label.trim().is_empty() {
            return invalid("label is empty");
        }
        if let (Some(start), Some(end)) = (self.start, self.end)
            && start >= end
        {
            return invalid(&format!("start {start} is not before end {end}"));
        }
        match &self.text {
            Some(text) if text.trim().is_empty() => return invalid("text is empty"),
            Some(_) => {}
            None if self.start.is_none() || self.end.is_none() => {
                return invalid("needs either text or both start and end");
            }
            None => {}
        }
        if let Some(score) = self.score
            && !(score.is_finite() && (0.0..=1.0).contains(&score))
        {
            return invalid(&format!("score must be between 0.0 and 1.0, got {score}"));
        }
        Ok(())
    }
}

/// Unit that an external finding's `start` / `end` offsets count in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "alef-meta", alef(since = "1.3.1"))]
#[serde(rename_all = "snake_case")]
pub enum RedactionOffsetEncoding {
    /// UTF-8 byte offsets.
    Utf8Bytes,
    /// Unicode scalar value (code point) offsets, as Presidio reports them.
    #[default]
    UnicodeCodePoints,
    /// UTF-16 code unit offsets.
    Utf16CodeUnits,
}

impl FromStr for RedactionOffsetEncoding {
    type Err = crate::XbergError;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        crate::core::config::formats::parse_serde_name(value, || {
            format!(
                "unsupported redaction offset encoding `{value}`; expected utf8_bytes, unicode_code_points, or utf16_code_units"
            )
        })
    }
}

fn default_preserve_offsets() -> bool {
    true
}

fn default_case_sensitive() -> bool {
    false
}

/// One user-supplied literal term to redact.
///
/// Matched as a regex-escaped substring (so callers do not need to escape
/// metacharacters themselves). Case-insensitive by default — set
/// [`Self::case_sensitive`] to `true` for exact byte-match semantics.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct RedactionTerm {
    /// Custom category label surfaced in [`RedactionFinding::category`](crate::types::redaction::RedactionFinding::category).
    pub label: String,
    /// Literal value to match. Regex metacharacters are escaped automatically.
    pub value: String,
    /// When `true`, match the value as-is; otherwise match ASCII-case-insensitively.
    #[serde(default = "default_case_sensitive")]
    pub case_sensitive: bool,
}

impl RedactionTerm {
    /// Build a term without a label of its own (case-insensitive).
    ///
    /// Its findings are reported under the category `custom`.
    pub fn literal(value: impl Into<String>) -> Self {
        let v = value.into();
        Self {
            label: v.clone(),
            value: v,
            case_sensitive: false,
        }
    }

    /// Build a term with a custom label.
    pub fn labeled(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            case_sensitive: false,
        }
    }

    /// The category name findings carry: `label`, or `custom` when `label` contains the value.
    #[cfg(feature = "redaction")]
    pub(crate) fn category_label(&self) -> &str {
        if !self.value.is_empty() && self.label.to_lowercase().contains(&self.value.to_lowercase()) {
            "custom"
        } else {
            &self.label
        }
    }
}

/// One user-supplied regex pattern to redact.
///
/// The pattern is compiled with the Rust `regex` crate (no look-around). Case
/// sensitivity is encoded in the pattern via the `(?i)` inline flag when
/// [`Self::case_sensitive`] is `false`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct RedactionPattern {
    /// Custom category label surfaced in [`RedactionFinding::category`](crate::types::redaction::RedactionFinding::category).
    pub label: String,
    /// Regex pattern (Rust `regex` crate dialect — no look-around).
    pub pattern: String,
    /// When `true`, match case-sensitively; otherwise prepend `(?i)` to the regex.
    #[serde(default = "default_case_sensitive")]
    pub case_sensitive: bool,
}

impl RedactionPattern {
    /// Build a pattern with the given label (case-insensitive by default).
    pub fn labeled(label: impl Into<String>, pattern: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            pattern: pattern.into(),
            case_sensitive: false,
        }
    }
}

impl Default for RedactionConfig {
    fn default() -> Self {
        Self {
            categories: HashSet::new(),
            strategy: RedactionStrategy::default(),
            countries: Vec::new(),
            ner: None,
            preserve_offsets: true,
            custom_terms: Vec::new(),
            custom_patterns: Vec::new(),
            findings: Vec::new(),
            min_score: None,
            findings_path: None,
            findings_offset_encoding: RedactionOffsetEncoding::default(),
        }
    }
}

impl RedactionConfig {
    /// Validate user-supplied terms and patterns at config-construction time.
    ///
    /// Compiles every [`RedactionPattern::pattern`] (with the case-insensitive
    /// inline flag where applicable) and returns the first compilation error so
    /// the caller can reject the config before the redaction pipeline runs.
    /// Pure terms (regex-escaped) cannot fail to compile, but the function
    /// still rejects empty values to avoid degenerate zero-length matches.
    pub fn validate(&self) -> Result<()> {
        #[cfg(not(feature = "ner"))]
        if self.ner.is_some() {
            return Err(ner_feature_missing_error());
        }
        if let Some(min_score) = self.min_score
            && !(min_score.is_finite() && (0.0..=1.0).contains(&min_score))
        {
            return Err(crate::XbergError::validation(format!(
                "RedactionConfig.min_score must be between 0.0 and 1.0, got {min_score}"
            )));
        }
        // Errors name an entry by its index: labels and patterns can hold the text to redact. ~keep
        for (index, term) in self.custom_terms.iter().enumerate() {
            if term.value.is_empty() {
                return Err(crate::XbergError::validation(format!(
                    "RedactionConfig.custom_terms[{index}]: value is empty"
                )));
            }
        }
        for (index, pattern) in self.custom_patterns.iter().enumerate() {
            if pattern.pattern.is_empty() {
                return Err(crate::XbergError::validation(format!(
                    "RedactionConfig.custom_patterns[{index}]: pattern is empty"
                )));
            }
            let compiled = if pattern.case_sensitive {
                regex::Regex::new(&pattern.pattern)
            } else {
                regex::Regex::new(&format!("(?i){}", pattern.pattern))
            };
            if let Err(error) = compiled {
                // A syntax error quotes the pattern, so only the size limit message is passed on. ~keep
                let reason = match error {
                    regex::Error::CompiledTooBig(_) => format!(": {error}"),
                    _ => String::new(),
                };
                return Err(crate::XbergError::validation(format!(
                    "RedactionConfig.custom_patterns[{index}]: invalid regex{reason}"
                )));
            }
        }
        for (index, finding) in self.findings.iter().enumerate() {
            finding.validate(&format!("RedactionConfig.findings[{index}]"))?;
        }
        self.normalized_countries()?;
        #[cfg(target_arch = "wasm32")]
        if self.findings_path.is_some() {
            return Err(crate::XbergError::validation(
                "RedactionConfig.findings_path is not supported on wasm32; pass findings inline".to_string(),
            ));
        }
        Ok(())
    }

    /// Reject name categories that no configured backend can detect. Separate from [`Self::validate`]
    /// because `redact_with_entities` takes the entities from the caller. ~keep
    pub(crate) fn require_ner_for_name_categories(&self) -> Result<()> {
        let names_selected = [PiiCategory::Person, PiiCategory::Organization, PiiCategory::Location]
            .iter()
            .any(|category| self.categories.contains(category));
        if self.ner.is_none() && names_selected {
            return Err(crate::XbergError::validation(
                "RedactionConfig.categories: person, organization and location need RedactionConfig.ner",
            ));
        }
        Ok(())
    }
}

/// For the pipeline entry points that do not run [`super::ExtractionConfig::validate`].
#[cfg(not(feature = "redaction"))]
pub(crate) fn redaction_feature_missing_error() -> crate::XbergError {
    crate::XbergError::validation("`redaction` requires a build with the `redaction` feature")
}

#[cfg(not(feature = "ner"))]
pub(crate) fn ner_feature_missing_error() -> crate::XbergError {
    crate::XbergError::validation("RedactionConfig.ner requires a build with the `ner` feature")
}

/// Countries that have country-specific detectors or tables in this build.
#[cfg(feature = "redaction")]
fn supported_countries() -> Vec<&'static str> {
    crate::text::redaction::patterns::supported_countries()
}

/// Upper-case a country code and map the non-ISO aliases `UK` and `EL`.
fn normalize_country_code(raw: &str) -> String {
    let code = raw.trim().to_ascii_uppercase();
    match code.as_str() {
        "UK" => "GB".to_string(),
        "EL" => "GR".to_string(),
        _ => code,
    }
}

impl RedactionConfig {
    /// [`countries`](Self::countries) as [`normalize_countries`] reads them.
    ///
    /// # Errors
    ///
    /// The validation error of [`normalize_countries`].
    pub(crate) fn normalized_countries(&self) -> Result<Vec<String>> {
        normalize_countries(&self.countries)
    }
}

/// `countries` upper-cased, with `UK` mapped to `GB` and `EL` to `GR`,
/// duplicates dropped and the first occurrence's order kept.
///
/// # Errors
///
/// A code that is not two ASCII letters, or (with the `redaction` feature)
/// a code with no detectors, is a validation error that lists the supported codes.
pub(crate) fn normalize_countries(countries: &[String]) -> Result<Vec<String>> {
    let mut normalized: Vec<String> = Vec::with_capacity(countries.len());
    for (index, raw) in countries.iter().enumerate() {
        let code = normalize_country_code(raw);
        let well_formed = code.len() == 2 && code.bytes().all(|b| b.is_ascii_uppercase());
        #[cfg(feature = "redaction")]
        let supported = well_formed && supported_countries().iter().any(|supported| *supported == code);
        #[cfg(not(feature = "redaction"))]
        let supported = well_formed;
        if !supported {
            let (shown, reason) = if well_formed {
                (code.as_str(), "has no country-specific detectors")
            } else {
                (raw.as_str(), "is not an ISO 3166-1 alpha-2 code")
            };
            #[cfg(feature = "redaction")]
            let listed = supported_countries().join(", ");
            #[cfg(not(feature = "redaction"))]
            let listed = "none (built without the `redaction` feature)";
            return Err(crate::XbergError::validation(format!(
                "RedactionConfig.countries[{index}]: `{shown}` {reason}; supported: {listed}"
            )));
        }
        if !normalized.contains(&code) {
            normalized.push(code);
        }
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::ExternalRedactionFinding;
    use super::RedactionConfig;
    use super::{RedactionPattern, RedactionTerm};

    #[test]
    fn offset_encoding_parses_exactly_the_names_it_deserializes() {
        crate::core::config::formats::assert_parse_matches_serde::<super::RedactionOffsetEncoding>(
            &["utf8_bytes", "unicode_code_points", "utf16_code_units"],
            &["UTF8_BYTES", "utf8-bytes", "bytes"],
        );
    }

    fn with_countries(countries: &[&str]) -> RedactionConfig {
        RedactionConfig {
            countries: countries.iter().map(|code| code.to_string()).collect(),
            ..RedactionConfig::default()
        }
    }

    #[cfg(feature = "redaction")]
    #[test]
    fn countries_are_upper_cased_deduplicated_and_validated() {
        let config = with_countries(&["de", " DE ", "De"]);
        config.validate().expect("German detectors exist");
        assert_eq!(config.normalized_countries().expect("valid"), vec!["DE".to_string()]);
    }

    #[cfg(not(feature = "ner"))]
    #[test]
    fn ner_without_the_ner_feature_is_a_validation_error() {
        let config = RedactionConfig {
            ner: Some(crate::core::config::ner::NerConfig::default()),
            ..RedactionConfig::default()
        };

        match config.validate() {
            Err(crate::XbergError::Validation { message, .. }) => {
                assert_eq!(message, "RedactionConfig.ner requires a build with the `ner` feature");
            }
            other => panic!("expected a validation error, got {other:?}"),
        }
    }

    #[test]
    fn name_categories_need_a_ner_backend() {
        use crate::types::redaction::PiiCategory;

        for category in [PiiCategory::Person, PiiCategory::Organization, PiiCategory::Location] {
            let config = RedactionConfig {
                categories: [PiiCategory::Email, category.clone()].into_iter().collect(),
                ..RedactionConfig::default()
            };
            config.validate().expect("a caller can supply the entities");

            match config.require_ner_for_name_categories() {
                Err(crate::XbergError::Validation { message, .. }) => assert_eq!(
                    message,
                    "RedactionConfig.categories: person, organization and location need RedactionConfig.ner"
                ),
                other => panic!("{category:?}: expected a validation error, got {other:?}"),
            }
        }
        RedactionConfig::default()
            .require_ner_for_name_categories()
            .expect("the default categories need no backend");
    }

    #[test]
    fn empty_countries_mean_every_country() {
        let config = RedactionConfig::default();
        config.validate().expect("empty countries are valid");
        assert!(config.normalized_countries().expect("valid").is_empty());
    }

    #[test]
    fn uk_and_el_normalise_to_their_iso_codes() {
        assert_eq!(super::normalize_country_code("uk"), "GB");
        assert_eq!(super::normalize_country_code("UK"), "GB");
        assert_eq!(super::normalize_country_code("el"), "GR");
        assert_eq!(super::normalize_country_code(" de "), "DE");
        assert_eq!(super::normalize_country_code("fr"), "FR");
    }

    #[cfg(feature = "redaction")]
    #[test]
    fn uk_is_validated_as_gb() {
        let config = with_countries(&["uk"]);
        config.validate().expect("GB has phone and postal tables");
        assert_eq!(config.normalized_countries().expect("valid"), vec!["GB".to_string()]);
    }

    #[cfg(not(feature = "redaction"))]
    #[test]
    fn well_formed_codes_pass_without_the_detector_registry() {
        let config = with_countries(&["uk", "fr"]);
        assert_eq!(
            config.normalized_countries().expect("well-formed"),
            vec!["GB".to_string(), "FR".to_string()]
        );
    }

    #[test]
    fn malformed_country_code_is_a_validation_error() {
        for code in ["DEU", "D3", "", "Ü1"] {
            let message = with_countries(&[code])
                .validate()
                .expect_err("malformed codes are rejected")
                .to_string();
            assert!(
                message.contains("is not an ISO 3166-1 alpha-2 code"),
                "{code}: {message}"
            );
        }
    }

    #[cfg(feature = "redaction")]
    #[test]
    fn unknown_country_code_lists_the_supported_codes() {
        let message = with_countries(&["DE", "ZZ"])
            .validate()
            .expect_err("ZZ has no detectors")
            .to_string();
        assert!(
            message.contains("RedactionConfig.countries[1]: `ZZ` has no country-specific detectors"),
            "{message}"
        );
        let supported = super::supported_countries();
        assert!(supported.contains(&"DE"), "{supported:?}");
        assert!(
            message.ends_with(&format!("supported: {}", supported.join(", "))),
            "{message}"
        );
    }

    #[test]
    fn countries_deserialize_and_default_to_empty() {
        let config: RedactionConfig = serde_json::from_str(r#"{"countries":["de"]}"#).expect("countries parse");
        assert_eq!(config.countries, vec!["de".to_string()]);
        let config: RedactionConfig = serde_json::from_str("{}").expect("empty config parses");
        assert!(config.countries.is_empty());
    }

    #[test]
    fn should_deserialize_raw_azure_language_finding() {
        let finding: ExternalRedactionFinding = serde_json::from_str(
            r#"{
                "category": "Person",
                "text": "Ada",
                "offset": 7,
                "length": 3,
                "confidenceScore": 0.97,
                "warnings": []
            }"#,
        )
        .expect("raw Azure Language finding should deserialize");

        assert_eq!(finding.label, "Person");
        assert_eq!(finding.text.as_deref(), Some("Ada"));
        assert_eq!(finding.start, Some(7));
        assert_eq!(finding.end, Some(10));
        assert_eq!(finding.score, Some(0.97));
        finding
            .validate("Azure finding")
            .expect("Azure finding should validate");
    }

    #[test]
    fn should_deserialize_raw_gcp_dlp_finding() {
        let finding: ExternalRedactionFinding = serde_json::from_str(
            r#"{
                "infoType": {"name": "EMAIL_ADDRESS"},
                "likelihood": "VERY_LIKELY",
                "location": {
                    "codepointRange": {"start": "4", "end": "21"},
                    "byteRange": {"start": "4", "end": "21"}
                },
                "quote": "ada@example.test"
            }"#,
        )
        .expect("raw GCP DLP finding should deserialize");

        assert_eq!(finding.label, "EMAIL_ADDRESS");
        assert_eq!(finding.text, None);
        assert_eq!(finding.start, Some(4));
        assert_eq!(finding.end, Some(21));
        assert_eq!(finding.score, Some(1.0));
        finding.validate("GCP finding").expect("GCP finding should validate");
    }

    #[test]
    fn should_normalize_gcp_likelihood_buckets_monotonically() {
        let cases = [
            ("VERY_UNLIKELY", 0.0),
            ("UNLIKELY", 0.25),
            ("POSSIBLE", 0.5),
            ("LIKELIHOOD_UNSPECIFIED", 0.5),
            ("LIKELY", 0.75),
            ("VERY_LIKELY", 1.0),
        ];

        for (likelihood, expected) in cases {
            let json = format!(
                r#"{{"infoType":{{"name":"PERSON_NAME"}},"likelihood":"{likelihood}","location":{{"codepointRange":{{"start":"0","end":"3"}}}}}}"#
            );
            let finding: ExternalRedactionFinding =
                serde_json::from_str(&json).expect("known GCP likelihood should deserialize");

            assert_eq!(finding.score, Some(expected), "likelihood {likelihood}");
        }
    }

    #[test]
    fn should_preserve_canonical_external_finding_serialization() {
        let finding: ExternalRedactionFinding =
            serde_json::from_str(r#"{"label":"PERSON","text":"Ada","start":2,"end":5,"score":0.8}"#)
                .expect("canonical finding should deserialize");

        assert_eq!(
            serde_json::to_value(finding).expect("canonical finding should serialize"),
            serde_json::json!({
                "label": "PERSON",
                "text": "Ada",
                "start": 2,
                "end": 5,
                "score": 0.8_f32
            })
        );
    }

    #[test]
    fn should_reject_azure_offset_length_overflow() {
        let error =
            serde_json::from_str::<ExternalRedactionFinding>(r#"{"category":"PERSON","offset":4294967295,"length":1}"#)
                .expect_err("overflowing Azure range should fail");

        assert!(
            error
                .to_string()
                .contains("offset + length exceeds the supported u32 range"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn custom_entry_errors_name_the_index_and_never_the_label_or_pattern() {
        let valid_pattern = RedactionPattern::labeled("ok", "a+");
        let cases = [
            (
                vec![RedactionTerm::literal("Quillon"), RedactionTerm::labeled("Zarnak", "")],
                Vec::new(),
                "RedactionConfig.custom_terms[1]: value is empty",
            ),
            (
                Vec::new(),
                vec![valid_pattern.clone(), RedactionPattern::labeled("Zarnak", "")],
                "RedactionConfig.custom_patterns[1]: pattern is empty",
            ),
            (
                Vec::new(),
                vec![valid_pattern.clone(), RedactionPattern::labeled("Zarnak", "(quillon")],
                "RedactionConfig.custom_patterns[1]: invalid regex",
            ),
            (
                Vec::new(),
                vec![valid_pattern, RedactionPattern::labeled("Zarnak", "a{1000}{1000}{100}")],
                "RedactionConfig.custom_patterns[1]: invalid regex: Compiled regex exceeds size limit of 10485760 bytes.",
            ),
        ];

        for (custom_terms, custom_patterns, expected) in cases {
            let config = RedactionConfig {
                custom_terms,
                custom_patterns,
                ..Default::default()
            };

            let error = config.validate().expect_err("the entry must be rejected");

            assert!(
                matches!(&error, crate::XbergError::Validation { message, .. } if message == expected),
                "{error:?}"
            );
        }
    }
}
