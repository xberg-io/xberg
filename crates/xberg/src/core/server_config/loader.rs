//! File loading logic for server configuration.
//!
//! This module provides functionality to load server configuration from various
//! file formats (TOML, YAML, JSON) with support for both flat and nested formats.

use crate::core::mcp_config::McpConfig;
use crate::{Result, XbergError};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::path::Path;

use super::ServerConfig;

/// The keys a flat file can set. Its other root keys belong to the extraction configuration
/// that shares the file, so they are skipped rather than rejected.
pub(super) const SERVER_KEYS: [&str; 14] = [
    "host",
    "port",
    "cors_origins",
    "max_request_body_bytes",
    "max_multipart_field_bytes",
    "job_timeout_secs",
    "max_concurrent_requests",
    "request_timeout_secs",
    "max_inputs_per_request",
    "max_queued_job_bytes",
    "warm",
    "allow_local_uri_inputs",
    "allow_unauthenticated",
    "allow_caller_llm_env_credentials",
];

#[derive(Debug, Clone, Copy)]
enum Format {
    Toml,
    Yaml,
    Json,
}

impl Format {
    fn name(self) -> &'static str {
        match self {
            Self::Toml => "TOML",
            Self::Yaml => "YAML",
            Self::Json => "JSON",
        }
    }

    fn parse(self, content: &str) -> std::result::Result<Value, String> {
        // JSON and YAML go through the YAML value type, whose mappings reject a repeated key;
        // `serde_json::Value` keeps the last one. ~keep
        let parsed: yaml_serde::Value = match self {
            Self::Toml => return toml::from_str(content).map_err(|e| e.to_string()),
            Self::Yaml => yaml_serde::from_str(content).map_err(|e| e.to_string())?,
            Self::Json => serde_json::from_str(content).map_err(|e| e.to_string())?,
        };
        serde_json::to_value(parsed).map_err(|e| e.to_string())
    }
}

/// Load server configuration from a file.
///
/// Automatically detects the file format based on extension:
/// - `.toml` - TOML format
/// - `.yaml` or `.yml` - YAML format
/// - `.json` - JSON format
///
/// This function handles two config file layouts:
/// 1. Flat: server keys at root level; other root keys are skipped
/// 2. Nested: server keys under a `[server]` section, which must be a table of known keys
///
/// # Arguments
///
/// * `path` - Path to the configuration file
///
/// # Errors
///
/// Returns `XbergError::Validation` if:
/// - File doesn't exist or cannot be read
/// - File extension is not recognized
/// - File content is invalid for the detected format, including a repeated key
pub(crate) fn from_file(path: impl AsRef<Path>) -> Result<ServerConfig> {
    let path = path.as_ref();

    let extension = path.extension().and_then(|ext| ext.to_str()).ok_or_else(|| {
        XbergError::validation(format!(
            "Cannot determine file format: no extension found in {}",
            path.display()
        ))
    })?;

    match extension.to_lowercase().as_str() {
        "toml" => from_toml_file(path),
        "yaml" | "yml" => from_yaml_file(path),
        "json" => from_json_file(path),
        _ => Err(XbergError::validation(format!(
            "Unsupported config file format: .{}. Supported formats: .toml, .yaml, .yml, .json",
            extension
        ))),
    }
}

/// Load server configuration from a TOML file.
///
/// # Arguments
///
/// * `path` - Path to the TOML file
///
/// # Errors
///
/// Returns `XbergError::Validation` if the file doesn't exist or is invalid TOML.
pub(crate) fn from_toml_file(path: impl AsRef<Path>) -> Result<ServerConfig> {
    load(path.as_ref(), Format::Toml)
}

/// Load server configuration from a YAML file.
///
/// # Arguments
///
/// * `path` - Path to the YAML file
///
/// # Errors
///
/// Returns `XbergError::Validation` if the file doesn't exist or is invalid YAML.
pub(crate) fn from_yaml_file(path: impl AsRef<Path>) -> Result<ServerConfig> {
    load(path.as_ref(), Format::Yaml)
}

/// Load server configuration from a JSON file.
///
/// # Arguments
///
/// * `path` - Path to the JSON file
///
/// # Errors
///
/// Returns `XbergError::Validation` if the file doesn't exist or is invalid JSON.
pub(crate) fn from_json_file(path: impl AsRef<Path>) -> Result<ServerConfig> {
    load(path.as_ref(), Format::Json)
}

fn load(path: &Path, format: Format) -> Result<ServerConfig> {
    let content = std::fs::read_to_string(path)
        .map_err(|e| XbergError::validation(format!("Failed to read config file {}: {}", path.display(), e)))?;
    let invalid =
        |reason: String| XbergError::validation(format!("Invalid {} in {}: {}", format.name(), path.display(), reason));

    let mut mcp = McpConfig::default();
    let table = match format.parse(&content).map_err(invalid)? {
        Value::Object(mut root) => {
            if let Some(table) = root.remove("mcp").filter(|table| !table.is_null()) {
                mcp = McpConfig::deserialize(table).map_err(|e| invalid(format!("[mcp]: {e}")))?;
            }
            match root.remove("server") {
                Some(Value::Object(server)) => server,
                Some(_) => return Err(invalid("`server` must be a table".to_string())),
                None => {
                    root.retain(|key, _| SERVER_KEYS.contains(&key.as_str()));
                    root
                }
            }
        }
        // An empty YAML document parses as null and sets nothing. ~keep
        Value::Null if matches!(format, Format::Yaml) => Map::new(),
        _ => return Err(invalid("the document root must be a table".to_string())),
    };

    // One key at a time first: serde's type errors do not say which key they belong to. ~keep
    for (key, value) in &table {
        let single = Map::from_iter([(key.clone(), value.clone())]);
        ServerConfig::deserialize(Value::Object(single)).map_err(|e| invalid(format!("key `{key}`: {e}")))?;
    }
    let mut config = ServerConfig::deserialize(Value::Object(table)).map_err(|e| invalid(e.to_string()))?;
    config.mcp = mcp;
    Ok(config)
}
