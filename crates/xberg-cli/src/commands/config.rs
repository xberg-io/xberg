//! Config command - Configuration loading and discovery
//!
//! This module provides utilities for loading extraction configuration from files
//! or discovering them automatically in the project directory.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use xberg::{ConcurrencyConfig, ExtractionConfig};

use crate::exit::{CliExit, ExitWith};

/// Loads extraction configuration from a file or discovers it automatically.
///
/// This function implements the CLI's configuration hierarchy:
/// 1. Explicit config file (if `--config` flag provided)
/// 2. Auto-discovered config, unless `discover` is `false`
/// 3. Default configuration (if no config file found)
///
/// # Configuration File Formats
///
/// Supports three formats, determined by file extension:
/// - `.toml`: TOML format (recommended for humans)
/// - `.yaml` / `.yml`: YAML format
/// - `.json`: JSON format
///
/// The file's `[concurrency]` section sizes the process here.
///
/// # Errors
///
/// Returns an error if:
/// - Explicit config file has unsupported extension (must be .toml, .yaml, .yml, or .json)
/// - Config file cannot be read or parsed
/// - Config file contains invalid extraction settings
/// - The `[concurrency]` limits are refused
#[cfg(any(feature = "core-cli", test))]
pub fn load_config(config_path: Option<PathBuf>, discover: bool) -> Result<ExtractionConfig> {
    let (config, runtime) = load_config_with_runtime(config_path, discover)?;
    configure_process_runtime(&runtime)?;
    Ok(config)
}

/// The extraction config and the `[concurrency]` section of a config file, for a command that
/// sizes the process itself after merging its own limits; [`load_config`] does it for the rest.
pub fn load_config_with_runtime(
    config_path: Option<PathBuf>,
    discover: bool,
) -> Result<(ExtractionConfig, ConcurrencyConfig)> {
    let loaded = load_file(config_path, discover)?;
    Ok((loaded.config, loaded.runtime))
}

/// Load the extraction config of a command that also reads its own `table` from a `--config` file.
///
/// That table is not read from a discovered file, so a discovered file that sets something in it
/// is an error rather than a server running without those settings.
///
/// # Errors
///
/// The errors of [`load_config`], those of `holds_settings`, and a discovered file for which it
/// returns `true`.
#[cfg(any(feature = "api", feature = "mcp"))]
pub fn load_server_command_config(
    config_path: Option<PathBuf>,
    discover: bool,
    table: &str,
    holds_settings: impl FnOnce(&Path) -> Result<bool>,
) -> Result<(ExtractionConfig, ConcurrencyConfig)> {
    let named = config_path.is_some();
    let loaded = load_file(config_path, discover)?;
    if let Some(path) = &loaded.path
        && !named
        && holds_settings(path).exit_with(CliExit::InvalidConfig)?
    {
        return Err(anyhow::anyhow!(
            "The discovered config file '{path}' has a [{table}] table, which is read only from a file passed with \
             --config. Pass --config '{path}', or remove the table.",
            path = path.display()
        ))
        .exit_with(CliExit::InvalidConfig);
    }
    Ok((loaded.config, loaded.runtime))
}

/// Whether the `[server]` table of the file at `path` changes a server setting.
#[cfg(feature = "api")]
pub fn holds_server_settings(path: &Path) -> Result<bool> {
    let file = xberg::ServerConfig::from_file(path)
        .with_context(|| format!("Failed to read server settings from config file '{}'", path.display()))?;
    Ok(serde_json::to_value(file)? != serde_json::to_value(xberg::ServerConfig::default())?)
}

/// Whether the `[mcp]` table of the file at `path` changes an MCP setting.
#[cfg(feature = "mcp")]
pub fn holds_mcp_settings(path: &Path) -> Result<bool> {
    let file = xberg::mcp::read_mcp_config_from_file(path)
        .with_context(|| format!("Failed to read MCP settings from config file '{}'", path.display()))?;
    Ok(file != xberg::mcp::McpConfig::default())
}

/// What a config file holds, and which file it is. Without a file, the defaults.
#[derive(Default)]
struct LoadedConfig {
    config: ExtractionConfig,
    runtime: ConcurrencyConfig,
    #[cfg_attr(not(any(feature = "api", feature = "mcp")), allow(dead_code))]
    path: Option<PathBuf>,
}

fn load_file(config_path: Option<PathBuf>, discover: bool) -> Result<LoadedConfig> {
    read_file(config_path, discover).exit_with(CliExit::InvalidConfig)
}

fn read_file(config_path: Option<PathBuf>, discover: bool) -> Result<LoadedConfig> {
    let (path, config, runtime) = if let Some(path) = config_path {
        let path_lower = path.to_string_lossy().to_lowercase();
        if ![".toml", ".yaml", ".yml", ".json"]
            .iter()
            .any(|extension| path_lower.ends_with(extension))
        {
            anyhow::bail!("Config file must have .toml, .yaml, .yml, or .json extension (case-insensitive)");
        }
        let (config, runtime) = ExtractionConfig::from_file_with_runtime(&path).with_context(|| format!("Failed to load configuration from '{}'. Ensure the file exists, is readable, and contains valid configuration.", path.display()))?;
        (path, config, runtime)
    } else if discover {
        let discovered = ExtractionConfig::discover_with_runtime().context("Failed to auto-discover configuration file. Searched for xberg.{toml,yaml,yml,json} in the current directory, its parents up to the repository root or home directory, and the user config directory. Use --config to specify an explicit path.")?;
        match discovered {
            Some(found) => found,
            None => return Ok(LoadedConfig::default()),
        }
    } else {
        return Ok(LoadedConfig::default());
    };
    log_loaded_config(&path);
    Ok(LoadedConfig {
        config,
        runtime: runtime.unwrap_or_default(),
        path: Some(path),
    })
}

/// Size the process from the config file, inline JSON and flags, before the first extraction.
/// Nothing is configured when none of them names a limit.
pub fn configure_process_runtime(runtime: &ConcurrencyConfig) -> Result<()> {
    if *runtime != ConcurrencyConfig::default() {
        xberg::configure_runtime(runtime)
            .context("Failed to apply the concurrency limits")
            .exit_with(CliExit::InvalidConfig)?;
    }
    Ok(())
}

fn log_loaded_config(path: &Path) {
    tracing::info!(path = %path.display(), "Loaded extraction config");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "mcp")]
    #[test]
    fn should_load_one_file_with_extraction_settings_and_an_mcp_table() {
        let directory = tempfile::tempdir().expect("tempdir");
        for (basename, contents) in [
            (
                "xberg.toml",
                "use_cache = false\n[mcp]\nroots = [\"/srv/documents\"]\n[server]\nport = 9000\n",
            ),
            (
                "xberg.yaml",
                "use_cache: false\nmcp:\n  roots: [/srv/documents]\nserver:\n  port: 9000\n",
            ),
            (
                "xberg.json",
                r#"{"use_cache": false, "mcp": {"roots": ["/srv/documents"]}, "server": {"port": 9000}}"#,
            ),
        ] {
            let path = directory.path().join(basename);
            std::fs::write(&path, contents).expect("write config");

            let settings = crate::commands::resolve_mcp_settings(&[], Some(&path)).expect("MCP settings");
            let config = load_config(Some(path), true).expect("extraction config");

            assert_eq!(settings.roots, [PathBuf::from("/srv/documents")], "{basename}");
            assert!(!config.use_cache, "{basename}");
        }
    }

    #[cfg(any(feature = "api", feature = "mcp"))]
    #[test]
    fn should_load_a_named_file_whose_table_holds_settings() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("xberg.toml");
        std::fs::write(&path, "use_cache = false\n[mcp]\nroots = [\"/srv/documents\"]\n").expect("write config");

        let (config, _) = load_server_command_config(Some(path), true, "mcp", |_| Ok(true)).expect("named config");

        assert!(!config.use_cache);
    }

    #[cfg(feature = "mcp")]
    #[test]
    fn should_find_mcp_settings_only_in_an_mcp_table_that_changes_one() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("xberg.toml");
        for (contents, expected) in [
            ("use_cache = false\n", false),
            ("[server]\ncors_origins = [\"https://app.example.com\"]\n", false),
            ("[mcp]\nroots = []\nallowed_hosts = []\n", false),
            ("[mcp]\nroots = [\"/srv/documents\"]\n", true),
        ] {
            std::fs::write(&path, contents).expect("write config");

            assert_eq!(holds_mcp_settings(&path).expect("MCP table"), expected, "{contents}");
        }
    }

    #[cfg(feature = "api")]
    #[test]
    fn should_find_server_settings_only_in_a_server_table_that_changes_one() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("xberg.toml");
        for (contents, expected) in [
            ("use_cache = false\n", false),
            ("[mcp]\nroots = [\"/srv/documents\"]\n", false),
            ("[server]\nport = 8000\n", false),
            ("[server]\ncors_origins = [\"https://app.example.com\"]\n", true),
        ] {
            std::fs::write(&path, contents).expect("write config");

            assert_eq!(
                holds_server_settings(&path).expect("server table"),
                expected,
                "{contents}"
            );
        }
    }

    #[test]
    fn should_reject_a_misspelled_table_in_the_named_config_file() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("xberg.toml");
        std::fs::write(&path, "[mpc]\nroots = [\"/srv/documents\"]\n").expect("write config");

        let error = load_config(Some(path), true).expect_err("a misspelled table must be rejected");

        assert!(format!("{error:#}").contains("unknown field `mpc`"), "{error:#}");
    }
}
