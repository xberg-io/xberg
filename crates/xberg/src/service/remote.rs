//! What a server front end lets a request's caller configure and read.
//!
//! The REST API, the OpenWebUI routes and the MCP server apply these rules; each keeps its own
//! call order and words its own errors.

#[cfg(any(feature = "api", feature = "mcp"))]
use serde_json::Value;

#[cfg(any(feature = "api", feature = "mcp"))]
use crate::core::config::policy::PolicyError;
#[cfg(any(feature = "api", feature = "mcp"))]
use crate::core::config::request_security;
#[cfg(any(feature = "api", feature = "mcp"))]
use crate::core::config::{ExtractionConfig, FileExtractionConfig};

/// Whether `uri` is fetched over the network: it starts with `http://` or `https://`, in lower
/// case. Every other URI names something on the machine that reads it.
#[cfg_attr(alef, alef(skip))]
pub fn is_remote_uri(uri: &str) -> bool {
    uri.starts_with("http://") || uri.starts_with("https://")
}

/// The rules one server front end applies to its callers.
#[cfg(any(feature = "api", feature = "mcp"))]
#[derive(Debug, Clone, Copy)]
pub(crate) struct RemotePolicy {
    /// Whether callers reach the server over a network. A local caller, on MCP stdio, is the
    /// operator's own process and may use the server's LLM credentials.
    pub remote_caller: bool,
    /// Whether callers may name server-local paths and `file://` URIs.
    pub allow_local_paths: bool,
    /// Whether a remote caller's added or changed LLM stage may run.
    pub allow_caller_llm_env_credentials: bool,
}

#[cfg(any(feature = "api", feature = "mcp"))]
impl RemotePolicy {
    /// The policy for callers that reach the server over HTTP.
    #[cfg(feature = "api")]
    pub(crate) const fn http(allow_local_paths: bool, allow_caller_llm_env_credentials: bool) -> Self {
        Self {
            remote_caller: true,
            allow_local_paths,
            allow_caller_llm_env_credentials,
        }
    }

    /// Merge the caller's request config over the operator's and apply the operator's policy.
    pub(crate) fn resolve_request(
        &self,
        operator: &ExtractionConfig,
        caller: Option<&Value>,
    ) -> Result<ExtractionConfig, PolicyError> {
        if self.remote_caller {
            request_security::resolve_remote_caller_extraction_config(
                operator,
                caller,
                self.allow_caller_llm_env_credentials,
            )
        } else {
            request_security::resolve_caller_extraction_config(operator, caller)
        }
    }

    /// Without local access, disable local URLs in `config`, which per-input overrides inherit.
    pub(crate) fn apply_local_path_policy(&self, config: &mut ExtractionConfig) {
        if !self.allow_local_paths {
            config.url.allow_local_file_inputs = false;
            config.url.allow_file_uris = false;
        }
    }

    /// Whether a URI input naming `uri` is refused; a URI input without a `uri` counts as local.
    pub(crate) fn rejects_local(&self, uri: Option<&str>) -> bool {
        !self.allow_local_paths && !uri.is_some_and(is_remote_uri)
    }

    /// Refuse a remote caller's per-input LLM stage that differs from the request's effective
    /// stage, unless the operator opted in.
    pub(crate) fn check_input_llm_stages(
        &self,
        effective: &ExtractionConfig,
        input: &FileExtractionConfig,
    ) -> Result<(), PolicyError> {
        if !self.remote_caller {
            return Ok(());
        }
        request_security::reject_caller_input_llm_stages(effective, input, self.allow_caller_llm_env_credentials)
    }
}

/// Refuse the settings only the operator may set in a caller's config.
#[cfg(feature = "api")]
pub(crate) fn validate_caller_config(config: &Value) -> Result<(), PolicyError> {
    request_security::validate_caller_extraction_config(config)
}

/// Check a caller's per-input override and merge it over `operator`, before it is deserialized.
#[cfg(any(feature = "api", feature = "mcp"))]
pub(crate) fn prepare_input_override(operator: &ExtractionConfig, config: &mut Value) -> Result<(), PolicyError> {
    request_security::validate_caller_extraction_config(config)?;
    request_security::check_caller_tessdata_model(operator, config)?;
    request_security::strip_per_input_tessdata_model(operator, config)?;
    request_security::merge_caller_input_override(operator, config)
}

/// Re-apply the operator's policy to a deserialized per-input override.
#[cfg(any(feature = "api", feature = "mcp"))]
pub(crate) fn adopt_input_operator_policy(config: &mut FileExtractionConfig, operator: &ExtractionConfig) {
    request_security::adopt_file_operator_policy(config, operator);
}

/// Hold a per-input override to the operator's limits as well: a request that drops a section
/// drops its limits from the effective config, so [`adopt_input_operator_policy`] cannot see them.
#[cfg(any(feature = "api", feature = "mcp"))]
pub(crate) fn hold_input_to_server_limits(config: &mut FileExtractionConfig, operator: &ExtractionConfig) {
    request_security::adopt_file_operator_bounds(config, operator);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lower_case_http_and_https_uris_are_remote() {
        let cases = [
            ("http://example.com/a.pdf", true),
            ("https://example.com/a.pdf", true),
            ("HTTP://example.com/a.pdf", false),
            ("file:///a", false),
            ("a.pdf", false),
        ];
        for (uri, remote) in cases {
            assert_eq!(is_remote_uri(uri), remote, "{uri}");
        }
    }

    /// REST and MCP over HTTP, without any operator opt-in.
    #[cfg(any(feature = "api", feature = "mcp"))]
    const HTTP: RemotePolicy = RemotePolicy {
        remote_caller: true,
        allow_local_paths: false,
        allow_caller_llm_env_credentials: false,
    };

    #[cfg(any(feature = "api", feature = "mcp"))]
    const STDIO: RemotePolicy = RemotePolicy {
        remote_caller: false,
        allow_local_paths: true,
        allow_caller_llm_env_credentials: false,
    };

    #[cfg(any(feature = "api", feature = "mcp"))]
    fn refusal_message(stage: &str) -> String {
        format!(
            "Caller extraction config may not use the server's LLM credentials for {stage}; the server \
             operator must set XBERG_ALLOW_CALLER_LLM_ENV_CREDENTIALS=1 to allow it"
        )
    }

    #[cfg(any(feature = "api", feature = "mcp"))]
    fn llm_stages() -> [(Value, &'static str); 2] {
        [
            (
                serde_json::json!({"captioning": {"llm": {"model": "openai/gpt-4o-mini"}}}),
                "captioning.llm",
            ),
            (
                serde_json::json!({
                    "redaction": {"ner": {"backend": "llm", "llm": {"model": "openai/gpt-4o-mini"}}}
                }),
                "redaction.ner.llm",
            ),
        ]
    }

    #[cfg(any(feature = "api", feature = "mcp"))]
    #[test]
    fn a_request_llm_stage_is_refused_for_a_remote_caller_only() {
        let operator = ExtractionConfig::default();
        for (caller, stage) in llm_stages() {
            let error = HTTP
                .resolve_request(&operator, Some(&caller))
                .expect_err("a remote caller's LLM stage needs the operator's opt-in");
            assert_eq!(error.reason, refusal_message(stage));
            assert!(STDIO.resolve_request(&operator, Some(&caller)).is_ok(), "{stage}");
        }
    }

    #[cfg(any(feature = "api", feature = "mcp"))]
    #[test]
    fn an_input_llm_stage_is_refused_for_a_remote_caller_only() {
        let operator = ExtractionConfig::default();
        for (mut caller, stage) in llm_stages() {
            prepare_input_override(&operator, &mut caller).expect("the override merges");
            let input: FileExtractionConfig = serde_json::from_value(caller).expect("the override deserializes");
            let error = HTTP
                .check_input_llm_stages(&operator, &input)
                .expect_err("a remote caller's LLM stage needs the operator's opt-in");
            assert_eq!(error.reason, refusal_message(stage));
            assert_eq!(STDIO.check_input_llm_stages(&operator, &input), Ok(()));
        }
    }

    #[cfg(any(feature = "api", feature = "mcp"))]
    #[test]
    fn an_input_override_may_not_set_an_operator_owned_field() {
        let mut caller = serde_json::json!({"html_output": {"css_file": "/srv/site.css"}});

        let error =
            prepare_input_override(&ExtractionConfig::default(), &mut caller).expect_err("css_file is the operator's");

        assert_eq!(
            error.reason,
            "Caller extraction config may not set html_output.css_file"
        );
    }

    #[cfg(any(feature = "api", feature = "mcp"))]
    #[test]
    fn an_input_override_is_held_to_an_operator_limit_the_request_dropped() {
        let operator: ExtractionConfig =
            serde_json::from_value(serde_json::json!({"keywords": {"max_input_bytes": 10}})).expect("operator config");
        let effective = HTTP
            .resolve_request(&operator, Some(&serde_json::json!({"keywords": null})))
            .expect("the request config resolves");
        let mut input: FileExtractionConfig =
            serde_json::from_value(serde_json::json!({"keywords": {"max_input_bytes": 1000}})).expect("override");

        adopt_input_operator_policy(&mut input, &effective);
        hold_input_to_server_limits(&mut input, &operator);

        assert_eq!(input.keywords.map(|keywords| keywords.max_input_bytes), Some(10));
    }

    #[cfg(any(feature = "api", feature = "mcp"))]
    #[test]
    fn local_access_is_refused_and_disabled_without_the_opt_in() {
        let mut operator = ExtractionConfig::default();
        operator.url.allow_local_file_inputs = true;
        operator.url.allow_file_uris = true;

        let mut config = operator.clone();
        HTTP.apply_local_path_policy(&mut config);
        assert!(!config.url.allow_local_file_inputs);
        assert!(!config.url.allow_file_uris);
        assert!(HTTP.rejects_local(Some("file:///etc/passwd")));
        assert!(HTTP.rejects_local(Some("notes.txt")));
        assert!(HTTP.rejects_local(None));
        assert!(!HTTP.rejects_local(Some("https://example.com/a.pdf")));

        let mut config = operator.clone();
        STDIO.apply_local_path_policy(&mut config);
        assert!(config.url.allow_local_file_inputs);
        assert!(config.url.allow_file_uris);
        assert!(!STDIO.rejects_local(Some("file:///etc/passwd")));
        assert!(!STDIO.rejects_local(None));
    }
}
