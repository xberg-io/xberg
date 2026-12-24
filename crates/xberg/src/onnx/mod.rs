//! Shared ONNX Runtime model-loading helpers.
//!
//! Consolidates the HuggingFace download + cross-process lock + tokenizer load +
//! ORT session-build machinery that would otherwise be copy-pasted across every
//! ONNX-backed capability (embeddings, reranking, sparse embeddings, late
//! interaction). New ONNX modules build on these helpers instead of vendoring
//! their own copies.
//!
//! Each fallible helper takes an [`ErrCtor`] — a module-specific error
//! constructor (e.g. [`crate::XbergError::embedding`] or
//! [`crate::XbergError::reranking`]) — so callers keep their module-tagged error
//! variant without this module needing to know which capability it serves.
//! ONNX-Runtime-missing failures are reported as [`crate::XbergError::MissingDependency`]
//! regardless of the caller.
//!
//! The tokenizer configuration (`configure_tokenizer`, `add_declared_special_tokens`,
//! `check_special_token_room` and `check_pair_truncation`) is derived from fastembed-rs
//! `load_tokenizer`, `check_special_tokens` and `check_pair_truncation` (v7.7.1; Apache-2.0,
//! Copyright 2026 Anush008 and contributors), and modified by Xberg: it reads already-downloaded
//! files, takes a caller-supplied error constructor, defaults a missing `model_max_length` and
//! `pad_token`, and registers special tokens through a function a test can replace. The Apache-2.0
//! text ships in `LICENSE-THIRD-PARTY`; see also the repository ATTRIBUTIONS.md.
//!

#[cfg(onnx_retrieval)]
use crate::core::config::DownloadProgress;
use crate::ort_options::OrtSessionOptions;
#[cfg(onnx_retrieval)]
use crate::ort_options::ort_session_options;
#[cfg(any(test, onnx_retrieval))]
use std::path::Path;
#[cfg(onnx_retrieval)]
use std::path::PathBuf;

#[cfg(onnx_retrieval)]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct OnnxAccelerationCacheKey {
    provider: crate::core::config::acceleration::ExecutionProviderType,
    device_id: u32,
}

#[cfg(onnx_retrieval)]
impl OnnxAccelerationCacheKey {
    pub(crate) fn new(acceleration: Option<&crate::core::config::acceleration::AccelerationConfig>) -> Self {
        let provider = crate::ort_discovery::resolve_execution_provider(acceleration);
        Self::from_resolved(provider, acceleration.map_or(0, |config| config.device_id))
    }

    pub(crate) fn from_resolved(
        provider: crate::core::config::acceleration::ExecutionProviderType,
        configured_device_id: u32,
    ) -> Self {
        let device_id = match provider {
            crate::core::config::acceleration::ExecutionProviderType::Cuda
            | crate::core::config::acceleration::ExecutionProviderType::TensorRt => configured_device_id,
            _ => 0,
        };
        Self { provider, device_id }
    }
}

/// A module-specific error constructor, e.g. `crate::XbergError::embedding::<String>`.
///
/// Threaded through the fallible helpers so each caller keeps its own
/// module-tagged [`crate::XbergError`] variant.
pub(crate) type ErrCtor = fn(String) -> crate::XbergError;

/// Returns installation instructions for ONNX Runtime.
pub(crate) fn onnx_runtime_install_message() -> String {
    #[cfg(all(windows, target_env = "gnu"))]
    {
        return "ONNX Runtime is not supported on Windows MinGW builds. \
        ONNX Runtime requires MSVC toolchain. \
        Please use Windows MSVC builds or disable ONNX-backed features."
            .to_string();
    }

    #[cfg(not(all(windows, target_env = "gnu")))]
    {
        "ONNX Runtime is required for this functionality. \
        Install: \
        macOS: 'brew install onnxruntime', \
        Linux (Ubuntu/Debian): 'apt install libonnxruntime libonnxruntime-dev', \
        Linux (Fedora): 'dnf install onnxruntime onnxruntime-devel', \
        Linux (Arch): 'pacman -S onnxruntime', \
        Windows (MSVC): Download from https://github.com/microsoft/onnxruntime/releases and add to PATH. \
        \
        Alternatively, set ORT_DYLIB_PATH environment variable to the ONNX Runtime library path."
            .to_string()
    }
}

/// Check if an error message looks like an ONNX Runtime missing dependency.
pub(crate) fn looks_like_ort_error(msg: &str) -> bool {
    msg.contains("onnxruntime")
        || msg.contains("ORT")
        || msg.contains("libonnxruntime")
        || msg.contains("onnxruntime.dll")
        || msg.contains("Unable to load")
        || msg.contains("library load failed")
        || msg.contains("attempting to load")
        || msg.contains("An error occurred while")
}

/// Convert a panic payload to a string message.
pub(crate) fn panic_to_string(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "Unknown panic".to_string()
    }
}

/// Map a failure message to either `MissingDependency` (when it looks like an ORT
/// load failure) or the caller's module-specific error.
fn ort_missing_or(err: ErrCtor, msg: String) -> crate::XbergError {
    if looks_like_ort_error(&msg) {
        crate::XbergError::MissingDependency(format!("ONNX Runtime - {}", onnx_runtime_install_message()))
    } else {
        err(msg)
    }
}

/// Local paths of a downloaded model's files.
///
/// `special_tokens` and `tokenizer_config` may be empty paths when the repo does
/// not ship those optional files; [`load_tokenizer`] handles the empty case.
#[cfg(onnx_retrieval)]
pub(crate) struct DownloadedModel {
    pub model: PathBuf,
    pub tokenizer: PathBuf,
    pub config: PathBuf,
    pub special_tokens: PathBuf,
    pub tokenizer_config: PathBuf,
}

/// Download a model's files from HuggingFace and return their local paths.
///
/// `additional_files` are sibling files that must accompany `model_file` (e.g. a
/// `model.onnx.data` weight blob). They are downloaded into the same cache
/// directory; their paths are not returned because ONNX Runtime locates them by
/// sibling-name relative to `model_file` at load time.
///
/// Serializes concurrent first-time downloads across processes via a blocking
/// cross-process advisory lock, and self-heals stale `.lock`/`.part` files.
///
/// `manifest` is the module's checked-in `presets.sha256sum` (compiled in via
/// `include_str!`). Every downloaded file whose repo-relative path appears in the
/// manifest is verified against its pinned SHA-256 and the download fails on a
/// mismatch (fail-closed against a tampered/rolled-back mirror). Files absent from
/// the manifest — `Custom` repos, which ship no manifest — are downloaded without
/// verification, preserving the existing behaviour for user-supplied models. Pass
/// `None` to skip verification entirely.
///
/// `progress` carries the capability config's `show_download_progress` setting down to the
/// Hugging Face client, so every file this helper fetches honours it (#279).
#[allow(clippy::too_many_arguments)]
#[cfg(onnx_retrieval)]
pub(crate) fn download_model_files(
    repo_name: &str,
    model_file: &str,
    additional_files: &[String],
    revision: Option<&str>,
    cache_directory: Option<&Path>,
    progress: DownloadProgress,
    manifest: Option<&str>,
    err: ErrCtor,
) -> crate::Result<DownloadedModel> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        download_model_files_inner(
            repo_name,
            model_file,
            additional_files,
            revision,
            cache_directory,
            progress,
            manifest,
            err,
        )
    })) {
        Ok(result) => result,
        Err(payload) => {
            let panic_msg = panic_to_string(payload);
            Err(ort_missing_or(err, format!("Model download panicked: {panic_msg}")))
        }
    }
}

/// Fetch a companion file (tokenizer/config/…) trying the model's own directory
/// first, then the repo root.
///
/// Consolidated repos (e.g. `xberg-io/reranker-models`) co-locate every file for
/// a model under a `<name>/` subdir, so `<model_dir>/tokenizer.json` is correct.
/// Standard HF repos keep the model in `onnx/` but the tokenizer at the root, so
/// the root fallback covers those (and arbitrary `Custom` repos). Runs each
/// candidate under the download watchdog.
///
/// Returns the local cache path plus the repo-relative path that actually
/// resolved, so the caller can look that path up in the sha256 manifest.
#[cfg(onnx_retrieval)]
fn fetch_companion(
    repo_name: &str,
    model_dir: Option<&str>,
    file_name: &str,
    revision: Option<&str>,
    cache_directory: Option<&Path>,
    progress: DownloadProgress,
    manifest: &[(String, String)],
) -> Result<(PathBuf, String), String> {
    let candidates: Vec<String> = match model_dir {
        Some(dir) if !dir.is_empty() => vec![format!("{dir}/{file_name}"), file_name.to_string()],
        _ => vec![file_name.to_string()],
    };
    let mut last_err = String::new();
    for candidate in candidates {
        let expected = match manifest_checksum(manifest, &candidate) {
            Ok(expected) => expected,
            Err(error) => {
                last_err = error;
                continue;
            }
        };
        match crate::model_download::hf_resolve_file_with_progress(
            repo_name,
            &candidate,
            revision,
            cache_directory,
            expected,
            progress,
        ) {
            Ok(path) => return Ok((path, candidate)),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

/// Fetch optional tokenizer metadata without weakening a preset manifest.
/// Missing, unpinned metadata is allowed; once a preset pins either candidate,
/// every resolution or integrity error is fatal.
#[cfg(onnx_retrieval)]
fn fetch_optional_companion(
    repo_name: &str,
    model_dir: Option<&str>,
    file_name: &str,
    revision: Option<&str>,
    cache_directory: Option<&Path>,
    progress: DownloadProgress,
    manifest: &[(String, String)],
) -> Result<(PathBuf, String), String> {
    let nested_path = model_dir
        .filter(|dir| !dir.is_empty())
        .map(|dir| format!("{dir}/{file_name}"));
    let is_pinned = manifest
        .iter()
        .any(|(path, _)| path == file_name || nested_path.as_ref().is_some_and(|nested| path == nested));

    match fetch_companion(
        repo_name,
        model_dir,
        file_name,
        revision,
        cache_directory,
        progress,
        manifest,
    ) {
        Ok(resolved) => Ok(resolved),
        Err(error) if is_pinned => Err(error),
        Err(_) => Ok((PathBuf::new(), String::new())),
    }
}

/// Return a pinned checksum for a preset artifact. Custom repositories have no
/// manifest and remain caller-managed; a non-empty preset manifest must list
/// every artifact Xberg resolves.
#[cfg(any(test, onnx_retrieval))]
fn manifest_checksum<'a>(manifest: &'a [(String, String)], repo_path: &str) -> Result<Option<&'a str>, String> {
    match manifest.iter().find(|(path, _)| path == repo_path) {
        Some((_, sha256)) => Ok(Some(sha256.as_str())),
        None if manifest.is_empty() => Ok(None),
        None => Err(format!("SHA-256 manifest does not list {repo_path}")),
    }
}

/// Verify a downloaded file against the module's sha256 manifest.
///
/// When a preset manifest is present, `repo_path` must be listed and the file at
/// `local` must hash to the pinned value. Custom repos use an empty manifest and
/// remain caller-managed. An empty `repo_path` (an optional companion that was
/// not downloaded) is a no-op.
#[cfg(any(test, onnx_retrieval))]
fn verify_downloaded(manifest: &[(String, String)], repo_path: &str, local: &Path, err: ErrCtor) -> crate::Result<()> {
    if repo_path.is_empty() {
        return Ok(());
    }
    if let Some((_, sha256)) = manifest.iter().find(|(path, _)| path == repo_path) {
        crate::model_download::verify_sha256(local, sha256, repo_path).map_err(err)?;
    } else if !manifest.is_empty() {
        return Err(err(format!("SHA-256 manifest does not list {repo_path}")));
    }
    Ok(())
}

#[cfg(any(test, onnx_retrieval))]
fn model_file_manifest(
    manifest: Option<&str>,
    model_file: &str,
    additional_files: &[String],
) -> Result<Vec<(String, String)>, String> {
    let Some(content) = manifest else {
        return Ok(Vec::new());
    };
    let entries = crate::model_download::parse_sha256_manifest(content)?;
    if entries.is_empty() {
        return Err("Supplied SHA-256 manifest lists no artifacts".to_owned());
    }
    for requested in std::iter::once(model_file).chain(additional_files.iter().map(String::as_str)) {
        manifest_checksum(&entries, requested)?;
    }
    Ok(entries)
}

#[cfg(test)]
#[path = "manifest_preflight_tests.rs"]
mod manifest_preflight_tests;

#[cfg(all(test, onnx_retrieval))]
#[path = "test_models.rs"]
pub(crate) mod test_models;

#[allow(clippy::too_many_arguments)]
#[cfg(onnx_retrieval)]
fn download_model_files_inner(
    repo_name: &str,
    model_file: &str,
    additional_files: &[String],
    revision: Option<&str>,
    cache_directory: Option<&Path>,
    progress: DownloadProgress,
    manifest: Option<&str>,
    err: ErrCtor,
) -> crate::Result<DownloadedModel> {
    let manifest = model_file_manifest(manifest, model_file, additional_files)
        .map_err(|error| err(format!("Invalid sha256 manifest for {repo_name}: {error}")))?;

    let model_sha = manifest_checksum(&manifest, model_file).map_err(err)?;
    let model = crate::model_download::hf_resolve_file_with_progress(
        repo_name,
        model_file,
        revision,
        cache_directory,
        model_sha,
        progress,
    )
    .map_err(|e| err(format!("Failed to resolve {model_file} from {repo_name}: {e}")))?;
    verify_downloaded(&manifest, model_file, &model, err)?;

    for sibling in additional_files {
        let sibling_sha = manifest_checksum(&manifest, sibling).map_err(err)?;
        let sib_path = crate::model_download::hf_resolve_file_with_progress(
            repo_name,
            sibling,
            revision,
            cache_directory,
            sibling_sha,
            progress,
        )
        .map_err(|e| {
            err(format!(
                "Failed to resolve sibling file {sibling} from {repo_name}: {e}"
            ))
        })?;
        verify_downloaded(&manifest, sibling, &sib_path, err)?;
    }

    let model_dir = Path::new(model_file)
        .parent()
        .and_then(|p| p.to_str())
        .filter(|s| !s.is_empty());

    let (tokenizer, tokenizer_rel) = fetch_companion(
        repo_name,
        model_dir,
        "tokenizer.json",
        revision,
        cache_directory,
        progress,
        &manifest,
    )
    .map_err(|e| err(format!("Failed to download tokenizer.json: {e}")))?;
    verify_downloaded(&manifest, &tokenizer_rel, &tokenizer, err)?;

    let (config, config_rel) = fetch_companion(
        repo_name,
        model_dir,
        "config.json",
        revision,
        cache_directory,
        progress,
        &manifest,
    )
    .map_err(|e| err(format!("Failed to download config.json: {e}")))?;
    verify_downloaded(&manifest, &config_rel, &config, err)?;

    let (special_tokens, special_tokens_rel) = fetch_optional_companion(
        repo_name,
        model_dir,
        "special_tokens_map.json",
        revision,
        cache_directory,
        progress,
        &manifest,
    )
    .map_err(|e| err(format!("Failed to download special_tokens_map.json: {e}")))?;
    verify_downloaded(&manifest, &special_tokens_rel, &special_tokens, err)?;

    let (tokenizer_config, tokenizer_config_rel) = fetch_optional_companion(
        repo_name,
        model_dir,
        "tokenizer_config.json",
        revision,
        cache_directory,
        progress,
        &manifest,
    )
    .map_err(|e| err(format!("Failed to download tokenizer_config.json: {e}")))?;
    verify_downloaded(&manifest, &tokenizer_config_rel, &tokenizer_config, err)?;

    Ok(DownloadedModel {
        model,
        tokenizer,
        config,
        special_tokens,
        tokenizer_config,
    })
}

/// Load and configure a tokenizer with `BatchLongest` padding and truncation.
///
/// Reads `pad_token_id` from `config.json` and `model_max_length`/`pad_token`
/// from `tokenizer_config.json` (both optional, sensible defaults applied), then
/// merges any special tokens declared in `special_tokens_map.json`. `max_length`
/// is capped at the model's declared maximum.
#[cfg(onnx_retrieval)]
pub(crate) fn load_tokenizer(
    files: &DownloadedModel,
    max_length: usize,
    err: ErrCtor,
) -> crate::Result<tokenizers::Tokenizer> {
    let config: serde_json::Value = serde_json::from_slice(
        &std::fs::read(&files.config).map_err(|e| err(format!("Failed to read config.json: {e}")))?,
    )
    .map_err(|e| err(format!("Failed to parse config.json: {e}")))?;

    let tokenizer_config: serde_json::Value = serde_json::from_slice(
        &std::fs::read(&files.tokenizer_config)
            .map_err(|e| err(format!("Failed to read tokenizer_config.json: {e}")))?,
    )
    .map_err(|e| err(format!("Failed to parse tokenizer_config.json: {e}")))?;

    let tokenizer = tokenizers::Tokenizer::from_file(&files.tokenizer)
        .map_err(|e| err(format!("Failed to load tokenizer: {e}")))?;

    let special_tokens = std::fs::read(&files.special_tokens)
        .ok()
        .and_then(|data| serde_json::from_slice::<serde_json::Value>(&data).ok());

    configure_tokenizer(
        tokenizer,
        &config,
        &tokenizer_config,
        special_tokens.as_ref(),
        max_length,
        err,
    )
}

/// Apply padding, truncation and declared special tokens to a loaded tokenizer.
///
/// Fails when `max_length` is below the number of special tokens the post-processor adds to a
/// single text: `tokenizers` subtracts that count from the truncation length unchecked.
#[cfg(onnx_retrieval)]
fn configure_tokenizer(
    mut tokenizer: tokenizers::Tokenizer,
    config: &serde_json::Value,
    tokenizer_config: &serde_json::Value,
    special_tokens: Option<&serde_json::Value>,
    max_length: usize,
    err: ErrCtor,
) -> crate::Result<tokenizers::Tokenizer> {
    use tokenizers::{PaddingParams, PaddingStrategy, TruncationParams};

    let model_max_length = tokenizer_config["model_max_length"].as_f64().unwrap_or(512.0) as usize;
    let max_length = max_length.min(model_max_length);

    check_special_token_room(&tokenizer, max_length, false, err)?;

    let pad_token_value = &tokenizer_config["pad_token"];
    let pad_token = pad_token_value
        .as_str()
        .or_else(|| pad_token_value["content"].as_str())
        .unwrap_or("[PAD]")
        .to_string();
    let pad_id = config["pad_token_id"]
        .as_u64()
        .map(|id| id as u32)
        .or_else(|| tokenizer.token_to_id(&pad_token))
        .unwrap_or(0);

    tokenizer
        .with_padding(Some(PaddingParams {
            strategy: PaddingStrategy::BatchLongest,
            pad_token,
            pad_id,
            ..Default::default()
        }))
        .with_truncation(Some(TruncationParams {
            max_length,
            ..Default::default()
        }))
        .map_err(|e| err(format!("Failed to configure tokenizer: {e}")))?;

    add_declared_special_tokens(&mut tokenizer, special_tokens, err, |tokenizer, token| {
        tokenizer.add_special_tokens([token])
    })?;

    Ok(tokenizer)
}

/// Registers the special tokens `special_tokens_map.json` declares, in its string or object form,
/// through `add`. A token the tokenizer already flags as special is skipped; a token `add` refuses
/// fails the load.
#[cfg(onnx_retrieval)]
fn add_declared_special_tokens(
    tokenizer: &mut tokenizers::Tokenizer,
    special_tokens: Option<&serde_json::Value>,
    err: ErrCtor,
    mut add: impl FnMut(&mut tokenizers::Tokenizer, tokenizers::AddedToken) -> tokenizers::Result<usize>,
) -> crate::Result<()> {
    use tokenizers::AddedToken;

    if let Some(serde_json::Value::Object(map)) = special_tokens {
        for value in map.values() {
            if let Some(content) = value.as_str() {
                // tokenizer.json already carries the token with the flags to match it by.
                if tokenizer.get_added_vocabulary().is_special_token(content) {
                    continue;
                }
                add(
                    tokenizer,
                    AddedToken {
                        content: content.to_string(),
                        special: true,
                        ..Default::default()
                    },
                )
                .map_err(|e| err(format!("Failed to add special token {content:?}: {e}")))?;
            } else if value.is_object()
                && let (Some(content), Some(single_word), Some(lstrip), Some(rstrip), Some(normalized)) = (
                    value["content"].as_str(),
                    value["single_word"].as_bool(),
                    value["lstrip"].as_bool(),
                    value["rstrip"].as_bool(),
                    value["normalized"].as_bool(),
                )
            {
                if tokenizer.get_added_vocabulary().is_special_token(content) {
                    continue;
                }
                add(
                    tokenizer,
                    AddedToken {
                        content: content.to_string(),
                        special: true,
                        single_word,
                        lstrip,
                        rstrip,
                        normalized,
                    },
                )
                .map_err(|e| err(format!("Failed to add special token {content:?}: {e}")))?;
            }
        }
    }
    Ok(())
}

/// Fails when `max_length` is below the number of special tokens the post-processor adds to one
/// text, or to one text pair when `pair` is set: `tokenizers` subtracts that count from the
/// truncation length unchecked.
#[cfg(onnx_retrieval)]
fn check_special_token_room(
    tokenizer: &tokenizers::Tokenizer,
    max_length: usize,
    pair: bool,
    err: ErrCtor,
) -> crate::Result<()> {
    use tokenizers::PostProcessor;

    let special_token_count = tokenizer.get_post_processor().map_or(0, |p| p.added_tokens(pair));
    if max_length < special_token_count {
        let input = if pair { "text pair" } else { "text" };
        return Err(err(format!(
            "max_sequence_length is {max_length} and must be at least {special_token_count}, \
             the number of special tokens the tokenizer adds to a {input}"
        )));
    }
    Ok(())
}

/// The text-pair counterpart of the check in [`configure_tokenizer`], for cross-encoders, which
/// encode `(query, document)` pairs and so add more special tokens than a single text.
#[cfg(all(onnx_retrieval, any(test, feature = "reranker")))]
pub(crate) fn check_pair_truncation(tokenizer: &tokenizers::Tokenizer, err: ErrCtor) -> crate::Result<()> {
    match tokenizer.get_truncation() {
        Some(truncation) => check_special_token_room(tokenizer, truncation.max_length, true, err),
        None => Ok(()),
    }
}

/// Pick the model output to read: the only output if there is one, else the first name in
/// `precedence` that the model exposes, else the first output.
#[cfg(any(test, feature = "embeddings", feature = "reranker", feature = "sparse-embeddings"))]
pub(crate) fn select_output_name<'a>(names: &[&'a str], precedence: &[&str]) -> Option<&'a str> {
    if let [only] = names {
        return Some(only);
    }
    precedence
        .iter()
        .find_map(|wanted| names.iter().find(|name| *name == wanted))
        .or_else(|| names.first())
        .copied()
}

/// Intra-op thread count for `options`: the explicit cap, else the default budget.
///
/// A value below 1 — including a negative one a binding handed over as-is — is raised to
/// 1 rather than rejected or let through as a cast-wrapped `usize`.
fn intra_thread_count(options: &OrtSessionOptions) -> usize {
    match options.max_threads {
        Some(n) => usize::try_from(n.max(1)).unwrap_or(1),
        None => crate::core::config::concurrency::resolve_thread_budget(None),
    }
}

/// Re-exported for the engines that hold a [`SessionPool`].
#[cfg(any(onnx_retrieval, test))]
pub(crate) use crate::ort_pool::SessionPool;

/// Build [`ort_sessions_per_model`](crate::ort_sessions_per_model) sessions of the model at
/// `model_path`, sharing one `PrepackedWeights` container and the model's readable initializers
/// so the packed and unpacked weights exist once per pool. With the default of one session no
/// container or shared initializer is made and the result is exactly one plain session.
#[cfg(all(
    onnx_retrieval,
    any(
        feature = "embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    )
))]
pub(crate) fn build_session_pool(
    model_path: &Path,
    accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
    err: ErrCtor,
) -> crate::Result<SessionPool> {
    let options = ort_session_options();
    crate::ort_pool::build_pool(model_path, |weights, shared| {
        build_session_with_weights(&options, accel, err, weights, shared, |b| {
            b.commit_from_file(model_path)
        })
    })
}

/// [`build_session_with_weights`] with explicit options and a caller-supplied commit step
/// (file or memory), so tests never touch the process-global options.
#[cfg(any(test, feature = "classification-onnx", feature = "captioning-onnx"))]
pub(crate) fn build_session_with(
    options: &OrtSessionOptions,
    accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
    err: ErrCtor,
    commit: impl FnOnce(&mut ort::session::builder::SessionBuilder) -> ort::Result<ort::session::Session>,
) -> crate::Result<ort::session::Session> {
    build_session_with_weights(options, accel, err, None, &[], commit)
}

/// [`build_session_with`] whose session also shares `weights`, ONNX Runtime's container of
/// prepacked initializers, and `shared_initializers`, model initializers already loaded once as
/// shared `OrtValue`s, with every other session built against the same pool.
pub(crate) fn build_session_with_weights(
    options: &OrtSessionOptions,
    accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
    err: ErrCtor,
    weights: Option<&ort::session::builder::PrepackedWeights>,
    shared_initializers: &[(String, std::sync::Arc<ort::value::DynValue>)],
    commit: impl FnOnce(&mut ort::session::builder::SessionBuilder) -> ort::Result<ort::session::Session>,
) -> crate::Result<ort::session::Session> {
    let thread_budget = intra_thread_count(options);
    // Resolved before any ort call: an unloaded runtime must not become an `ort::Error`, whose
    // construction makes ort retry its own library search. The message names every path
    // searched, so it is kept rather than replaced by the generic install hint. ~keep
    let environment = crate::ort_discovery::ort_environment().map_err(|e| match e {
        #[cfg(ort_dynamic_discovery)]
        crate::ort_discovery::OrtSessionError::Runtime(_) => {
            crate::XbergError::MissingDependency(format!("ONNX Runtime - {e}"))
        }
        crate::ort_discovery::OrtSessionError::Ort(_) => {
            ort_missing_or(err, format!("Failed to create ONNX session: {e}"))
        }
    })?;

    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut builder = ort::session::Session::builder(environment)?;
        builder = builder
            .with_optimization_level(ort::session::builder::GraphOptimizationLevel::All)
            .map_err(|e| ort::Error::new(e.message()))?;
        builder = crate::ort_discovery::with_session_threads(builder, thread_budget)?;
        if !options.memory_pattern {
            builder = builder
                .with_memory_pattern(false)
                .map_err(|e| ort::Error::new(e.message()))?;
        }
        builder = crate::ort_discovery::apply_execution_providers(builder, accel)?;
        if let Some(weights) = weights {
            builder = builder
                .with_prepacked_weights(weights)
                .map_err(|e| ort::Error::new(e.message()))?;
            #[cfg(test)]
            PREPACKED_WEIGHTS_APPLIED.with(|applied| {
                applied.borrow_mut().push(ort::AsPointer::ptr(weights) as usize);
            });
        }
        builder = crate::ort_pool::with_shared_initializers(builder, shared_initializers)?;
        if !options.cpu_arena {
            // Only sets the session-wide CPU arena flag; it does not change which
            // execution providers run the graph.
            builder = builder
                .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])
                .map_err(|e| ort::Error::new(e.message()))?;
        }
        commit(&mut builder)
    }))
    .map_err(|payload| {
        ort_missing_or(
            err,
            format!("ONNX Runtime initialization panicked: {}", panic_to_string(payload)),
        )
    })?
    .map_err(|e| ort_missing_or(err, format!("Failed to create ONNX session: {e}")))
}

#[cfg(test)]
thread_local! {
    /// Prepacked-weights container pointer passed to each session built on this thread.
    static PREPACKED_WEIGHTS_APPLIED: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(any(
        feature = "embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    ))]
    use tracing_subscriber::layer::SubscriberExt as _;

    fn embed_err(msg: String) -> crate::XbergError {
        crate::XbergError::embedding(msg)
    }

    #[cfg(any(
        feature = "embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    ))]
    #[derive(Clone, Default)]
    struct WarningLog(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

    #[cfg(any(
        feature = "embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    ))]
    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for WarningLog {
        fn on_event(&self, event: &tracing::Event<'_>, _ctx: tracing_subscriber::layer::Context<'_, S>) {
            if *event.metadata().level() != tracing::Level::WARN {
                return;
            }
            struct Message(String);
            impl tracing::field::Visit for Message {
                fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                    if field.name() == "message" {
                        self.0 = format!("{value:?}");
                    }
                }
                fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                    if field.name() == "message" {
                        self.0 = value.to_string();
                    }
                }
            }
            let mut message = Message(String::new());
            event.record(&mut message);
            self.0.lock().unwrap().push(message.0);
        }
    }

    #[test]
    fn session_options_default_preserves_current_behaviour() {
        let o = OrtSessionOptions::default();
        assert!(o.memory_pattern && o.cpu_arena && o.max_threads.is_none());
        assert_eq!(
            intra_thread_count(&o),
            crate::core::config::concurrency::resolve_thread_budget(None)
        );
    }

    #[test]
    fn intra_thread_count_honours_cap_and_floors_at_one() {
        let capped = OrtSessionOptions {
            max_threads: Some(2),
            ..Default::default()
        };
        assert_eq!(intra_thread_count(&capped), 2);
        let zero = OrtSessionOptions {
            max_threads: Some(0),
            ..Default::default()
        };
        assert_eq!(intra_thread_count(&zero), 1);
        let negative = OrtSessionOptions {
            max_threads: Some(-4),
            ..Default::default()
        };
        assert_eq!(intra_thread_count(&negative), 1);
    }

    #[test]
    fn select_output_name_follows_precedence() {
        let precedence = ["text_embeds", "last_hidden_state", "sentence_embedding"];
        assert_eq!(select_output_name(&["only"], &precedence), Some("only"));
        assert_eq!(
            select_output_name(
                &["token_embeddings", "sentence_embedding", "last_hidden_state"],
                &precedence
            ),
            Some("last_hidden_state")
        );
        assert_eq!(
            select_output_name(&["last_hidden_state", "text_embeds"], &precedence),
            Some("text_embeds")
        );
        assert_eq!(select_output_name(&["pooler", "other"], &precedence), Some("pooler"));
        assert_eq!(select_output_name(&[], &precedence), None);
    }

    #[cfg(onnx_retrieval)]
    mod tokenizer_config {
        use super::*;
        use serde_json::json;
        use tokenizers::{
            Tokenizer, models::wordlevel::WordLevel, pre_tokenizers::whitespace::WhitespaceSplit,
            processors::template::TemplateProcessing,
        };

        fn bert_like() -> Tokenizer {
            let model = WordLevel::builder()
                .vocab(
                    [
                        ("[UNK]", 0),
                        ("[CLS]", 1),
                        ("[SEP]", 2),
                        ("<pad>", 7),
                        ("hello", 4),
                        ("world", 5),
                    ]
                    .into_iter()
                    .map(|(token, id)| (token.to_string(), id))
                    .collect(),
                )
                .unk_token("[UNK]".into())
                .build()
                .unwrap();
            let mut tokenizer = Tokenizer::new(model);
            tokenizer.with_pre_tokenizer(Some(WhitespaceSplit));
            tokenizer.with_post_processor(Some(
                TemplateProcessing::builder()
                    .try_single("[CLS] $A [SEP]")
                    .unwrap()
                    .special_tokens(vec![("[CLS]", 1), ("[SEP]", 2)])
                    .build()
                    .unwrap(),
            ));
            tokenizer
        }

        #[test]
        fn rejects_max_length_below_the_special_token_count() {
            let result = configure_tokenizer(bert_like(), &json!({}), &json!({}), None, 1, embed_err);
            let message = result
                .expect_err("max_length 1 cannot hold [CLS] and [SEP]")
                .to_string();
            assert!(message.contains("at least 2"), "got {message}");
        }

        /// [`bert_like`] with a pair template: two special tokens for a text, three for a pair.
        fn bert_pair_like() -> Tokenizer {
            let mut tokenizer = bert_like();
            tokenizer.with_post_processor(Some(
                TemplateProcessing::builder()
                    .try_single("[CLS] $A [SEP]")
                    .unwrap()
                    .try_pair("[CLS] $A [SEP] $B:1 [SEP]:1")
                    .unwrap()
                    .special_tokens(vec![("[CLS]", 1), ("[SEP]", 2)])
                    .build()
                    .unwrap(),
            ));
            tokenizer
        }

        #[test]
        fn pair_truncation_rejects_max_length_below_the_pair_special_token_count() {
            let tokenizer = configure_tokenizer(bert_pair_like(), &json!({}), &json!({}), None, 2, embed_err).unwrap();
            let message = check_pair_truncation(&tokenizer, embed_err)
                .expect_err("max_length 2 cannot hold [CLS], [SEP] and [SEP]")
                .to_string();
            assert!(message.contains("at least 3"), "got {message}");
            assert!(message.contains("text pair"), "got {message}");

            let tokenizer = configure_tokenizer(bert_pair_like(), &json!({}), &json!({}), None, 3, embed_err).unwrap();
            check_pair_truncation(&tokenizer, embed_err).unwrap();
            let encoding = tokenizer.encode(("hello world", "hello"), true).unwrap();
            assert_eq!(encoding.get_ids(), [1, 2, 2]);
        }

        #[test]
        fn accepts_max_length_equal_to_the_special_token_count() {
            let tokenizer = configure_tokenizer(bert_like(), &json!({}), &json!({}), None, 2, embed_err).unwrap();
            let encoding = tokenizer.encode("hello world", true).unwrap();
            assert_eq!(encoding.get_ids(), [1, 2]);
        }

        #[test]
        fn reads_the_pad_token_object_form_and_resolves_its_id_from_the_vocab() {
            let tokenizer_config = json!({"pad_token": {"content": "<pad>", "lstrip": false}});
            let tokenizer =
                configure_tokenizer(bert_like(), &json!({}), &tokenizer_config, None, 512, embed_err).unwrap();
            let padding = tokenizer.get_padding().unwrap();
            assert_eq!(padding.pad_token, "<pad>");
            assert_eq!(padding.pad_id, 7);
        }

        #[test]
        fn config_pad_token_id_wins_over_the_vocab() {
            let tokenizer_config = json!({"pad_token": "<pad>"});
            let tokenizer = configure_tokenizer(
                bert_like(),
                &json!({"pad_token_id": 3}),
                &tokenizer_config,
                None,
                512,
                embed_err,
            )
            .unwrap();
            assert_eq!(tokenizer.get_padding().unwrap().pad_id, 3);
        }

        #[test]
        fn special_tokens_map_does_not_overwrite_tokens_the_tokenizer_already_flags() {
            let mut base = bert_like();
            base.add_special_tokens([tokenizers::AddedToken {
                content: "[CLS]".into(),
                special: true,
                lstrip: true,
                ..Default::default()
            }])
            .unwrap();
            let map = json!({"cls_token": "[CLS]"});
            let tokenizer = configure_tokenizer(base, &json!({}), &json!({}), Some(&map), 512, embed_err).unwrap();
            let added = tokenizer.get_added_tokens_decoder();
            assert!(
                added.values().any(|t| t.content == "[CLS]" && t.lstrip),
                "lstrip flag was overwritten"
            );
        }

        /// Stands in for a tokenizer that cannot register a token: no built-in `tokenizers` 0.23
        /// component fails here, so the refusal is injected.
        fn refuse(_: &mut Tokenizer, _: tokenizers::AddedToken) -> tokenizers::Result<usize> {
            Err("refused".into())
        }

        #[test]
        fn a_string_form_special_token_that_cannot_be_registered_fails_the_load() {
            let map = json!({"mask_token": "[MASK]"});
            let message = add_declared_special_tokens(&mut bert_like(), Some(&map), embed_err, refuse)
                .expect_err("a refused string-form token must fail the load")
                .to_string();
            assert!(message.contains("\"[MASK]\": refused"), "got {message}");
        }

        #[test]
        fn an_object_form_special_token_that_cannot_be_registered_fails_the_load() {
            let map = json!({"mask_token": {
                "content": "[MASK]",
                "single_word": false,
                "lstrip": true,
                "rstrip": false,
                "normalized": false
            }});
            let message = add_declared_special_tokens(&mut bert_like(), Some(&map), embed_err, refuse)
                .expect_err("a refused object-form token must fail the load")
                .to_string();
            assert!(message.contains("\"[MASK]\": refused"), "got {message}");
        }
    }

    #[test]
    fn looks_like_ort_error_detects_keywords() {
        assert!(looks_like_ort_error("failed to load libonnxruntime.so"));
        assert!(looks_like_ort_error("An error occurred while loading the model"));
        assert!(!looks_like_ort_error("some unrelated parsing failure"));
    }

    #[test]
    fn panic_to_string_handles_str_and_string_and_other() {
        assert_eq!(panic_to_string(Box::new("boom")), "boom");
        assert_eq!(panic_to_string(Box::new(String::from("kaboom"))), "kaboom");
        assert_eq!(panic_to_string(Box::new(42_u8)), "Unknown panic");
    }

    #[test]
    fn ort_missing_or_maps_ort_errors_to_missing_dependency() {
        let e = ort_missing_or(embed_err, "libonnxruntime not found".to_string());
        assert!(matches!(e, crate::XbergError::MissingDependency(_)));
        let e = ort_missing_or(embed_err, "generic failure".to_string());
        assert!(matches!(e, crate::XbergError::Embedding { .. }));
    }

    #[test]
    fn verify_downloaded_errors_on_checksum_mismatch() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("model.onnx");
        std::fs::write(&file, b"tampered bytes").unwrap();
        let manifest = vec![("name/model.onnx".to_string(), "0".repeat(64))];
        let result = verify_downloaded(&manifest, "name/model.onnx", &file, embed_err);
        assert!(result.is_err(), "tampered file must fail checksum verification");
    }

    #[test]
    fn verify_downloaded_passes_on_checksum_match() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("model.onnx");
        std::fs::write(&file, b"pinned content").unwrap();
        let digest = "28f10de8a12ace2df7c733d697168479b5707cdb2a21df8561cabda49473e3c1";
        let manifest = vec![("name/model.onnx".to_string(), digest.to_string())];
        verify_downloaded(&manifest, "name/model.onnx", &file, embed_err)
            .expect("matching file must pass verification");
    }

    #[test]
    fn verify_downloaded_rejects_unlisted_preset_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("model.onnx");
        std::fs::write(&file, b"anything").unwrap();
        let manifest = vec![("other/model.onnx".to_string(), "0".repeat(64))];
        let result = verify_downloaded(&manifest, "name/model.onnx", &file, embed_err);
        assert!(result.is_err(), "unlisted preset artifacts must fail closed");
        verify_downloaded(&manifest, "", &file, embed_err).expect("empty path is a no-op");
    }

    #[test]
    fn verify_downloaded_allows_unlisted_custom_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("model.onnx");
        std::fs::write(&file, b"caller-managed").unwrap();
        verify_downloaded(&[], "model.onnx", &file, embed_err).expect("custom repos have no built-in manifest");
    }

    // ---- hermetic ORT session tests (need libonnxruntime) ----
    use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};

    // Minimal protobuf writer (field numbers from onnx.proto3).
    fn varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                break;
            }
            out.push(b | 0x80);
        }
    }
    fn pb_bytes(tag: u64, payload: &[u8]) -> Vec<u8> {
        let mut o = Vec::new();
        varint((tag << 3) | 2, &mut o);
        varint(payload.len() as u64, &mut o);
        o.extend_from_slice(payload);
        o
    }
    fn pb_varint(tag: u64, v: u64) -> Vec<u8> {
        let mut o = Vec::new();
        varint(tag << 3, &mut o);
        varint(v, &mut o);
        o
    }
    /// Float tensor `value_info` with shape `[N (dim_param), width (dim_value)]`.
    fn value_info(name: &str, width: u64) -> Vec<u8> {
        let dim_n = pb_bytes(1, &pb_bytes(2, b"N"));
        let dim_w = pb_bytes(1, &pb_varint(1, width));
        let shape = [dim_n, dim_w].concat();
        let tensor = [pb_varint(1, 1), pb_bytes(2, &shape)].concat();
        let type_proto = pb_bytes(1, &tensor);
        [pb_bytes(1, name.as_bytes()), pb_bytes(2, &type_proto)].concat()
    }
    fn node(op: &str, ins: &[&str], out: &str, name: &str) -> Vec<u8> {
        let mut n = Vec::new();
        for i in ins {
            n.extend(pb_bytes(1, i.as_bytes()));
        }
        n.extend(pb_bytes(2, out.as_bytes()));
        n.extend(pb_bytes(3, name.as_bytes()));
        n.extend(pb_bytes(4, op.as_bytes()));
        n
    }
    /// `Y = (X + X) * (X + X) + X` over `[N, width]` floats.
    fn tiny_model_bytes(width: u64) -> Vec<u8> {
        tiny_model_bytes_with_input("X", width)
    }
    fn tiny_model_bytes_with_input(input: &str, width: u64) -> Vec<u8> {
        let graph = [
            pb_bytes(1, &node("Add", &[input, input], "A", "add0")),
            pb_bytes(1, &node("Mul", &["A", "A"], "B", "mul0")),
            pb_bytes(1, &node("Add", &["B", input], "Y", "add1")),
            pb_bytes(2, b"tiny"),
            pb_bytes(11, &value_info(input, width)),
            pb_bytes(12, &value_info("Y", width)),
        ]
        .concat();
        [pb_varint(1, 8), pb_bytes(8, &pb_varint(2, 13)), pb_bytes(7, &graph)].concat()
    }

    fn cpu_accel() -> AccelerationConfig {
        AccelerationConfig {
            provider: ExecutionProviderType::Cpu,
            device_id: 0,
        }
    }
    fn build_tiny(options: &OrtSessionOptions, width: u64) -> crate::Result<ort::session::Session> {
        build_tiny_named(options, "X", width)
    }
    fn build_tiny_named(options: &OrtSessionOptions, input: &str, width: u64) -> crate::Result<ort::session::Session> {
        crate::ort_discovery::ensure_ort_available();
        let bytes = tiny_model_bytes_with_input(input, width);
        build_session_with(options, Some(&cpu_accel()), embed_err, |b| b.commit_from_memory(&bytes))
    }
    fn run_batch(session: &mut ort::session::Session, n: usize, width: usize) -> f32 {
        let t = ort::value::Tensor::from_array(([n, width], vec![1.0f32; n * width])).unwrap();
        let out = session.run(ort::inputs!["X" => t]).unwrap();
        let (shape, data) = out["Y"].try_extract_tensor::<f32>().unwrap();
        assert_eq!(&shape[..], &[n as i64, width as i64]);
        data[0]
    }

    #[test]
    fn session_builds_and_runs_for_every_option_combo() {
        if crate::ort_discovery::test_ort_environment("session_builds_and_runs_for_every_option_combo").is_none() {
            return;
        }
        for (mp, arena, threads) in [
            (true, true, None),
            (false, false, Some(1)),
            (false, true, Some(2)),
            (true, false, Some(0)),
        ] {
            let o = OrtSessionOptions {
                memory_pattern: mp,
                cpu_arena: arena,
                max_threads: threads,
            };
            let mut s = build_tiny(&o, 8).unwrap_or_else(|e| panic!("{o:?}: {e}"));
            assert_eq!(run_batch(&mut s, 3, 8), 5.0, "{o:?}");
            assert_eq!(run_batch(&mut s, 17, 8), 5.0, "{o:?}");
        }
    }

    #[test]
    fn pooled_sessions_share_prepacked_weights_and_run_concurrently() {
        if crate::ort_discovery::test_ort_environment("pooled_sessions_share_prepacked_weights_and_run_concurrently")
            .is_none()
        {
            return;
        }
        let bytes = tiny_model_bytes(8);
        let weights = ort::session::builder::PrepackedWeights::new();
        PREPACKED_WEIGHTS_APPLIED.with(|applied| applied.borrow_mut().clear());
        let sessions = (0..2)
            .map(|_| {
                build_session_with_weights(
                    &OrtSessionOptions::default(),
                    Some(&cpu_accel()),
                    embed_err,
                    Some(&weights),
                    &[],
                    |b| b.commit_from_memory(&bytes),
                )
                .unwrap()
            })
            .collect();
        let shared_pointer = ort::AsPointer::ptr(&weights) as usize;
        let applied = PREPACKED_WEIGHTS_APPLIED.with(|applied| applied.borrow().clone());
        assert_eq!(
            applied,
            vec![shared_pointer; 2],
            "every session must use the shared weights container"
        );
        let pool = SessionPool::with_weights(sessions, Some(weights));
        assert_eq!(
            pool.prepacked_weights()
                .map(|weights| ort::AsPointer::ptr(weights) as usize),
            Some(shared_pointer)
        );
        assert!(pool.has_input("X"));
        assert!(!pool.has_input("token_type_ids"));

        // Two callers at once each get a session of their own instead of the second waiting.
        let mut first = pool.acquire();
        let mut second = pool.acquire();
        assert!(!std::ptr::eq(&*first, &*second), "one session handed out twice");
        assert_eq!(run_batch(&mut first, 3, 8), 5.0);
        assert_eq!(run_batch(&mut second, 3, 8), 5.0);
        drop((first, second));

        // With every session busy a caller waits, then proceeds once one is released.
        let held: Vec<_> = (0..2).map(|_| pool.acquire()).collect();
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| run_batch(&mut pool.acquire(), 1, 8));
            std::thread::sleep(std::time::Duration::from_millis(50));
            assert!(!waiter.is_finished(), "acquire must block while every session is busy");
            drop(held);
            assert_eq!(waiter.join().unwrap(), 5.0);
        });
    }

    #[test]
    fn pooled_acquire_scans_for_a_free_session() {
        if crate::ort_discovery::test_ort_environment("pooled_acquire_scans_for_a_free_session").is_none() {
            return;
        }
        let pool = std::sync::Arc::new(SessionPool::new(vec![
            build_tiny_named(&OrtSessionOptions::default(), "First", 8).unwrap(),
            build_tiny_named(&OrtSessionOptions::default(), "Second", 8).unwrap(),
        ]));
        let held_first = pool.acquire();
        assert_eq!(held_first.inputs()[0].name(), "First");
        let second = pool.acquire();
        assert_eq!(second.inputs()[0].name(), "Second");
        drop(second);
        // The next acquire starts at session 0, which is still held; session 1 is free.
        let (sender, receiver) = std::sync::mpsc::channel();
        let waiter_pool = std::sync::Arc::clone(&pool);
        std::thread::spawn(move || {
            let guard = waiter_pool.acquire();
            let _ = sender.send(guard.inputs()[0].name().to_string());
        });
        let acquired = receiver.recv_timeout(std::time::Duration::from_secs(2));
        drop(held_first);
        assert_eq!(
            acquired.expect("acquire must scan past a locked start session for a free one"),
            "Second"
        );
    }

    #[test]
    fn pooled_acquire_rotates_its_start_point() {
        if crate::ort_discovery::test_ort_environment("pooled_acquire_rotates_its_start_point").is_none() {
            return;
        }
        let pool = SessionPool::new(vec![
            build_tiny_named(&OrtSessionOptions::default(), "First", 8).unwrap(),
            build_tiny_named(&OrtSessionOptions::default(), "Second", 8).unwrap(),
        ]);
        let first = pool.acquire();
        assert_eq!(first.inputs()[0].name(), "First");
        drop(first);
        let second = pool.acquire();
        assert_eq!(
            second.inputs()[0].name(),
            "Second",
            "the second acquire must start at the next session, not always at zero"
        );
    }

    #[test]
    #[should_panic(expected = "a session pool needs at least one session")]
    fn a_session_pool_rejects_an_empty_session_list() {
        let _ = SessionPool::new(Vec::new());
    }

    #[cfg(any(
        feature = "embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    ))]
    struct RestoreSessions(usize);

    #[cfg(any(
        feature = "embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    ))]
    impl Drop for RestoreSessions {
        fn drop(&mut self) {
            crate::set_ort_sessions_per_model(i32::try_from(self.0).unwrap_or(1));
        }
    }

    #[cfg(any(
        feature = "embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    ))]
    #[test]
    #[serial_test::serial]
    fn build_session_pool_honours_sessions_per_model_and_shares_weights() {
        let name = "build_session_pool_honours_sessions_per_model_and_shares_weights";
        if crate::ort_discovery::test_ort_environment(name).is_none() {
            return;
        }
        let _restore = RestoreSessions(crate::ort_sessions_per_model());
        crate::set_ort_sessions_per_model(3);
        let directory = tempfile::tempdir().unwrap();
        let model_path = directory.path().join("tiny.onnx");
        std::fs::write(&model_path, tiny_model_bytes(8)).unwrap();
        PREPACKED_WEIGHTS_APPLIED.with(|applied| applied.borrow_mut().clear());
        let pool = build_session_pool(&model_path, Some(&cpu_accel()), embed_err).unwrap();
        assert_eq!(pool.len(), 3);
        let applied = PREPACKED_WEIGHTS_APPLIED.with(|applied| applied.borrow().clone());
        assert_eq!(
            applied.len(),
            3,
            "each session must receive the shared weights container"
        );
        assert_eq!(applied[0], applied[1]);
        assert_eq!(applied[1], applied[2]);
        assert_ne!(applied[0], 0);
        assert_eq!(
            pool.prepacked_weights()
                .map(|weights| ort::AsPointer::ptr(weights) as usize),
            Some(applied[0])
        );
        let guards: Vec<_> = (0..3).map(|_| pool.acquire()).collect();
        let mut addresses: Vec<_> = guards
            .iter()
            .map(|guard| (&***guard as *const ort::session::Session) as usize)
            .collect();
        addresses.sort_unstable();
        addresses.dedup();
        assert_eq!(addresses.len(), 3, "three concurrent callers must get three sessions");
    }

    #[cfg(any(
        feature = "embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    ))]
    #[test]
    #[serial_test::serial]
    fn pooled_sessions_share_initializers_and_run_them() {
        let name = "pooled_sessions_share_initializers_and_run_them";
        if crate::ort_discovery::test_ort_environment(name).is_none() {
            return;
        }
        let _restore = RestoreSessions(crate::ort_sessions_per_model());
        crate::set_ort_sessions_per_model(2);
        let directory = tempfile::tempdir().unwrap();
        let model_path = directory.path().join("tiny-initializer.onnx");
        std::fs::write(
            &model_path,
            crate::ort_pool::test_support::tiny_initializer_model_bytes(8, 2.0),
        )
        .unwrap();
        crate::ort_pool::clear_applied_shared_initializer_ptrs();
        let pool = build_session_pool(&model_path, Some(&cpu_accel()), embed_err).unwrap();
        assert_eq!(pool.len(), 2);
        assert_eq!(pool.shared_initializer_count(), 1);
        let applied = crate::ort_pool::applied_shared_initializer_ptrs();
        assert_eq!(applied.len(), 2, "each session must receive the shared initializer");
        assert_eq!(applied[0], applied[1], "both sessions must share one OrtValue");
        assert_ne!(applied[0], 0);

        let mut first = pool.acquire();
        let mut second = pool.acquire();
        assert_eq!(run_batch(&mut first, 3, 8), 3.0, "X + W must use the shared W");
        assert_eq!(run_batch(&mut second, 17, 8), 3.0, "X + W must use the shared W");

        crate::set_ort_sessions_per_model(1);
        crate::ort_pool::clear_applied_shared_initializer_ptrs();
        let single = build_session_pool(&model_path, Some(&cpu_accel()), embed_err).unwrap();
        assert_eq!(single.len(), 1);
        assert_eq!(single.shared_initializer_count(), 0, "one session shares nothing");
        assert!(crate::ort_pool::applied_shared_initializer_ptrs().is_empty());
        assert_eq!(run_batch(&mut single.acquire(), 3, 8), 3.0);
    }

    #[cfg(any(
        feature = "embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    ))]
    #[test]
    #[serial_test::serial]
    fn shared_initializer_failure_falls_back_without_losing_weights_or_inference() {
        let name = "shared_initializer_failure_falls_back_without_losing_weights_or_inference";
        if crate::ort_discovery::test_ort_environment(name).is_none() {
            return;
        }
        let _restore = RestoreSessions(crate::ort_sessions_per_model());
        crate::set_ort_sessions_per_model(2);
        let directory = tempfile::tempdir().unwrap();
        let model_path = directory.path().join("tiny-initializer.onnx");
        std::fs::write(
            &model_path,
            crate::ort_pool::test_support::tiny_initializer_model_bytes(8, 2.0),
        )
        .unwrap();

        PREPACKED_WEIGHTS_APPLIED.with(|applied| applied.borrow_mut().clear());
        crate::ort_pool::clear_applied_shared_initializer_ptrs();
        let options = OrtSessionOptions::default();
        let warnings = WarningLog::default();
        let subscriber = tracing_subscriber::registry().with(warnings.clone());
        let pool = tracing::subscriber::with_default(subscriber, || {
            crate::ort_pool::build_pool(&model_path, |weights, shared| {
                if !shared.is_empty() {
                    return Err(embed_err("injected shared initializer failure".to_string()));
                }
                build_session_with_weights(&options, Some(&cpu_accel()), embed_err, weights, shared, |builder| {
                    builder.commit_from_file(&model_path)
                })
            })
        })
        .expect("the fallback without shared initializers must build the pool");

        let messages = warnings.0.lock().unwrap().clone();
        assert_eq!(
            messages
                .iter()
                .filter(|message| message.contains("sharing ONNX initializers"))
                .count(),
            1,
            "the fallback must warn exactly once, got {messages:?}"
        );
        assert_eq!(pool.len(), 2);
        assert_eq!(
            pool.shared_initializer_count(),
            0,
            "the fallback pool must not advertise shared initializers"
        );
        assert!(pool.prepacked_weights().is_some(), "prepacked weights stay shared");
        assert!(
            crate::ort_pool::applied_shared_initializer_ptrs().is_empty(),
            "no shared initializer may be applied on the fallback path"
        );
        let applied = PREPACKED_WEIGHTS_APPLIED.with(|applied| applied.borrow().clone());
        assert_eq!(applied.len(), 2);
        assert_eq!(applied[0], applied[1]);
        assert_eq!(
            pool.prepacked_weights()
                .map(|weights| ort::AsPointer::ptr(weights) as usize),
            Some(applied[0])
        );

        let mut first = pool.acquire();
        let mut second = pool.acquire();
        assert_eq!(run_batch(&mut first, 3, 8), 3.0, "fallback inference must succeed");
        assert_eq!(run_batch(&mut second, 17, 8), 3.0, "both fallback sessions must infer");
    }

    #[test]
    fn a_single_session_pool_is_a_plain_lock() {
        if crate::ort_discovery::test_ort_environment("a_single_session_pool_is_a_plain_lock").is_none() {
            return;
        }
        let pool = SessionPool::new(vec![build_tiny(&OrtSessionOptions::default(), 8).unwrap()]);
        assert_eq!(run_batch(&mut pool.acquire(), 2, 8), 5.0);
        assert_eq!(run_batch(&mut pool.acquire(), 2, 8), 5.0);
    }

    #[test]
    fn build_session_rejects_garbage_model_without_panicking() {
        if crate::ort_discovery::test_ort_environment("build_session_rejects_garbage_model_without_panicking").is_none()
        {
            return;
        }
        let r = build_session_with(&OrtSessionOptions::default(), Some(&cpu_accel()), embed_err, |b| {
            b.commit_from_memory(b"definitely not onnx")
        });
        assert!(r.is_err());
    }

    #[test]
    fn sessions_are_committed_without_intra_op_spinning() {
        if crate::ort_discovery::test_ort_environment("sessions_are_committed_without_intra_op_spinning").is_none() {
            return;
        }
        crate::ort_discovery::SPINNING_DISABLED.with(|cell| cell.set(false));
        let mut disabled_at_commit = None;
        let bytes = tiny_model_bytes(8);
        build_session_with(&OrtSessionOptions::default(), Some(&cpu_accel()), embed_err, |b| {
            disabled_at_commit = Some(crate::ort_discovery::SPINNING_DISABLED.with(|cell| cell.get()));
            b.commit_from_memory(&bytes)
        })
        .unwrap();
        assert_eq!(disabled_at_commit, Some(true));
    }

    #[cfg(not(feature = "cuda"))]
    #[test]
    fn unavailable_provider_errors_before_memory_options_are_applied() {
        if crate::ort_discovery::test_ort_environment("unavailable_provider_errors_before_memory_options_are_applied")
            .is_none()
        {
            return;
        }
        let accel = AccelerationConfig {
            provider: ExecutionProviderType::Cuda,
            device_id: 0,
        };
        let bytes = tiny_model_bytes(8);
        let o = OrtSessionOptions {
            memory_pattern: false,
            cpu_arena: false,
            max_threads: Some(1),
        };
        let r = build_session_with(&o, Some(&accel), embed_err, |b| b.commit_from_memory(&bytes));
        assert!(r.is_err());
    }

    // ---- opt-in behavioural proof: arena off => lower retained RSS ----
    // Each config runs in a child process: RSS is process-wide and allocators retain
    // memory, so an in-process A/B comparison is order-dependent.
    fn rss_kb() -> u64 {
        let out = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            .expect("ps");
        String::from_utf8_lossy(&out.stdout).trim().parse().expect("rss")
    }

    /// Child half; does nothing unless `XBERG_ORT_MEM_CHILD` is set by the parent test.
    #[test]
    #[ignore = "spawned by ort_arena_off_retains_less_memory"]
    fn ort_mem_child() {
        let Ok(mode) = std::env::var("XBERG_ORT_MEM_CHILD") else {
            return;
        };
        let o = OrtSessionOptions {
            memory_pattern: mode == "on",
            cpu_arena: mode == "on",
            max_threads: Some(2),
        };
        const W: usize = 1024;
        let mut s = build_tiny(&o, W as u64).unwrap();
        run_batch(&mut s, 1, W);
        let baseline = rss_kb();
        for n in [64, 8192, 128, 4096, 256, 8192, 16] {
            run_batch(&mut s, n, W);
        }
        println!("RSS_GROWTH_KB={}", rss_kb().saturating_sub(baseline));
    }

    #[test]
    #[ignore = "spawns subprocesses and measures RSS; run with --ignored"]
    fn ort_arena_off_retains_less_memory() {
        let exe = std::env::current_exe().unwrap();
        let measure = |mode: &str| -> u64 {
            let out = std::process::Command::new(&exe)
                .args([
                    "--exact",
                    "onnx::tests::ort_mem_child",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env("XBERG_ORT_MEM_CHILD", mode)
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .find_map(|l| l.split("RSS_GROWTH_KB=").nth(1)) // libtest prefixes `test name ... `
                .expect("child printed no RSS_GROWTH_KB")
                .trim()
                .parse()
                .unwrap()
        };
        let on = measure("on");
        let off = measure("off");
        eprintln!("retained growth: arena on = {on} KiB, arena off = {off} KiB");
        assert!(on > 32 * 1024, "arena-on growth too small to be meaningful: {on} KiB");
        // Measured on macOS arm64 (malloc keeps freed pages): on ~186 MiB, off ~119 MiB (-36%),
        // stable across runs. Not measured on Linux.
        assert!(
            off * 10 < on * 8,
            "expected arena off to retain >20% less than arena on: on={on} off={off}"
        );
    }
}

#[cfg(all(
    test,
    any(
        feature = "embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    )
))]
mod pool_measure;
