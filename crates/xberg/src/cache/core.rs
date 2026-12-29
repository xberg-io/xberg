//! Core cache implementation with GenericCache struct.
//!
//! # Lock Strategy
//!
//! Entries are published by renaming a temp file over the target, so readers need no lock.

#[cfg(any(not(target_arch = "wasm32"), test))]
use crate::error::{Result, XbergError};
#[cfg(any(not(target_arch = "wasm32"), test))]
use crate::telemetry::conventions;
#[cfg(test)]
use ahash::AHashSet;
#[cfg(test)]
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
#[cfg(any(not(target_arch = "wasm32"), test))]
use std::fs;
#[cfg(any(not(target_arch = "wasm32"), test))]
use std::path::Path;
use std::path::PathBuf;
#[cfg(test)]
use std::sync::Arc;
#[cfg(any(not(target_arch = "wasm32"), test))]
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

#[cfg(any(not(target_arch = "wasm32"), test))]
use super::cleanup::cleanup_if_due;
#[cfg(any(not(target_arch = "wasm32"), test))]
use super::namespace::validate_namespace;
#[cfg(any(not(target_arch = "wasm32"), test))]
use super::version::versioned_cache_key;

/// Aggregate statistics for a xberg cache directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheStats {
    /// Total number of files currently in the cache directory.
    pub total_files: usize,
    /// Combined size of all cache files in megabytes.
    pub total_size_mb: f64,
    /// Free disk space available on the cache volume, in megabytes.
    pub available_space_mb: f64,
    /// Age of the oldest cache file in days (0.0 if the cache is empty).
    pub oldest_file_age_days: f64,
    /// Age of the most recently written cache file in days (0.0 if the cache is empty).
    pub newest_file_age_days: f64,
}

#[derive(Debug, Clone)]
pub(super) struct CacheEntry {
    pub(super) path: PathBuf,
    pub(super) size: u64,
    pub(super) modified: SystemTime,
}

pub(super) struct CacheScanResult {
    pub(super) stats: CacheStats,
    #[cfg(any(not(target_arch = "wasm32"), feature = "ocr", test))]
    pub(super) entries: Vec<CacheEntry>,
}
/// Thread-safe, filesystem-backed cache that evicts by write time.
///
/// `GenericCache` stores opaque blobs keyed by a content-hash string and periodically
/// runs a background cleanup that enforces the configured age and size limits, oldest
/// entries first.
#[cfg_attr(alef, alef(skip))]
pub struct GenericCache {
    #[cfg(any(not(target_arch = "wasm32"), test))]
    cache_dir: PathBuf,
    #[cfg(test)]
    cache_type: String,
    #[cfg(any(not(target_arch = "wasm32"), test))]
    max_age_days: f64,
    #[cfg(any(not(target_arch = "wasm32"), test))]
    max_cache_size_mb: f64,
    #[cfg(any(not(target_arch = "wasm32"), test))]
    min_free_space_mb: f64,
    #[cfg(test)]
    processing_locks: Arc<RwLock<AHashSet<String>>>,
    // The browser's DiskCache stores nothing. Retain the public type without exposing a constructor.
    #[cfg(all(target_arch = "wasm32", not(test)))]
    _private: (),
}

#[cfg(any(not(target_arch = "wasm32"), test))]
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Write `data` to a sibling temp file and rename it over `path`, so a reader in another process
/// (multiprocessing workers, replicas on a shared volume) sees the old entry or the new one, never
/// a torn write. The temp name lacks the `.msgpack` extension, so cleanup never counts it as an entry.
#[cfg(any(not(target_arch = "wasm32"), test))]
fn write_atomically(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let file_name = path.file_name().and_then(|name| name.to_str()).unwrap_or("entry");
    let temp_path = path.with_file_name(format!(
        ".{file_name}.{}.{}.tmp",
        std::process::id(),
        TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = fs::write(&temp_path, data).and_then(|()| fs::rename(&temp_path, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

/// [`write_atomically`], recreating the parent directory when it is gone: cleanup removes empty
/// namespace directories, possibly between a writer creating one and writing into it. ~keep
#[cfg(any(not(target_arch = "wasm32"), test))]
pub(super) fn write_entry(path: &Path, data: &[u8]) -> std::io::Result<()> {
    match (write_atomically(path, data), path.parent()) {
        (Err(e), Some(parent)) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(parent)?;
            write_atomically(path, data)
        }
        (result, _) => result,
    }
}

/// TTL recorded in a sidecar (bytes 16-23), `None` when the sidecar predates TTLs.
#[cfg(any(not(target_arch = "wasm32"), test))]
fn meta_ttl_secs(bytes: &[u8]) -> Option<u64> {
    (bytes.len() >= 24).then(|| u64::from_le_bytes(bytes[16..24].try_into().unwrap()))
}

#[cfg(any(not(target_arch = "wasm32"), test))]
impl GenericCache {
    #[cfg(test)]
    pub(crate) fn new(
        cache_type: String,
        cache_dir: Option<String>,
        max_age_days: f64,
        max_cache_size_mb: f64,
        min_free_space_mb: f64,
    ) -> Result<Self> {
        Self::under(
            cache_type,
            cache_dir.as_deref().map(Path::new),
            max_age_days,
            max_cache_size_mb,
            min_free_space_mb,
        )
    }

    /// The extraction result cache under `base`, or under the Xberg cache base.
    pub(crate) fn extraction(base: Option<&Path>) -> Result<Self> {
        Self::under("extraction".to_string(), base, 30.0, 2000.0, 500.0)
    }

    fn under(
        cache_type: String,
        base: Option<&Path>,
        max_age_days: f64,
        max_cache_size_mb: f64,
        min_free_space_mb: f64,
    ) -> Result<Self> {
        let cache_dir_path = if let Some(dir) = base {
            dir.join(&cache_type)
        } else {
            crate::cache_dir::resolve_cache_dir(&cache_type)
        };

        fs::create_dir_all(&cache_dir_path)
            .map_err(|e| XbergError::cache(format!("Failed to create cache directory: {}", e)))?;

        Ok(Self {
            cache_dir: cache_dir_path,
            #[cfg(test)]
            cache_type,
            max_age_days,
            max_cache_size_mb,
            min_free_space_mb,
            #[cfg(test)]
            processing_locks: Arc::new(RwLock::new(AHashSet::new())),
        })
    }

    /// Acquire a shared read guard on `processing_locks`.
    ///
    /// `parking_lot::RwLock` is infallible (no poisoning), so this never returns an error.
    #[cfg(test)]
    fn read_processing_locks(&self) -> parking_lot::RwLockReadGuard<'_, AHashSet<String>> {
        self.processing_locks.read()
    }

    /// Acquire an exclusive write guard on `processing_locks`.
    #[cfg(test)]
    fn write_processing_locks(&self) -> parking_lot::RwLockWriteGuard<'_, AHashSet<String>> {
        self.processing_locks.write()
    }

    /// Resolve the directory for a cache key, optionally within a namespace subdirectory.
    fn resolve_dir(&self, namespace: Option<&str>) -> PathBuf {
        match namespace {
            Some(ns) => self.cache_dir.join(ns),
            None => self.cache_dir.clone(),
        }
    }

    fn get_cache_path(&self, cache_key: &str, namespace: Option<&str>) -> PathBuf {
        self.resolve_dir(namespace).join(format!("{}.msgpack", cache_key))
    }

    fn get_metadata_path(&self, cache_key: &str, namespace: Option<&str>) -> PathBuf {
        self.resolve_dir(namespace).join(format!("{}.meta", cache_key))
    }

    fn is_valid(&self, cache_path: &Path, source_file: Option<&str>, ttl_override_secs: Option<u64>) -> bool {
        let Ok(metadata) = fs::metadata(cache_path) else {
            return false;
        };

        // One read of the sidecar serves both the TTL and the source-file checks.
        let meta_bytes = (ttl_override_secs.is_none() || source_file.is_some())
            .then(|| self.read_meta(cache_path))
            .flatten();

        if let Ok(modified) = metadata.modified()
            && let Ok(elapsed) = SystemTime::now().duration_since(modified)
        {
            let max_age_secs = if let Some(ttl) = ttl_override_secs {
                ttl as f64
            } else if let Some(meta_ttl) = meta_bytes.as_deref().and_then(meta_ttl_secs) {
                if meta_ttl > 0 {
                    meta_ttl as f64
                } else {
                    self.max_age_days * 86400.0
                }
            } else {
                self.max_age_days * 86400.0
            };

            if elapsed.as_secs_f64() > max_age_secs {
                return false;
            }
        }

        if let Some(source_path) = source_file
            && let Some(cached_meta_bytes) = meta_bytes
        {
            if cached_meta_bytes.len() >= 16 {
                let cached_size = u64::from_le_bytes(cached_meta_bytes[0..8].try_into().unwrap());
                let cached_mtime = u64::from_le_bytes(cached_meta_bytes[8..16].try_into().unwrap());

                if let Ok(source_metadata) = fs::metadata(source_path) {
                    let current_size = source_metadata.len();
                    let Some(current_mtime) = source_metadata
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                    else {
                        return false;
                    };

                    return cached_size == current_size && cached_mtime == current_mtime;
                }
            }
            return false;
        }

        true
    }

    /// Read the `.meta` sidecar next to a cache entry. `None` means there is none; a sidecar that
    /// exists but cannot be read comes back empty, which fails source-file validation.
    fn read_meta(&self, cache_path: &Path) -> Option<Vec<u8>> {
        let file_stem = cache_path.file_stem()?.to_str()?;
        let namespace = self.infer_namespace(cache_path);
        match fs::read(self.get_metadata_path(file_stem, namespace.as_deref())) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => Some(Vec::new()),
        }
    }

    /// Infer namespace from a cache path by checking if it's in a subdirectory.
    fn infer_namespace(&self, cache_path: &Path) -> Option<String> {
        let parent = cache_path.parent()?;
        if parent == self.cache_dir {
            None
        } else {
            parent.file_name()?.to_str().map(|s| s.to_string())
        }
    }

    fn save_metadata(
        &self,
        cache_key: &str,
        source_file: Option<&str>,
        namespace: Option<&str>,
        ttl_secs: Option<u64>,
    ) {
        let meta_path = self.get_metadata_path(cache_key, namespace);

        let mut bytes = Vec::with_capacity(24);

        if let Some(source_path) = source_file
            && let Ok(metadata) = fs::metadata(source_path)
        {
            let size = metadata.len();
            let mtime = metadata
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);

            bytes.extend_from_slice(&size.to_le_bytes());
            bytes.extend_from_slice(&mtime.to_le_bytes());
        } else {
            bytes.extend_from_slice(&0u64.to_le_bytes());
            bytes.extend_from_slice(&0u64.to_le_bytes());
        }

        bytes.extend_from_slice(&ttl_secs.unwrap_or(0).to_le_bytes());

        if let Err(e) = write_atomically(&meta_path, &bytes) {
            // Not fatal — the blob is already on disk and `is_valid` degrades to
            // the age check — but a persistent failure here silently disables
            // source-file and TTL invalidation, so it must not be swallowed.
            tracing::warn!(
                { conventions::OPERATION } = conventions::operations::CACHE_WRITE,
                { conventions::CACHE_KEY } = cache_key,
                error = %e,
                "Failed to write cache metadata sidecar; source-file and TTL invalidation are disabled for this entry"
            );
        }
    }

    /// Validate a caller-supplied namespace, logging and wrapping the rejection.
    ///
    /// A namespace becomes a directory component under the cache root, so an
    /// unvalidated one is a path-traversal primitive. See [`validate_namespace`].
    fn check_namespace(namespace: Option<&str>, operation: &'static str) -> Result<()> {
        let Some(namespace) = namespace else {
            return Ok(());
        };

        validate_namespace(namespace).map_err(|e| {
            tracing::warn!(
                { conventions::OPERATION } = operation,
                error = %e,
                "Rejected cache namespace"
            );
            e
        })
    }

    /// Emit cache-lookup telemetry for a resolved key.
    fn record_lookup(versioned_key: &str, hit: bool) {
        #[cfg(feature = "otel")]
        {
            tracing::Span::current().record(conventions::CACHE_HIT, hit);

            let metrics = crate::telemetry::metrics::get_metrics();
            if hit {
                metrics.cache_hits.add(1, &[]);
            } else {
                metrics.cache_misses.add(1, &[]);
            }
        }

        tracing::debug!(
            { conventions::OPERATION } = conventions::operations::CACHE_LOOKUP,
            { conventions::CACHE_KEY } = versioned_key,
            { conventions::CACHE_HIT } = hit,
            "Cache lookup"
        );
    }

    #[cfg_attr(feature = "otel", tracing::instrument(
        skip(self),
        fields(
            { conventions::CACHE_HIT } = tracing::field::Empty,
            { conventions::CACHE_KEY } = %cache_key,
        )
    ))]
    pub(crate) fn get(
        &self,
        cache_key: &str,
        source_file: Option<&str>,
        namespace: Option<&str>,
        ttl_override_secs: Option<u64>,
    ) -> Result<Option<Vec<u8>>> {
        Self::check_namespace(namespace, conventions::operations::CACHE_LOOKUP)?;

        let versioned_key = versioned_cache_key(cache_key);
        let cache_path = self.get_cache_path(&versioned_key, namespace);

        if !self.is_valid(&cache_path, source_file, ttl_override_secs) {
            Self::record_lookup(&versioned_key, false);
            return Ok(None);
        }

        match fs::read(&cache_path) {
            Ok(content) => {
                Self::record_lookup(&versioned_key, true);
                Ok(Some(content))
            }
            Err(e) => {
                tracing::warn!(
                    { conventions::OPERATION } = conventions::operations::CACHE_LOOKUP,
                    { conventions::CACHE_KEY } = versioned_key.as_str(),
                    error = %e,
                    "Failed to read a cache entry that passed validation; discarding it and treating the lookup as a miss"
                );
                if let Err(e) = fs::remove_file(&cache_path) {
                    tracing::debug!("Failed to remove corrupted cache file: {}", e);
                }
                let meta_path = self.get_metadata_path(&versioned_key, namespace);
                if let Err(e) = fs::remove_file(meta_path) {
                    tracing::debug!("Failed to remove corrupted metadata file: {}", e);
                }
                Self::record_lookup(&versioned_key, false);
                Ok(None)
            }
        }
    }

    /// Backward-compatible get without namespace/TTL.
    #[cfg(test)]
    pub(crate) fn get_default(&self, cache_key: &str, source_file: Option<&str>) -> Result<Option<Vec<u8>>> {
        self.get(cache_key, source_file, None, None)
    }

    #[cfg_attr(feature = "otel", tracing::instrument(
        skip(self, data),
        fields(
            { conventions::CACHE_KEY } = %cache_key,
            { conventions::CACHE_SIZE_BYTES } = data.len(),
        )
    ))]
    pub(crate) fn set(
        &self,
        cache_key: &str,
        data: Vec<u8>,
        source_file: Option<&str>,
        namespace: Option<&str>,
        ttl_secs: Option<u64>,
    ) -> Result<()> {
        // Validate BEFORE `create_dir_all` — an unvalidated namespace is what
        // turns the directory creation below into a path-traversal primitive.
        Self::check_namespace(namespace, conventions::operations::CACHE_WRITE)?;

        let versioned_key = versioned_cache_key(cache_key);
        let dir = self.resolve_dir(namespace);
        fs::create_dir_all(&dir).map_err(|e| {
            tracing::warn!(
                { conventions::OPERATION } = conventions::operations::CACHE_WRITE,
                { conventions::CACHE_KEY } = versioned_key.as_str(),
                error = %e,
                "Failed to create the cache namespace directory; the result will not be cached"
            );
            XbergError::cache(format!("Failed to create cache namespace dir: {}", e))
        })?;

        let cache_path = self.get_cache_path(&versioned_key, namespace);

        write_entry(&cache_path, &data).map_err(|e| {
            tracing::warn!(
                { conventions::OPERATION } = conventions::operations::CACHE_WRITE,
                { conventions::CACHE_KEY } = versioned_key.as_str(),
                error = %e,
                "Failed to write the cache entry; the result will not be cached"
            );
            XbergError::cache(format!("Failed to write cache file: {}", e))
        })?;

        self.save_metadata(&versioned_key, source_file, namespace, ttl_secs);

        tracing::debug!(
            { conventions::OPERATION } = conventions::operations::CACHE_WRITE,
            { conventions::CACHE_KEY } = versioned_key.as_str(),
            size_bytes = data.len(),
            "Cache write"
        );

        cleanup_if_due(
            &self.cache_dir,
            self.max_age_days,
            self.max_cache_size_mb,
            self.min_free_space_mb,
        );

        Ok(())
    }

    /// Backward-compatible set without namespace/TTL.
    #[cfg(test)]
    pub(crate) fn set_default(&self, cache_key: &str, data: Vec<u8>, source_file: Option<&str>) -> Result<()> {
        self.set(cache_key, data, source_file, None, None)
    }

    #[cfg(test)]
    pub(crate) fn is_processing(&self, cache_key: &str) -> Result<bool> {
        Ok(self.read_processing_locks().contains(cache_key))
    }

    #[cfg(test)]
    pub(crate) fn mark_processing(&self, cache_key: String) -> Result<()> {
        self.write_processing_locks().insert(cache_key);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn mark_complete(&self, cache_key: &str) -> Result<()> {
        self.write_processing_locks().remove(cache_key);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn clear(&self) -> Result<(usize, f64)> {
        let dir_path = &self.cache_dir;

        if !dir_path.exists() {
            return Ok((0, 0.0));
        }

        let mut removed_count = 0;
        let mut removed_size = 0.0;

        let read_dir =
            fs::read_dir(dir_path).map_err(|e| XbergError::cache(format!("Failed to read cache directory: {}", e)))?;

        for entry in read_dir {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    tracing::debug!("Error reading entry: {}", e);
                    continue;
                }
            };

            let path = entry.path();

            if path.file_name().and_then(|n| n.to_str()) == Some(".last_cleanup") {
                continue;
            }

            let metadata = match entry.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };

            if metadata.is_dir() {
                let (ns_removed, ns_freed) = self.delete_namespace_inner(&path)?;
                removed_count += ns_removed;
                removed_size += ns_freed;
                continue;
            }

            if !metadata.is_file() {
                continue;
            }

            let ext = path.extension().and_then(|s| s.to_str());
            if ext != Some("msgpack") && ext != Some("meta") {
                continue;
            }

            let size_mb = metadata.len() as f64 / (1024.0 * 1024.0);

            match fs::remove_file(&path) {
                Ok(_) => {
                    removed_count += 1;
                    removed_size += size_mb;
                }
                Err(e) => {
                    tracing::debug!("Failed to remove {:?}: {}", path, e);
                }
            }
        }

        Ok((removed_count, removed_size))
    }

    /// Remove a directory and count its contents (used by `clear_all` to handle namespace dirs).
    #[cfg(test)]
    fn delete_namespace_inner(&self, dir: &Path) -> Result<(usize, f64)> {
        if !dir.exists() {
            return Ok((0, 0.0));
        }

        let mut removed_count = 0;
        let mut removed_size = 0.0;

        if let Ok(read_dir) = fs::read_dir(dir) {
            for entry in read_dir.flatten() {
                if let Ok(meta) = entry.metadata()
                    && meta.is_file()
                {
                    removed_size += meta.len() as f64 / (1024.0 * 1024.0);
                    removed_count += 1;
                }
            }
        }

        fs::remove_dir_all(dir)
            .map_err(|e| XbergError::cache(format!("Failed to remove directory {}: {}", dir.display(), e)))?;

        Ok((removed_count, removed_size))
    }

    #[cfg(test)]
    pub(crate) fn get_stats(&self) -> Result<CacheStats> {
        self.get_stats_filtered(None)
    }

    /// Get cache stats, optionally filtered to a specific namespace.
    #[cfg(test)]
    pub(crate) fn get_stats_filtered(&self, namespace: Option<&str>) -> Result<CacheStats> {
        Ok(super::cleanup::scan_cache_directory(&self.resolve_dir(namespace))?.stats)
    }

    #[cfg(test)]
    pub(crate) fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    #[cfg(test)]
    pub(crate) fn cache_type(&self) -> &str {
        &self.cache_type
    }
}
