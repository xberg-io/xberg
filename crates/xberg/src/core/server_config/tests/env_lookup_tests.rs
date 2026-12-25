//! Tests of every server variable, applied through an injected lookup.

use std::ffi::OsString;
use std::path::PathBuf;

use crate::core::ServerConfig;
use crate::core::server_config::env;

fn apply(variables: &[(&str, &str)]) -> ServerConfig {
    let mut config = ServerConfig::default();
    env::apply_all(&mut config, &|name| {
        variables
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| OsString::from(value))
    })
    .expect("valid variables");
    config
}

#[test]
fn should_accept_the_four_spellings_of_on_in_any_case() {
    for (value, expected) in [
        ("1", true),
        ("true", true),
        ("yes", true),
        ("on", true),
        (" TRUE ", true),
        ("On", true),
        ("0", false),
        ("", false),
        ("2", false),
        ("false", false),
    ] {
        assert_eq!(env::parse_bool_env(value), expected, "{value:?}");
    }
}

#[test]
fn should_apply_every_server_variable() {
    let config = apply(&[
        ("XBERG_HOST", "0.0.0.0"),
        ("XBERG_PORT", "9001"),
        ("XBERG_CORS_ORIGINS", "https://a.example.com, ,https://b.example.com"),
        ("XBERG_MAX_REQUEST_BODY_BYTES", "11"),
        ("XBERG_MAX_MULTIPART_FIELD_BYTES", "12"),
        ("XBERG_JOB_TIMEOUT_SECS", "13"),
        ("XBERG_MAX_CONCURRENT_REQUESTS", "0"),
        ("XBERG_REQUEST_TIMEOUT_SECS", " 14 "),
        ("XBERG_MAX_INPUTS_PER_REQUEST", "15"),
        ("XBERG_MAX_QUEUED_JOB_BYTES", "16"),
        ("XBERG_WARM", "layout, embeddings"),
        ("XBERG_API_TOKEN", "s3cret-token"),
        ("XBERG_ADMIN_TOKEN", "adm1n-token"),
        ("XBERG_ALLOW_UNAUTHENTICATED", "on"),
        ("XBERG_API_ALLOW_LOCAL_URI_INPUTS", "on"),
        ("XBERG_ALLOW_CALLER_LLM_ENV_CREDENTIALS", "yes"),
        ("XBERG_MCP_ALLOWED_HOSTS", "mcp.example.com"),
        ("XBERG_MCP_ROOTS", "documents"),
        ("XBERG_MCP_ALLOW_LOCAL_URI_INPUTS", "1"),
    ]);

    assert_eq!(config.host, "0.0.0.0");
    assert_eq!(config.port, 9001);
    assert_eq!(config.cors_origins, ["https://a.example.com", "https://b.example.com"]);
    assert_eq!(config.max_request_body_bytes, 11);
    assert_eq!(config.max_multipart_field_bytes, 12);
    assert_eq!(config.job_timeout_secs, 13);
    assert_eq!(config.max_concurrent_requests, Some(0));
    assert_eq!(config.request_timeout_secs, 14);
    assert_eq!(config.max_inputs_per_request, 15);
    assert_eq!(config.max_queued_job_bytes, 16);
    assert_eq!(config.warm, ["layout", "embeddings"]);
    assert_eq!(config.api_token.as_deref(), Some("s3cret-token"));
    assert_eq!(config.admin_token.as_deref(), Some("adm1n-token"));
    assert!(config.allow_unauthenticated);
    assert!(config.allow_local_uri_inputs);
    assert!(config.allow_caller_llm_env_credentials);
    assert_eq!(config.mcp.allowed_hosts, ["mcp.example.com"]);
    assert_eq!(config.mcp.roots, [PathBuf::from("documents")]);
    assert!(config.mcp.allow_local_uri_inputs);
}

#[test]
fn should_apply_the_access_settings_when_the_port_is_invalid() {
    let mut config = ServerConfig::default();

    let message = env::apply_all(&mut config, &|name| match name {
        "XBERG_HOST" => Some(OsString::from("0.0.0.0")),
        "XBERG_PORT" => Some(OsString::from("http")),
        "XBERG_API_TOKEN" => Some(OsString::from("s3cret-token")),
        _ => None,
    })
    .expect_err("the port is not a number")
    .to_string();

    assert!(message.contains("XBERG_PORT must be a valid u16 number"), "{message}");
    assert_eq!(config.host, "0.0.0.0");
    assert_eq!(config.api_token.as_deref(), Some("s3cret-token"));
}

#[test]
fn should_keep_a_limit_whose_variable_does_not_parse() {
    let config = apply(&[
        ("XBERG_MAX_CONCURRENT_REQUESTS", "many"),
        ("XBERG_REQUEST_TIMEOUT_SECS", "soon"),
        ("XBERG_MAX_INPUTS_PER_REQUEST", "-1"),
        ("XBERG_MAX_QUEUED_JOB_BYTES", "1GB"),
    ]);

    assert_eq!(config.max_concurrent_requests, None);
    assert_eq!(config.request_timeout_secs, 300);
    assert_eq!(config.max_inputs_per_request, 64);
    assert_eq!(config.max_queued_job_bytes, 1024 * 1024 * 1024);
}

#[test]
fn should_redact_the_tokens_in_debug_output() {
    let config = apply(&[("XBERG_API_TOKEN", "hunter2"), ("XBERG_ADMIN_TOKEN", "sesame42")]);

    let rendered = format!("{config:?}");

    assert!(!rendered.contains("hunter2"), "{rendered}");
    assert!(rendered.contains("api_token: Some(\"<redacted>\")"), "{rendered}");
    assert!(!rendered.contains("sesame42"), "{rendered}");
    assert!(rendered.contains("admin_token: Some(\"<redacted>\")"), "{rendered}");
}

#[test]
fn should_read_the_new_server_keys_and_the_mcp_table_from_a_file() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("xberg.toml");
    std::fs::write(
        &path,
        "[server]\nrequest_timeout_secs = 7\nwarm = [\"layout\"]\nallow_unauthenticated = true\n\
         [mcp]\nallow_local_uri_inputs = true\n",
    )
    .expect("write config");

    let config = ServerConfig::from_file(&path).expect("valid file");

    assert_eq!(config.request_timeout_secs, 7);
    assert_eq!(config.warm, ["layout"]);
    assert!(config.allow_unauthenticated);
    assert!(config.mcp.allow_local_uri_inputs);
}

#[test]
fn should_refuse_a_token_in_a_config_file_without_echoing_it() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("xberg.toml");
    std::fs::write(&path, "[server]\napi_token = \"hunter2\"\n").expect("write config");

    let message = ServerConfig::from_file(&path)
        .expect_err("the token is not a file setting")
        .to_string();

    assert!(message.contains("api_token"), "{message}");
    assert!(!message.contains("hunter2"), "{message}");
}

#[test]
fn should_document_every_server_variable() {
    let source = include_str!("../env.rs");
    let reference = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs-site/src/content/docs/reference/environment-variables.md"),
    )
    .expect("the environment variable reference");

    let variables: std::collections::BTreeSet<&str> = source
        .split('"')
        .filter(|literal| {
            literal
                .strip_prefix("XBERG_")
                .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_uppercase() || c == '_'))
        })
        .collect();

    assert!(variables.len() >= 18, "{variables:?}");
    for variable in variables {
        assert!(reference.contains(variable), "{variable} is not documented");
    }
}

#[test]
fn should_refuse_a_configuration_that_skipped_the_api_token_of_the_environment() {
    let set = |name: &str| (name == "XBERG_API_TOKEN").then(|| OsString::from("s3cret-token"));

    let error = env::check_unapplied_tokens(&ServerConfig::default(), &set)
        .expect_err("the token was not applied")
        .to_string();

    assert_eq!(
        error,
        "Validation error: XBERG_API_TOKEN is set but the server configuration holds no API token. Call \
         ServerConfig::apply_env_overrides before starting the server, or set allow_unauthenticated to serve \
         without a token."
    );
}

#[test]
fn should_accept_an_applied_token_an_opt_out_or_no_token_in_the_environment() {
    let set = |name: &str| (name == "XBERG_API_TOKEN").then(|| OsString::from("s3cret-token"));
    let blank = |name: &str| (name == "XBERG_API_TOKEN").then(|| OsString::from("  "));
    let admin_only = |name: &str| (name == "XBERG_ADMIN_TOKEN").then(|| OsString::from("adm1n-token"));
    let applied = ServerConfig {
        api_token: Some("other-token".to_string()),
        ..ServerConfig::default()
    };
    let opted_out = ServerConfig {
        allow_unauthenticated: true,
        ..ServerConfig::default()
    };

    assert!(env::check_unapplied_tokens(&applied, &set).is_ok());
    assert!(env::check_unapplied_tokens(&opted_out, &set).is_ok());
    assert!(env::check_unapplied_tokens(&ServerConfig::default(), &blank).is_ok());
    assert!(env::check_unapplied_tokens(&ServerConfig::default(), &admin_only).is_ok());
}
