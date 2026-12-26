//! Centralized cache directory resolution for all xberg modules.
//!
//! Provides a single function that all modules use to determine where to store
//! cached data (models, OCR results, tessdata, etc.). This avoids per-CWD
//! `.xberg/` directories and uses platform-appropriate global cache locations.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub(crate) const OCR_MODEL_CACHE_DIR_ENV: &str = "XBERG_OCR_MODEL_CACHE_DIR";

pub(crate) fn ocr_model_cache_override(explicit: Option<&Path>) -> crate::Result<Option<PathBuf>> {
    ocr_model_cache_override_for(explicit, std::env::var_os(OCR_MODEL_CACHE_DIR_ENV).as_deref())
}

fn ocr_model_cache_override_for(
    explicit: Option<&Path>,
    environment: Option<&OsStr>,
) -> crate::Result<Option<PathBuf>> {
    if let Some(path) = explicit {
        if path.as_os_str().is_empty() {
            return Err(crate::XbergError::validation("OCR model cache_dir must not be empty"));
        }
        return Ok(Some(path.to_path_buf()));
    }
    Ok(environment.filter(|path| !path.is_empty()).map(PathBuf::from))
}

/// The variables that each forbid model downloads: the xberg switch and both Hugging Face spellings.
#[cfg_attr(
    any(not(any(model_download, feature = "ocr")), target_arch = "wasm32"),
    allow(dead_code)
)]
const OFFLINE_ENVS: [&str; 3] = ["XBERG_OFFLINE", "HF_HUB_OFFLINE", "HUGGINGFACE_HUB_OFFLINE"];

/// How an error caused by offline mode starts.
#[cfg_attr(
    any(not(any(model_download, feature = "ocr")), target_arch = "wasm32"),
    allow(dead_code)
)]
pub(crate) const OFFLINE_MODE_MESSAGE: &str = "offline mode is enabled (XBERG_OFFLINE or HF_HUB_OFFLINE)";

/// Whether model downloads are explicitly disabled for this process.
#[cfg_attr(
    any(not(any(model_download, feature = "ocr")), target_arch = "wasm32"),
    allow(dead_code)
)]
pub(crate) fn offline_mode() -> bool {
    OFFLINE_ENVS
        .iter()
        .any(|variable| env_flag_enabled(std::env::var_os(variable).as_deref()))
}

/// The boolean spellings accepted by the Python Hugging Face clients.
#[cfg_attr(
    any(not(any(model_download, feature = "ocr")), target_arch = "wasm32"),
    allow(dead_code)
)]
fn env_flag_enabled(value: Option<&OsStr>) -> bool {
    value
        .and_then(OsStr::to_str)
        .is_some_and(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "on" | "yes" | "true"))
}

/// Environment variable naming the read-only model store: an ordered, platform-separated list of
/// Hugging Face cache roots (the `models--<owner>--<name>/snapshots/...` layout) that are searched
/// before the writable cache and never written to.
#[cfg_attr(any(not(model_download), target_arch = "wasm32"), allow(dead_code))]
pub(crate) const MODEL_PATH_ENV: &str = "XBERG_MODEL_PATH";

/// The model store roots in search order; unset or empty yields none.
#[cfg_attr(any(not(model_download), target_arch = "wasm32"), allow(dead_code))]
pub(crate) fn model_store_roots() -> Vec<PathBuf> {
    model_store_roots_for(std::env::var_os(MODEL_PATH_ENV).as_deref())
}

/// Parse a platform path list such as `XBERG_MODEL_PATH`, preserving raw path bytes.
#[cfg_attr(any(not(model_download), target_arch = "wasm32"), allow(dead_code))]
pub(crate) fn model_store_roots_for(environment: Option<&OsStr>) -> Vec<PathBuf> {
    environment
        .map(|value| {
            std::env::split_paths(value)
                .filter(|root| !root.as_os_str().is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Resolve the xberg cache base directory (without a module suffix).
///
/// Uses the same resolution order as [`resolve_cache_dir`] but returns
/// the top-level xberg cache directory.
pub(crate) fn resolve_cache_base() -> PathBuf {
    cache_base_for(std::env::var("XBERG_CACHE_DIR").ok().as_deref().map(Path::new))
}

/// The cache base for a given `XBERG_CACHE_DIR` value, without reading the environment.
pub(crate) fn cache_base_for(env_override: Option<&Path>) -> PathBuf {
    if let Some(env_path) = env_override {
        return env_path.to_path_buf();
    }
    if let Some(cache) = dirs::cache_dir() {
        return cache.join("xberg");
    }
    if let Some(home) = dirs::home_dir() {
        return home.join(".cache").join("xberg");
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".xberg")
}

/// Resolve the xberg cache directory for a given module.
///
/// Resolution order:
/// 1. `XBERG_CACHE_DIR` env var + `/{module}` (explicit override)
/// 2. Platform-appropriate global cache directory:
///    - macOS: `~/Library/Caches/xberg/{module}`
///    - Linux: `$XDG_CACHE_HOME/xberg/{module}` or `~/.cache/xberg/{module}`
///    - Windows: `%LOCALAPPDATA%/xberg/{module}`
/// 3. Home directory fallback: `~/.cache/xberg/{module}`
/// 4. CWD-relative fallback: `.xberg/{module}` (last resort, e.g. no HOME set)
#[cfg_attr(alef, alef(skip))]
pub(crate) fn resolve_cache_dir(module: &str) -> PathBuf {
    if let Ok(env_path) = std::env::var("XBERG_CACHE_DIR") {
        return PathBuf::from(env_path).join(module);
    }
    if let Some(cache) = dirs::cache_dir() {
        return cache.join("xberg").join(module);
    }
    if let Some(home) = dirs::home_dir() {
        return home.join(".cache").join("xberg").join(module);
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".xberg")
        .join(module)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn offline_flag_parser_accepts_only_explicit_truthy_values() {
        for value in ["1", "true", "TRUE", " yes ", "On"] {
            assert!(env_flag_enabled(Some(OsStr::new(value))), "{value}");
        }
        for value in ["", "0", "false", "off", "anything"] {
            assert!(!env_flag_enabled(Some(OsStr::new(value))), "{value}");
        }
        assert!(!env_flag_enabled(None));
    }

    #[test]
    fn offline_mode_reads_each_of_its_variables() {
        const ROOT: &str = "XBERG_OFFLINE_SWITCH_TEST_EXPECTED";
        const CHILD: &str = "cache_dir::tests::offline_mode_child";
        let cases = OFFLINE_ENVS
            .iter()
            .map(|variable| (Some(*variable), "true"))
            .chain([(None, "false")]);
        for (variable, expected) in cases {
            crate::utils::test_support::run_child_test(CHILD, ROOT, expected, |command| {
                for name in OFFLINE_ENVS {
                    command.env_remove(name);
                }
                if let Some(variable) = variable {
                    command.env(variable, "1");
                }
            });
        }
    }

    #[test]
    #[ignore = "run in isolated subprocesses by offline_mode_reads_each_of_its_variables"]
    fn offline_mode_child() {
        let Some(expected) = crate::utils::test_support::child_test_root("XBERG_OFFLINE_SWITCH_TEST_EXPECTED") else {
            return;
        };

        assert_eq!(offline_mode(), expected == Path::new("true"));
    }

    #[test]
    fn model_store_roots_keep_order_and_drop_empty_entries() {
        let joined = std::env::join_paths(["/store/a", "", "/store/b"]).unwrap();

        assert_eq!(
            model_store_roots_for(Some(&joined)),
            vec![PathBuf::from("/store/a"), PathBuf::from("/store/b")]
        );
        assert!(model_store_roots_for(Some(OsStr::new(""))).is_empty());
        assert!(model_store_roots_for(None).is_empty());
    }

    #[test]
    fn explicit_ocr_model_cache_root_wins_over_environment() {
        let resolved =
            ocr_model_cache_override_for(Some(Path::new("/request/cache")), Some(OsStr::new("/deployment/cache")))
                .expect("a non-empty explicit root should be valid");

        assert_eq!(resolved, Some(PathBuf::from("/request/cache")));
    }

    #[test]
    fn deployment_ocr_model_cache_root_is_used_without_explicit_root() {
        let resolved = ocr_model_cache_override_for(None, Some(OsStr::new("/deployment/cache")))
            .expect("a non-empty environment root should be valid");

        assert_eq!(resolved, Some(PathBuf::from("/deployment/cache")));
    }

    #[test]
    fn empty_deployment_ocr_model_cache_root_is_ignored() {
        let resolved = ocr_model_cache_override_for(None, Some(OsStr::new("")))
            .expect("an empty environment value should behave as unset");

        assert_eq!(resolved, None);
    }

    #[test]
    fn empty_explicit_ocr_model_cache_root_is_rejected() {
        let error = ocr_model_cache_override_for(Some(Path::new("")), Some(OsStr::new("/deployment/cache")))
            .expect_err("an empty explicit root must not fall through to the environment");

        assert_eq!(
            error.to_string(),
            "Validation error: OCR model cache_dir must not be empty"
        );
    }

    #[test]
    fn ocr_model_cache_override_does_not_redirect_general_cache_resolution() {
        let general = cache_base_for(Some(Path::new("/general/cache")));
        let ocr = ocr_model_cache_override_for(None, Some(OsStr::new("/ocr/cache")))
            .expect("an OCR-only environment root should be valid");

        assert_eq!(ocr, Some(PathBuf::from("/ocr/cache")));
        assert_eq!(general, PathBuf::from("/general/cache"));
    }
}
