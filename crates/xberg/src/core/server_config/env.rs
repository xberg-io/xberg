//! Every environment variable the servers read, and how its value is parsed.
//!
//! The readers take a `lookup` function, so tests apply values without touching the process
//! environment.

use std::ffi::OsString;
use std::str::FromStr;

use super::ServerConfig;
use crate::{Result, XbergError};

pub(crate) const HOST: &str = "XBERG_HOST";
pub(crate) const PORT: &str = "XBERG_PORT";
pub(crate) const CORS_ORIGINS: &str = "XBERG_CORS_ORIGINS";
pub(crate) const MAX_REQUEST_BODY_BYTES: &str = "XBERG_MAX_REQUEST_BODY_BYTES";
pub(crate) const MAX_MULTIPART_FIELD_BYTES: &str = "XBERG_MAX_MULTIPART_FIELD_BYTES";
pub(crate) const JOB_TIMEOUT_SECS: &str = "XBERG_JOB_TIMEOUT_SECS";
pub(crate) const MAX_CONCURRENT_REQUESTS: &str = "XBERG_MAX_CONCURRENT_REQUESTS";
pub(crate) const REQUEST_TIMEOUT_SECS: &str = "XBERG_REQUEST_TIMEOUT_SECS";
pub(crate) const MAX_INPUTS_PER_REQUEST: &str = "XBERG_MAX_INPUTS_PER_REQUEST";
pub(crate) const MAX_QUEUED_JOB_BYTES: &str = "XBERG_MAX_QUEUED_JOB_BYTES";
pub(crate) const WARM: &str = "XBERG_WARM";
pub(crate) const API_TOKEN: &str = "XBERG_API_TOKEN";
pub(crate) const ADMIN_TOKEN: &str = "XBERG_ADMIN_TOKEN";
pub(crate) const ALLOW_UNAUTHENTICATED: &str = "XBERG_ALLOW_UNAUTHENTICATED";
pub(crate) const API_ALLOW_LOCAL_URI_INPUTS: &str = "XBERG_API_ALLOW_LOCAL_URI_INPUTS";
pub(crate) const ALLOW_CALLER_LLM_ENV_CREDENTIALS: &str = "XBERG_ALLOW_CALLER_LLM_ENV_CREDENTIALS";
pub(crate) const MCP_ALLOWED_HOSTS: &str = "XBERG_MCP_ALLOWED_HOSTS";
pub(crate) const MCP_ROOTS: &str = "XBERG_MCP_ROOTS";
pub(crate) const MCP_ALLOW_LOCAL_URI_INPUTS: &str = "XBERG_MCP_ALLOW_LOCAL_URI_INPUTS";

/// The lookup of the process environment.
pub(crate) fn process_env(name: &str) -> Option<OsString> {
    std::env::var_os(name)
}

/// Fail when the environment sets `XBERG_API_TOKEN` and `config` holds no API token and does not
/// opt out of one: its owner most likely skipped [`ServerConfig::apply_env_overrides`], and the
/// server would start open. An unapplied `XBERG_ADMIN_TOKEN` only warns, as the admin routes
/// refuse every request without a token.
#[cfg(any(test, feature = "api"))]
pub(crate) fn check_unapplied_tokens(config: &ServerConfig, lookup: &dyn Fn(&str) -> Option<OsString>) -> Result<()> {
    let is_set = |name: &str| lookup(name).is_some_and(|value| !value.to_string_lossy().trim().is_empty());
    if config.bearer_token().is_none() && !config.allow_unauthenticated && is_set(API_TOKEN) {
        return Err(XbergError::validation(format!(
            "{API_TOKEN} is set but the server configuration holds no API token. Call \
             ServerConfig::apply_env_overrides before starting the server, or set allow_unauthenticated \
             to serve without a token."
        )));
    }
    if config.admin_bearer_token().is_none() && is_set(ADMIN_TOKEN) {
        tracing::warn!(
            "{ADMIN_TOKEN} is set but the server configuration holds no admin token, so the admin routes \
             answer 403. Call ServerConfig::apply_env_overrides to apply it."
        );
    }
    Ok(())
}

/// The value of `name`; one that is not UTF-8 counts as unset.
pub(crate) fn text(lookup: &dyn Fn(&str) -> Option<OsString>, name: &str) -> Option<String> {
    lookup(name).and_then(|value| value.into_string().ok())
}

/// Whether a boolean variable is on: `1`, `true`, `yes` or `on`, in any case, trimmed.
pub(crate) fn parse_bool_env(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

/// A comma-separated list, trimmed, blank entries dropped.
pub(crate) fn comma_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_string)
        .collect()
}

fn apply_flag(flag: &mut bool, lookup: &dyn Fn(&str) -> Option<OsString>, name: &str) {
    if let Some(value) = text(lookup, name) {
        *flag = parse_bool_env(&value);
    }
}

/// An unparsable value keeps the current one and warns.
fn apply_limit<T: FromStr>(limit: &mut T, lookup: &dyn Fn(&str) -> Option<OsString>, name: &str) {
    if let Some(value) = text(lookup, name) {
        match value.trim().parse::<T>() {
            Ok(parsed) => *limit = parsed,
            Err(_) => tracing::warn!("{name}={value:?} is not a valid number; keeping the current value"),
        }
    }
}

/// An unparsable value is an error.
fn apply_required<T>(setting: &mut T, lookup: &dyn Fn(&str) -> Option<OsString>, name: &str, kind: &str) -> Result<()>
where
    T: FromStr,
    T::Err: std::fmt::Display,
{
    if let Some(value) = text(lookup, name) {
        *setting = value
            .parse::<T>()
            .map_err(|e| XbergError::validation(format!("{name} must be a valid {kind}, got '{value}': {e}")))?;
    }
    Ok(())
}

/// Apply `XBERG_MAX_REQUEST_BODY_BYTES` and `XBERG_MAX_MULTIPART_FIELD_BYTES`.
pub(crate) fn apply_upload_limits(config: &mut ServerConfig, lookup: &dyn Fn(&str) -> Option<OsString>) -> Result<()> {
    apply_required(
        &mut config.max_request_body_bytes,
        lookup,
        MAX_REQUEST_BODY_BYTES,
        "usize",
    )?;
    apply_required(
        &mut config.max_multipart_field_bytes,
        lookup,
        MAX_MULTIPART_FIELD_BYTES,
        "usize",
    )
}

/// Apply the variables that cannot fail: admission limits, warm-up, access settings and the
/// `[mcp]` settings.
pub(crate) fn apply_access_and_limits(config: &mut ServerConfig, lookup: &dyn Fn(&str) -> Option<OsString>) {
    if let Some(value) = text(lookup, MAX_CONCURRENT_REQUESTS) {
        match value.trim().parse::<usize>() {
            Ok(limit) => config.max_concurrent_requests = Some(limit),
            Err(_) => {
                tracing::warn!("{MAX_CONCURRENT_REQUESTS}={value:?} is not a valid number; keeping the current value")
            }
        }
    }
    apply_limit(&mut config.request_timeout_secs, lookup, REQUEST_TIMEOUT_SECS);
    apply_limit(&mut config.max_inputs_per_request, lookup, MAX_INPUTS_PER_REQUEST);
    apply_limit(&mut config.max_queued_job_bytes, lookup, MAX_QUEUED_JOB_BYTES);
    if let Some(value) = text(lookup, WARM) {
        config.warm = comma_list(&value);
    }
    if let Some(value) = text(lookup, API_TOKEN) {
        config.api_token = Some(value);
    }
    if let Some(value) = text(lookup, ADMIN_TOKEN) {
        config.admin_token = Some(value);
    }
    apply_flag(&mut config.allow_unauthenticated, lookup, ALLOW_UNAUTHENTICATED);
    apply_flag(&mut config.allow_local_uri_inputs, lookup, API_ALLOW_LOCAL_URI_INPUTS);
    apply_flag(
        &mut config.allow_caller_llm_env_credentials,
        lookup,
        ALLOW_CALLER_LLM_ENV_CREDENTIALS,
    );
    config.mcp.apply_env_overrides_from(lookup);
}

fn apply_cors_and_job_timeout(config: &mut ServerConfig, lookup: &dyn Fn(&str) -> Option<OsString>) -> Result<()> {
    if let Some(value) = text(lookup, CORS_ORIGINS) {
        config.cors_origins = comma_list(&value);
    }
    apply_required(&mut config.job_timeout_secs, lookup, JOB_TIMEOUT_SECS, "u64")
}

/// Apply every variable. Those that cannot fail go first, so a caller that reports the error and
/// keeps the configuration still has the token and access settings.
pub(crate) fn apply_all(config: &mut ServerConfig, lookup: &dyn Fn(&str) -> Option<OsString>) -> Result<()> {
    if let Some(host) = text(lookup, HOST) {
        config.host = host;
    }
    apply_access_and_limits(config, lookup);
    apply_required(&mut config.port, lookup, PORT, "u16 number")?;
    apply_upload_limits(config, lookup)?;
    apply_cors_and_job_timeout(config, lookup)
}
