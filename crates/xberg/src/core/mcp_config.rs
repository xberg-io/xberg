//! Settings of the MCP server that are not part of [`ExtractionConfig`](super::ExtractionConfig).
//!
//! They are read from the `[mcp]` table of a config file and stay out of the binding surface.

use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::PathBuf;

use super::server_config::env;

/// The `[mcp]` settings.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpConfig {
    /// `Host` header values the HTTP transport accepts on top of the loopback ones.
    pub allowed_hosts: Vec<String>,
    /// Directories that local paths and `file://` URIs must resolve inside when the client
    /// declares no roots of its own. Empty means the working directory.
    pub roots: Vec<PathBuf>,
    /// Whether the HTTP transport lets tools read server-local paths and `file://` URIs
    /// inside the roots. The stdio transport always does.
    pub allow_local_uri_inputs: bool,
}

impl McpConfig {
    /// The settings the environment carries: `XBERG_MCP_ALLOWED_HOSTS`, `XBERG_MCP_ROOTS`
    /// (separated like `PATH`) and `XBERG_MCP_ALLOW_LOCAL_URI_INPUTS`.
    #[cfg_attr(alef, alef(skip))]
    pub fn from_env() -> Self {
        let mut config = Self::default();
        config.apply_env_overrides();
        config
    }

    /// Replace each setting whose environment variable is set.
    #[cfg_attr(alef, alef(skip))]
    pub fn apply_env_overrides(&mut self) {
        self.apply_env_overrides_from(env::process_env);
    }

    /// [`Self::apply_env_overrides`] reading each variable from `lookup`. A list that names
    /// nothing keeps the current one.
    #[cfg_attr(alef, alef(skip))]
    pub fn apply_env_overrides_from(&mut self, lookup: impl Fn(&str) -> Option<OsString>) {
        let hosts = env::text(&lookup, env::MCP_ALLOWED_HOSTS)
            .map(|value| env::comma_list(&value))
            .unwrap_or_default();
        if !hosts.is_empty() {
            self.allowed_hosts = hosts;
        }
        let roots = split_roots(lookup(env::MCP_ROOTS).as_deref());
        if !roots.is_empty() {
            self.roots = roots;
        }
        if let Some(value) = env::text(&lookup, env::MCP_ALLOW_LOCAL_URI_INPUTS) {
            self.allow_local_uri_inputs = env::parse_bool_env(&value);
        }
    }
}

fn split_roots(value: Option<&std::ffi::OsStr>) -> Vec<PathBuf> {
    value
        .map(|value| {
            std::env::split_paths(value)
                .filter(|path| !path.as_os_str().is_empty())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_key_in_the_mcp_table_is_an_error() {
        let message = toml::from_str::<McpConfig>("root = [\"/srv\"]\n")
            .expect_err("an unknown key must be rejected")
            .to_string();

        assert!(message.contains("unknown field `root`"), "{message}");
    }

    #[test]
    fn roots_are_split_like_path_and_empty_entries_are_dropped() {
        let joined = std::env::join_paths(["first", "", "second dir"]).expect("joinable paths");

        assert_eq!(
            split_roots(Some(&joined)),
            [PathBuf::from("first"), PathBuf::from("second dir")]
        );
        assert_eq!(split_roots(None), Vec::<PathBuf>::new());
    }

    #[test]
    fn the_environment_replaces_only_the_settings_it_sets() {
        let file = McpConfig {
            allowed_hosts: vec!["file.example.com".to_string()],
            roots: vec![PathBuf::from("/srv/file")],
            allow_local_uri_inputs: true,
        };

        let mut unset = file.clone();
        unset.apply_env_overrides_from(|_| None);
        assert_eq!(unset, file);

        let mut set = file.clone();
        set.apply_env_overrides_from(|name| match name {
            "XBERG_MCP_ALLOWED_HOSTS" => Some(" a.example.com , ,b.example.com".into()),
            "XBERG_MCP_ALLOW_LOCAL_URI_INPUTS" => Some("0".into()),
            _ => None,
        });
        assert_eq!(set.allowed_hosts, ["a.example.com", "b.example.com"]);
        assert_eq!(set.roots, [PathBuf::from("/srv/file")]);
        assert!(!set.allow_local_uri_inputs);
    }
}
