use super::error::OcrError;
use super::preprocessing::ReadObservations;
use super::utils::compute_hash;
use crate::cache::cleanup_if_due;
use crate::cache::version::cache_version_tag;
use crate::core::config::OutputFormat;
use crate::core::extractor::cacheability;
use crate::telemetry::conventions;
use crate::types::internal::{InternalDocument, OcrWordBox};
use crate::types::{OcrExtractionResult, formats::RawOcrSourceFrame};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

/// Limits of the OCR result cache, the same as those of the extraction result cache.
const MAX_AGE_DAYS: f64 = 30.0;
const MAX_CACHE_SIZE_MB: f64 = 2000.0;
const MIN_FREE_SPACE_MB: f64 = 500.0;

/// On-disk envelope for a cached OCR result.
///
/// [`OcrExtractionResult::internal_document`] is `#[serde(skip)]`, so
/// serializing the result on its own silently drops the structured hOCR
/// document — the paragraph structure, bounding boxes and confidence scores that
/// the flattened `content` string does not carry. A cache hit would then return
/// strictly less than a cache miss for the same input, making extraction output
/// depend on cache state.
///
/// The envelope carries that field explicitly alongside the result so the
/// round-trip is lossless.
#[derive(Debug, Deserialize)]
struct CachedOcrResult {
    /// Everything `OcrExtractionResult`'s own `Serialize` impl preserves.
    result: OcrExtractionResult,
    /// The `#[serde(skip)]` structured document, carried out of band.
    #[serde(default)]
    internal_document: Option<InternalDocument>,
    #[serde(default)]
    raw_ocr_source_frame: Option<RawOcrSourceFrame>,
    #[serde(default)]
    read_receipt: Option<crate::ocr_receipt::OcrReadReceipt>,
    /// The document field of the same name, which its own `Serialize` impl skips.
    #[serde(default)]
    ocr_text_claimed_by_tables: bool,
    /// The document field of the same name, which its own `Serialize` impl skips.
    #[serde(default)]
    ocr_word_lines: Vec<Vec<OcrWordBox>>,
    /// Whether the read was stored by a build that marks a read whose table cells can hold a text that
    /// is not a word of their region. An entry without this is of a build that did not mark such a
    /// read, so its tables count as marked. ~keep
    #[serde(default)]
    table_text_marked: bool,
    /// Required, so that an entry written without it is read again instead of reused. ~keep
    observations: ReadObservations,
}

/// Borrowing counterpart of [`CachedOcrResult`] used on the write path.
///
/// Written with `rmp_serde::to_vec_named`, so both this and [`CachedOcrResult`]
/// encode as maps keyed by field name. Positional encoding cannot be used here:
/// `OcrExtractionResult` carries `skip_serializing_if`, so the write emits fewer
/// array elements than the read expects and every later field shifts by one.
#[derive(Debug, Serialize)]
struct CachedOcrResultRef<'a> {
    result: &'a OcrExtractionResult,
    internal_document: &'a Option<InternalDocument>,
    #[serde(skip_serializing_if = "Option::is_none")]
    raw_ocr_source_frame: Option<RawOcrSourceFrame>,
    #[serde(skip_serializing_if = "Option::is_none")]
    read_receipt: Option<crate::ocr_receipt::OcrReadReceipt>,
    ocr_text_claimed_by_tables: bool,
    ocr_word_lines: &'a [Vec<OcrWordBox>],
    table_text_marked: bool,
    observations: &'a ReadObservations,
}

impl CachedOcrResult {
    fn needs_fresh_rotation_evidence(&self) -> bool {
        use crate::ocr_receipt::OcrBackendRotation;
        match self.read_receipt {
            Some(receipt) => receipt.backend_rotation == OcrBackendRotation::Unrecorded,
            None => {
                self.result
                    .metadata
                    .get(crate::ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY)
                    .and_then(serde_json::Value::as_bool)
                    == Some(true)
            }
        }
    }

    fn needs_fresh_word_count_evidence(&self, backend: &str) -> bool {
        use crate::ocr_receipt::RetainedWordCount;
        use crate::types::metadata_keys::WORD_COUNT;

        backend == "tesseract"
            && !self
                .read_receipt
                .is_some_and(|receipt| matches!(receipt.retained_word_count, RetainedWordCount::Recorded(_)))
            && self
                .result
                .metadata
                .get(WORD_COUNT)
                .and_then(serde_json::Value::as_u64)
                .is_some()
    }

    /// Reattach the out-of-band structured document to the decoded result.
    fn into_result(self) -> OcrExtractionResult {
        let mut result = self.result;
        result.internal_document = self.internal_document;
        result.raw_ocr_source_frame = self.raw_ocr_source_frame;
        result.read_receipt = self.read_receipt;
        if !self.table_text_marked && !result.tables.is_empty() {
            result.metadata.insert(
                crate::ocr_metadata_keys::OCR_TABLE_TEXT_NOT_OF_REGION_METADATA_KEY.to_string(),
                serde_json::Value::Bool(true),
            );
        }
        if let Some(document) = result.internal_document.as_mut() {
            crate::rendering::table_math::drop_invalid_cached_internal_annotations(document);
            document.ocr_text_claimed_by_tables = self.ocr_text_claimed_by_tables;
            document.ocr_word_lines = self.ocr_word_lines;
        }
        result
    }
}

/// File-backed msgpack cache for OCR extraction results, keyed by image + config hash.
///
/// `ExtractionConfig::cache_namespace` and a non-zero `cache_ttl_secs` do not apply here: entries are
/// shared by every namespace and expire after 30 days. `use_cache: false` and a TTL of `0` turn this
/// cache off for the request.
#[cfg_attr(alef, alef(skip))]
#[derive(Clone)]
pub struct OcrCache {
    cache_dir: PathBuf,
}

impl OcrCache {
    pub(crate) fn new(cache_dir: Option<PathBuf>) -> Result<Self, OcrError> {
        let cache_dir = cache_dir.unwrap_or_else(|| crate::cache_dir::resolve_cache_dir("ocr"));

        Ok(Self { cache_dir })
    }

    fn get_cache_path(&self, cache_key: &str) -> PathBuf {
        self.cache_dir.join(format!("{}.msgpack", cache_key))
    }

    #[cfg(test)]
    pub(crate) fn get_cached_result(
        &self,
        image_hash: &str,
        backend: &str,
        config: &str,
        output_format: Option<&OutputFormat>,
    ) -> Result<Option<OcrExtractionResult>, OcrError> {
        let read = self.get_cached_read(image_hash, backend, config, output_format)?;
        Ok(read.map(|(result, _)| result))
    }

    pub(crate) fn get_cached_read(
        &self,
        image_hash: &str,
        backend: &str,
        config: &str,
        output_format: Option<&OutputFormat>,
    ) -> Result<Option<(OcrExtractionResult, ReadObservations)>, OcrError> {
        let cache_key = self.generate_cache_key(image_hash, backend, config, output_format);
        let cache_path = self.get_cache_path(&cache_key);

        let cached_bytes = match fs::read(&cache_path) {
            Ok(bytes) => bytes,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(
                        { conventions::OPERATION } = conventions::operations::CACHE_LOOKUP,
                        { conventions::CACHE_KEY } = cache_key.as_str(),
                        { conventions::OCR_BACKEND } = backend,
                        error = %e,
                        "Failed to read an OCR cache entry; re-running OCR"
                    );
                }
                Self::record_lookup(&cache_key, false);
                return Ok(None);
            }
        };

        match rmp_serde::from_slice::<CachedOcrResult>(&cached_bytes) {
            Ok(cached) if cached.needs_fresh_rotation_evidence() || cached.needs_fresh_word_count_evidence(backend) => {
                tracing::debug!(
                    cache_key = cache_key.as_str(),
                    "OCR cache entry lacks typed read evidence; re-running OCR"
                );
                Self::record_lookup(&cache_key, false);
                Ok(None)
            }
            Ok(mut cached) => {
                Self::record_lookup(&cache_key, true);
                let observations = std::mem::take(&mut cached.observations);
                Ok(Some((cached.into_result(), observations)))
            }
            Err(e) => {
                tracing::warn!(
                    { conventions::OPERATION } = conventions::operations::CACHE_LOOKUP,
                    { conventions::CACHE_KEY } = cache_key.as_str(),
                    { conventions::OCR_BACKEND } = backend,
                    error = %e,
                    "Discarding an undecodable OCR cache entry and re-running OCR"
                );
                if let Err(e) = fs::remove_file(&cache_path) {
                    tracing::debug!("Failed to remove the undecodable OCR cache entry: {}", e);
                }
                Self::record_lookup(&cache_key, false);
                Ok(None)
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn set_cached_result(
        &self,
        image_hash: &str,
        backend: &str,
        config: &str,
        output_format: Option<&OutputFormat>,
        result: &OcrExtractionResult,
    ) -> Result<(), OcrError> {
        let observations = ReadObservations::default();
        self.set_cached_read(image_hash, backend, config, output_format, result, &observations)
    }

    pub(crate) fn set_cached_read(
        &self,
        image_hash: &str,
        backend: &str,
        config: &str,
        output_format: Option<&OutputFormat>,
        result: &OcrExtractionResult,
        observations: &ReadObservations,
    ) -> Result<(), OcrError> {
        let cache_key = self.generate_cache_key(image_hash, backend, config, output_format);
        self.ensure_cache_dir(&cache_key)?;
        let serialized = Self::serialize_cached_result(result, observations, &cache_key)?;
        if !self.write_cache_file(&cache_key, &serialized)? {
            return Ok(());
        }

        tracing::debug!(
            { conventions::OPERATION } = conventions::operations::CACHE_WRITE,
            { conventions::CACHE_KEY } = cache_key.as_str(),
            { conventions::OCR_BACKEND } = backend,
            size_bytes = serialized.len(),
            "OCR cache write"
        );

        cleanup_if_due(&self.cache_dir, MAX_AGE_DAYS, MAX_CACHE_SIZE_MB, MIN_FREE_SPACE_MB);

        Ok(())
    }

    fn ensure_cache_dir(&self, cache_key: &str) -> Result<(), OcrError> {
        fs::create_dir_all(&self.cache_dir).map_err(|e| {
            tracing::warn!(
                { conventions::OPERATION } = conventions::operations::CACHE_WRITE,
                { conventions::CACHE_KEY } = cache_key,
                error = %e,
                "Failed to create the OCR cache directory; the result will not be cached"
            );
            OcrError::CacheError(format!("Failed to create cache directory: {}", e))
        })
    }

    fn serialize_cached_result(
        result: &OcrExtractionResult,
        observations: &ReadObservations,
        cache_key: &str,
    ) -> Result<Vec<u8>, OcrError> {
        let envelope = CachedOcrResultRef {
            result,
            internal_document: &result.internal_document,
            raw_ocr_source_frame: result.raw_ocr_source_frame,
            read_receipt: result.read_receipt,
            ocr_text_claimed_by_tables: result
                .internal_document
                .as_ref()
                .is_some_and(|document| document.ocr_text_claimed_by_tables),
            ocr_word_lines: result
                .internal_document
                .as_ref()
                .map_or(&[], |document| document.ocr_word_lines.as_slice()),
            table_text_marked: true,
            observations,
        };
        rmp_serde::to_vec_named(&envelope).map_err(|e| {
            tracing::warn!(
                { conventions::OPERATION } = conventions::operations::CACHE_WRITE,
                { conventions::CACHE_KEY } = cache_key,
                error = %e,
                "Failed to serialize the OCR result; it will not be cached"
            );
            OcrError::CacheError(format!("Failed to serialize result: {}", e))
        })
    }

    fn write_cache_file(&self, cache_key: &str, serialized: &[u8]) -> Result<bool, OcrError> {
        let cache_path = self.get_cache_path(cache_key);
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let temp_name = format!(
            "{}.tmp.{}.{:?}.{}",
            cache_key,
            std::process::id(),
            std::thread::current().id(),
            timestamp
        );
        let temp_path = self.cache_dir.join(temp_name);

        fs::write(&temp_path, serialized).map_err(|e| {
            tracing::warn!(
                { conventions::OPERATION } = conventions::operations::CACHE_WRITE,
                { conventions::CACHE_KEY } = cache_key,
                error = %e,
                "Failed to write the temporary OCR cache file; the result will not be cached"
            );
            OcrError::CacheError(format!("Failed to write temp cache file: {}", e))
        })?;

        if cacheability::ocr_stop_requested() {
            fs::remove_file(&temp_path).map_err(|error| {
                OcrError::CacheError(format!(
                    "Failed to remove temporary cache file after cancellation: {error}"
                ))
            })?;
            return Ok(false);
        }

        fs::rename(&temp_path, &cache_path).map_err(|e| {
            tracing::warn!(
                { conventions::OPERATION } = conventions::operations::CACHE_WRITE,
                { conventions::CACHE_KEY } = cache_key,
                error = %e,
                "Failed to publish the OCR cache entry; the result will not be cached"
            );
            if let Err(e) = fs::remove_file(&temp_path) {
                tracing::debug!("Failed to clean up the temporary OCR cache file: {}", e);
            }
            OcrError::CacheError(format!("Failed to rename cache file: {}", e))
        })?;
        Ok(true)
    }

    /// Emit OCR cache-lookup telemetry.
    fn record_lookup(cache_key: &str, hit: bool) {
        #[cfg(feature = "otel")]
        {
            let metrics = crate::telemetry::metrics::get_metrics();
            if hit {
                metrics.cache_hits.add(1, &[]);
            } else {
                metrics.cache_misses.add(1, &[]);
            }
        }

        tracing::debug!(
            { conventions::OPERATION } = conventions::operations::CACHE_LOOKUP,
            { conventions::CACHE_KEY } = cache_key,
            { conventions::CACHE_HIT } = hit,
            "OCR cache lookup"
        );
    }

    /// Stable tag for the requested output format, as it appears in the cache key.
    ///
    /// The format is not part of `TesseractConfig`, but it changes the result:
    /// it selects the renderer and therefore the `content` string and the
    /// `mime_type` of the OCR result. Leaving it out of the key serves a
    /// document cached as one format when another was requested.
    fn output_format_tag(output_format: Option<&OutputFormat>) -> String {
        match output_format {
            Some(format) => format!("{:?}", format),
            None => "none".to_string(),
        }
    }

    fn generate_cache_key(
        &self,
        image_hash: &str,
        backend: &str,
        config: &str,
        output_format: Option<&OutputFormat>,
    ) -> String {
        let cache_string = format!(
            "cache_version={}&image_hash={}&ocr_backend={}&ocr_config={}&output_format={}",
            cache_version_tag(),
            image_hash,
            backend,
            config,
            Self::output_format_tag(output_format),
        );

        compute_hash(&cache_string)
    }

    pub(crate) fn clear(&self) -> Result<(), OcrError> {
        if !self.cache_dir.exists() {
            return Ok(());
        }

        let entries = fs::read_dir(&self.cache_dir)
            .map_err(|e| OcrError::CacheError(format!("Failed to read cache directory: {}", e)))?;

        for entry in entries.flatten() {
            if let Some(ext) = entry.path().extension()
                && ext == "msgpack"
            {
                let _ = fs::remove_file(entry.path());
            }
        }

        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn get_stats(&self) -> Result<OcrCacheStats, OcrError> {
        if !self.cache_dir.exists() {
            return Ok(OcrCacheStats::default());
        }

        let entries = fs::read_dir(&self.cache_dir)
            .map_err(|e| OcrError::CacheError(format!("Failed to read cache directory: {}", e)))?;

        let mut total_files = 0;
        let mut total_size_bytes = 0u64;

        for entry in entries.flatten() {
            if let Some(ext) = entry.path().extension()
                && ext == "msgpack"
            {
                total_files += 1;
                if let Ok(metadata) = entry.metadata() {
                    total_size_bytes += metadata.len();
                }
            }
        }

        Ok(OcrCacheStats {
            total_files,
            total_size_mb: total_size_bytes as f64 / 1024.0 / 1024.0,
        })
    }
}

/// Statistics about the current state of the OCR result cache.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default)]
pub struct OcrCacheStats {
    /// Number of msgpack cache files on disk.
    pub total_files: usize,
    /// Total size of all cache files in megabytes.
    pub total_size_mb: f64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn test_cache_get_set() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        let result = OcrExtractionResult {
            content: "Test OCR result".to_string(),
            mime_type: "text/plain".to_string(),
            metadata: HashMap::new(),
            tables: Vec::new(),
            ..Default::default()
        };

        cache
            .set_cached_result("abc123", "tesseract", "eng", None, &result)
            .unwrap();

        let cached = cache.get_cached_result("abc123", "tesseract", "eng", None).unwrap();

        assert!(cached.is_some());
        assert_eq!(cached.unwrap().content, "Test OCR result");
    }

    #[test]
    fn an_entry_that_cannot_be_read_is_a_miss() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();
        let key = cache.generate_cache_key("abc123", "tesseract", "eng", None);
        // A directory in the place of the entry fails the read for every user, root included.
        fs::create_dir_all(cache.get_cache_path(&key)).unwrap();

        let cached = cache.get_cached_result("abc123", "tesseract", "eng", None);

        assert!(matches!(cached, Ok(None)), "{cached:?}");
    }

    fn write_aged(path: &std::path::Path, age_secs: u64) {
        fs::write(path, b"data").unwrap();
        let modified = std::time::SystemTime::now() - std::time::Duration::from_secs(age_secs);
        filetime::set_file_mtime(path, filetime::FileTime::from_system_time(modified)).unwrap();
    }

    #[test]
    fn a_write_should_remove_expired_entries_and_abandoned_temp_files() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();
        let expired = temp_dir.path().join("expired.msgpack");
        let old_temp = temp_dir.path().join("key.tmp.1.ThreadId(1).2");
        let fresh_temp = temp_dir.path().join("key.tmp.1.ThreadId(1).3");
        write_aged(&expired, 31 * 86400);
        write_aged(&old_temp, 7200);
        write_aged(&fresh_temp, 0);

        cache
            .set_cached_result("page", "tesseract", "eng", None, &Default::default())
            .unwrap();

        // The cleanup runs on its own thread.
        let deadline = web_time::Instant::now() + std::time::Duration::from_secs(10);
        while (expired.exists() || old_temp.exists()) && web_time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!expired.exists());
        assert!(!old_temp.exists());
        assert!(fresh_temp.exists());
        assert!(
            cache
                .get_cached_result("page", "tesseract", "eng", None)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn a_write_within_the_cleanup_interval_should_not_start_another_scan() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();
        let marker = temp_dir.path().join(".last_cleanup");
        write_aged(&marker, 100);
        let marked_at = fs::metadata(&marker).unwrap().modified().unwrap();
        let expired = temp_dir.path().join("expired.msgpack");
        write_aged(&expired, 31 * 86400);

        cache
            .set_cached_result("page", "tesseract", "eng", None, &Default::default())
            .unwrap();

        // A scan touches the marker on the writer's thread before it starts.
        assert_eq!(fs::metadata(&marker).unwrap().modified().unwrap(), marked_at);
        assert!(expired.exists());
    }

    #[test]
    fn test_cache_miss() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        let cached = cache
            .get_cached_result("nonexistent", "tesseract", "eng", None)
            .unwrap();

        assert!(cached.is_none());
    }

    #[test]
    fn test_cache_clear() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        let result = OcrExtractionResult {
            content: "Test".to_string(),
            mime_type: "text/plain".to_string(),
            metadata: HashMap::new(),
            tables: Vec::new(),
            ..Default::default()
        };

        cache
            .set_cached_result("test", "tesseract", "eng", None, &result)
            .unwrap();

        cache.clear().unwrap();

        let cached = cache.get_cached_result("test", "tesseract", "eng", None).unwrap();
        assert!(cached.is_none());
    }

    #[test]
    fn test_cache_stats() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        let stats = cache.get_stats().unwrap();
        assert_eq!(stats.total_files, 0);

        let result = OcrExtractionResult {
            content: "Test".to_string(),
            mime_type: "text/plain".to_string(),
            metadata: HashMap::new(),
            tables: Vec::new(),
            ..Default::default()
        };

        cache
            .set_cached_result("test", "tesseract", "eng", None, &result)
            .unwrap();

        let stats = cache.get_stats().unwrap();
        assert_eq!(stats.total_files, 1);
        assert!(stats.total_size_mb > 0.0);
    }

    #[test]
    fn test_cache_key_generation_deterministic() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        let key1 = cache.generate_cache_key("abc123", "tesseract", "eng", None);
        let key2 = cache.generate_cache_key("abc123", "tesseract", "eng", None);

        assert_eq!(key1, key2);
        assert_eq!(key1.len(), 32);
    }

    #[test]
    fn test_cache_key_generation_different_inputs() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        let key1 = cache.generate_cache_key("abc123", "tesseract", "eng", None);
        let key2 = cache.generate_cache_key("def456", "tesseract", "eng", None);
        let key3 = cache.generate_cache_key("abc123", "paddleocr", "eng", None);
        let key4 = cache.generate_cache_key("abc123", "tesseract", "fra", None);

        assert_ne!(key1, key2);
        assert_ne!(key1, key3);
        assert_ne!(key1, key4);
    }

    #[test]
    fn test_cache_multiple_entries() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        let result1 = OcrExtractionResult {
            content: "First".to_string(),
            mime_type: "text/plain".to_string(),
            metadata: HashMap::new(),
            tables: Vec::new(),
            ..Default::default()
        };

        let result2 = OcrExtractionResult {
            content: "Second".to_string(),
            mime_type: "text/plain".to_string(),
            metadata: HashMap::new(),
            tables: Vec::new(),
            ..Default::default()
        };

        cache
            .set_cached_result("hash1", "tesseract", "eng", None, &result1)
            .unwrap();
        cache
            .set_cached_result("hash2", "tesseract", "eng", None, &result2)
            .unwrap();

        let stats = cache.get_stats().unwrap();
        assert_eq!(stats.total_files, 2);

        let retrieved1 = cache.get_cached_result("hash1", "tesseract", "eng", None).unwrap();
        let retrieved2 = cache.get_cached_result("hash2", "tesseract", "eng", None).unwrap();

        assert_eq!(retrieved1.unwrap().content, "First");
        assert_eq!(retrieved2.unwrap().content, "Second");
    }

    #[test]
    fn test_cache_overwrite() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        let result1 = OcrExtractionResult {
            content: "Original".to_string(),
            mime_type: "text/plain".to_string(),
            metadata: HashMap::new(),
            tables: Vec::new(),
            ..Default::default()
        };

        let result2 = OcrExtractionResult {
            content: "Updated".to_string(),
            mime_type: "text/plain".to_string(),
            metadata: HashMap::new(),
            tables: Vec::new(),
            ..Default::default()
        };

        cache
            .set_cached_result("test", "tesseract", "eng", None, &result1)
            .unwrap();
        cache
            .set_cached_result("test", "tesseract", "eng", None, &result2)
            .unwrap();

        let retrieved = cache.get_cached_result("test", "tesseract", "eng", None).unwrap();
        assert_eq!(retrieved.unwrap().content, "Updated");

        let stats = cache.get_stats().unwrap();
        assert_eq!(stats.total_files, 1);
    }

    #[test]
    fn test_cache_with_tables() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        use crate::types::OcrTable;

        let table = OcrTable {
            cells: vec![vec!["A".to_string(), "B".to_string()]],
            markdown: "| A | B |".to_string(),
            page_number: 0,
            bounding_box: None,
        };

        let result = OcrExtractionResult {
            content: "Content with table".to_string(),
            mime_type: "text/markdown".to_string(),
            metadata: HashMap::new(),
            tables: vec![table],
            ..Default::default()
        };

        cache
            .set_cached_result("test", "tesseract", "eng", None, &result)
            .unwrap();

        let retrieved = cache
            .get_cached_result("test", "tesseract", "eng", None)
            .unwrap()
            .unwrap();
        assert_eq!(retrieved.tables.len(), 1);
        assert_eq!(retrieved.tables[0].cells[0][0], "A");
    }

    #[test]
    fn test_cache_with_metadata() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        let mut metadata = HashMap::new();
        metadata.insert("language".to_string(), serde_json::Value::String("eng".to_string()));
        metadata.insert("confidence".to_string(), serde_json::Value::String("95.5".to_string()));

        let result = OcrExtractionResult {
            content: "Content".to_string(),
            mime_type: "text/plain".to_string(),
            metadata,
            tables: Vec::new(),
            ..Default::default()
        };

        cache
            .set_cached_result("test", "tesseract", "eng", None, &result)
            .unwrap();

        let retrieved = cache
            .get_cached_result("test", "tesseract", "eng", None)
            .unwrap()
            .unwrap();
        assert_eq!(
            retrieved.metadata.get("language").unwrap(),
            &serde_json::Value::String("eng".to_string())
        );
        assert_eq!(
            retrieved.metadata.get("confidence").unwrap(),
            &serde_json::Value::String("95.5".to_string())
        );
    }

    #[test]
    fn test_cache_clear_selective() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        let result = OcrExtractionResult {
            content: "Test".to_string(),
            mime_type: "text/plain".to_string(),
            metadata: HashMap::new(),
            tables: Vec::new(),
            ..Default::default()
        };

        cache
            .set_cached_result("test1", "tesseract", "eng", None, &result)
            .unwrap();
        cache
            .set_cached_result("test2", "tesseract", "eng", None, &result)
            .unwrap();

        fs::write(temp_dir.path().join("other.txt"), "not a msgpack file").unwrap();

        cache.clear().unwrap();

        assert!(
            cache
                .get_cached_result("test1", "tesseract", "eng", None)
                .unwrap()
                .is_none()
        );
        assert!(
            cache
                .get_cached_result("test2", "tesseract", "eng", None)
                .unwrap()
                .is_none()
        );

        assert!(temp_dir.path().join("other.txt").exists());
    }

    #[test]
    fn test_new_does_not_create_cache_dir_when_caching_unused() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache_dir = temp_dir.path().join("ocr-cache-disabled");

        let _cache = OcrCache::new(Some(cache_dir.clone())).unwrap();

        assert!(
            !cache_dir.exists(),
            "OcrCache::new must not create the cache directory eagerly"
        );
    }

    #[test]
    fn test_set_cached_result_creates_cache_dir_lazily() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache_dir = temp_dir.path().join("ocr-cache-enabled");
        let cache = OcrCache::new(Some(cache_dir.clone())).unwrap();

        assert!(!cache_dir.exists(), "cache dir must not exist before the first write");

        let result = OcrExtractionResult {
            content: "Lazy dir creation".to_string(),
            mime_type: "text/plain".to_string(),
            metadata: HashMap::new(),
            tables: Vec::new(),
            ..Default::default()
        };

        cache
            .set_cached_result("lazy", "tesseract", "eng", None, &result)
            .unwrap();

        assert!(cache_dir.exists(), "cache dir must be created on first cached write");

        let retrieved = cache.get_cached_result("lazy", "tesseract", "eng", None).unwrap();
        assert_eq!(retrieved.unwrap().content, "Lazy dir creation");
    }

    #[test]
    fn test_cache_stats_nonexistent_dir() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache_path = temp_dir.path().join("nonexistent");
        let cache = OcrCache { cache_dir: cache_path };

        let stats = cache.get_stats().unwrap();
        assert_eq!(stats.total_files, 0);
        assert_eq!(stats.total_size_mb, 0.0);
    }

    #[test]
    fn test_cache_clear_nonexistent_dir() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache_path = temp_dir.path().join("nonexistent");
        let cache = OcrCache { cache_dir: cache_path };

        assert!(cache.clear().is_ok());
    }

    #[test]
    fn test_cache_get_path() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        let path = cache.get_cache_path("abc123");

        assert!(path.to_string_lossy().contains("abc123.msgpack"));
        assert_eq!(path.parent().unwrap(), temp_dir.path());
    }

    #[test]
    fn test_cache_stats_default() {
        let stats = OcrCacheStats::default();
        assert_eq!(stats.total_files, 0);
        assert_eq!(stats.total_size_mb, 0.0);
    }

    #[test]
    fn test_cache_empty_content() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        let result = OcrExtractionResult {
            content: String::new(),
            mime_type: "text/plain".to_string(),
            metadata: HashMap::new(),
            tables: Vec::new(),
            ..Default::default()
        };

        cache
            .set_cached_result("empty", "tesseract", "eng", None, &result)
            .unwrap();

        let retrieved = cache.get_cached_result("empty", "tesseract", "eng", None).unwrap();
        assert_eq!(retrieved.unwrap().content, "");
    }

    /// An OCR result carrying a structured hOCR document.
    fn result_with_internal_document() -> OcrExtractionResult {
        OcrExtractionResult {
            content: "Flattened text".to_string(),
            mime_type: "text/plain".to_string(),
            metadata: HashMap::new(),
            tables: Vec::new(),
            ocr_elements: None,
            raw_ocr_source_frame: None,
            retained_hocr_read: None,
            read_receipt: None,
            internal_document: Some(InternalDocument {
                source_format: "hocr".to_string(),
                mime_type: "text/plain".to_string(),
                ..Default::default()
            }),
        }
    }

    // ---------------------------------------------------------------------
    // #205 — `output_format` is missing from the OCR cache key.
    // ---------------------------------------------------------------------

    #[test]
    fn cache_key_should_differ_when_only_the_output_format_differs() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        let plain = cache.generate_cache_key("abc123", "tesseract", "eng", Some(&OutputFormat::Plain));
        let markdown = cache.generate_cache_key("abc123", "tesseract", "eng", Some(&OutputFormat::Markdown));
        let unspecified = cache.generate_cache_key("abc123", "tesseract", "eng", None);

        assert_ne!(plain, markdown, "Plain and Markdown must not share a cache key");
        assert_ne!(plain, unspecified, "an unspecified format must not alias Plain");
        assert_ne!(markdown, unspecified, "an unspecified format must not alias Markdown");
        assert_eq!(plain.len(), 32);
        assert_eq!(markdown.len(), 32);
    }

    #[test]
    fn cache_key_should_be_identical_for_identical_inputs_including_the_output_format() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        assert_eq!(
            cache.generate_cache_key("abc123", "tesseract", "eng", Some(&OutputFormat::Markdown)),
            cache.generate_cache_key("abc123", "tesseract", "eng", Some(&OutputFormat::Markdown)),
        );
        assert_eq!(
            cache.generate_cache_key("abc123", "tesseract", "eng", None),
            cache.generate_cache_key("abc123", "tesseract", "eng", None),
        );
    }

    #[test]
    fn a_markdown_request_should_not_be_served_the_plain_cached_result() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        let plain_result = OcrExtractionResult {
            content: "Heading\nbody".to_string(),
            mime_type: "text/plain".to_string(),
            metadata: HashMap::new(),
            tables: Vec::new(),
            ..Default::default()
        };

        cache
            .set_cached_result("img", "tesseract", "eng", Some(&OutputFormat::Plain), &plain_result)
            .unwrap();

        assert_eq!(
            cache
                .get_cached_result("img", "tesseract", "eng", Some(&OutputFormat::Markdown))
                .unwrap()
                .map(|r| r.content),
            None,
            "the Plain entry must not satisfy a Markdown request"
        );
        assert_eq!(
            cache
                .get_cached_result("img", "tesseract", "eng", Some(&OutputFormat::Plain))
                .unwrap()
                .map(|r| r.content),
            Some("Heading\nbody".to_string()),
            "the Plain entry must still satisfy a Plain request"
        );
    }

    // ---------------------------------------------------------------------
    // #174 / #207 — the OCR cache discards the structured document, so a
    // cache hit returns less than a cache miss for the same input.
    // ---------------------------------------------------------------------

    #[test]
    fn cached_document_drops_cell_annotations_that_do_not_fit_their_table() {
        use crate::rendering::table_math::test_support::superscript_table;

        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();
        let mut written = result_with_internal_document();
        let document = written.internal_document.as_mut().unwrap();
        document.tables = vec![superscript_table(1), superscript_table(0)];
        document.prebuilt_pages = Some(vec![crate::types::PageContent {
            page_number: 1,
            content: String::new(),
            tables: document.tables.iter().cloned().map(std::sync::Arc::new).collect(),
            image_indices: Vec::new(),
            image_preprocessing: None,
            hierarchy: None,
            is_blank: None,
            layout_regions: Vec::new(),
            speaker_notes: None,
            section_name: None,
            sheet_name: None,
            ocr_confidence: None,
            native_content: None,
            geometry: None,
            viewports: Vec::new(),
        }]);
        cache
            .set_cached_result("img", "tesseract", "eng", None, &written)
            .unwrap();

        let cached = cache
            .get_cached_result("img", "tesseract", "eng", None)
            .unwrap()
            .expect("the written entry reads back");

        let document = cached.internal_document.expect("the structured document is cached");
        let tables = document.tables;
        assert_eq!(tables[0].cell_annotations, Vec::new());
        assert_eq!(tables[1].cell_annotations, superscript_table(0).cell_annotations);
        let page_tables = &document.prebuilt_pages.expect("the page is cached")[0].tables;
        assert_eq!(page_tables[0].cell_annotations, Vec::new());
        assert_eq!(page_tables[1].cell_annotations, superscript_table(0).cell_annotations);
    }

    #[test]
    fn cached_result_should_preserve_the_internal_document() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        let original = result_with_internal_document();
        cache
            .set_cached_result("img", "tesseract", "eng", None, &original)
            .unwrap();

        let cached = cache
            .get_cached_result("img", "tesseract", "eng", None)
            .unwrap()
            .expect("the entry must be a hit");

        let document = cached
            .internal_document
            .expect("the structured document must survive the cache round-trip");
        assert_eq!(document.source_format, "hocr");
        assert_eq!(document.mime_type, "text/plain");
    }

    #[test]
    fn cached_result_should_preserve_that_tables_claimed_the_page_text() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();
        let mut original = result_with_internal_document();
        if let Some(document) = original.internal_document.as_mut() {
            document.ocr_text_claimed_by_tables = true;
        }
        cache
            .set_cached_result("img", "tesseract", "eng", None, &original)
            .unwrap();

        let cached = cache
            .get_cached_result("img", "tesseract", "eng", None)
            .unwrap()
            .expect("the entry must be a hit");

        assert!(
            cached
                .internal_document
                .is_some_and(|document| document.ocr_text_claimed_by_tables),
            "a cache hit must not let the PDF route refill a page its tables emptied"
        );
    }

    #[test]
    fn cached_result_should_preserve_the_word_boxes_of_each_hocr_line() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();
        let lines = vec![vec![OcrWordBox {
            text: "Header".into(),
            bounds: [0.1, 0.05, 0.3, 0.08],
        }]];
        let mut original = result_with_internal_document();
        if let Some(document) = original.internal_document.as_mut() {
            document.ocr_word_lines = lines.clone();
        }
        cache
            .set_cached_result("img", "tesseract", "eng", None, &original)
            .unwrap();

        let cached = cache
            .get_cached_result("img", "tesseract", "eng", None)
            .unwrap()
            .expect("the entry must be a hit");

        assert_eq!(
            cached.internal_document.map(|document| document.ocr_word_lines),
            Some(lines),
            "a cache hit must let the PDF route find the OCR rows that read the text layer again"
        );
    }

    #[test]
    fn cache_hit_should_equal_cache_miss_for_the_same_input() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        // The value a cache miss would produce.
        let mut fresh = result_with_internal_document();
        fresh.raw_ocr_source_frame = Some(RawOcrSourceFrame { dimensions: (300, 400) });
        let receipt = crate::ocr_receipt::OcrReadReceipt {
            processed_size: Some((300, 400)),
            psm: Some(11),
            backend_rotation: crate::ocr_receipt::OcrBackendRotation::Clockwise90,
            retained_word_count: crate::ocr_receipt::RetainedWordCount::Recorded(Some(3)),
        };
        fresh.read_receipt = Some(receipt);
        assert!(serde_json::to_value(&fresh).unwrap().get("read_receipt").is_none());
        assert!(
            serde_json::to_value(&fresh)
                .unwrap()
                .get("raw_ocr_source_frame")
                .is_none()
        );
        cache
            .set_cached_result("img", "tesseract", "eng", None, &fresh)
            .unwrap();

        let hit = cache
            .get_cached_result("img", "tesseract", "eng", None)
            .unwrap()
            .expect("the entry must be a hit");

        assert_eq!(hit.raw_ocr_source_frame.unwrap().dimensions, (300, 400));
        assert_eq!(hit.read_receipt, Some(receipt));
        assert_eq!(hit.content, fresh.content);
        assert_eq!(hit.mime_type, fresh.mime_type);
        assert_eq!(hit.tables.len(), fresh.tables.len());
        assert_eq!(
            hit.internal_document.is_some(),
            fresh.internal_document.is_some(),
            "a cache hit must not be structurally poorer than a cache miss"
        );
    }

    #[test]
    fn a_result_without_an_internal_document_should_round_trip_as_none() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        let result = OcrExtractionResult {
            content: "no structure".to_string(),
            mime_type: "text/plain".to_string(),
            metadata: HashMap::new(),
            tables: Vec::new(),
            ..Default::default()
        };
        cache
            .set_cached_result("img", "tesseract", "eng", None, &result)
            .unwrap();

        let cached = cache
            .get_cached_result("img", "tesseract", "eng", None)
            .unwrap()
            .expect("the entry must be a hit");
        assert_eq!(cached.content, "no structure");
        assert!(cached.internal_document.is_none());
        assert!(cached.read_receipt.is_none());
    }

    #[test]
    fn a_stored_read_of_a_build_without_the_table_text_mark_counts_as_marked() {
        #[derive(Serialize)]
        struct EntryBeforeTheMark<'a> {
            result: &'a OcrExtractionResult,
            observations: ReadObservations,
        }

        let key = crate::ocr_metadata_keys::OCR_TABLE_TEXT_NOT_OF_REGION_METADATA_KEY;
        let mut result = result_with_internal_document();
        result.tables.push(crate::types::OcrTable {
            cells: vec![vec!["Ada".to_string(), "3".to_string()]],
            markdown: String::new(),
            page_number: 1,
            bounding_box: None,
        });

        // An entry of a build that did not mark such a read: nothing says that its cells are words of
        // their regions, so its tables record no words.
        let bytes = rmp_serde::to_vec_named(&EntryBeforeTheMark {
            result: &result,
            observations: ReadObservations::default(),
        })
        .unwrap();
        let old = rmp_serde::from_slice::<CachedOcrResult>(&bytes).expect("the old shape still decodes");
        assert_eq!(old.into_result().metadata.get(key), Some(&true.into()));

        // An entry of this build carries what the read said: no mark here, and the mark when it was set.
        let stored = |result: &OcrExtractionResult| {
            let bytes = OcrCache::serialize_cached_result(result, &ReadObservations::default(), "key").unwrap();
            rmp_serde::from_slice::<CachedOcrResult>(&bytes).unwrap().into_result()
        };
        assert!(!stored(&result).metadata.contains_key(key));
        result.metadata.insert(key.to_string(), true.into());
        assert_eq!(stored(&result).metadata.get(key), Some(&true.into()));
    }

    #[test]
    fn an_old_rotated_receipt_decodes_but_requires_a_fresh_read() {
        #[derive(Serialize)]
        struct OldReceipt {
            processed_size: Option<(u32, u32)>,
            psm: Option<i32>,
        }

        #[derive(Serialize)]
        struct OldCacheEntry<'a> {
            result: &'a OcrExtractionResult,
            read_receipt: Option<OldReceipt>,
            observations: ReadObservations,
        }

        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();
        let mut result = result_with_internal_document();
        result.metadata.insert(
            crate::ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY.to_owned(),
            true.into(),
        );
        result.metadata.insert(
            crate::ocr_metadata_keys::OCR_ORIENTATION_DEGREES_METADATA_KEY.to_owned(),
            270.into(),
        );
        crate::ocr_receipt::set_processed_size(&mut result.metadata, 200, 100);
        let key = cache.generate_cache_key("img", "tesseract", "eng", None);

        for read_receipt in [
            None,
            Some(OldReceipt {
                processed_size: Some((200, 100)),
                psm: Some(11),
            }),
        ] {
            let has_receipt = read_receipt.is_some();
            let bytes = rmp_serde::to_vec_named(&OldCacheEntry {
                result: &result,
                read_receipt,
                observations: ReadObservations::default(),
            })
            .unwrap();
            let decoded =
                rmp_serde::from_slice::<CachedOcrResult>(&bytes).expect("old named cache shape still decodes");
            assert_eq!(
                decoded.read_receipt.map(|receipt| receipt.backend_rotation),
                has_receipt.then_some(crate::ocr_receipt::OcrBackendRotation::Unrecorded),
            );
            fs::write(cache.get_cache_path(&key), bytes).unwrap();
            assert!(
                cache
                    .get_cached_result("img", "tesseract", "eng", None)
                    .unwrap()
                    .is_none()
            );
            assert!(
                cache.get_cache_path(&key).exists(),
                "old entries are stale, not corrupt"
            );
        }
    }

    #[test]
    fn an_old_native_word_count_requires_a_fresh_read() {
        use crate::ocr_receipt::{OcrBackendRotation, RetainedWordCount};
        use crate::types::metadata_keys::WORD_COUNT;

        #[derive(Serialize)]
        struct OldReceipt {
            processed_size: Option<(u32, u32)>,
            psm: Option<i32>,
            backend_rotation: OcrBackendRotation,
        }

        #[derive(Serialize)]
        struct OldCacheEntry<'a> {
            result: &'a OcrExtractionResult,
            read_receipt: OldReceipt,
            observations: ReadObservations,
        }

        let directory = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(directory.path().to_path_buf())).unwrap();
        let key = cache.generate_cache_key("img", "tesseract", "eng", None);
        let mut result = result_with_internal_document();
        for count in [None, Some(4_u32)] {
            if let Some(count) = count {
                result.metadata.insert(WORD_COUNT.to_owned(), count.into());
            }
            let bytes = rmp_serde::to_vec_named(&OldCacheEntry {
                result: &result,
                read_receipt: OldReceipt {
                    processed_size: Some((200, 100)),
                    psm: Some(11),
                    backend_rotation: OcrBackendRotation::Unturned,
                },
                observations: ReadObservations::default(),
            })
            .unwrap();
            let decoded = rmp_serde::from_slice::<CachedOcrResult>(&bytes).unwrap();
            assert_eq!(
                decoded.read_receipt.unwrap().retained_word_count,
                RetainedWordCount::Unrecorded
            );
            fs::write(cache.get_cache_path(&key), bytes).unwrap();
            assert_eq!(
                cache
                    .get_cached_result("img", "tesseract", "eng", None)
                    .unwrap()
                    .is_none(),
                count.is_some()
            );
            assert!(cache.get_cache_path(&key).exists(), "an old entry still decodes");
        }
    }

    #[test]
    fn a_legacy_bare_result_entry_should_be_discarded_instead_of_returned() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        let legacy = OcrExtractionResult {
            content: "written by an older build".to_string(),
            mime_type: "text/plain".to_string(),
            metadata: HashMap::new(),
            tables: Vec::new(),
            ..Default::default()
        };

        // Old on-disk shape: the bare result, without the envelope.
        let cache_key = cache.generate_cache_key("img", "tesseract", "eng", None);
        fs::create_dir_all(temp_dir.path()).unwrap();
        fs::write(cache.get_cache_path(&cache_key), rmp_serde::to_vec(&legacy).unwrap()).unwrap();

        assert!(
            cache
                .get_cached_result("img", "tesseract", "eng", None)
                .unwrap()
                .is_none(),
            "an entry in the pre-envelope format must be discarded, not misread"
        );
        assert!(
            !cache.get_cache_path(&cache_key).exists(),
            "the undecodable entry must be removed"
        );
    }

    #[test]
    fn cache_key_should_be_scoped_to_the_build_version() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        let key = cache.generate_cache_key("abc123", "tesseract", "eng", None);
        let unversioned = compute_hash("image_hash=abc123&ocr_backend=tesseract&ocr_config=eng");

        assert_ne!(
            key, unversioned,
            "the OCR cache key must be scoped to the build version tag"
        );
    }

    #[test]
    fn test_cache_large_content() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        let large_content = "x".repeat(10_000);

        let result = OcrExtractionResult {
            content: large_content.clone(),
            mime_type: "text/plain".to_string(),
            metadata: HashMap::new(),
            tables: Vec::new(),
            ..Default::default()
        };

        cache
            .set_cached_result("large", "tesseract", "eng", None, &result)
            .unwrap();

        let retrieved = cache.get_cached_result("large", "tesseract", "eng", None).unwrap();
        assert_eq!(retrieved.unwrap().content.len(), 10_000);
    }
}
