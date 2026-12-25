//! [`DiskCache`]: the on-disk [`CacheBackend`] an [`Engine`](super::super::Engine) installs by default.

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;

use super::cache::{CacheBackend, CacheKey};
use crate::Result;

/// Extraction results in the `extraction` directory under the Xberg cache base, one
/// subdirectory per namespace.
///
/// A read accepts entries up to [`CacheKey::max_age`] old, else up to the `ttl` the entry was
/// written with, else up to 30 days; either of the first two may be longer than 30 days.
/// Cleanup still removes entries older than 30 days, and the oldest entries once the directory
/// passes 2000 MB. Nothing is created on disk before the first read or write, and only requests
/// with `ExtractionConfig::use_cache` make either. A directory that cannot be opened turns the
/// cache off. On `wasm32` it stores nothing.
#[derive(Debug, Clone, Default)]
pub struct DiskCache {
    #[cfg(not(target_arch = "wasm32"))]
    store: std::sync::Arc<Store>,
}

impl DiskCache {
    /// A cache under `XBERG_CACHE_DIR`, else the platform cache directory for xberg.
    pub fn new() -> Self {
        Self::default()
    }

    /// A cache under `dir` in place of the Xberg cache base.
    pub fn with_dir(dir: PathBuf) -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        {
            Self {
                store: std::sync::Arc::new(Store {
                    dir: Some(dir),
                    cache: Default::default(),
                }),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = dir;
            Self::default()
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct Store {
    dir: Option<PathBuf>,
    cache: std::sync::OnceLock<Option<crate::cache::GenericCache>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl std::fmt::Debug for Store {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Store")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Store {
    fn open(&self) -> Option<&crate::cache::GenericCache> {
        self.cache
            .get_or_init(|| {
                crate::cache::GenericCache::extraction(self.dir.as_deref())
                    .inspect_err(|error| tracing::warn!(%error, "cannot open the extraction cache; it stays off"))
                    .ok()
            })
            .as_ref()
    }
}

/// Run blocking file work off the async runtime's workers.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| crate::XbergError::cache(format!("Extraction cache I/O task failed: {error}")))
}

#[cfg(all(not(feature = "tokio-runtime"), not(target_arch = "wasm32")))]
async fn blocking<T>(work: impl FnOnce() -> T) -> Result<T> {
    Ok(work())
}

#[cfg(not(target_arch = "wasm32"))]
#[async_trait]
impl CacheBackend for DiskCache {
    async fn get(&self, key: &CacheKey<'_>) -> Result<Option<Bytes>> {
        let store = std::sync::Arc::clone(&self.store);
        let digest = key.digest.to_string();
        let namespace = key.namespace.map(str::to_string);
        let max_age_secs = key.max_age.map(|age| age.as_secs());
        blocking(move || match store.open() {
            Some(cache) => cache
                .get(&digest, None, namespace.as_deref(), max_age_secs)
                .map(|value| value.map(Bytes::from)),
            None => Ok(None),
        })
        .await?
    }

    async fn put(&self, key: &CacheKey<'_>, value: Vec<u8>, ttl: Option<Duration>) {
        let store = std::sync::Arc::clone(&self.store);
        let digest = key.digest.to_string();
        let namespace = key.namespace.map(str::to_string);
        // A stored lifetime of 0 means "no limit of its own", so a shorter one rounds up. ~keep
        let ttl_secs = ttl.map(|ttl| ttl.as_secs().max(1));
        let written = blocking(move || match store.open() {
            Some(cache) => cache.set(&digest, value, None, namespace.as_deref(), ttl_secs),
            None => Ok(()),
        })
        .await;
        if let Err(error) = written.and_then(|result| result) {
            tracing::warn!(%error, "extraction cache write failed");
        }
    }
}

#[cfg(target_arch = "wasm32")]
#[async_trait(?Send)]
impl CacheBackend for DiskCache {
    async fn get(&self, _key: &CacheKey<'_>) -> Result<Option<Bytes>> {
        Ok(None)
    }

    async fn put(&self, _key: &CacheKey<'_>, _value: Vec<u8>, _ttl: Option<Duration>) {}
}

#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn entry_names(directory: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.ends_with(".msgpack"))
            .collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn an_entry_is_stored_under_its_namespace_and_read_back_within_its_age() {
        let root = tempfile::tempdir().unwrap();
        let cache = DiskCache::with_dir(root.path().to_path_buf());
        assert!(!root.path().join("extraction").exists(), "constructing writes nothing");

        let key = CacheKey::new("digest").with_namespace(Some("tenant-a"));
        cache.put(&key, b"result".to_vec(), None).await;

        assert_eq!(cache.get(&key).await.unwrap().as_deref(), Some(b"result".as_slice()));
        assert_eq!(
            entry_names(&root.path().join("extraction/tenant-a")),
            [format!("{}-digest.msgpack", crate::cache::cache_version_tag())]
        );
        assert_eq!(cache.get(&CacheKey::new("digest")).await.unwrap(), None);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(cache.get(&key.with_max_age(Some(Duration::ZERO))).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_namespace_that_leaves_the_cache_directory_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let cache = DiskCache::with_dir(root.path().join("base"));
        let key = CacheKey::new("digest").with_namespace(Some("../../outside"));

        cache.put(&key, b"result".to_vec(), None).await;

        assert!(cache.get(&key).await.is_err());
        assert!(!root.path().join("outside").exists());
    }
}
