//! The [`CacheBackend`] seam: a content-addressed byte cache.
//!
//! An engine installs [`DiskCache`](super::DiskCache) unless another backend is injected, and
//! consults it only for requests with `ExtractionConfig::use_cache`. [`NoopCache`] turns the
//! seam off. Alternative backends (Redis, an in-memory LRU) implement this trait and are
//! injected via
//! [`EngineBuilder::with_cache_backend`](super::super::EngineBuilder::with_cache_backend).

use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;

use crate::Result;
use crate::core::config::ExtractionConfig;

/// What a [`CacheBackend`] is asked to read or write.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheKey<'a> {
    /// The request's `ExtractionConfig::cache_namespace`, for a backend that scopes entries.
    /// The digest already differs between namespaces.
    pub namespace: Option<&'a str>,
    /// Opaque identity of the input and the configuration that produced the result.
    pub digest: &'a str,
    /// The oldest entry this read accepts; `None` leaves the age limit to the backend.
    pub max_age: Option<Duration>,
}

impl<'a> CacheKey<'a> {
    /// A key with no namespace and no age limit.
    pub fn new(digest: &'a str) -> Self {
        Self {
            namespace: None,
            digest,
            max_age: None,
        }
    }

    /// What a backend is asked for `digest` under the request configured by `config`.
    pub(crate) fn for_request(digest: &'a str, config: &'a ExtractionConfig) -> Self {
        Self::new(digest)
            .with_namespace(config.cache_namespace.as_deref())
            .with_max_age(config.cache_ttl_secs.map(Duration::from_secs))
    }

    /// Set the namespace.
    #[must_use]
    pub fn with_namespace(mut self, namespace: Option<&'a str>) -> Self {
        self.namespace = namespace;
        self
    }

    /// Set the oldest entry a read accepts.
    #[must_use]
    pub fn with_max_age(mut self, max_age: Option<Duration>) -> Self {
        self.max_age = max_age;
        self
    }
}

/// A content-addressed byte cache keyed by [`CacheKey`].
///
/// # Thread safety
///
/// Implementations are `Send + Sync + 'static` and held behind
/// `Arc<dyn CacheBackend>`; they may be called concurrently.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait CacheBackend: Send + Sync + 'static {
    /// Fetch the bytes stored under `key`, or `None` if absent or expired.
    ///
    /// # Errors
    ///
    /// A backend failure (connection lost, I/O error). The engine treats an error
    /// as a cache miss and logs a warning; it never fails the extraction.
    async fn get(&self, key: &CacheKey<'_>) -> Result<Option<Bytes>>;

    /// Store `value` under `key`, optionally expiring after `ttl`.
    async fn put(&self, key: &CacheKey<'_>, value: Vec<u8>, ttl: Option<Duration>);
}

impl dyn CacheBackend {
    /// Read `key`, treating a backend error as a miss so a faulty cache never fails an extraction.
    pub(crate) async fn get_or_miss(&self, key: &CacheKey<'_>) -> Option<Bytes> {
        match self.get(key).await {
            Ok(hit) => hit,
            Err(error) => {
                tracing::warn!(%error, "cache backend read failed; treating as a miss");
                None
            }
        }
    }
}

/// A cache that stores nothing and never hits, for an engine that must not keep results.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopCache;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl CacheBackend for NoopCache {
    async fn get(&self, _key: &CacheKey<'_>) -> Result<Option<Bytes>> {
        Ok(None)
    }

    async fn put(&self, _key: &CacheKey<'_>, _value: Vec<u8>, _ttl: Option<Duration>) {}
}
