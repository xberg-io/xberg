//! What the ONNX retrieval families (dense, sparse, late-interaction, reranking) share: the engine
//! cache and its bound, the download from the pinned source and the concurrency bound.

use std::hash::Hash;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;
#[cfg(any(feature = "reranker", feature = "sparse-embeddings", feature = "late-interaction"))]
use std::sync::LazyLock;

use super::{DownloadedModel, ErrCtor};
use crate::core::config::DownloadProgress;
use crate::models::engine_cache::{DEFAULT_RESIDENT_ENGINES, EngineCache};

/// A cache key that can be matched against the model a caller wants to evict.
pub(crate) trait EngineKey: Clone + Eq + Hash {
    fn repo_name(&self) -> &str;
    fn model_file(&self) -> &str;
}

/// The files one engine is loaded from, with the revision and manifest that
/// [`RetrievalFamily::pinned_source`] resolved for the repository.
pub(crate) struct ModelFiles<'a> {
    pub repo_name: &'a str,
    pub model_file: &'a str,
    pub additional_files: &'a [String],
    pub revision: Option<&'a str>,
    pub manifest: Option<&'static str>,
}

/// One retrieval family: its engines of type `E`, keyed by `K`, and the repository Xberg owns for
/// its presets.
pub(crate) struct RetrievalFamily<K, E> {
    engines: EngineCache<K, E>,
    /// The dense family has none here: its semaphore is shared with the static backend, which is
    /// compiled without ONNX Runtime. ~keep
    #[cfg(any(feature = "reranker", feature = "sparse-embeddings", feature = "late-interaction"))]
    semaphore: LazyLock<Arc<tokio::sync::Semaphore>>,
    repository: &'static str,
    revision: &'static str,
    manifest: &'static str,
    #[cfg_attr(
        not(any(feature = "reranker", feature = "sparse-embeddings", feature = "late-interaction")),
        allow(dead_code, reason = "the dense family reports each failure through its own error")
    )]
    error: ErrCtor,
}

impl<K: EngineKey, E> RetrievalFamily<K, E> {
    /// A family whose presets live in `repository` at `revision`, pinned by `manifest`. Download
    /// failures are reported through `error`.
    pub(crate) fn new(
        repository: &'static str,
        revision: &'static str,
        manifest: &'static str,
        error: ErrCtor,
    ) -> Self {
        Self {
            engines: EngineCache::bounded(DEFAULT_RESIDENT_ENGINES),
            #[cfg(any(feature = "reranker", feature = "sparse-embeddings", feature = "late-interaction"))]
            semaphore: LazyLock::new(|| {
                let permits = crate::core::config::concurrency::resolve_batch_concurrency(None, true).max(1);
                Arc::new(tokio::sync::Semaphore::new(permits))
            }),
            repository,
            revision,
            manifest,
            error,
        }
    }

    /// The revision and checksum manifest to read `repo_name` with; see [`super::model_source`].
    pub(crate) fn pinned_source<'a>(
        &self,
        repo_name: &str,
        requested: Option<&'a str>,
    ) -> crate::Result<(Option<&'a str>, Option<&'static str>)> {
        super::model_source(repo_name, requested, self.repository, self.revision, self.manifest)
    }

    /// The resident engine for `key`, or one built by `build` from the downloaded `files`.
    #[cfg_attr(
        not(any(feature = "reranker", feature = "sparse-embeddings", feature = "late-interaction")),
        allow(dead_code, reason = "the dense family reports each failure through its own error")
    )]
    pub(crate) fn get_or_init(
        &self,
        key: K,
        files: ModelFiles<'_>,
        cache_dir: Option<&Path>,
        progress: DownloadProgress,
        build: impl FnOnce(&DownloadedModel) -> crate::Result<E>,
    ) -> crate::Result<Arc<E>> {
        self.get_or_init_reporting(key, files, cache_dir, progress, self.error, build)
    }

    /// [`Self::get_or_init`] that reports a failed download through `download_error`.
    pub(crate) fn get_or_init_reporting(
        &self,
        key: K,
        files: ModelFiles<'_>,
        cache_dir: Option<&Path>,
        progress: DownloadProgress,
        download_error: ErrCtor,
        build: impl FnOnce(&DownloadedModel) -> crate::Result<E>,
    ) -> crate::Result<Arc<E>> {
        self.engines.get_or_try_init(key, || {
            crate::inference::discovery::ensure_ort_available();

            let downloaded = super::download_model_files(
                files.repo_name,
                files.model_file,
                files.additional_files,
                files.revision,
                cache_dir,
                progress,
                files.manifest,
                download_error,
            )?;
            build(&downloaded)
        })
    }

    /// Drop every resident engine loaded from `model_file` of `repo_name`. Returns the number removed.
    pub(crate) fn evict(&self, repo_name: &str, model_file: &str) -> usize {
        self.engines
            .evict_where(|key| key.repo_name() == repo_name && key.model_file() == model_file)
    }

    /// Drop every resident engine. Returns the number removed.
    pub(crate) fn clear(&self) -> usize {
        self.engines.clear()
    }

    /// Bound the number of resident engines, or lift the bound with `None`.
    pub(crate) fn set_limit(&self, max_resident: Option<NonZeroUsize>) {
        self.engines.set_limit(max_resident);
    }

    /// The bound on resident engines.
    #[cfg(test)]
    pub(crate) fn limit(&self) -> NonZeroUsize {
        self.engines.limit()
    }

    /// Bounds the blocking inference tasks the family's async entry points run at once.
    #[cfg(any(feature = "reranker", feature = "sparse-embeddings", feature = "late-interaction"))]
    pub(crate) fn semaphore(&self) -> Arc<tokio::sync::Semaphore> {
        Arc::clone(&self.semaphore)
    }
}
