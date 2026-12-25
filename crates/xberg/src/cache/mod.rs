//! Generic cache implementation with lock poisoning recovery.
//!
//! This module provides a thread-safe caching system with automatic cleanup,
//! processing locks, and validation capabilities.

mod cleanup;
mod core;
mod namespace;
mod utilities;
pub(crate) mod version;

#[cfg(feature = "ocr")]
pub(crate) use cleanup::cleanup_if_due;
pub use cleanup::{clear_cache_directory, get_cache_metadata};
pub use core::{CacheStats, GenericCache};
pub(crate) use namespace::validate_namespace;
pub use version::cache_version_tag;

/// Resolve the xberg cache base directory, the parent of every per-module cache.
///
/// Resolution order: `XBERG_CACHE_DIR`, the platform cache directory
/// (`~/Library/Caches/xberg` on macOS, `$XDG_CACHE_HOME/xberg` or `~/.cache/xberg`
/// on Linux, `%LOCALAPPDATA%/xberg` on Windows), then `~/.cache/xberg`.
///
/// Exposed so the CLI's `cache warm` and every in-process reader agree on one root.
#[cfg_attr(alef, alef(skip))]
pub fn resolve_cache_base_dir() -> std::path::PathBuf {
    crate::cache_dir::resolve_cache_base()
}

#[cfg(feature = "ocr")]
pub(crate) use utilities::blake3_hash_bytes;
pub(crate) use utilities::blake3_hash_file;
#[cfg(feature = "ocr")]
pub(crate) use utilities::blake3_hash_opened;
#[cfg(feature = "ocr")]
pub(crate) use utilities::blake3_hash_rgb8;
#[cfg(feature = "ocr")]
pub(crate) use utilities::open_regular_file;
#[cfg(all(test, feature = "ocr"))]
pub(crate) use utilities::unreadable_for_tests;
#[cfg(test)]
pub(crate) use utilities::{fast_hash, generate_cache_key, validate_cache_key};

#[cfg(test)]
mod tests {
    use super::*;
    use cleanup::{cleanup_cache, smart_cleanup_cache};
    use std::fs::File;
    use std::sync::Arc;
    use tempfile::tempdir;

    #[test]
    fn test_generate_cache_key_empty() {
        let result = generate_cache_key(&[]);
        assert_eq!(result, "empty");
    }

    #[test]
    fn test_generate_cache_key_consistent() {
        let parts = vec![
            ("key1".to_string(), "value1".to_string()),
            ("key2".to_string(), "value2".to_string()),
        ];
        let key1 = generate_cache_key(&parts);
        let key2 = generate_cache_key(&parts);
        assert_eq!(key1, key2);
        assert_eq!(key1.len(), 32);
    }

    #[test]
    fn test_validate_cache_key() {
        assert!(validate_cache_key("0123456789abcdef0123456789abcdef"));
        assert!(!validate_cache_key("invalid_key"));
        assert!(!validate_cache_key("0123456789abcdef"));
        assert!(!validate_cache_key("0123456789abcdef0123456789abcdef0"));
    }

    #[test]
    fn test_fast_hash() {
        let data1 = b"test data";
        let data2 = b"test data";
        let data3 = b"different data";

        assert_eq!(fast_hash(data1), fast_hash(data2));
        assert_ne!(fast_hash(data1), fast_hash(data3));
    }

    #[test]
    fn test_cache_metadata() {
        let temp_dir = tempdir().unwrap();
        let extraction = temp_dir.path().join("extraction");
        std::fs::create_dir(&extraction).unwrap();

        File::create(extraction.join("test1.msgpack")).unwrap();
        File::create(extraction.join("test2.msgpack")).unwrap();

        let stats = get_cache_metadata(temp_dir.path()).unwrap();
        assert_eq!(stats.total_files, 2);
        assert!(stats.available_space_mb > 0.0);
    }

    #[test]
    fn stats_and_clear_should_cover_the_result_caches_and_leave_models_alone() {
        let base = tempdir().unwrap();
        let write = |relative: &str| {
            let path = base.path().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"data").unwrap();
            path
        };
        let removed = [
            write("extraction/a.msgpack"),
            write("extraction/a.meta"),
            write("extraction/ns/b.msgpack"),
            write("extraction/ns/b.meta"),
            write("ocr/c.msgpack"),
        ];
        let model = write("tessdata/fast/eng.traineddata");
        let foreign = write("layout/model.msgpack");

        assert_eq!(get_cache_metadata(base.path()).unwrap().total_files, 3);
        assert_eq!(clear_cache_directory(base.path()).unwrap().0, 3);

        for path in &removed {
            assert!(!path.exists(), "{} survived the clear", path.display());
        }
        assert!(model.exists());
        assert!(foreign.exists());
        assert_eq!(get_cache_metadata(base.path()).unwrap().total_files, 0);
    }

    fn write_aged(path: &std::path::Path, len: usize, age_secs: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![0u8; len]).unwrap();
        let modified = std::time::SystemTime::now() - std::time::Duration::from_secs(age_secs);
        filetime::set_file_mtime(path, filetime::FileTime::from_system_time(modified)).unwrap();
    }

    #[test]
    fn cleanup_should_evict_the_oldest_namespaced_entries_with_their_sidecars() {
        let temp_dir = tempdir().unwrap();
        let namespace = temp_dir.path().join("t1");
        for (name, age_secs) in [("oldest", 300), ("middle", 200), ("newest", 100)] {
            write_aged(&namespace.join(format!("{name}.msgpack")), 1000, age_secs);
            write_aged(&namespace.join(format!("{name}.meta")), 24, age_secs);
        }

        let two_entries_mb = 2000.0 / (1024.0 * 1024.0);
        let (removed, _) = smart_cleanup_cache(temp_dir.path(), 30.0, two_entries_mb, 0.0).unwrap();

        assert_eq!(removed, 2);
        let mut left: Vec<_> = std::fs::read_dir(&namespace)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["newest.meta", "newest.msgpack"]);
    }

    #[test]
    fn cleanup_should_remove_abandoned_files_and_empty_namespaces() {
        let temp_dir = tempdir().unwrap();
        let root = temp_dir.path();
        let old_temp = root.join(".a.msgpack.1.0.tmp");
        let fresh_temp = root.join(".b.msgpack.1.1.tmp");
        let old_orphan = root.join("gone/c.meta");
        let kept = root.join("kept/d.msgpack");
        write_aged(&old_temp, 1, 7200);
        write_aged(&fresh_temp, 1, 0);
        write_aged(&old_orphan, 24, 7200);
        write_aged(&kept, 1, 7200);

        let (removed, _) = smart_cleanup_cache(root, 30.0, 500.0, 0.0).unwrap();

        assert_eq!(removed, 0);
        assert!(!old_temp.exists());
        assert!(fresh_temp.exists());
        assert!(!root.join("gone").exists());
        assert!(kept.exists());
    }

    #[test]
    fn writing_an_entry_should_recreate_a_directory_that_was_removed() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().join("t1/entry.msgpack");

        super::core::write_entry(&path, b"payload").unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), b"payload");
    }

    #[test]
    fn test_cleanup_cache() {
        use std::io::Write;

        let temp_dir = tempdir().unwrap();
        let file1 = temp_dir.path().join("old.msgpack");
        let mut f = File::create(&file1).unwrap();
        f.write_all(b"test data for cleanup").unwrap();
        drop(f);

        let (removed_count, _) = cleanup_cache(temp_dir.path(), 1000.0, 0.000001, 0.8).unwrap();
        assert_eq!(removed_count, 1);
        assert!(!file1.exists());
    }

    #[test]
    fn test_generic_cache_new() {
        let temp_dir = tempdir().unwrap();
        let cache = GenericCache::new(
            "test".to_string(),
            Some(temp_dir.path().to_str().unwrap().to_string()),
            30.0,
            500.0,
            1000.0,
        )
        .unwrap();

        assert_eq!(cache.cache_type(), "test");
        assert!(cache.cache_dir().exists());
    }

    #[test]
    fn test_generic_cache_get_set() {
        let temp_dir = tempdir().unwrap();
        let cache = GenericCache::new(
            "test".to_string(),
            Some(temp_dir.path().to_str().unwrap().to_string()),
            30.0,
            500.0,
            1000.0,
        )
        .unwrap();

        let cache_key = "test_key";
        let data = b"test data".to_vec();

        cache.set_default(cache_key, data.clone(), None).unwrap();

        let result = cache.get_default(cache_key, None).unwrap();
        assert_eq!(result, Some(data));
    }

    #[test]
    fn test_generic_cache_get_miss() {
        let temp_dir = tempdir().unwrap();
        let cache = GenericCache::new(
            "test".to_string(),
            Some(temp_dir.path().to_str().unwrap().to_string()),
            30.0,
            500.0,
            1000.0,
        )
        .unwrap();

        let result = cache.get_default("nonexistent", None).unwrap();
        assert_eq!(result, None);
    }

    #[test]
    fn test_generic_cache_source_file_invalidation() {
        use std::io::Write;
        use std::thread::sleep;
        use std::time::Duration;

        let temp_dir = tempdir().unwrap();
        let cache = GenericCache::new(
            "test".to_string(),
            Some(temp_dir.path().to_str().unwrap().to_string()),
            30.0,
            500.0,
            1000.0,
        )
        .unwrap();

        let source_file = temp_dir.path().join("source.txt");
        let mut f = File::create(&source_file).unwrap();
        f.write_all(b"original content").unwrap();
        drop(f);

        let cache_key = "test_key";
        let data = b"cached data".to_vec();

        cache
            .set_default(cache_key, data.clone(), Some(source_file.to_str().unwrap()))
            .unwrap();

        let result = cache
            .get_default(cache_key, Some(source_file.to_str().unwrap()))
            .unwrap();
        assert_eq!(result, Some(data.clone()));

        sleep(Duration::from_millis(10));
        use std::fs;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&source_file)
            .unwrap();
        f.write_all(b"modified content with different size").unwrap();
        drop(f);

        let result = cache
            .get_default(cache_key, Some(source_file.to_str().unwrap()))
            .unwrap();
        assert_eq!(result, None);
    }

    #[test]
    fn test_generic_cache_processing_locks() {
        let temp_dir = tempdir().unwrap();
        let cache = GenericCache::new(
            "test".to_string(),
            Some(temp_dir.path().to_str().unwrap().to_string()),
            30.0,
            500.0,
            1000.0,
        )
        .unwrap();

        let cache_key = "test_key";

        assert!(!cache.is_processing(cache_key).unwrap());

        cache.mark_processing(cache_key.to_string()).unwrap();
        assert!(cache.is_processing(cache_key).unwrap());

        cache.mark_complete(cache_key).unwrap();
        assert!(!cache.is_processing(cache_key).unwrap());
    }

    #[test]
    fn test_generic_cache_clear() {
        let temp_dir = tempdir().unwrap();
        let cache = GenericCache::new(
            "test".to_string(),
            Some(temp_dir.path().to_str().unwrap().to_string()),
            30.0,
            500.0,
            1000.0,
        )
        .unwrap();

        cache.set_default("key1", b"data1".to_vec(), None).unwrap();
        cache.set_default("key2", b"data2".to_vec(), None).unwrap();

        let (removed, _freed) = cache.clear().unwrap();
        assert!(removed >= 2, "Should remove at least 2 cache entries (got {})", removed);

        assert_eq!(cache.get_default("key1", None).unwrap(), None);
        assert_eq!(cache.get_default("key2", None).unwrap(), None);
    }

    #[test]
    fn test_generic_cache_stats() {
        let temp_dir = tempdir().unwrap();
        let cache = GenericCache::new(
            "test".to_string(),
            Some(temp_dir.path().to_str().unwrap().to_string()),
            30.0,
            500.0,
            1000.0,
        )
        .unwrap();

        cache.set_default("key1", b"test data 1".to_vec(), None).unwrap();
        cache.set_default("key2", b"test data 2".to_vec(), None).unwrap();

        let stats = cache.get_stats().unwrap();
        assert_eq!(stats.total_files, 2);
        assert!(stats.total_size_mb > 0.0);
        assert!(stats.available_space_mb > 0.0);
    }

    #[test]
    fn test_generic_cache_expired_entry() {
        use std::io::Write;

        let temp_dir = tempdir().unwrap();
        let cache = GenericCache::new(
            "test".to_string(),
            Some(temp_dir.path().to_str().unwrap().to_string()),
            0.000001,
            500.0,
            1000.0,
        )
        .unwrap();

        let cache_key = "test_key";

        let cache_path = cache.cache_dir().join(format!("{}.msgpack", cache_key));
        let mut f = File::create(&cache_path).unwrap();
        f.write_all(b"test data").unwrap();
        drop(f);

        let old_time = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        filetime::set_file_mtime(&cache_path, filetime::FileTime::from_system_time(old_time)).unwrap();

        let result = cache.get_default(cache_key, None).unwrap();
        assert_eq!(result, None);
    }

    #[test]
    fn meta_ttl_overrides_the_default_age_and_a_source_change_still_invalidates() {
        let temp_dir = tempdir().unwrap();
        let source = temp_dir.path().join("source.txt");
        std::fs::write(&source, b"one").unwrap();
        let source = source.to_str().unwrap();
        let cache = GenericCache::new(
            "test".to_string(),
            Some(temp_dir.path().to_str().unwrap().to_string()),
            30.0,
            500.0,
            1000.0,
        )
        .unwrap();

        cache
            .set("ttl_key", b"data".to_vec(), Some(source), None, Some(5))
            .unwrap();
        assert!(cache.get("ttl_key", Some(source), None, None).unwrap().is_some());

        let entry = cache
            .cache_dir()
            .join(format!("{}.msgpack", version::versioned_cache_key("ttl_key")));
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        filetime::set_file_mtime(&entry, filetime::FileTime::from_system_time(old)).unwrap();
        assert_eq!(
            cache.get("ttl_key", Some(source), None, None).unwrap(),
            None,
            "the TTL stored in the sidecar (5s) must expire a 60s-old entry well inside the 30-day default"
        );
        assert!(
            cache.get("ttl_key", Some(source), None, Some(3600)).unwrap().is_some(),
            "a caller TTL override must win over the sidecar TTL"
        );

        std::fs::write(source, b"changed length").unwrap();
        assert_eq!(cache.get("ttl_key", Some(source), None, Some(3600)).unwrap(), None);
    }

    #[test]
    fn set_enforces_the_size_limit_in_the_background() {
        let temp_dir = tempdir().unwrap();
        let cache = GenericCache::new(
            "test".to_string(),
            Some(temp_dir.path().to_str().unwrap().to_string()),
            30.0,
            0.001,
            0.0,
        )
        .unwrap();

        for i in 0..8 {
            cache.set(&format!("k{i}"), vec![7u8; 4096], None, None, None).unwrap();
        }

        let deadline = web_time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let remaining = std::fs::read_dir(cache.cache_dir())
                .unwrap()
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "msgpack"))
                .count();
            if remaining < 8 {
                break;
            }
            assert!(
                web_time::Instant::now() < deadline,
                "cleanup never evicted: {remaining} left"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Build a cache rooted at `dir` with limits that never trigger cleanup.
    fn cache_at(dir: &std::path::Path) -> GenericCache {
        GenericCache::new(
            "test".to_string(),
            Some(dir.to_str().unwrap().to_string()),
            30.0,
            500.0,
            1000.0,
        )
        .unwrap()
    }

    #[test]
    fn a_reader_never_sees_a_torn_entry_while_the_entry_is_rewritten() {
        let temp_dir = tempdir().unwrap();
        let cache = Arc::new(cache_at(temp_dir.path()));
        let small = vec![1u8; 16];
        let large = vec![2u8; 8 * 1024 * 1024];
        cache.set_default("shared", small.clone(), None).unwrap();

        let writer = {
            let cache = Arc::clone(&cache);
            let (small, large) = (small.clone(), large.clone());
            std::thread::spawn(move || {
                for round in 0..40 {
                    let data = if round % 2 == 0 { large.clone() } else { small.clone() };
                    cache.set_default("shared", data, None).unwrap();
                }
            })
        };
        let mut torn = 0;
        while !writer.is_finished() {
            if let Some(data) = cache.get_default("shared", None).unwrap()
                && data != small
                && data != large
            {
                torn += 1;
            }
        }
        writer.join().unwrap();
        assert_eq!(torn, 0, "readers observed partially written entries");
    }

    #[test]
    fn a_reader_never_sees_a_torn_metadata_sidecar_while_it_is_rewritten() {
        const SIDECAR_LEN: usize = 24;

        let temp_dir = tempdir().unwrap();
        let cache = Arc::new(cache_at(temp_dir.path()));
        cache.set_default("shared", vec![1u8; 16], None).unwrap();
        let sidecar = std::fs::read_dir(cache.cache_dir())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|ext| ext == "meta"))
            .expect("set writes a metadata sidecar");

        let writer = {
            let cache = Arc::clone(&cache);
            std::thread::spawn(move || {
                for round in 0..5000usize {
                    cache
                        .set("shared", vec![1u8; 16], None, None, Some(60 + round as u64))
                        .unwrap();
                }
            })
        };
        let mut torn = 0;
        let mut reads = 0;
        while !writer.is_finished() {
            if let Ok(bytes) = std::fs::read(&sidecar) {
                reads += 1;
                if bytes.len() != SIDECAR_LEN {
                    torn += 1;
                }
            }
        }
        writer.join().unwrap();
        assert!(reads > 0, "the reader never observed the sidecar");
        assert_eq!(torn, 0, "readers observed partially written sidecars");
    }

    #[test]
    fn set_leaves_no_temp_file_behind() {
        let temp_dir = tempdir().unwrap();
        let cache = cache_at(temp_dir.path());
        cache.set_default("clean", b"payload".to_vec(), None).unwrap();
        cache.set_default("clean", b"payload two".to_vec(), None).unwrap();
        let leftovers: Vec<_> = std::fs::read_dir(cache.cache_dir())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "stray temp files: {leftovers:?}");
    }

    // ---------------------------------------------------------------------
    // #199 — an unvalidated `cache_namespace` reaches `create_dir_all`.
    // ---------------------------------------------------------------------

    #[test]
    fn set_should_reject_a_traversing_namespace_and_create_no_directory_outside_the_cache_root() {
        let temp_dir = tempdir().unwrap();
        let root = temp_dir.path().join("root");
        let cache = cache_at(&root);

        let escaped = temp_dir.path().join("escaped");
        assert!(!escaped.exists(), "precondition: the escape target must not exist");

        let error = cache
            .set("key", b"data".to_vec(), None, Some("../../escaped"), None)
            .expect_err("a traversing namespace must be rejected");

        assert!(
            error.to_string().contains("Cache namespace"),
            "expected a namespace validation error, got: {error}"
        );
        assert!(
            !escaped.exists(),
            "namespace traversal created {} outside the cache root",
            escaped.display()
        );
    }

    #[test]
    fn set_should_reject_an_absolute_namespace() {
        let temp_dir = tempdir().unwrap();
        let cache = cache_at(temp_dir.path());

        let absolute = temp_dir.path().join("absolute-target");
        let absolute_namespace = absolute.to_str().unwrap();

        assert!(
            cache
                .set("key", b"data".to_vec(), None, Some(absolute_namespace), None)
                .is_err(),
            "an absolute namespace must be rejected"
        );
        assert!(!absolute.exists(), "an absolute namespace escaped the cache root");
    }

    #[test]
    fn set_should_reject_the_parent_directory_namespace() {
        let temp_dir = tempdir().unwrap();
        let cache = cache_at(temp_dir.path());

        assert!(cache.set("key", b"data".to_vec(), None, Some(".."), None).is_err());
        assert!(cache.set("key", b"data".to_vec(), None, Some("."), None).is_err());
    }

    #[test]
    fn get_should_reject_a_traversing_namespace() {
        let temp_dir = tempdir().unwrap();
        let cache = cache_at(temp_dir.path());

        let error = cache
            .get("key", None, Some("../../escaped"), None)
            .expect_err("a traversing namespace must be rejected on read too");
        assert!(
            error.to_string().contains("Cache namespace"),
            "expected a namespace validation error, got: {error}"
        );
    }

    #[test]
    fn set_and_get_should_still_accept_a_valid_tenant_namespace() {
        let temp_dir = tempdir().unwrap();
        let cache = cache_at(temp_dir.path());

        cache
            .set("key", b"tenant data".to_vec(), None, Some("tenant-123"), None)
            .expect("a plain tenant namespace must be accepted");

        assert_eq!(
            cache.get("key", None, Some("tenant-123"), None).unwrap(),
            Some(b"tenant data".to_vec())
        );
        assert!(
            cache.cache_dir().join("tenant-123").is_dir(),
            "the namespace directory must live directly under the cache root"
        );
    }

    #[test]
    fn namespaces_should_isolate_entries_from_each_other() {
        let temp_dir = tempdir().unwrap();
        let cache = cache_at(temp_dir.path());

        cache.set("key", b"a".to_vec(), None, Some("tenant-a"), None).unwrap();
        cache.set("key", b"b".to_vec(), None, Some("tenant-b"), None).unwrap();

        assert_eq!(
            cache.get("key", None, Some("tenant-a"), None).unwrap(),
            Some(b"a".to_vec())
        );
        assert_eq!(
            cache.get("key", None, Some("tenant-b"), None).unwrap(),
            Some(b"b".to_vec())
        );
        assert_eq!(cache.get("key", None, None, None).unwrap(), None);
    }

    // ---------------------------------------------------------------------
    // #206 — the extraction cache key carries no version fingerprint.
    // ---------------------------------------------------------------------

    #[test]
    fn on_disk_entry_should_be_prefixed_with_the_build_version_tag() {
        let temp_dir = tempdir().unwrap();
        let cache = cache_at(temp_dir.path());

        cache.set("abc123", b"payload".to_vec(), None, None, None).unwrap();

        let tag = version::cache_version_tag();
        let expected_blob = cache.cache_dir().join(format!("{tag}-abc123.msgpack"));
        let expected_meta = cache.cache_dir().join(format!("{tag}-abc123.meta"));

        assert!(
            expected_blob.is_file(),
            "expected the versioned blob at {}",
            expected_blob.display()
        );
        assert!(
            expected_meta.is_file(),
            "expected the versioned metadata sidecar at {}",
            expected_meta.display()
        );
        assert!(
            !cache.cache_dir().join("abc123.msgpack").exists(),
            "the unversioned key must no longer be written"
        );
    }

    #[test]
    fn entry_written_by_a_different_build_version_should_not_be_served() {
        use std::io::Write;

        let temp_dir = tempdir().unwrap();
        let cache = cache_at(temp_dir.path());

        // Simulate an entry left behind by an older build: same logical key,
        // different version tag.
        let stale = cache.cache_dir().join("00000000-abc123.msgpack");
        let mut file = File::create(&stale).unwrap();
        file.write_all(b"result from an older build").unwrap();
        drop(file);

        assert_eq!(
            cache.get("abc123", None, None, None).unwrap(),
            None,
            "an entry written under a different version tag must not be served"
        );
        assert!(stale.exists(), "the stale entry is left for the cleanup pass, not read");
    }

    #[test]
    fn round_trip_should_still_work_within_a_single_build() {
        let temp_dir = tempdir().unwrap();
        let cache = cache_at(temp_dir.path());

        cache.set("stable", b"payload".to_vec(), None, None, None).unwrap();
        assert_eq!(
            cache.get("stable", None, None, None).unwrap(),
            Some(b"payload".to_vec()),
            "versioning must not break the hit path within one build"
        );
        assert_eq!(
            cache.get("stable", None, None, None).unwrap(),
            Some(b"payload".to_vec()),
            "repeated reads must be stable"
        );
    }

    #[test]
    fn versioned_metadata_sidecar_should_still_invalidate_on_source_change() {
        use std::io::Write;
        use std::thread::sleep;
        use std::time::Duration;

        let temp_dir = tempdir().unwrap();
        let cache = cache_at(temp_dir.path());

        let source = temp_dir.path().join("source.txt");
        let mut file = File::create(&source).unwrap();
        file.write_all(b"original").unwrap();
        drop(file);
        let source_str = source.to_str().unwrap();

        cache
            .set("key", b"cached".to_vec(), Some(source_str), Some("tenant-a"), None)
            .unwrap();
        assert_eq!(
            cache.get("key", Some(source_str), Some("tenant-a"), None).unwrap(),
            Some(b"cached".to_vec()),
            "the sidecar must be found under the versioned key inside the namespace"
        );

        sleep(Duration::from_millis(10));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&source)
            .unwrap();
        file.write_all(b"modified content with a different size").unwrap();
        drop(file);

        assert_eq!(
            cache.get("key", Some(source_str), Some("tenant-a"), None).unwrap(),
            None,
            "a changed source file must still invalidate the versioned entry"
        );
    }

    // ---------------------------------------------------------------------
    // #272 — cache read and write failures are silently swallowed, and the
    // four `telemetry::conventions` cache constants are never emitted.
    // ---------------------------------------------------------------------

    /// Make every callsite in the process permanently interesting, once.
    ///
    /// `tracing`'s callsite-interest cache is process-global, but `with_default`
    /// installs a subscriber on the calling thread only. `tracing_core`'s
    /// `Rebuilder::JustOne` fast path (callsite.rs) resolves interest by asking the
    /// *calling thread's* default subscriber, so whenever a callsite is first reached on
    /// a thread that has no subscriber — which, in a test binary with no global default,
    /// is every thread but the one capturing — that callsite is cached as
    /// `Interest::never()` for the whole process, including for a thread that is actively
    /// capturing. Whichever event lost that race simply vanished from an otherwise
    /// healthy capture, which is how `cache_write` went missing from between two
    /// `cache_lookup` events under full-suite contention (#301).
    ///
    /// Installing a global default that is interested in everything means there is no
    /// longer any such thing as a subscriber-less thread, so the cache stays permissive
    /// and the thread-local capture below sees every event. The global subscriber
    /// discards what it receives; only the thread-local one records.
    fn install_permissive_global_subscriber() {
        struct AlwaysInterested;

        impl tracing::Subscriber for AlwaysInterested {
            fn register_callsite(&self, _: &'static tracing::Metadata<'static>) -> tracing::subscriber::Interest {
                tracing::subscriber::Interest::always()
            }

            fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
                true
            }

            fn max_level_hint(&self) -> Option<tracing::level_filters::LevelFilter> {
                Some(tracing::level_filters::LevelFilter::TRACE)
            }

            fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::Id {
                tracing::Id::from_u64(1)
            }

            fn record(&self, _: &tracing::Id, _: &tracing::span::Record<'_>) {}
            fn record_follows_from(&self, _: &tracing::Id, _: &tracing::Id) {}
            fn event(&self, _: &tracing::Event<'_>) {}
            fn enter(&self, _: &tracing::Id) {}
            fn exit(&self, _: &tracing::Id) {}
        }

        static INSTALLED: std::sync::Once = std::sync::Once::new();
        INSTALLED.call_once(|| {
            // Prefer the pdf-render capture subscriber when it is available. It is itself a
            // bare `Registry` that neither filters nor caps the level, so it closes the
            // subscriber-less-thread hole exactly as `AlwaysInterested` does — while ALSO
            // satisfying `layout_runner`'s glyph-drop test, which asserts the capture is armed.
            // Both mechanisms compete for the single process-global dispatcher slot, and
            // whichever test ran first used to win; installing the capturing one satisfies both
            // instead of trading one red test for the other.
            #[cfg(feature = "pdf")]
            let installed = crate::pdf::render::install_pdf_render_diagnostics();
            #[cfg(not(feature = "pdf"))]
            let installed = false;
            // An error means some other test already installed a global default. That is
            // fine — any global default at all closes the subscriber-less-thread hole.
            if !installed {
                let _ = tracing::subscriber::set_global_default(AlwaysInterested);
            }
            // Callsites reached before this point are still cached from whatever answered
            // then; re-evaluate them now that a permissive global default exists. Safe to
            // call here because this thread now resolves to that global default.
            tracing::callsite::rebuild_interest_cache();
        });
    }

    /// Capture `tracing` output emitted on this thread while `body` runs.
    fn capture_logs<T>(body: impl FnOnce() -> T) -> (T, String) {
        use std::sync::{Arc, Mutex};

        #[derive(Clone)]
        struct Capture(Arc<Mutex<Vec<u8>>>);

        impl std::io::Write for Capture {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                // `write_all`, not `write`: a partial write would silently truncate the
                // captured log and turn this into an assertion failure with no explanation.
                self.0.lock().expect("log buffer poisoned").write_all(buf)?;
                Ok(buf.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let buffer = Arc::new(Mutex::new(Vec::new()));
        let capture = Capture(Arc::clone(&buffer));
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::DEBUG)
            .with_writer(move || capture.clone())
            .finish();

        install_permissive_global_subscriber();

        let value = tracing::subscriber::with_default(subscriber, body);
        let logs =
            String::from_utf8(buffer.lock().expect("log buffer poisoned").clone()).expect("log output must be UTF-8");
        (value, logs)
    }

    #[test]
    fn cache_lookup_should_emit_the_hit_and_key_conventions() {
        let temp_dir = tempdir().unwrap();
        let cache = cache_at(temp_dir.path());

        let (_, logs) = capture_logs(|| {
            assert_eq!(cache.get("telemetry", None, None, None).unwrap(), None);
            cache.set("telemetry", b"payload".to_vec(), None, None, None).unwrap();
            assert_eq!(
                cache.get("telemetry", None, None, None).unwrap(),
                Some(b"payload".to_vec())
            );
        });

        assert!(
            logs.contains(crate::telemetry::conventions::CACHE_KEY),
            "cache lookups must emit {}; logs were:\n{logs}",
            crate::telemetry::conventions::CACHE_KEY
        );
        assert!(
            logs.contains(&format!("{}=false", crate::telemetry::conventions::CACHE_HIT)),
            "a miss must emit {}=false; logs were:\n{logs}",
            crate::telemetry::conventions::CACHE_HIT
        );
        assert!(
            logs.contains(&format!("{}=true", crate::telemetry::conventions::CACHE_HIT)),
            "a hit must emit {}=true; logs were:\n{logs}",
            crate::telemetry::conventions::CACHE_HIT
        );
        assert!(
            logs.contains(crate::telemetry::conventions::OPERATION),
            "cache events must carry {}; logs were:\n{logs}",
            crate::telemetry::conventions::OPERATION
        );
        assert!(
            logs.contains(crate::telemetry::conventions::operations::CACHE_LOOKUP),
            "cache lookups must be labelled {}; logs were:\n{logs}",
            crate::telemetry::conventions::operations::CACHE_LOOKUP
        );
        assert!(
            logs.contains(crate::telemetry::conventions::operations::CACHE_WRITE),
            "cache writes must be labelled {}; logs were:\n{logs}",
            crate::telemetry::conventions::operations::CACHE_WRITE
        );
    }

    #[test]
    fn a_rejected_namespace_should_be_logged_not_swallowed() {
        let temp_dir = tempdir().unwrap();
        let cache = cache_at(temp_dir.path());

        let (_, logs) = capture_logs(|| {
            assert!(cache.get("key", None, Some("../escape"), None).is_err());
            assert!(cache.set("key", b"x".to_vec(), None, Some("../escape"), None).is_err());
        });

        assert!(
            logs.contains("Rejected cache namespace"),
            "a rejected namespace must be logged; logs were:\n{logs}"
        );
    }

    #[test]
    fn a_failed_cache_write_should_be_logged_and_returned_as_an_error() {
        let temp_dir = tempdir().unwrap();
        let cache = cache_at(temp_dir.path());

        // Occupy the namespace directory path with a regular file so
        // `create_dir_all` cannot succeed.
        let blocker = cache.cache_dir().join("blocked");
        std::fs::write(&blocker, b"not a directory").unwrap();

        let (error, logs) = capture_logs(|| {
            cache
                .set("key", b"payload".to_vec(), None, Some("blocked"), None)
                .expect_err("writing into a blocked namespace must fail")
        });

        assert!(
            error.to_string().contains("cache namespace dir"),
            "unexpected error: {error}"
        );
        assert!(
            logs.contains("Failed to create the cache namespace directory"),
            "a failed cache write must be logged; logs were:\n{logs}"
        );
    }

    #[test]
    fn test_generic_cache_properties() {
        let temp_dir = tempdir().unwrap();
        let cache = GenericCache::new(
            "test".to_string(),
            Some(temp_dir.path().to_str().unwrap().to_string()),
            30.0,
            500.0,
            1000.0,
        )
        .unwrap();

        assert_eq!(cache.cache_type(), "test");
        assert!(cache.cache_dir().to_string_lossy().contains("test"));
    }
}
