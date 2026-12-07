//! S3 / MinIO object-storage abstraction and content-addressed cache.
//!
//! All heavy document bytes, offloaded embedded images, intermediate stage snapshots,
//! final extraction results, and cross-worker cache entries are stored here so
//! Temporal workflow history only carries lightweight keys and metadata.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures::TryStreamExt;
use object_store::aws::AmazonS3Builder;
use object_store::memory::InMemory;
use object_store::path::Path as ObjectPath;
use object_store::{ObjectStore, ObjectStoreExt, PutPayload};
use serde::{Deserialize, Serialize};
use xberg::engine::seams::CacheBackend;

use crate::config::StorageConfig;
use crate::error::{TemporalPipelineError, TemporalResult};

/// Parsed reference to an object stored in S3/MinIO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectRef {
    /// Bucket name (defaults to the configured bucket when constructed from a relative key).
    pub bucket: String,
    /// Object key inside the bucket (without leading `/`).
    pub key: String,
}

impl ObjectRef {
    /// Construct a reference for `bucket` and `key`.
    pub fn new(bucket: impl Into<String>, key: impl Into<String>) -> Self {
        Self {
            bucket: bucket.into(),
            key: key.into().trim_start_matches('/').to_string(),
        }
    }

    /// Format as an `s3://bucket/key` URI.
    pub fn to_s3_uri(&self) -> String {
        format!("s3://{}/{}", self.bucket, self.key)
    }

    /// Parse an `s3://bucket/key` URI.
    pub fn parse_s3_uri(uri: &str) -> TemporalResult<Self> {
        let rest = uri
            .strip_prefix("s3://")
            .ok_or_else(|| TemporalPipelineError::InvalidInput(format!("expected s3:// URI, got '{uri}'")))?;
        let (bucket, key) = rest
            .split_once('/')
            .ok_or_else(|| TemporalPipelineError::InvalidInput(format!("s3:// URI missing object key: '{uri}'")))?;
        let bucket = bucket.trim();
        let key = key.trim_start_matches('/');
        if bucket.is_empty() || key.is_empty() {
            return Err(TemporalPipelineError::InvalidInput(format!(
                "s3:// URI has empty bucket or key: '{uri}'"
            )));
        }
        Ok(Self {
            bucket: bucket.to_string(),
            key: key.to_string(),
        })
    }
}

/// Abstract async blob store for raw files, intermediate snapshots, images, and cache entries.
#[async_trait]
pub trait BlobStore: Send + Sync + 'static {
    /// Bucket name associated with this store.
    fn bucket(&self) -> &str;

    /// Upload `data` under `key` (overwriting if present).
    async fn put_bytes(&self, key: &str, data: Bytes) -> TemporalResult<ObjectRef>;

    /// Canonical reference for a managed object key.
    fn object_ref(&self, key: &str) -> TemporalResult<ObjectRef> {
        Ok(ObjectRef::new(self.bucket(), key))
    }

    /// Download all bytes stored at `key`.
    async fn get_bytes(&self, key: &str) -> TemporalResult<Bytes>;

    /// Return `Ok(Some(bytes))` if `key` exists, or `Ok(None)` on 404/NotFound.
    async fn get_bytes_optional(&self, key: &str) -> TemporalResult<Option<Bytes>>;

    /// Check whether `key` exists without downloading its body.
    async fn exists(&self, key: &str) -> TemporalResult<bool>;

    /// Delete `key` if present.
    async fn delete(&self, key: &str) -> TemporalResult<()>;

    /// List `(key, size_bytes)` for all objects under `prefix`.
    async fn list_prefix(&self, prefix: &str) -> TemporalResult<Vec<(String, u64)>>;

    /// Delete all objects under `prefix`, returning `(removed_count, total_bytes_freed)`.
    async fn delete_prefix(&self, prefix: &str) -> TemporalResult<(usize, u64)> {
        let entries = self.list_prefix(prefix).await?;
        let mut removed = 0usize;
        let mut freed_bytes = 0u64;
        for (key, size) in entries {
            self.delete(&key).await?;
            removed += 1;
            freed_bytes = freed_bytes.saturating_add(size);
        }
        Ok((removed, freed_bytes))
    }

    /// Stage raw uploaded input bytes under a content-addressed key (`inputs/{blake3}`).
    /// Returns the object reference and hex BLAKE3 digest.
    async fn stage_input_bytes(&self, data: Bytes) -> TemporalResult<(ObjectRef, String)> {
        let hash = blake3::hash(&data).to_hex().to_string();
        let key = format!("inputs/{hash}");
        if self.exists(&key).await? {
            return Ok((self.object_ref(&key)?, hash));
        }
        let obj_ref = self.put_bytes(&key, data).await?;
        Ok((obj_ref, hash))
    }

    /// Resolve an `s3://bucket/key` URI or relative key into a normalized key belonging
    /// to this store's bucket.
    fn resolve_key(&self, uri_or_key: &str) -> TemporalResult<String> {
        if uri_or_key.starts_with("s3://") {
            let parsed = ObjectRef::parse_s3_uri(uri_or_key)?;
            if parsed.bucket != self.bucket() {
                return Err(TemporalPipelineError::InvalidInput(format!(
                    "S3 URI bucket '{}' does not match configured bucket '{}'",
                    parsed.bucket,
                    self.bucket()
                )));
            }
            Ok(parsed.key)
        } else {
            let trimmed = uri_or_key.trim_start_matches('/');
            if trimmed.is_empty() {
                return Err(TemporalPipelineError::InvalidInput(
                    "storage key cannot be empty".to_string(),
                ));
            }
            Ok(trimmed.to_string())
        }
    }
}

/// [`BlobStore`] backed by any `object_store::ObjectStore` (S3/MinIO or `InMemory`).
pub struct ObjectStoreBlobStore {
    store: Arc<dyn ObjectStore>,
    bucket: String,
    prefix: Option<String>,
}

impl ObjectStoreBlobStore {
    /// Build an S3/MinIO-backed store from [`StorageConfig`].
    pub fn from_s3_config(cfg: &StorageConfig) -> TemporalResult<Self> {
        let mut builder = AmazonS3Builder::new()
            .with_bucket_name(&cfg.bucket)
            .with_region(&cfg.region)
            .with_allow_http(cfg.allow_http);

        if let Some(ref endpoint) = cfg.endpoint {
            builder = builder.with_endpoint(endpoint);
        }
        if let Some(ref key_id) = cfg.access_key_id {
            builder = builder.with_access_key_id(key_id);
        }
        if let Some(ref secret) = cfg.secret_access_key {
            builder = builder.with_secret_access_key(secret);
        }

        let s3 = builder
            .build()
            .map_err(|e| TemporalPipelineError::Config(format!("failed to initialize S3 store: {e}")))?;

        Ok(Self {
            store: Arc::new(s3),
            bucket: cfg.bucket.clone(),
            prefix: cfg.prefix.clone(),
        })
    }

    /// Build an in-memory store for fast, zero-infrastructure unit tests.
    pub fn in_memory(bucket: impl Into<String>) -> Self {
        Self {
            store: Arc::new(InMemory::new()),
            bucket: bucket.into(),
            prefix: None,
        }
    }

    /// Build an in-memory store with a key prefix.
    pub fn in_memory_with_prefix(bucket: impl Into<String>, prefix: impl Into<String>) -> Self {
        let p = prefix.into().trim_matches('/').to_string();
        Self {
            store: Arc::new(InMemory::new()),
            bucket: bucket.into(),
            prefix: (!p.is_empty()).then_some(p),
        }
    }

    fn full_path(&self, key: &str) -> TemporalResult<ObjectPath> {
        let clean = key.trim_start_matches('/');
        let combined = match &self.prefix {
            Some(prefix) if !clean.starts_with(&format!("{prefix}/")) && clean != prefix => {
                format!("{prefix}/{clean}")
            }
            _ => clean.to_string(),
        };
        ObjectPath::parse(&combined)
            .map_err(|e| TemporalPipelineError::InvalidInput(format!("invalid object path '{combined}': {e}")))
    }
}

#[async_trait]
impl BlobStore for ObjectStoreBlobStore {
    fn bucket(&self) -> &str {
        &self.bucket
    }

    fn object_ref(&self, key: &str) -> TemporalResult<ObjectRef> {
        Ok(ObjectRef::new(&self.bucket, self.full_path(key)?.as_ref()))
    }

    async fn put_bytes(&self, key: &str, data: Bytes) -> TemporalResult<ObjectRef> {
        let path = self.full_path(key)?;
        self.store
            .put(&path, PutPayload::from(data))
            .await
            .map_err(|e| TemporalPipelineError::Storage(format!("put '{key}' failed: {e}")))?;
        Ok(ObjectRef::new(&self.bucket, path.as_ref()))
    }

    async fn get_bytes(&self, key: &str) -> TemporalResult<Bytes> {
        let path = self.full_path(key)?;
        let result = self.store.get(&path).await.map_err(|e| match e {
            object_store::Error::NotFound { .. } => {
                TemporalPipelineError::ObjectNotFound(format!("s3://{}/{}", self.bucket, path))
            }
            other => TemporalPipelineError::Storage(format!("get '{key}' failed: {other}")),
        })?;
        result
            .bytes()
            .await
            .map_err(|e| TemporalPipelineError::Storage(format!("read body '{key}' failed: {e}")))
    }

    async fn get_bytes_optional(&self, key: &str) -> TemporalResult<Option<Bytes>> {
        match self.get_bytes(key).await {
            Ok(bytes) => Ok(Some(bytes)),
            Err(TemporalPipelineError::ObjectNotFound(_)) => Ok(None),
            Err(other) => Err(other),
        }
    }

    async fn exists(&self, key: &str) -> TemporalResult<bool> {
        let path = self.full_path(key)?;
        match self.store.head(&path).await {
            Ok(_) => Ok(true),
            Err(object_store::Error::NotFound { .. }) => Ok(false),
            Err(other) => Err(TemporalPipelineError::Storage(format!("head '{key}' failed: {other}"))),
        }
    }

    async fn delete(&self, key: &str) -> TemporalResult<()> {
        let path = self.full_path(key)?;
        match self.store.delete(&path).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(other) => Err(TemporalPipelineError::Storage(format!(
                "delete '{key}' failed: {other}"
            ))),
        }
    }

    async fn list_prefix(&self, prefix: &str) -> TemporalResult<Vec<(String, u64)>> {
        let path = self.full_path(prefix)?;
        let metas: Vec<object_store::ObjectMeta> = self
            .store
            .list(Some(&path))
            .try_collect()
            .await
            .map_err(|e| TemporalPipelineError::Storage(format!("list '{prefix}' failed: {e}")))?;
        Ok(metas.into_iter().map(|m| (m.location.to_string(), m.size)).collect())
    }
}

/// Content-addressed [`CacheBackend`] stored in S3/MinIO under `cache/v1/{key}`.
pub struct S3CacheBackend {
    store: Arc<dyn BlobStore>,
    namespace: String,
}

impl S3CacheBackend {
    /// Create a cache backend using `cache/v1` as its prefix.
    pub fn new(store: Arc<dyn BlobStore>) -> Self {
        Self {
            store,
            namespace: "cache/v1".to_string(),
        }
    }

    fn cache_key(&self, key: &str) -> String {
        let digest = blake3::hash(key.as_bytes()).to_hex();
        format!("{}/{digest}.zst", self.namespace)
    }
}

#[async_trait]
impl CacheBackend for S3CacheBackend {
    async fn get(&self, key: &str) -> Option<Vec<u8>> {
        let path = self.cache_key(key);
        let compressed = match self.store.get_bytes_optional(&path).await {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return None,
            Err(err) => {
                tracing::warn!(key = %path, error = %err, "S3 cache get failed; treating as miss");
                return None;
            }
        };
        match zstd::decode_all(compressed.as_ref()) {
            Ok(raw) => Some(raw),
            Err(err) => {
                tracing::warn!(key = %path, error = %err, "S3 cache decompress failed; treating as miss");
                None
            }
        }
    }

    async fn put(&self, key: &str, value: Vec<u8>, _ttl: Option<Duration>) {
        let path = self.cache_key(key);
        let compressed = match zstd::encode_all(value.as_slice(), 3) {
            Ok(bytes) => bytes,
            Err(err) => {
                tracing::warn!(key = %path, error = %err, "S3 cache compress failed; skipping put");
                return;
            }
        };
        if let Err(err) = self.store.put_bytes(&path, Bytes::from(compressed)).await {
            tracing::warn!(key = %path, error = %err, "S3 cache put failed");
        }
    }
}

/// Deterministic key helpers for Temporal workflow run artifacts.
pub mod keys {
    /// Directory prefix for a specific workflow execution run.
    pub fn run_prefix(workflow_id: &str, run_id: &str) -> String {
        format!("runs/{workflow_id}/{run_id}")
    }

    /// Snapshot key for a named stage inside a workflow run.
    pub fn stage_snapshot(workflow_id: &str, run_id: &str, stage: &str) -> String {
        format!("runs/{workflow_id}/{run_id}/{stage}.snap.zst")
    }

    /// Key for an offloaded embedded image blob.
    pub fn offloaded_image(workflow_id: &str, run_id: &str, index: usize) -> String {
        format!("runs/{workflow_id}/{run_id}/images/{index}.bin")
    }

    /// Key for the final serialized `ExtractionResult`.
    pub fn final_result(workflow_id: &str) -> String {
        format!("results/{workflow_id}/result.json")
    }

    /// Content-addressed cache key for an extraction result.
    pub fn result_cache(cache_key: &str) -> String {
        format!("cache/v1/{cache_key}.json.zst")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_format_s3_uri() {
        let parsed = ObjectRef::parse_s3_uri("s3://my-bucket/inputs/abc123.pdf").unwrap();
        assert_eq!(parsed.bucket, "my-bucket");
        assert_eq!(parsed.key, "inputs/abc123.pdf");
        assert_eq!(parsed.to_s3_uri(), "s3://my-bucket/inputs/abc123.pdf");
        assert!(ObjectRef::parse_s3_uri("http://example.com/a").is_err());
        assert!(ObjectRef::parse_s3_uri("s3://bucket-only").is_err());
    }

    #[tokio::test]
    async fn in_memory_store_round_trip_and_staging() {
        let store = Arc::new(ObjectStoreBlobStore::in_memory_with_prefix("xberg-test", "test-run"));
        let payload = Bytes::from_static(b"hello xberg temporal");
        let (obj_ref, hash) = store.stage_input_bytes(payload.clone()).await.unwrap();
        assert_eq!(obj_ref.bucket, "xberg-test");
        assert_eq!(obj_ref.key, format!("test-run/inputs/{hash}"));
        assert_eq!(store.get_bytes(&obj_ref.key).await.unwrap(), payload);

        // Staging identical bytes is idempotent.
        let (obj_ref2, hash2) = store.stage_input_bytes(payload).await.unwrap();
        assert_eq!(obj_ref2, obj_ref);
        assert_eq!(hash2, hash);
    }

    #[tokio::test]
    async fn s3_cache_backend_round_trip() {
        let store = Arc::new(ObjectStoreBlobStore::in_memory("xberg-test"));
        let cache = S3CacheBackend::new(store);
        assert_eq!(cache.get("k1").await, None);
        cache.put("k1", b"cached extraction json".to_vec(), None).await;
        assert_eq!(cache.get("k1").await, Some(b"cached extraction json".to_vec()));
    }
}
