//! Configuration file loading.
//!
//! This module provides methods for loading extraction configuration from
//! TOML, YAML, and JSON files.
//!
//! Loading here is entirely generic (`toml`/`yaml_serde`/`serde_json` deserializing
//! into `ExtractionConfig`). New `#[serde(default)]` fields on nested config
//! types are picked up automatically with no change required in this file.
//!
//! A config file may also hold the tables in `OTHER_READERS_TABLES`. They are removed before
//! strict parsing; every other unknown field is an error.

use crate::{Result, XbergError};
use std::path::{Path, PathBuf};

use super::super::concurrency::ConcurrencyConfig;
use super::core::ExtractionConfig;

/// Discovered config file names, in probe order.
const CONFIG_BASENAMES: [&str; 4] = ["xberg.toml", "xberg.yaml", "xberg.yml", "xberg.json"];

/// Top-level tables of a config file that have their own readers: `[mcp]`
/// (`McpConfig`) and `[server]` (`ServerConfig`).
const OTHER_READERS_TABLES: [&str; 2] = ["mcp", "server"];

impl ExtractionConfig {
    /// Load configuration from a TOML file.
    ///
    /// Top-level `[mcp]` and `[server]` tables are skipped, here and in the other file loaders.
    ///
    /// # Errors
    ///
    /// Returns `XbergError::Validation` if file doesn't exist or is invalid TOML.
    pub fn from_toml_file(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let content = std::fs::read_to_string(path)
            .map_err(|e| XbergError::validation(format!("Failed to read config file {}: {}", path.display(), e)))?;
        let config = parse_toml(&content)
            .map_err(|e| XbergError::validation(format!("Invalid TOML in {}: {}", path.display(), e)))?;
        config.validate()?;
        Ok(config)
    }

    /// Load configuration from a YAML file.
    pub fn from_yaml_file(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let content = std::fs::read_to_string(path)
            .map_err(|e| XbergError::validation(format!("Failed to read config file {}: {}", path.display(), e)))?;
        let config = parse_yaml(&content)
            .map_err(|e| XbergError::validation(format!("Invalid YAML in {}: {}", path.display(), e)))?;
        config.validate()?;
        Ok(config)
    }

    /// Load configuration from a JSON file.
    pub fn from_json_file(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let content = std::fs::read_to_string(path)
            .map_err(|e| XbergError::validation(format!("Failed to read config file {}: {}", path.display(), e)))?;
        let config = parse_json(&content)
            .map_err(|e| XbergError::validation(format!("Invalid JSON in {}: {}", path.display(), e)))?;
        config.validate()?;
        Ok(config)
    }

    /// Load configuration from a file, auto-detecting format by extension.
    ///
    /// Supported formats: `.toml`, `.yaml`, `.yml`, `.json`.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let extension = path.extension().and_then(|ext| ext.to_str()).ok_or_else(|| {
            XbergError::validation(format!(
                "Cannot determine file format: no extension found in {}",
                path.display()
            ))
        })?;

        match extension.to_lowercase().as_str() {
            "toml" => Self::from_toml_file(path),
            "yaml" | "yml" => Self::from_yaml_file(path),
            "json" => Self::from_json_file(path),
            other => Err(XbergError::validation(format!(
                "Unsupported config file format: .{}. Supported formats: .toml, .yaml, .json",
                other
            ))),
        }
    }

    /// [`from_file`](Self::from_file) for a host that also sizes the process: the file's top-level
    /// `concurrency` section is not an `ExtractionConfig` field and is returned beside the
    /// configuration, for [`configure_runtime`](crate::configure_runtime).
    ///
    /// # Errors
    ///
    /// Returns the errors of [`from_file`](Self::from_file), and `XbergError::Validation` when the
    /// `concurrency` section is invalid.
    #[doc(hidden)]
    #[cfg_attr(alef, alef(skip))]
    pub fn from_file_with_runtime(path: impl AsRef<Path>) -> Result<(Self, Option<ConcurrencyConfig>)> {
        let path = path.as_ref();
        let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or_default();
        let content = std::fs::read_to_string(path).ok();
        let document = content.and_then(|content| match extension.to_lowercase().as_str() {
            "toml" => toml::from_str::<serde_json::Value>(&content).ok(),
            "yaml" | "yml" => yaml_serde::from_str::<serde_json::Value>(&content).ok(),
            "json" => serde_json::from_str::<serde_json::Value>(&content).ok(),
            _ => None,
        });
        // A file that cannot be read or parsed, or has no section, is `from_file`'s to report. ~keep
        let Some(serde_json::Value::Object(mut document)) = document else {
            return Ok((Self::from_file(path)?, None));
        };
        let Some(section) = document.remove("concurrency") else {
            return Ok((Self::from_file(path)?, None));
        };
        document.retain(|key, value| !(value.is_object() && OTHER_READERS_TABLES.contains(&key.as_str())));
        let invalid = |error: serde_json::Error| {
            XbergError::validation(format!("Invalid config file {}: {error}", path.display()))
        };
        let runtime: Option<ConcurrencyConfig> = serde_json::from_value(section).map_err(invalid)?;
        let config: Self = serde_json::from_value(serde_json::Value::Object(document)).map_err(invalid)?;
        config.validate()?;
        Ok((config, runtime))
    }

    /// [`discover_with_path`](Self::discover_with_path) through
    /// [`from_file_with_runtime`](Self::from_file_with_runtime).
    ///
    /// # Errors
    ///
    /// Returns the errors of [`from_file_with_runtime`](Self::from_file_with_runtime).
    #[doc(hidden)]
    #[cfg_attr(alef, alef(skip))]
    pub fn discover_with_runtime() -> Result<Option<(PathBuf, Self, Option<ConcurrencyConfig>)>> {
        let Some(path) = Self::discover_path()? else {
            return Ok(None);
        };
        let (config, runtime) = Self::from_file_with_runtime(&path)?;
        Ok(Some((path, config, runtime)))
    }

    /// Discover a configuration file.
    ///
    /// Searches for `xberg.{toml,yaml,yml,json}` in the current directory and its parents,
    /// stopping after the first directory that contains `.git` or is the home directory. On
    /// Unix a directory owned by another user ends the search without being read. If no
    /// project-local config is found, falls back to a per-user global config in the platform
    /// config directory: `xberg/xberg.{toml,yaml,yml,json}` under `dirs::config_dir()` — i.e.
    /// `$XDG_CONFIG_HOME` (or `~/.config`) on Linux, `~/Library/Application Support` on macOS,
    /// `%APPDATA%` on Windows.
    pub fn discover() -> Result<Option<Self>> {
        Ok(Self::discover_with_path()?.map(|(_, config)| config))
    }

    /// Like [`ExtractionConfig::discover`], and also returns the path of the file loaded.
    #[cfg_attr(alef, alef(skip))]
    pub fn discover_with_path() -> Result<Option<(PathBuf, Self)>> {
        Self::discover_path()?.map(Self::load_at).transpose()
    }

    fn load_at(path: PathBuf) -> Result<(PathBuf, Self)> {
        let config = Self::from_file(&path)?;
        Ok((path, config))
    }

    /// The file [`ExtractionConfig::discover`] loads, if there is one.
    #[doc(hidden)]
    #[cfg_attr(alef, alef(skip))]
    pub fn discover_path() -> Result<Option<PathBuf>> {
        let current = std::env::current_dir().map_err(crate::XbergError::from)?;
        let home = dirs::home_dir();
        Ok(
            config_file_in_ancestors(&current, home.as_deref(), owned_by_current_user)
                .or_else(|| config_file_in_dir(&dirs::config_dir()?.join("xberg"))),
        )
    }

    /// Whether the config file at `path` sets the top-level `field` itself.
    ///
    /// A loaded config cannot tell a written value from the default it was filled with.
    ///
    /// # Errors
    ///
    /// Returns `XbergError::Validation` if the file cannot be read or parsed.
    #[doc(hidden)]
    #[cfg_attr(alef, alef(skip))]
    pub fn file_sets_field(path: impl AsRef<Path>, field: &str) -> Result<bool> {
        let path = path.as_ref();
        let content = std::fs::read_to_string(path)
            .map_err(|e| XbergError::validation(format!("Failed to read config file {}: {}", path.display(), e)))?;
        let invalid =
            |error: String| XbergError::validation(format!("Invalid config file {}: {error}", path.display()));
        let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or_default();
        match extension.to_lowercase().as_str() {
            "toml" => toml::from_str::<toml::Table>(&content)
                .map(|table| table.contains_key(field))
                .map_err(|e| invalid(e.to_string())),
            "yaml" | "yml" => yaml_serde::from_str::<serde_json::Value>(&content)
                .map(|value| value.get(field).is_some())
                .map_err(|e| invalid(e.to_string())),
            _ => serde_json::from_str::<serde_json::Value>(&content)
                .map(|value| value.get(field).is_some())
                .map_err(|e| invalid(e.to_string())),
        }
    }

    #[cfg(test)]
    fn find_config_in_ancestors(
        start: &Path,
        home: Option<&Path>,
        owned: impl Fn(&Path) -> bool,
    ) -> Result<Option<(PathBuf, Self)>> {
        config_file_in_ancestors(start, home, owned)
            .map(Self::load_at)
            .transpose()
    }

    #[cfg(test)]
    fn find_config_in_dir(dir: &Path) -> Result<Option<(PathBuf, Self)>> {
        config_file_in_dir(dir).map(Self::load_at).transpose()
    }
}

// Each parser reads the text directly unless it holds a table to remove, so that errors keep
// their position in the file. ~keep
fn parse_toml(content: &str) -> std::result::Result<ExtractionConfig, String> {
    if let Ok(mut root) = toml::from_str::<toml::Table>(content) {
        let entries = root.len();
        root.retain(|key, value| !(value.is_table() && OTHER_READERS_TABLES.contains(&key)));
        if root.len() < entries {
            return root.try_into().map_err(|e: toml::de::Error| e.to_string());
        }
    }
    toml::from_str(content).map_err(|e| e.to_string())
}

fn parse_yaml(content: &str) -> std::result::Result<ExtractionConfig, String> {
    let mut document = match yaml_serde::from_str::<yaml_serde::Value>(content) {
        Ok(document) => document,
        // Text that reads as JSON values failed on a repeated key, which the direct read below
        // would not reach past a skipped table. ~keep
        Err(e) if yaml_serde::from_str::<serde_json::Value>(content).is_ok() => return Err(e.to_string()),
        Err(_) => yaml_serde::Value::Null,
    };
    if let Some(root) = document.as_mapping_mut() {
        let entries = root.len();
        root.retain(|key, value| {
            !(value.is_mapping() && key.as_str().is_some_and(|key| OTHER_READERS_TABLES.contains(&key)))
        });
        if root.len() < entries {
            return yaml_serde::from_value(document).map_err(|e| e.to_string());
        }
    }
    yaml_serde::from_str(content).map_err(|e| e.to_string())
}

fn parse_json(content: &str) -> std::result::Result<ExtractionConfig, String> {
    // Read through the YAML value type, whose mappings reject a repeated key;
    // `serde_json::Value` keeps the last one. ~keep
    let parsed = match serde_json::from_str::<yaml_serde::Value>(content) {
        Ok(parsed) => parsed,
        Err(e) if e.is_data() => return Err(e.to_string()),
        Err(_) => yaml_serde::Value::Null,
    };
    if let Ok(serde_json::Value::Object(mut root)) = serde_json::to_value(parsed) {
        let entries = root.len();
        root.retain(|key, value| !(value.is_object() && OTHER_READERS_TABLES.contains(&key.as_str())));
        if root.len() < entries {
            return serde_json::from_value(serde_json::Value::Object(root)).map_err(|e| e.to_string());
        }
    }
    serde_json::from_str(content).map_err(|e| e.to_string())
}

fn canonical_or_unchanged(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// The config file of the nearest directory, from `start` up to the repository root or `home`, that
/// has one. The walk ends before a directory for which `owned` is false.
fn config_file_in_ancestors(start: &Path, home: Option<&Path>, owned: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    // One directory has several spellings (symlinks, `..`, the Windows `\\?\` prefix),
    // so both sides of the home comparison are canonicalized. ~keep
    let home = home.map(canonical_or_unchanged);
    for directory in start.ancestors() {
        let file = config_file_in_dir(directory);
        if !owned(directory) {
            if let Some(path) = file {
                tracing::warn!(
                    path = %path.display(),
                    "Config file not loaded: its directory belongs to another user. \
                     Pass the file explicitly (--config) to use it."
                );
            }
            return None;
        }
        if file.is_some() {
            return file;
        }
        if directory.join(".git").exists() || home == Some(canonical_or_unchanged(directory)) {
            return None;
        }
    }
    None
}

/// The first `xberg.{toml,yaml,yml,json}` present in `dir`, if any.
///
/// Extensions are probed in a fixed order so discovery is deterministic when
/// multiple config files coexist in the same directory.
fn config_file_in_dir(dir: &Path) -> Option<PathBuf> {
    CONFIG_BASENAMES
        .iter()
        .map(|basename| dir.join(basename))
        .find(|candidate| candidate.exists())
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn owned_by_current_user(directory: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;

    // SAFETY: geteuid takes no arguments, cannot fail and has no side effects.
    let user = unsafe { libc::geteuid() };
    std::fs::metadata(directory).is_ok_and(|metadata| metadata.uid() == user)
}

#[cfg(not(unix))]
fn owned_by_current_user(_directory: &Path) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_config_in_ancestors_loads_each_supported_format() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("project/src");
        std::fs::create_dir_all(&nested).unwrap();

        for (basename, contents) in [
            ("xberg.toml", "include_document_structure = true\n"),
            ("xberg.yaml", "include_document_structure: true\n"),
            ("xberg.yml", "include_document_structure: true\n"),
            ("xberg.json", "{\"include_document_structure\":true}\n"),
        ] {
            let path = root.path().join(basename);
            std::fs::write(&path, contents).unwrap();
            let (found, discovered) = ExtractionConfig::find_config_in_ancestors(&nested, None, |_| true)
                .unwrap()
                .unwrap_or_else(|| panic!("{basename} must be discovered in a project ancestor"));
            assert_eq!(found, path);
            assert!(
                discovered.include_document_structure,
                "{basename} must be parsed rather than replaced with the default config"
            );
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn find_config_in_ancestors_prefers_nearest_directory() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let nested = project.join("src");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(root.path().join("xberg.toml"), "not valid toml = [").unwrap();
        std::fs::write(project.join("xberg.json"), "{}").unwrap();

        let (found, _) = ExtractionConfig::find_config_in_ancestors(&nested, None, |_| true)
            .unwrap()
            .expect("the nearest ancestor config must win before a higher TOML config");
        assert_eq!(found, project.join("xberg.json"));
    }

    #[test]
    fn find_config_in_ancestors_stops_at_the_repository_root() {
        let root = tempfile::tempdir().unwrap();
        let repository = root.path().join("repository");
        let nested = repository.join("sub");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir(repository.join(".git")).unwrap();
        std::fs::write(root.path().join("xberg.toml"), "use_cache = true\n").unwrap();

        assert!(
            ExtractionConfig::find_config_in_ancestors(&nested, None, |_| true)
                .unwrap()
                .is_none()
        );

        let inside = repository.join("xberg.toml");
        std::fs::write(&inside, "use_cache = false\n").unwrap();
        let (found, config) = ExtractionConfig::find_config_in_ancestors(&nested, None, |_| true)
            .unwrap()
            .expect("the config at the repository root must be discovered");
        assert_eq!(found, inside);
        assert!(!config.use_cache);
    }

    #[test]
    fn find_config_in_ancestors_treats_a_git_file_as_the_repository_root() {
        let root = tempfile::tempdir().unwrap();
        let worktree = root.path().join("worktree");
        std::fs::create_dir(&worktree).unwrap();
        std::fs::write(worktree.join(".git"), "gitdir: elsewhere\n").unwrap();
        std::fs::write(root.path().join("xberg.toml"), "use_cache = true\n").unwrap();

        assert!(
            ExtractionConfig::find_config_in_ancestors(&worktree, None, |_| true)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn find_config_in_ancestors_stops_at_the_home_directory() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let nested = home.join("project");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(root.path().join("xberg.toml"), "use_cache = true\n").unwrap();

        assert!(
            ExtractionConfig::find_config_in_ancestors(&nested, Some(&home), |_| true)
                .unwrap()
                .is_none()
        );

        let in_home = home.join("xberg.toml");
        std::fs::write(&in_home, "use_cache = true\n").unwrap();
        let (found, _) = ExtractionConfig::find_config_in_ancestors(&nested, Some(&home), |_| true)
            .unwrap()
            .expect("the home directory itself is searched");
        assert_eq!(found, in_home);
    }

    #[test]
    fn find_config_in_ancestors_recognizes_another_spelling_of_the_home_directory() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("home/project");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(root.path().join("xberg.toml"), "use_cache = true\n").unwrap();
        let home = nested.join("..");

        assert!(
            ExtractionConfig::find_config_in_ancestors(&nested, Some(&home), |_| true)
                .unwrap()
                .is_none()
        );

        let in_home = root.path().join("home/xberg.toml");
        std::fs::write(&in_home, "use_cache = true\n").unwrap();
        let (found, _) = ExtractionConfig::find_config_in_ancestors(&nested, Some(&home), |_| true)
            .unwrap()
            .expect("the home directory itself is searched");
        assert_eq!(found, in_home);
    }

    #[test]
    fn find_config_in_ancestors_reads_only_directories_of_the_current_user() {
        let root = tempfile::tempdir().unwrap();
        let other = root.path().join("other");
        let nested = other.join("project");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(root.path().join("xberg.toml"), "use_cache = true\n").unwrap();
        std::fs::write(other.join("xberg.toml"), "not valid toml = [").unwrap();

        let found = ExtractionConfig::find_config_in_ancestors(&nested, None, |dir| dir != other).unwrap();
        assert!(found.is_none(), "the search must end before that directory");
    }

    #[test]
    fn a_new_temporary_directory_is_owned_by_the_current_user() {
        let dir = tempfile::tempdir().unwrap();
        assert!(owned_by_current_user(dir.path()));
    }

    #[test]
    fn file_sets_field_tells_a_written_value_from_the_default() {
        let dir = tempfile::tempdir().unwrap();
        for (basename, set, unset) in [
            ("xberg.toml", "use_cache = false\n", "strict_parse = true\n"),
            ("xberg.yaml", "use_cache: false\n", "strict_parse: true\n"),
            ("xberg.yml", "use_cache: false\n", "strict_parse: true\n"),
            ("xberg.json", "{\"use_cache\":false}", "{\"strict_parse\":true}"),
        ] {
            let path = dir.path().join(basename);
            std::fs::write(&path, set).unwrap();
            assert!(
                ExtractionConfig::file_sets_field(&path, "use_cache").unwrap(),
                "{basename}"
            );
            std::fs::write(&path, unset).unwrap();
            assert!(
                !ExtractionConfig::file_sets_field(&path, "use_cache").unwrap(),
                "{basename}"
            );
        }
    }

    #[test]
    fn find_config_in_dir_returns_none_when_absent() {
        let dir = tempfile::tempdir().unwrap();
        let found = ExtractionConfig::find_config_in_dir(dir.path()).unwrap();
        assert!(found.is_none(), "empty dir must yield no config");
    }

    #[test]
    fn find_config_in_dir_loads_yaml_and_json() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("xberg.json"), "{}").unwrap();
        assert!(
            ExtractionConfig::find_config_in_dir(dir.path()).unwrap().is_some(),
            "xberg.json must be discovered"
        );

        std::fs::remove_file(dir.path().join("xberg.json")).unwrap();
        std::fs::write(dir.path().join("xberg.yaml"), "use_cache: true\n").unwrap();
        assert!(
            ExtractionConfig::find_config_in_dir(dir.path()).unwrap().is_some(),
            "xberg.yaml must be discovered"
        );
    }

    #[test]
    fn find_config_in_dir_prefers_toml_over_other_formats() {
        let dir = tempfile::tempdir().unwrap();
        // A valid TOML file and a deliberately invalid JSON file coexist. TOML is
        // probed first, so discovery must succeed without touching the JSON. ~keep
        std::fs::write(dir.path().join("xberg.toml"), "use_cache = true\n").unwrap();
        std::fs::write(dir.path().join("xberg.json"), "not valid json").unwrap();

        let found = ExtractionConfig::find_config_in_dir(dir.path()).unwrap();
        assert!(found.is_some(), "xberg.toml must win over xberg.json");
    }

    #[test]
    fn a_concurrency_section_is_returned_beside_the_configuration() {
        let directory = tempfile::tempdir().unwrap();
        for (name, body) in [
            (
                "xberg.toml",
                "use_cache = false\n[mcp]\nroots = []\n[concurrency]\nmax_threads = 2\n",
            ),
            ("xberg.yaml", "use_cache: false\nconcurrency:\n  max_threads: 2\n"),
            ("xberg.json", r#"{"use_cache":false,"concurrency":{"max_threads":2}}"#),
        ] {
            let path = directory.path().join(name);
            std::fs::write(&path, body).unwrap();

            let (config, runtime) = ExtractionConfig::from_file_with_runtime(&path).expect(name);

            assert!(!config.use_cache, "{name}");
            assert_eq!(
                runtime,
                Some(ConcurrencyConfig {
                    max_threads: Some(2),
                    max_concurrent_ocr: None,
                }),
                "{name}"
            );
            let error = ExtractionConfig::from_file(&path).expect_err(name);
            assert!(error.to_string().contains("unknown field `concurrency`"), "{error}");
        }
    }

    #[test]
    fn from_file_skips_the_mcp_and_server_tables() {
        let dir = tempfile::tempdir().unwrap();
        for (basename, contents) in [
            (
                "xberg.toml",
                "use_cache = false\n[mcp]\nroots = [\"/srv\"]\n[server]\nport = 9000\n",
            ),
            (
                "xberg.yaml",
                "use_cache: false\nmcp:\n  roots: [/srv]\nserver:\n  port: 9000\n",
            ),
            (
                "xberg.json",
                r#"{"use_cache": false, "mcp": {"roots": ["/srv"]}, "server": {"port": 9000}}"#,
            ),
        ] {
            let path = dir.path().join(basename);
            std::fs::write(&path, contents).unwrap();

            let config =
                ExtractionConfig::from_file(&path).unwrap_or_else(|error| panic!("{basename} must load: {error}"));

            assert!(!config.use_cache, "{basename} must keep its extraction settings");
        }
    }

    #[test]
    fn an_unknown_field_of_the_concurrency_section_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("xberg.toml");
        std::fs::write(&path, "[concurrency]\nmax_thread = 2\n").unwrap();

        let error = ExtractionConfig::from_file_with_runtime(&path).unwrap_err();

        assert!(error.to_string().contains("unknown field `max_thread`"), "{error}");
    }

    #[test]
    fn from_file_rejects_unknown_fields_beside_the_skipped_tables() {
        let dir = tempfile::tempdir().unwrap();
        for (basename, contents, expected) in [
            ("xberg.toml", "[mpc]\nroots = []\n", "unknown field `mpc`"),
            ("xberg.toml", "[mcp]\n[sever]\nport = 9000\n", "unknown field `sever`"),
            ("xberg.toml", "server = 9000\n", "unknown field `server`"),
            (
                "xberg.yaml",
                "mcp: {}\nuse_caches: false\n",
                "unknown field `use_caches`",
            ),
            ("xberg.yaml", "mcp: true\n", "unknown field `mcp`"),
            (
                "xberg.yaml",
                "mcp: {}\nuse_cache: true\nuse_cache: false\n",
                "duplicate entry with key \"use_cache\"",
            ),
            (
                "xberg.json",
                r#"{"server": {}, "use_caches": false}"#,
                "unknown field `use_caches`",
            ),
            ("xberg.json", r#"{"server": 9000}"#, "unknown field `server`"),
            (
                "xberg.json",
                r#"{"mcp": {}, "use_cache": true, "use_cache": false}"#,
                "duplicate entry with key \"use_cache\"",
            ),
        ] {
            let path = dir.path().join(basename);
            std::fs::write(&path, contents).unwrap();

            let message = ExtractionConfig::from_file(&path)
                .expect_err("the file must be rejected")
                .to_string();

            assert!(message.contains(expected), "{contents}: {message}");
        }
    }

    #[test]
    fn from_toml_file_rejects_unknown_nested_fields() {
        let cases = [
            (
                "max_archive_bytes",
                "[security_limits]\nmax_archive_bytes = 1024\n",
                true,
            ),
            ("backnd", "[ocr]\nbacknd = \"tesseract\"\n", true),
            (
                "psmm",
                "[ocr]\nbackend = \"tesseract\"\n[ocr.tesseract_config]\npsmm = 6\n",
                true,
            ),
            (
                "deskww",
                "[ocr]\nbackend = \"tesseract\"\n[ocr.tesseract_config.preprocessing]\ndeskww = true\n",
                true,
            ),
            (
                "min_confidence",
                "[ocr_strategy]\nmode = \"auto\"\nmin_confidence = 0.95\n",
                true,
            ),
            (
                "quality_threshold",
                "[ocr]\n[ocr.vlm_fallback]\nmode = \"disabled\"\nquality_threshold = 0.8\n",
                true,
            ),
            (
                "pdf_backend",
                "[pdf_options]\npdf_backend = \"native\"\n",
                cfg!(feature = "pdf"),
            ),
        ];

        for (unknown_field, source, enabled) in cases {
            if !enabled {
                continue;
            }
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("xberg.toml");
            std::fs::write(&path, source).unwrap();

            let error = ExtractionConfig::from_toml_file(&path)
                .expect_err("an unknown nested field must make config loading fail");
            let message = error.to_string();
            assert!(
                message.contains("Invalid TOML"),
                "wrong error for {unknown_field}: {message}"
            );
            assert!(
                message.contains(unknown_field),
                "error must name {unknown_field}: {message}"
            );
        }
    }
}
