//! Policy for extraction config that comes from a caller the server does not trust.
//!
//! An embedder that accepts config over the network resolves it here, so it rejects the same
//! fields as the REST API and MCP server and keeps its own limits. Which fields are rejected may
//! tighten in any minor release.

use std::fmt;

use serde_json::Value;

use super::{ExtractionConfig, request_security};

/// Why a caller config was refused.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PolicyError {
    /// JSON pointer into the effective (merged) config to the refused setting or LLM stage, when
    /// one is at fault. The caller's JSON may not contain it: changing only a selector such as
    /// `/ocr/language` is refused at the stage it affects.
    pub pointer: Option<String>,
    /// The message, which names the setting and never carries its value.
    pub reason: String,
}

impl PolicyError {
    /// A refusal of the setting at the JSON pointer `pointer`.
    pub(crate) fn at(pointer: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            pointer: Some(pointer.into()),
            reason: reason.into(),
        }
    }

    /// A refusal that no single setting accounts for.
    pub(crate) fn whole(reason: impl Into<String>) -> Self {
        Self {
            pointer: None,
            reason: reason.into(),
        }
    }
}

impl fmt::Display for PolicyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.reason)
    }
}

impl std::error::Error for PolicyError {}

/// Build the config one caller request runs with: refuse the settings only the operator may
/// set, merge `caller` over `operator`, and re-apply the operator's policy to the result.
///
/// For a caller that is trusted with the server's LLM credentials, such as MCP over stdio. Use
/// [`resolve_remote_caller_extraction_config`] for a caller that reaches the server over a network.
///
/// # Errors
///
/// Returns [`PolicyError`] when `caller` sets an operator-owned setting or does not merge into a
/// valid config.
#[cfg_attr(alef, alef(skip))]
pub fn resolve_caller_extraction_config(
    operator: &ExtractionConfig,
    caller: Option<&Value>,
) -> Result<ExtractionConfig, PolicyError> {
    request_security::resolve_caller_extraction_config(operator, caller)
}

/// [`resolve_caller_extraction_config`] for a remote caller, whose LLM stages must also be the
/// operator's own unless `allow_env_credentials` is set.
///
/// # Errors
///
/// The errors of [`resolve_caller_extraction_config`], and [`PolicyError`] when an LLM stage the
/// caller added or changed would use the server's credentials without the operator's opt-in.
#[cfg_attr(alef, alef(skip))]
pub fn resolve_remote_caller_extraction_config(
    operator: &ExtractionConfig,
    caller: Option<&Value>,
    allow_env_credentials: bool,
) -> Result<ExtractionConfig, PolicyError> {
    request_security::resolve_remote_caller_extraction_config(operator, caller, allow_env_credentials)
}

/// Re-apply the operator's policy to a config already merged over `operator`: crawl egress, a
/// configured redaction (with the `postprocessor` settings it needs to run) and the Tesseract
/// model set come from the operator, and resource limits can only tighten.
#[cfg_attr(alef, alef(skip))]
pub fn adopt_operator_policy(config: &mut ExtractionConfig, operator: &ExtractionConfig) {
    request_security::adopt_operator_policy(config, operator);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal(caller: Value) -> PolicyError {
        resolve_caller_extraction_config(&ExtractionConfig::default(), Some(&caller))
            .expect_err("the caller config must be refused")
    }

    #[test]
    fn an_operator_owned_field_is_named_by_pointer_and_message() {
        let error = refusal(serde_json::json!({"html_output": {"css_file": "/srv/site.css"}}));

        assert_eq!(error.pointer.as_deref(), Some("/html_output/css_file"));
        assert_eq!(
            error.to_string(),
            "Caller extraction config may not set html_output.css_file"
        );
    }

    #[test]
    fn remote_request_cannot_supply_a_page_marker_template() {
        let caller = serde_json::json!({"pages": {"insert_page_markers": true, "marker_format": "Page {page_num}"}});
        let error = resolve_remote_caller_extraction_config(&ExtractionConfig::default(), Some(&caller), false)
            .expect_err("the marker template is operator-owned");

        assert_eq!(error.pointer.as_deref(), Some("/pages/marker_format"));
        assert_eq!(error.reason, "Caller extraction config may not set pages.marker_format");
    }

    #[test]
    fn remote_request_can_enable_the_default_or_operator_page_markers() {
        let default_page_config = crate::core::config::PageConfig::default();
        let operator_page_config = crate::core::config::PageConfig {
            marker_format: "Sheet {page_num}".to_string(),
            ..Default::default()
        };
        let default_operator = ExtractionConfig::default();
        let custom_operator = ExtractionConfig {
            pages: Some(operator_page_config.clone()),
            ..Default::default()
        };
        let caller = serde_json::json!({"pages": {"insert_page_markers": true}});
        for (operator, expected) in [
            (&default_operator, default_page_config.marker_format.as_str()),
            (&custom_operator, operator_page_config.marker_format.as_str()),
        ] {
            let config = resolve_remote_caller_extraction_config(operator, Some(&caller), false).unwrap();
            let pages = config.pages.expect("pages stays configured");
            assert!(pages.insert_page_markers);
            assert_eq!(pages.marker_format, expected);
        }
    }

    #[test]
    fn a_pipeline_stage_field_is_named_by_a_pointer_with_the_stage_index() {
        let error = refusal(serde_json::json!({"ocr": {"pipeline": {"stages": [
            {"backend": "tesseract"},
            {"backend": "vlm", "vlm_config": {"model": "openai/gpt-4o", "api_key": "k"}},
        ]}}}));

        assert_eq!(
            error.pointer.as_deref(),
            Some("/ocr/pipeline/stages/1/vlm_config/api_key")
        );
        assert_eq!(
            error.reason,
            "Caller extraction config may not set ocr.pipeline.stages[1].vlm_config.api_key"
        );
    }

    #[test]
    fn a_config_that_does_not_deserialize_has_no_pointer() {
        let error = refusal(serde_json::json!({"use_cache": "no"}));

        assert_eq!(error.pointer, None);
        assert_eq!(
            error.reason,
            "Failed to deserialize merged config: invalid type: string \"no\", expected a boolean"
        );
    }
}
