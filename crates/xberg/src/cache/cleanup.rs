//! Cache cleanup operations for managing cache size and age.

use crate::error::{Result, XbergError};
#[cfg(any(not(target_arch = "wasm32"), feature = "ocr", test))]
use crate::telemetry::conventions;
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(any(not(target_arch = "wasm32"), feature = "ocr", test))]
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

use super::core::{CacheEntry, CacheScanResult, CacheStats};
use super::namespace::validate_namespace;
use super::utilities::get_available_disk_space;

/// Subdirectories of the cache base that hold cached results. The other subdirectories hold models
/// and are never scanned or cleared. ~keep
const RESULT_CACHE_DIRS: [&str; 2] = ["extraction", "ocr"];

/// Minimum seconds between automatic cleanup runs (5 minutes).
#[cfg(any(not(target_arch = "wasm32"), feature = "ocr", test))]
const CLEANUP_INTERVAL_SECS: u64 = 300;

/// Age after which a temp file, or a sidecar without an entry, is taken to be abandoned.
#[cfg(any(not(target_arch = "wasm32"), feature = "ocr", test))]
const ABANDONED_AFTER: Duration = Duration::from_secs(3600);

/// Turn one `read_dir` item into a [`CacheEntry`], returning `None` for anything that is not a
/// readable `.msgpack` file with a usable modification time.
fn read_cache_entry(entry: std::io::Result<fs::DirEntry>) -> Option<CacheEntry> {
    let entry = match entry {
        Ok(e) => e,
        Err(e) => {
            tracing::debug!("Error reading cache entry: {}", e);
            return None;
        }
    };

    let metadata = match entry.metadata() {
        Ok(m) if m.is_file() => m,
        _ => return None,
    };

    let path = entry.path();
    if path.extension().and_then(|s| s.to_str()) != Some("msgpack") {
        return None;
    }

    let modified = match metadata.modified() {
        Ok(m) => m,
        Err(e) => {
            tracing::debug!("Error getting modification time for {:?}: {}", path, e);
            return None;
        }
    };

    Some(CacheEntry {
        path,
        size: metadata.len(),
        modified,
    })
}

/// `cache_dir` followed by its namespace subdirectories. Symlinked subdirectories are not followed.
fn with_namespace_directories(cache_dir: &Path) -> Result<Vec<PathBuf>> {
    let read_dir =
        fs::read_dir(cache_dir).map_err(|e| XbergError::cache(format!("Failed to read cache directory: {}", e)))?;

    let mut directories = vec![cache_dir.to_path_buf()];
    directories.extend(read_dir.flatten().filter_map(|entry| {
        let is_namespace = entry.file_type().is_ok_and(|kind| kind.is_dir())
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| validate_namespace(name).is_ok());
        is_namespace.then(|| entry.path())
    }));
    Ok(directories)
}

/// Every entry of one result cache: those in `cache_dir` and those in its namespace subdirectories.
fn list_entries(cache_dir: &Path) -> Result<Vec<CacheEntry>> {
    if !cache_dir.exists() {
        return Ok(Vec::new());
    }

    let mut entries = Vec::new();
    for directory in with_namespace_directories(cache_dir)? {
        match fs::read_dir(&directory) {
            Ok(read_dir) => entries.extend(read_dir.filter_map(read_cache_entry)),
            Err(e) => tracing::debug!("Failed to read cache directory {:?}: {}", directory, e),
        }
    }
    Ok(entries)
}

/// Aggregate `entries`, reporting the space available on the volume of `cache_dir` even when there
/// are none, so callers can distinguish "no cache yet" from "no disk". ~keep
fn summarize(cache_dir: &Path, entries: Vec<CacheEntry>) -> Result<CacheScanResult> {
    let current_time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as f64;

    let mut total_size = 0u64;
    let mut oldest_age = 0.0f64;
    let mut newest_age = f64::INFINITY;

    for entry in &entries {
        total_size += entry.size;

        if let Ok(duration) = entry.modified.duration_since(UNIX_EPOCH) {
            let age_days = (current_time - duration.as_secs() as f64) / (24.0 * 3600.0);
            oldest_age = oldest_age.max(age_days);
            newest_age = newest_age.min(age_days);
        }
    }

    if entries.is_empty() {
        oldest_age = 0.0;
        newest_age = 0.0;
    }

    Ok(CacheScanResult {
        stats: CacheStats {
            total_files: entries.len(),
            total_size_mb: total_size as f64 / (1024.0 * 1024.0),
            available_space_mb: get_available_disk_space(&cache_dir.to_string_lossy())?,
            oldest_file_age_days: oldest_age,
            newest_file_age_days: newest_age,
        },
        #[cfg(any(not(target_arch = "wasm32"), feature = "ocr", test))]
        entries,
    })
}

/// Scan one result cache directory, such as `<base>/extraction`.
#[cfg(any(not(target_arch = "wasm32"), feature = "ocr", test))]
pub(super) fn scan_cache_directory(cache_dir: &Path) -> Result<CacheScanResult> {
    summarize(cache_dir, list_entries(cache_dir)?)
}

/// Delete an entry together with its `.meta` sidecar.
fn remove_entry(path: &Path) -> std::io::Result<()> {
    fs::remove_file(path)?;
    match fs::remove_file(path.with_extension("meta")) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            tracing::debug!("Failed to remove the sidecar of {:?}: {}", path, e);
        }
        _ => {}
    }
    Ok(())
}

/// Return aggregate statistics for the cached results under the cache base directory `cache_dir`.
///
/// Counts the entries of the `extraction` cache, including its namespaces, and of the `ocr` cache.
/// Model directories are not counted.
///
/// # Errors
///
/// Returns an error if a cache directory cannot be read or its metadata cannot be queried.
#[cfg_attr(alef, alef(skip))]
pub fn get_cache_metadata(cache_dir: &Path) -> Result<CacheStats> {
    let mut entries = Vec::new();
    for name in RESULT_CACHE_DIRS {
        entries.extend(list_entries(&cache_dir.join(name))?);
    }
    Ok(summarize(cache_dir, entries)?.stats)
}

#[cfg(any(not(target_arch = "wasm32"), feature = "ocr", test))]
pub(crate) fn cleanup_cache(
    cache_dir: &Path,
    max_age_days: f64,
    max_size_mb: f64,
    target_size_ratio: f64,
) -> Result<(usize, f64)> {
    let scan_result = scan_cache_directory(cache_dir)?;

    if scan_result.entries.is_empty() {
        return Ok((0, 0.0));
    }

    let current_time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as f64;
    let max_age_seconds = max_age_days * 24.0 * 3600.0;

    let mut removed_count = 0;
    let mut removed_size = 0.0;
    let mut remaining_entries = Vec::new();
    let mut total_remaining_size = 0u64;

    for entry in scan_result.entries {
        if let Ok(age) = entry.modified.duration_since(UNIX_EPOCH) {
            let age_seconds = current_time - age.as_secs() as f64;
            if age_seconds > max_age_seconds {
                match remove_entry(&entry.path) {
                    Ok(()) => {
                        removed_count += 1;
                        removed_size += entry.size as f64 / (1024.0 * 1024.0);
                    }
                    Err(e) => {
                        tracing::debug!("Failed to remove {:?}: {}", entry.path, e);
                    }
                }
            } else {
                total_remaining_size += entry.size;
                remaining_entries.push(entry);
            }
        }
    }

    let mut total_size_mb = total_remaining_size as f64 / (1024.0 * 1024.0);

    if total_size_mb > max_size_mb {
        remaining_entries.sort_by_key(|e| e.modified);

        let target_size = max_size_mb * target_size_ratio;

        for entry in remaining_entries {
            if total_size_mb <= target_size {
                break;
            }

            match remove_entry(&entry.path) {
                Ok(()) => {
                    let size_mb = entry.size as f64 / (1024.0 * 1024.0);
                    removed_count += 1;
                    removed_size += size_mb;
                    total_size_mb -= size_mb;
                }
                Err(e) => {
                    tracing::debug!("Failed to remove {:?}: {}", entry.path, e);
                }
            }
        }
    }

    Ok((removed_count, removed_size))
}

/// Whether a file was left behind by a writer that did not finish or by an eviction.
#[cfg(any(not(target_arch = "wasm32"), feature = "ocr", test))]
fn is_abandoned(entry: &fs::DirEntry) -> bool {
    let is_old_file = entry.metadata().is_ok_and(|metadata| {
        metadata.is_file()
            && metadata
                .modified()
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|age| age > ABANDONED_AFTER)
    });
    if !is_old_file {
        return false;
    }

    let path = entry.path();
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    // `.{name}.{pid}.{n}.tmp` from the extraction cache, `{key}.tmp.{pid}...` from the OCR cache.
    let is_temp = (name.starts_with('.') && name.ends_with(".tmp")) || name.contains(".tmp.");
    let is_orphan_sidecar =
        path.extension().is_some_and(|extension| extension == "meta") && !path.with_extension("msgpack").exists();
    is_temp || is_orphan_sidecar
}

/// Remove abandoned files and empty namespace directories from one result cache directory.
#[cfg(any(not(target_arch = "wasm32"), feature = "ocr", test))]
fn remove_leftovers(cache_dir: &Path) -> Result<()> {
    if !cache_dir.exists() {
        return Ok(());
    }

    for directory in with_namespace_directories(cache_dir)? {
        if let Ok(read_dir) = fs::read_dir(&directory) {
            for entry in read_dir.flatten().filter(is_abandoned) {
                if let Err(e) = fs::remove_file(entry.path()) {
                    tracing::debug!("Failed to remove {:?}: {}", entry.path(), e);
                }
            }
        }
        if directory != cache_dir {
            // Refused unless the directory is empty, which is the only case to remove it.
            let _ = fs::remove_dir(&directory);
        }
    }
    Ok(())
}

/// Enforce the age and size limits on one result cache directory and its namespaces. Free space below
/// `min_free_space_mb` lowers the size evicted down to, but evicts nothing while under the size limit.
#[cfg(any(not(target_arch = "wasm32"), feature = "ocr", test))]
pub(crate) fn smart_cleanup_cache(
    cache_dir: &Path,
    max_age_days: f64,
    max_size_mb: f64,
    min_free_space_mb: f64,
) -> Result<(usize, f64)> {
    let stats = scan_cache_directory(cache_dir)?.stats;

    let needs_cleanup = stats.available_space_mb < min_free_space_mb
        || stats.total_size_mb > max_size_mb
        || stats.oldest_file_age_days > max_age_days;

    let target_ratio = if stats.available_space_mb < min_free_space_mb {
        0.5
    } else {
        0.8
    };

    let removed = if needs_cleanup {
        cleanup_cache(cache_dir, max_age_days, max_size_mb, target_ratio)?
    } else {
        (0, 0.0)
    };
    remove_leftovers(cache_dir)?;
    Ok(removed)
}

/// Run [`smart_cleanup_cache`] on `cache_dir` off the writer's thread, at most once per interval,
/// because the scan walks the whole directory. The interval is kept by a marker file's
/// modification time, so it holds across worker processes.
#[cfg(any(not(target_arch = "wasm32"), feature = "ocr", test))]
pub(crate) fn cleanup_if_due(cache_dir: &Path, max_age_days: f64, max_size_mb: f64, min_free_space_mb: f64) {
    let marker = cache_dir.join(".last_cleanup");
    let ran_recently = fs::metadata(&marker)
        .and_then(|metadata| metadata.modified())
        .is_ok_and(|modified| modified.elapsed().unwrap_or_default().as_secs() <= CLEANUP_INTERVAL_SECS);
    if ran_recently {
        return;
    }

    // The marker is touched first so concurrent writers do not each start a scan.
    if let Err(e) = fs::write(&marker, []) {
        // Without the marker every write re-runs the cleanup scan.
        tracing::debug!("Failed to touch the cache cleanup marker: {}", e);
    }
    run_cleanup_in_background(cache_dir, max_age_days, max_size_mb, min_free_space_mb);
}

#[cfg(not(target_arch = "wasm32"))]
fn run_cleanup_in_background(cache_dir: &Path, max_age_days: f64, max_size_mb: f64, min_free_space_mb: f64) {
    let cache_dir = cache_dir.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("xberg-cache-cleanup".to_string())
        .spawn(move || run_cleanup(&cache_dir, max_age_days, max_size_mb, min_free_space_mb));
    if let Err(e) = spawned {
        tracing::warn!(
            { conventions::OPERATION } = conventions::operations::CACHE_WRITE,
            error = %e,
            "Could not start the cache cleanup thread; the cache may exceed its configured size and age limits"
        );
    }
}

#[cfg(all(target_arch = "wasm32", any(feature = "ocr", test)))]
fn run_cleanup_in_background(cache_dir: &Path, max_age_days: f64, max_size_mb: f64, min_free_space_mb: f64) {
    run_cleanup(cache_dir, max_age_days, max_size_mb, min_free_space_mb);
}

#[cfg(any(not(target_arch = "wasm32"), feature = "ocr", test))]
fn run_cleanup(cache_dir: &Path, max_age_days: f64, max_size_mb: f64, min_free_space_mb: f64) {
    if let Err(e) = smart_cleanup_cache(cache_dir, max_age_days, max_size_mb, min_free_space_mb) {
        // Swallowing this hides an unbounded cache from the operator.
        tracing::warn!(
            { conventions::OPERATION } = conventions::operations::CACHE_WRITE,
            error = %e,
            "Cache cleanup failed; the cache may exceed its configured size and age limits"
        );
    }
}

/// Delete the cached results under the cache base directory `cache_dir`, returning the count and
/// total size (MB) of the entries removed.
///
/// Clears the `extraction` cache, including its namespaces, and the `ocr` cache. Model directories
/// are left alone. Entries that cannot be removed are skipped with a debug log.
///
/// # Errors
///
/// Returns an error if a cache directory cannot be read.
#[cfg_attr(alef, alef(skip))]
pub fn clear_cache_directory(cache_dir: &Path) -> Result<(usize, f64)> {
    let mut removed_count = 0;
    let mut removed_size = 0.0;

    for name in RESULT_CACHE_DIRS {
        for entry in list_entries(&cache_dir.join(name))? {
            match remove_entry(&entry.path) {
                Ok(()) => {
                    removed_count += 1;
                    removed_size += entry.size as f64 / (1024.0 * 1024.0);
                }
                Err(e) => {
                    tracing::debug!("Failed to remove {:?}: {}", entry.path, e);
                }
            }
        }
    }

    Ok((removed_count, removed_size))
}
