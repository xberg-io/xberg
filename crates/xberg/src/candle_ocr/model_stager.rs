//! Auto-download and checksum-verify local weights for the Candle VLM-OCR backends.
//!
//! PaddleOCR-VL 1.6 stays up on the Hub (`PaddlePaddle/PaddleOCR-VL-1.6`), but this
//! module re-hosts it under `xberg-io/paddleocr-vl-1.6` and fetches it through the
//! normal `hf-hub` path at an immutable revision so the backend's default `model_id` auto-downloads without
//! requiring callers to pre-stage a local `model_path`, verifying every file against a
//! checked-in sha256 manifest before use.
//!
//! DeepSeek-OCR is fetched directly from the original `deepseek-ai/DeepSeek-OCR` repository
//! (no re-hosted mirror) at a pinned revision, with the same checksum-manifest trust model.
//!
//! Trust attaches to the manifest, not the host: a changed or tampered file fails
//! the staging step instead of silently feeding wrong weights into inference. The
//! shards are byte-identical to the original release, so the checked-in checksums are
//! unchanged. Caching is handled by `hf-hub` (the shared blob cache), so weights are
//! fetched once and reused across runs.

use std::path::{Path, PathBuf};

use crate::models::download::parse_sha256_manifest;
#[cfg(test)]
use crate::models::download::verify_sha256;

/// A checksum-pinned VLM-OCR model hosted on the Hugging Face Hub.
struct HfModel {
    /// Hugging Face repo id, e.g. `xberg-io/paddleocr-vl-1.6`.
    repo: &'static str,
    /// Immutable Hub commit containing the manifest-pinned files.
    revision: &'static str,
    /// `sha256sum`-format manifest: `<sha256>  <filename>` per line, `#` comments.
    /// One entry per file the engine reads, checked in as the single source of truth.
    manifest: &'static str,
}

/// SHA-256 manifest pinning every hosted PaddleOCR-VL 1.6 file, checked in as the single
/// source of truth. Trust attaches to the manifest, not the host — a changed or tampered
/// upstream file fails staging instead of feeding wrong weights into inference.
#[cfg(feature = "ocr-candle-paddleocr-vl")]
pub(crate) const PADDLEOCR_VL_16_SHA256_MANIFEST: &str = include_str!("paddleocr-vl-1.6.sha256");

/// PaddleOCR-VL 1.6 — re-hosted at `xberg-io/paddleocr-vl-1.6` (byte-identical mirror
/// of `PaddlePaddle/PaddleOCR-VL-1.6`, Apache-2.0). The upstream repo is public, but we
/// mirror it anyway so the backend's default `model_id` resolves to a checksum-pinned
/// copy under our control rather than trusting whatever the upstream repo currently
/// contains at fetch time.
#[cfg(feature = "ocr-candle-paddleocr-vl")]
const PADDLEOCR_VL_16: HfModel = HfModel {
    repo: "xberg-io/paddleocr-vl-1.6",
    revision: "2ce18e126792e5e5e806553ff4fa84f3684c2c34",
    manifest: PADDLEOCR_VL_16_SHA256_MANIFEST,
};

/// SHA-256 manifest pinning every PaddleOCR-VL 1.8 file the engine reads.
#[cfg(feature = "ocr-candle-paddleocr-vl")]
pub(crate) const PADDLEOCR_VL_18_SHA256_MANIFEST: &str = include_str!("paddleocr-vl-1.8.sha256");

/// PaddleOCR-VL 1.8, fetched from the official repository. It is not the default.
#[cfg(feature = "ocr-candle-paddleocr-vl")]
const PADDLEOCR_VL_18: HfModel = HfModel {
    repo: "PaddlePaddle/PaddleOCR-VL-1.8",
    revision: "104b2c073daf3dd0fa96d2f1eca46c5002f0e6f5",
    manifest: PADDLEOCR_VL_18_SHA256_MANIFEST,
};

/// Where the weights for a PaddleOCR-VL `repo_id` come from.
#[cfg(feature = "ocr-candle-paddleocr-vl")]
enum PaddleOcrVlSource<'a> {
    /// A checksum-pinned release.
    Pinned(&'static HfModel),
    /// A caller's own repository, fetched at their revision without checksums.
    Unverified { revision: &'a str },
}

/// Choose between pinned and unverified staging. Separate from [`ensure_paddleocr_vl`]
/// so the choice is testable without the Hub.
#[cfg(feature = "ocr-candle-paddleocr-vl")]
fn paddleocr_vl_source<'a>(repo_id: &str, revision: Option<&'a str>) -> Result<PaddleOcrVlSource<'a>, String> {
    if let Some(model) = [&PADDLEOCR_VL_16, &PADDLEOCR_VL_18]
        .into_iter()
        .find(|model| model.repo == repo_id)
    {
        return Ok(PaddleOcrVlSource::Pinned(model));
    }

    tracing::warn!(
        repo = repo_id,
        "PaddleOCR-VL model_id names no checksum-pinned release; downloading without \
         checksum verification"
    );
    let revision = revision.ok_or_else(|| {
        format!(
            "custom PaddleOCR-VL model '{repo_id}' requires an explicit immutable `hf_revision`; refusing to resolve a mutable default branch"
        )
    })?;
    Ok(PaddleOcrVlSource::Unverified { revision })
}

/// One file of a checksum-pinned release.
pub(crate) struct PinnedFile {
    pub repo: &'static str,
    pub revision: &'static str,
    pub filename: String,
    pub sha256: String,
}

/// Every file of every pinned release compiled into this build.
pub(crate) fn pinned_files() -> Vec<PinnedFile> {
    let releases: &[&HfModel] = &[
        #[cfg(feature = "ocr-candle-paddleocr-vl")]
        &PADDLEOCR_VL_16,
        #[cfg(feature = "ocr-candle-paddleocr-vl")]
        &PADDLEOCR_VL_18,
        #[cfg(all(feature = "ocr-candle-deepseek", not(target_arch = "wasm32")))]
        &DEEPSEEK_OCR,
    ];
    releases
        .iter()
        .flat_map(|release| {
            manifest_files(release.manifest)
                .unwrap_or_default()
                .into_iter()
                .map(|(filename, sha256)| PinnedFile {
                    repo: release.repo,
                    revision: release.revision,
                    filename,
                    sha256,
                })
        })
        .collect()
}

/// Parse the model manifest into an ordered `(filename, sha256)` list, requiring at
/// least one entry. Format/validation live in [`parse_sha256_manifest`], shared with
/// the other checksum-manifest consumers.
fn manifest_files(content: &str) -> Result<Vec<(String, String)>, String> {
    let files = parse_sha256_manifest(content)?;
    if files.is_empty() {
        return Err("Manifest lists no files".to_string());
    }
    Ok(files)
}

/// Ensure PaddleOCR-VL weights are present locally and return the model directory.
///
/// `repo_id` is normally the backend's default `xberg-io/paddleocr-vl-1.6` or the
/// official `PaddlePaddle/PaddleOCR-VL-1.8`. For both, every manifest file is fetched
/// from an immutable revision through `hf-hub` (warm cache hits skip the network) and
/// verified against the checked-in sha256 manifest before use, so a tampered or
/// corrupted download fails staging instead of silently feeding wrong weights into
/// inference.
///
/// A caller-supplied `repo_id` (via `backend_options.model_id`) that names neither
/// pinned release has no corresponding checksum manifest, so it is fetched via plain
/// `hf-hub` without checksum verification — the same trust level as pointing
/// `model_path` at arbitrary local weights.
#[cfg(feature = "ocr-candle-paddleocr-vl")]
pub(crate) fn ensure_paddleocr_vl(
    repo_id: &str,
    revision: Option<&str>,
    cache_dir: Option<&Path>,
) -> Result<PathBuf, String> {
    match paddleocr_vl_source(repo_id, revision)? {
        PaddleOcrVlSource::Pinned(model) => ensure_model(model, revision, cache_dir),
        PaddleOcrVlSource::Unverified { revision } => {
            ensure_model_unverified(repo_id, revision, cache_dir, PADDLEOCR_VL_FILES)
        }
    }
}

/// Whether the files [`ensure_paddleocr_vl`] resolves are cached. Reads no network.
#[cfg(feature = "ocr-candle-paddleocr-vl")]
pub(crate) fn paddleocr_vl_cached(
    repo_id: &str,
    revision: Option<&str>,
    cache_dir: Option<&Path>,
) -> Result<bool, String> {
    match paddleocr_vl_source(repo_id, revision)? {
        PaddleOcrVlSource::Pinned(model) => pinned_files_cached(model, revision, cache_dir),
        PaddleOcrVlSource::Unverified { revision } => {
            crate::models::download::hf_files_cached(repo_id, PADDLEOCR_VL_FILES, Some(revision), cache_dir)
                .map_err(String::from)
        }
    }
}

/// Whether every file of `model`'s manifest is cached.
fn pinned_files_cached(model: &HfModel, revision: Option<&str>, cache_dir: Option<&Path>) -> Result<bool, String> {
    let files = manifest_files(model.manifest)?;
    let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    let revision = revision.unwrap_or(model.revision);
    crate::models::download::hf_files_cached(model.repo, &names, Some(revision), cache_dir).map_err(String::from)
}

/// Fetch every file in `files` from `repo_id` via `hf-hub` without checksum
/// verification, returning the shared snapshot directory. Used only for a
/// non-default `model_id` override where no checked-in manifest exists.
#[cfg(feature = "ocr-candle-paddleocr-vl")]
fn ensure_model_unverified(
    repo_id: &str,
    revision: &str,
    cache_dir: Option<&Path>,
    files: &[&str],
) -> Result<PathBuf, String> {
    let mut dir: Option<PathBuf> = None;
    for name in files {
        let path = crate::models::download::hf_resolve_file(repo_id, name, Some(revision), cache_dir, None)?;
        if dir.is_none() {
            dir = path.parent().map(Path::to_path_buf);
        }
    }
    dir.ok_or_else(|| format!("Fetched no files for {repo_id}"))
}

/// Filenames the PaddleOCR-VL engine and processor read, used to fetch a
/// non-default `model_id` that has no checksum manifest of its own.
#[cfg(feature = "ocr-candle-paddleocr-vl")]
const PADDLEOCR_VL_FILES: &[&str] = &[
    "config.json",
    "preprocessor_config.json",
    "tokenizer.json",
    "model.safetensors",
];

/// SHA-256 manifest pinning every file `DeepseekOCREngine::init` reads at the pinned
/// revision, checked in as the single source of truth. Trust attaches to the manifest,
/// not the host -- a changed or tampered upstream file fails staging instead of feeding
/// wrong weights into inference.
#[cfg(all(feature = "ocr-candle-deepseek", not(target_arch = "wasm32")))]
pub(crate) const DEEPSEEK_OCR_SHA256_MANIFEST: &str = include_str!("deepseek-ocr.sha256");

/// DeepSeek-OCR, fetched directly from the original `deepseek-ai/DeepSeek-OCR` repository
/// (unlike PaddleOCR-VL 1.6 above, there is no re-hosted mirror): the upstream repo is the
/// only source, so pinning the revision plus checksums is the whole trust boundary.
#[cfg(all(feature = "ocr-candle-deepseek", not(target_arch = "wasm32")))]
const DEEPSEEK_OCR: HfModel = HfModel {
    repo: "deepseek-ai/DeepSeek-OCR",
    revision: "9f30c71f441d010e5429c532364a86705536c53a",
    manifest: DEEPSEEK_OCR_SHA256_MANIFEST,
};

/// Whether the files [`ensure_deepseek_ocr`] resolves are cached. For a repository without a
/// checksum manifest the weight shards are those its safetensors index names. Reads no network.
#[cfg(all(feature = "ocr-candle-deepseek", not(target_arch = "wasm32")))]
pub(crate) fn deepseek_ocr_cached(
    repo_id: &str,
    revision: Option<&str>,
    cache_dir: Option<&Path>,
) -> Result<bool, String> {
    if repo_id == DEEPSEEK_OCR.repo {
        return pinned_files_cached(&DEEPSEEK_OCR, revision, cache_dir);
    }
    let revision = revision.ok_or_else(|| format!("custom DeepSeek-OCR model '{repo_id}' requires `hf_revision`"))?;
    let Some(index_path) =
        crate::models::download::hf_cached_file(repo_id, "model.safetensors.index.json", Some(revision), cache_dir)
            .map_err(String::from)?
    else {
        return Ok(false);
    };
    let index = std::fs::read_to_string(&index_path)
        .map_err(|e| format!("Failed to read the cached safetensors index for {repo_id}: {e}"))?;
    let shards = index_shard_files(&index)?;
    let mut files = vec!["config.json", "tokenizer.json"];
    files.extend(shards.iter().map(String::as_str));
    crate::models::download::hf_files_cached(repo_id, &files, Some(revision), cache_dir).map_err(String::from)
}

/// Ensure DeepSeek-OCR weights are present locally and return the model directory.
///
/// `repo_id` is normally the backend's default `deepseek-ai/DeepSeek-OCR` -- in that case
/// every manifest file is fetched from the pinned revision through `hf-hub` (warm cache hits
/// skip the network) and verified against the checked-in sha256 manifest before use, so a
/// tampered or corrupted download fails staging instead of silently feeding wrong weights
/// into inference.
///
/// A caller-supplied `repo_id` (via `backend_options.model_id`) that does not match the
/// pinned repository has no corresponding checksum manifest, so its `config.json`,
/// `tokenizer.json`, and every shard named by its own `model.safetensors.index.json` are
/// fetched via plain `hf-hub` without checksum verification -- the same trust level as
/// pointing `model_path` at arbitrary local weights.
#[cfg(all(feature = "ocr-candle-deepseek", not(target_arch = "wasm32")))]
pub(crate) fn ensure_deepseek_ocr(
    repo_id: &str,
    revision: Option<&str>,
    cache_dir: Option<&Path>,
) -> Result<PathBuf, String> {
    if repo_id == DEEPSEEK_OCR.repo {
        return ensure_model(&DEEPSEEK_OCR, revision, cache_dir);
    }

    tracing::warn!(
        repo = repo_id,
        pinned_repo = DEEPSEEK_OCR.repo,
        "DeepSeek-OCR model_id does not match the checksum-pinned repository; downloading \
         without checksum verification"
    );
    let revision = revision.ok_or_else(|| {
        format!(
            "custom DeepSeek-OCR model '{repo_id}' requires an explicit immutable `hf_revision`; refusing to resolve a mutable default branch"
        )
    })?;
    ensure_deepseek_ocr_unverified(repo_id, revision, cache_dir)
}

/// Fetch DeepSeek-OCR's config, tokenizer, and every shard named by its own
/// `model.safetensors.index.json` from `repo_id` via `hf-hub` without checksum
/// verification. Used only for a non-default `model_id` override where no checked-in
/// manifest exists; the shard set is read from the index rather than assumed, so this
/// keeps working if a future custom repo shards its weights differently than the pinned
/// default.
#[cfg(all(feature = "ocr-candle-deepseek", not(target_arch = "wasm32")))]
fn ensure_deepseek_ocr_unverified(repo_id: &str, revision: &str, cache_dir: Option<&Path>) -> Result<PathBuf, String> {
    let mut dir: Option<PathBuf> = None;
    for name in ["config.json", "tokenizer.json"] {
        let path = crate::models::download::hf_resolve_file(repo_id, name, Some(revision), cache_dir, None)?;
        if dir.is_none() {
            dir = path.parent().map(Path::to_path_buf);
        }
    }

    let index_path = crate::models::download::hf_resolve_file(
        repo_id,
        "model.safetensors.index.json",
        Some(revision),
        cache_dir,
        None,
    )?;
    let index_str = std::fs::read_to_string(&index_path)
        .map_err(|e| format!("Failed to read fetched safetensors index for {repo_id}: {e}"))?;
    for shard in index_shard_files(&index_str)? {
        crate::models::download::hf_resolve_file(repo_id, &shard, Some(revision), cache_dir, None)?;
    }

    dir.ok_or_else(|| format!("Fetched no files for {repo_id}"))
}

/// Parse a `model.safetensors.index.json` document's `weight_map` into the deduplicated,
/// sorted set of shard filenames it names.
#[cfg(all(feature = "ocr-candle-deepseek", not(target_arch = "wasm32")))]
fn index_shard_files(index_json: &str) -> Result<Vec<String>, String> {
    let index: serde_json::Value =
        serde_json::from_str(index_json).map_err(|e| format!("Failed to parse safetensors index: {e}"))?;
    let weight_map = index
        .get("weight_map")
        .and_then(|value| value.as_object())
        .ok_or_else(|| "safetensors index has no weight_map object".to_string())?;

    let mut files: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for value in weight_map.values() {
        if let Some(name) = value.as_str() {
            files.insert(name.to_string());
        }
    }
    if files.is_empty() {
        return Err("safetensors index weight_map names no files".to_string());
    }
    Ok(files.into_iter().collect())
}

/// Fetch one manifest-pinned file and verify it against `sha256`.
fn fetch_pinned(
    repo_id: &str,
    name: &str,
    revision: &str,
    cache_dir: Option<&Path>,
    sha256: &str,
) -> Result<PathBuf, String> {
    #[cfg(all(test, feature = "ocr-candle-paddleocr-vl"))]
    if let Some(path) = fake_hub::fetch(repo_id, name, revision, cache_dir, sha256) {
        return path;
    }
    crate::models::download::hf_resolve_file(repo_id, name, Some(revision), cache_dir, Some(sha256))
        .map_err(String::from)
}

/// Stands in for the Hub in tests: a pinned fetch into a registered `cache_dir` is
/// recorded and answered with a placeholder file, so the real staging path runs offline.
/// Registration is per directory, so it also holds on the blocking pool.
#[cfg(all(test, feature = "ocr-candle-paddleocr-vl"))]
pub(crate) mod fake_hub {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::LazyLock;

    use parking_lot::Mutex;

    #[derive(Debug, PartialEq, Eq)]
    pub(crate) struct Fetch {
        pub(crate) repo: String,
        pub(crate) file: String,
        pub(crate) revision: String,
        pub(crate) sha256: String,
    }

    static HUBS: LazyLock<Mutex<HashMap<PathBuf, Vec<Fetch>>>> = LazyLock::new(Mutex::default);

    pub(crate) fn register(cache_dir: &Path) {
        HUBS.lock().insert(cache_dir.to_path_buf(), Vec::new());
    }

    pub(crate) fn take(cache_dir: &Path) -> Vec<Fetch> {
        HUBS.lock().remove(cache_dir).unwrap_or_default()
    }

    pub(super) fn fetch(
        repo: &str,
        file: &str,
        revision: &str,
        cache_dir: Option<&Path>,
        sha256: &str,
    ) -> Option<Result<PathBuf, String>> {
        let cache_dir = cache_dir?;
        HUBS.lock().get_mut(cache_dir)?.push(Fetch {
            repo: repo.to_string(),
            file: file.to_string(),
            revision: revision.to_string(),
            sha256: sha256.to_string(),
        });
        let path = cache_dir.join(file);
        Some(match std::fs::write(&path, "placeholder") {
            Ok(()) => Ok(path),
            Err(error) => Err(error.to_string()),
        })
    }
}

fn ensure_model(model: &HfModel, revision: Option<&str>, cache_dir: Option<&Path>) -> Result<PathBuf, String> {
    let files = manifest_files(model.manifest)?;
    let revision = revision.unwrap_or(model.revision);

    let mut paths = Vec::with_capacity(files.len());
    for (name, sha256) in &files {
        paths.push(fetch_pinned(model.repo, name, revision, cache_dir, sha256)?);
    }
    shared_dir(&paths).map_err(|error| format!("{}: {error}", model.repo))
}

/// The one directory holding every verified file. The engine loads the model by directory, so
/// files resolved from different roots (a model store file plus a writable-cache replacement for
/// a rejected one) must fail staging rather than let the engine open an unverified sibling.
fn shared_dir(paths: &[PathBuf]) -> Result<PathBuf, String> {
    let mut dir: Option<&Path> = None;
    for path in paths {
        let parent = path
            .parent()
            .ok_or_else(|| format!("verified file {} has no parent directory", path.display()))?;
        match dir {
            None => dir = Some(parent),
            Some(first) if first != parent => {
                return Err(format!(
                    "verified files resolve to different directories ({} and {}); refusing to load a mixed set",
                    first.display(),
                    parent.display()
                ));
            }
            Some(_) => {}
        }
    }
    dir.map(Path::to_path_buf).ok_or_else(|| "fetched no files".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_dir_rejects_files_resolved_from_different_directories() {
        let same = [PathBuf::from("/a/config.json"), PathBuf::from("/a/model.safetensors")];
        assert_eq!(shared_dir(&same).unwrap(), PathBuf::from("/a"));
        let mixed = [
            PathBuf::from("/store/config.json"),
            PathBuf::from("/cache/model.safetensors"),
        ];
        assert!(shared_dir(&mixed).unwrap_err().contains("different directories"));
        assert!(shared_dir(&[]).is_err());
    }

    #[cfg(feature = "ocr-candle-paddleocr-vl")]
    #[test]
    fn paddleocr_vl_16_manifest_covers_every_file_the_engine_reads() {
        let files = manifest_files(PADDLEOCR_VL_16.manifest).expect("bundled manifest must parse");
        let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
        for required in [
            "config.json",
            "preprocessor_config.json",
            "tokenizer.json",
            "model.safetensors",
        ] {
            assert!(names.contains(&required), "manifest missing {required}");
        }
    }

    #[cfg(feature = "ocr-candle-paddleocr-vl")]
    #[test]
    fn paddleocr_vl_16_is_hosted_on_the_xberg_hf_repo() {
        assert_eq!(PADDLEOCR_VL_16.repo, "xberg-io/paddleocr-vl-1.6");
        assert_eq!(PADDLEOCR_VL_16.revision.len(), 40);
        assert!(PADDLEOCR_VL_16.revision.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    #[cfg(feature = "ocr-candle-paddleocr-vl")]
    #[test]
    fn paddleocr_vl_18_repo_id_resolves_to_the_pinned_official_release() {
        let source = paddleocr_vl_source("PaddlePaddle/PaddleOCR-VL-1.8", None).expect("1.8 needs no hf_revision");
        let PaddleOcrVlSource::Pinned(model) = source else {
            panic!("1.8 must be checksum-pinned");
        };
        assert_eq!(model.revision, "104b2c073daf3dd0fa96d2f1eca46c5002f0e6f5");

        let files = manifest_files(model.manifest).expect("bundled manifest must parse");
        let weights = files.iter().find(|(name, _)| name == "model.safetensors");
        assert_eq!(
            weights.map(|(_, sha256)| sha256.as_str()),
            Some("f81de9c1db9fa5efcc0e7b330ae139303293706c071bbaeea2b0e8cd21c66b61")
        );
        for required in ["config.json", "preprocessor_config.json", "tokenizer.json"] {
            assert!(
                files.iter().any(|(name, _)| name == required),
                "manifest missing {required}"
            );
        }
    }

    #[cfg(feature = "ocr-candle-paddleocr-vl")]
    #[test]
    fn paddleocr_vl_18_stays_checksum_pinned_with_a_caller_revision() {
        let source = paddleocr_vl_source("PaddlePaddle/PaddleOCR-VL-1.8", Some("0123456789abcdef"))
            .expect("a revision override is allowed");
        assert!(matches!(source, PaddleOcrVlSource::Pinned(model) if model.repo == PADDLEOCR_VL_18.repo));
    }

    #[cfg(feature = "ocr-candle-paddleocr-vl")]
    #[test]
    fn default_paddleocr_vl_repo_id_still_resolves_to_the_16_mirror() {
        let source = paddleocr_vl_source("xberg-io/paddleocr-vl-1.6", None).expect("1.6 needs no hf_revision");
        assert!(matches!(source, PaddleOcrVlSource::Pinned(model) if model.revision == PADDLEOCR_VL_16.revision));
    }

    #[cfg(feature = "ocr-candle-paddleocr-vl")]
    #[test]
    fn unpinned_paddleocr_vl_repo_id_is_refused_without_a_revision() {
        let error = ensure_paddleocr_vl("some-org/custom-paddleocr-vl", None, None)
            .expect_err("a mutable default branch must not be resolved");
        assert!(error.contains("hf_revision"), "{error}");
    }

    #[cfg(feature = "ocr-candle-paddleocr-vl")]
    #[test]
    fn unpinned_paddleocr_vl_repo_id_is_fetched_unverified_at_the_caller_revision() {
        let source = paddleocr_vl_source("some-org/custom-paddleocr-vl", Some("0123456789abcdef"))
            .expect("an explicit revision is enough");
        assert!(matches!(
            source,
            PaddleOcrVlSource::Unverified {
                revision: "0123456789abcdef"
            }
        ));
    }

    /// Stages the small 1.8 files from the official repository and verifies them
    /// against the bundled manifest.
    #[cfg(feature = "ocr-candle-paddleocr-vl")]
    #[test]
    #[ignore = "hits the HuggingFace Hub; run with --ignored"]
    fn stages_paddleocr_vl_18_config_files_from_hf() {
        for (name, sha256) in manifest_files(PADDLEOCR_VL_18.manifest).unwrap() {
            if name == "model.safetensors" {
                continue;
            }
            let path = crate::models::download::hf_resolve_file(
                PADDLEOCR_VL_18.repo,
                &name,
                Some(PADDLEOCR_VL_18.revision),
                None,
                Some(&sha256),
            )
            .expect("staging must succeed");
            verify_sha256(&path, &sha256, &name).expect("staged file must match manifest checksum");
        }
    }

    #[test]
    fn manifest_files_requires_at_least_one_entry() {
        assert!(manifest_files("# only comments\n").is_err(), "no files");
        assert_eq!(
            manifest_files(&format!("{}  config.json\n", "a".repeat(64)))
                .unwrap()
                .len(),
            1
        );
    }

    /// End-to-end check of the real hf-hub → verify path against the re-hosted
    /// `xberg-io/paddleocr-vl-1.6` mirror, using only the small config/tokenizer files
    /// (no ~2 GB safetensors shard). Ignored by default (network); run with `--ignored`.
    #[cfg(feature = "ocr-candle-paddleocr-vl")]
    #[test]
    #[ignore = "hits the HuggingFace Hub; run with --ignored"]
    fn stages_paddleocr_vl_16_config_files_from_hf() {
        let bundled = manifest_files(PADDLEOCR_VL_16.manifest).unwrap();
        let small: Vec<(String, String)> = bundled
            .into_iter()
            .filter(|(name, _)| name != "model.safetensors")
            .collect();
        assert!(
            !small.is_empty(),
            "manifest should list small config/tokenizer files besides the weights"
        );
        let manifest: &'static str = Box::leak(
            small
                .iter()
                .map(|(name, sha256)| format!("{sha256}  {name}"))
                .collect::<Vec<_>>()
                .join("\n")
                .into_boxed_str(),
        );
        let model = HfModel {
            repo: PADDLEOCR_VL_16.repo,
            revision: PADDLEOCR_VL_16.revision,
            manifest,
        };

        let out = ensure_model(&model, None, None).expect("staging must succeed");
        for (name, sha256) in &small {
            let path = out.join(name);
            assert!(path.exists(), "{name} should be staged in the snapshot dir");
            verify_sha256(&path, sha256, name).expect("staged file must match manifest checksum");
        }

        ensure_model(&model, None, None).expect("warm cache must succeed");
    }

    #[cfg(all(feature = "ocr-candle-deepseek", not(target_arch = "wasm32")))]
    #[test]
    fn deepseek_ocr_manifest_covers_every_file_the_engine_reads() {
        let files = manifest_files(DEEPSEEK_OCR.manifest).expect("bundled manifest must parse");
        let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
        for required in [
            "config.json",
            "tokenizer.json",
            "model.safetensors.index.json",
            "model-00001-of-000001.safetensors",
        ] {
            assert!(names.contains(&required), "manifest missing {required}");
        }
    }

    #[cfg(all(feature = "ocr-candle-deepseek", not(target_arch = "wasm32")))]
    #[test]
    fn deepseek_ocr_is_pinned_to_the_upstream_hf_repo() {
        assert_eq!(DEEPSEEK_OCR.repo, "deepseek-ai/DeepSeek-OCR");
        assert_eq!(DEEPSEEK_OCR.revision.len(), 40);
        assert!(DEEPSEEK_OCR.revision.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    #[cfg(all(feature = "ocr-candle-deepseek", not(target_arch = "wasm32")))]
    #[test]
    fn index_shard_files_extracts_deduplicated_sorted_shard_names() {
        let index =
            r#"{"weight_map": {"a": "shard-2.safetensors", "b": "shard-1.safetensors", "c": "shard-2.safetensors"}}"#;
        assert_eq!(
            index_shard_files(index).unwrap(),
            vec!["shard-1.safetensors".to_string(), "shard-2.safetensors".to_string()]
        );
    }

    #[cfg(all(feature = "ocr-candle-deepseek", not(target_arch = "wasm32")))]
    #[test]
    fn a_custom_deepseek_repository_is_cached_only_with_every_indexed_shard() {
        let cache = tempfile::TempDir::new().unwrap();
        let revision = "0123456789012345678901234567890123456789";
        let snapshot = cache
            .path()
            .join("models--xberg-test--deepseek/snapshots")
            .join(revision);
        std::fs::create_dir_all(&snapshot).unwrap();
        let cached = || deepseek_ocr_cached("xberg-test/deepseek", Some(revision), Some(cache.path()));

        assert_eq!(cached(), Ok(false));
        for file in ["config.json", "tokenizer.json", "shard-1.safetensors"] {
            std::fs::write(snapshot.join(file), "x").unwrap();
        }
        std::fs::write(
            snapshot.join("model.safetensors.index.json"),
            r#"{"weight_map": {"a": "shard-1.safetensors", "b": "shard-2.safetensors"}}"#,
        )
        .unwrap();
        assert_eq!(cached(), Ok(false));
        std::fs::write(snapshot.join("shard-2.safetensors"), "x").unwrap();
        assert_eq!(cached(), Ok(true));
    }

    #[cfg(all(feature = "ocr-candle-deepseek", not(target_arch = "wasm32")))]
    #[test]
    fn index_shard_files_rejects_a_missing_weight_map() {
        assert!(index_shard_files("{}").is_err());
        assert!(index_shard_files(r#"{"weight_map": {}}"#).is_err());
    }

    /// End-to-end check of the real hf-hub → verify path against the pinned
    /// `deepseek-ai/DeepSeek-OCR` revision, using only the small config/tokenizer/index files
    /// (no ~6.7 GB safetensors shard). Ignored by default (network); run with `--ignored`.
    #[cfg(all(feature = "ocr-candle-deepseek", not(target_arch = "wasm32")))]
    #[test]
    #[ignore = "hits the HuggingFace Hub; run with --ignored"]
    fn stages_deepseek_ocr_small_files_from_hf() {
        let bundled = manifest_files(DEEPSEEK_OCR.manifest).unwrap();
        let small: Vec<(String, String)> = bundled
            .into_iter()
            .filter(|(name, _)| !name.ends_with(".safetensors"))
            .collect();
        assert!(
            !small.is_empty(),
            "manifest should list small config/tokenizer/index files besides the weights"
        );
        let manifest: &'static str = Box::leak(
            small
                .iter()
                .map(|(name, sha256)| format!("{sha256}  {name}"))
                .collect::<Vec<_>>()
                .join("\n")
                .into_boxed_str(),
        );
        let model = HfModel {
            repo: DEEPSEEK_OCR.repo,
            revision: DEEPSEEK_OCR.revision,
            manifest,
        };

        let out = ensure_model(&model, None, None).expect("staging must succeed");
        for (name, sha256) in &small {
            let path = out.join(name);
            assert!(path.exists(), "{name} should be staged in the snapshot dir");
            verify_sha256(&path, sha256, name).expect("staged file must match manifest checksum");
        }

        ensure_model(&model, None, None).expect("warm cache must succeed");
    }
}
