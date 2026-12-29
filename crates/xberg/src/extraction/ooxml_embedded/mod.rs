//! Embedded object extraction from OOXML (DOCX/PPTX) archives.
//!
//! OOXML files are ZIP archives that may contain embedded objects in:
//! - DOCX: `word/embeddings/` directory
//! - PPTX: `ppt/embeddings/` directory
//!
//! This module extracts those embedded files, detects their MIME type,
//! and recursively processes them through the extraction pipeline.

use crate::core::config::ExtractionConfig;
use crate::error::XbergError;
use crate::extraction::package::Package;
use crate::extractors::security::{charge_child_output, is_cancelled};
use crate::types::{ArchiveEntry, ProcessingWarning};
use std::borrow::Cow;
use std::collections::HashSet;
use std::io::{Cursor, Read, Seek};

/// Build a `ProcessingWarning` tagged with this module's conventional `<source_label>_embedded_objects` source.
fn embedded_objects_warning(source_label: &str, message: String) -> ProcessingWarning {
    ProcessingWarning {
        source: Cow::Owned(format!("{}_embedded_objects", source_label)),
        message: Cow::Owned(message),
    }
}

/// Collect ZIP entry names under `embeddings_prefix` (entries whose name is strictly
/// longer than the prefix -- i.e. the directory entry itself is excluded).
fn collect_embedding_names<R: Read + Seek>(archive: &zip::ZipArchive<R>, embeddings_prefix: &str) -> Vec<String> {
    archive
        .file_names()
        .filter_map(std::result::Result::ok)
        .filter(|name| name.starts_with(embeddings_prefix) && name.len() > embeddings_prefix.len())
        .map(Cow::into_owned)
        .collect()
}

/// Truncate `embedding_names` to `max_files_in_archive`, pushing a warning naming how many
/// entries were dropped when the cap was hit.
fn enforce_max_files_in_archive(
    embedding_names: &mut Vec<String>,
    max_files_in_archive: usize,
    embeddings_prefix: &str,
    source_label: &str,
    warnings: &mut Vec<ProcessingWarning>,
) {
    if embedding_names.len() <= max_files_in_archive {
        return;
    }
    let skipped = embedding_names.len() - max_files_in_archive;
    warnings.push(embedded_objects_warning(
        source_label,
        format!(
            "Skipped {} embedded object(s) under '{}': max_files_in_archive ({}) reached",
            skipped, embeddings_prefix, max_files_in_archive
        ),
    ));
    embedding_names.truncate(max_files_in_archive);
}

/// The most bytes one embedded file may hold: the caller's `max_embedded_file_bytes`
/// (50 MiB by default), or, when the caller has disabled that per-file cap, the
/// `max_archive_size` of the whole package, so that no member goes unbounded.
fn embedded_file_cap(config: &ExtractionConfig, security_limits: &crate::extractors::security::SecurityLimits) -> u64 {
    config
        .max_embedded_file_bytes
        .unwrap_or(security_limits.max_archive_size as u64)
}

/// Extract embedded objects from an OOXML ZIP archive and recursively process them.
///
/// Scans the given `embeddings_prefix` directory (e.g. `word/embeddings/` or
/// `ppt/embeddings/`) inside the ZIP archive for embedded files. Known formats
/// (.xlsx, .pdf, .docx, .pptx, etc.) are recursively extracted. OLE compound
/// files (oleObject*.bin) are skipped with a warning unless their format can be
/// identified.
///
/// Returns `(children, warnings)` suitable for attaching to `InternalDocument`.
pub(crate) async fn extract_ooxml_embedded_objects(
    zip_bytes: &[u8],
    embeddings_prefix: &str,
    source_label: &str,
    config: &ExtractionConfig,
) -> (Vec<ArchiveEntry>, Vec<ProcessingWarning>) {
    let reader = Cursor::new(zip_bytes);
    extract_ooxml_embedded_objects_excluding(reader, embeddings_prefix, source_label, config, &HashSet::new()).await
}

/// Whether the package holds any part under `embeddings_prefix`.
pub(crate) fn has_embedded_objects<R: Read + Seek>(reader: R, embeddings_prefix: &str) -> bool {
    zip::ZipArchive::new(reader).is_ok_and(|archive| !collect_embedding_names(&archive, embeddings_prefix).is_empty())
}

/// [`extract_ooxml_embedded_objects`] without the parts named in `excluded` (lowercase, `/`
/// separators). Those are never read, reported or counted against a limit.
pub(crate) async fn extract_ooxml_embedded_objects_excluding<R: Read + Seek + Send>(
    reader: R,
    embeddings_prefix: &str,
    source_label: &str,
    config: &ExtractionConfig,
    excluded: &HashSet<String>,
) -> (Vec<ArchiveEntry>, Vec<ProcessingWarning>) {
    let mut children = Vec::new();
    let mut warnings = Vec::new();

    let archive = match zip::ZipArchive::new(reader) {
        Ok(a) => a,
        Err(_) => return (children, warnings),
    };

    let mut embedding_names = collect_embedding_names(&archive, embeddings_prefix);
    embedding_names.retain(|name| !excluded.contains(&name.replace('\\', "/").to_ascii_lowercase()));
    if embedding_names.is_empty() {
        return (children, warnings);
    }

    let security_limits = config.security_limits.clone().unwrap_or_default();
    enforce_max_files_in_archive(
        &mut embedding_names,
        security_limits.max_files_in_archive,
        embeddings_prefix,
        source_label,
        &mut warnings,
    );

    if config.max_archive_depth == 0 {
        warnings.push(embedded_objects_warning(
            source_label,
            format!(
                "Skipped {} embedded object(s) under '{}': max_archive_depth reached",
                embedding_names.len(),
                embeddings_prefix
            ),
        ));
        return (children, warnings);
    }

    let child_config = config.child_for_container();

    let embedded_cap = embedded_file_cap(config, &security_limits);
    let mut package = Package::capped(archive, embedded_cap);

    for entry_name in &embedding_names {
        if is_cancelled(config) {
            warnings.push(embedded_objects_warning(
                source_label,
                "Extraction cancelled; remaining embedded objects were not processed".to_string(),
            ));
            break;
        }

        let (child, mut entry_warnings) =
            process_embedded_entry(&mut package, entry_name, embeddings_prefix, source_label, &child_config).await;
        warnings.append(&mut entry_warnings);
        if let Some(child) = child {
            if let Err(error) = charge_child_output(&child_config, child.result.content.len()) {
                warnings.push(embedded_objects_warning(
                    source_label,
                    format!(
                        "Skipped '{}' and the remaining embedded objects: extracted output across the \
                         container exceeds the max_content_size budget ({error})",
                        child.path
                    ),
                ));
                break;
            }
            children.push(child);
        }
    }

    (children, warnings)
}

/// Read referenced OLE members while the caller owns the validated package.
/// The package's total read budget and the per-object limit both apply.
#[cfg(feature = "office")]
pub(crate) fn read_referenced_ole_objects<R: Read + Seek>(
    package: &mut Package<R>,
    names: Vec<String>,
    source_label: &str,
    config: &ExtractionConfig,
) -> (Vec<(String, Vec<u8>)>, Vec<ProcessingWarning>) {
    let limits = config.security_limits.clone().unwrap_or_default();
    let cap = embedded_file_cap(config, &limits);
    let mut objects = Vec::new();
    let mut warnings = Vec::new();
    for name in names.into_iter().take(limits.max_files_in_archive) {
        if is_cancelled(config) {
            warnings.push(embedded_objects_warning(
                source_label,
                "Extraction cancelled; remaining embedded objects were not processed".into(),
            ));
            break;
        }
        let Some(data) = read_embedded_entry_bytes(package, &name, &name, source_label, cap, &mut warnings) else {
            continue;
        };
        if !data.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
            warnings.push(embedded_objects_warning(
                source_label,
                format!("Skipped non-OLE object '{name}'"),
            ));
        } else {
            objects.push((name, data));
        }
    }
    (objects, warnings)
}

/// Recursively extract OLE objects already read under the package's limits.
#[cfg(feature = "office")]
pub(crate) async fn extract_read_ole_objects(
    objects: Vec<(String, Vec<u8>)>,
    source_label: &str,
    config: &ExtractionConfig,
) -> (Vec<ArchiveEntry>, Vec<ProcessingWarning>) {
    let mut children = Vec::new();
    let mut warnings = Vec::new();
    if config.max_archive_depth == 0 || objects.is_empty() {
        return (children, warnings);
    }
    let child_config = config.child_for_container();
    for (name, data) in objects {
        if is_cancelled(config) {
            warnings.push(embedded_objects_warning(
                source_label,
                "Extraction cancelled; remaining embedded objects were not processed".into(),
            ));
            break;
        }
        if let Some(child) = extract_ole_entry(&data, name, &child_config, source_label, &mut warnings).await {
            if let Err(error) = charge_child_output(&child_config, child.result.content.len()) {
                warnings.push(embedded_objects_warning(
                    source_label,
                    format!("Skipped '{}' and the remaining embedded objects: extracted output across the container exceeds the max_content_size budget ({error})", child.path),
                ));
                break;
            }
            children.push(child);
        }
    }
    (children, warnings)
}

/// Read, classify, and recursively extract a single embedded-object archive entry.
///
/// Returns the resulting `ArchiveEntry` (`None` when the entry was skipped or failed) plus
/// any warnings raised along the way, mirroring the original inline `for` loop body of
/// `extract_ooxml_embedded_objects` one entry at a time.
async fn process_embedded_entry<R: Read + Seek + Send>(
    package: &mut Package<R>,
    entry_name: &str,
    embeddings_prefix: &str,
    source_label: &str,
    child_config: &ExtractionConfig,
) -> (Option<ArchiveEntry>, Vec<ProcessingWarning>) {
    let mut warnings = Vec::new();
    let filename = entry_name
        .strip_prefix(embeddings_prefix)
        .unwrap_or(entry_name)
        .to_string();

    let cap = package.member_cap();
    let Some(data) = read_embedded_entry_bytes(package, entry_name, &filename, source_label, cap, &mut warnings) else {
        return (None, warnings);
    };

    let is_ole_binary = data.len() >= 4 && data[0..4] == [0xD0, 0xCF, 0x11, 0xE0];
    let child = if is_ole_binary {
        extract_ole_entry(&data, filename, child_config, source_label, &mut warnings).await
    } else {
        extract_regular_entry(&data, filename, child_config, source_label, &mut warnings).await
    };

    (child, warnings)
}

/// Read one archive entry's bytes through the package's per-member cap, skipping (with a
/// pushed warning where applicable) an unreadable, empty, or oversized entry.
fn read_embedded_entry_bytes<R: Read + Seek>(
    package: &mut Package<R>,
    entry_name: &str,
    filename: &str,
    source_label: &str,
    cap: u64,
    warnings: &mut Vec<ProcessingWarning>,
) -> Option<Vec<u8>> {
    // An entry that cannot be opened at all is left out without a warning.
    if package.archive_mut().by_name(entry_name).is_err() {
        return None;
    }
    let message = match package.read_member_within(entry_name, cap) {
        Ok(data) => return data.filter(|data| !data.is_empty()),
        // The read stops one byte past the cap, so that is the size it saw.
        Err(XbergError::Security { .. }) => format!(
            "Skipped embedded file '{}': size {} bytes exceeds cap {} bytes",
            filename,
            package.member_cap().min(cap).saturating_add(1),
            package.member_cap().min(cap)
        ),
        Err(_) => format!("Failed to read embedded file '{}'", filename),
    };
    warnings.push(embedded_objects_warning(source_label, message));
    None
}

/// Unwrap and recursively extract an OLE (CFB) compound-file embedded object.
async fn extract_ole_entry(
    data: &[u8],
    filename: String,
    child_config: &ExtractionConfig,
    source_label: &str,
    warnings: &mut Vec<ProcessingWarning>,
) -> Option<ArchiveEntry> {
    match extract_ole_embedded_object(data, child_config) {
        Some((inner_bytes, inner_mime)) => {
            match crate::core::extractor::extract_bytes(&inner_bytes, &inner_mime, child_config).await {
                Ok(result) => Some(ArchiveEntry {
                    path: filename,
                    mime_type: inner_mime,
                    result: Box::new(result),
                }),
                Err(e) => {
                    warnings.push(embedded_objects_warning(
                        source_label,
                        format!("Failed to extract embedded OLE object '{}': {}", filename, e),
                    ));
                    None
                }
            }
        }
        None => {
            warnings.push(embedded_objects_warning(
                source_label,
                format!(
                    "Skipped OLE compound file '{}': format identification not supported",
                    filename
                ),
            ));
            None
        }
    }
}

/// A non-OLE embedded entry's MIME type, from its bytes and name.
fn embedded_entry_mime(data: &[u8], filename: &str, config: &ExtractionConfig) -> Option<String> {
    let limits = config.security_limits.clone().unwrap_or_default();
    crate::core::mime::member_mime_type(filename, data, None, &limits)
}

/// Detect a non-OLE embedded entry's MIME type and recursively extract it.
async fn extract_regular_entry(
    data: &[u8],
    filename: String,
    child_config: &ExtractionConfig,
    source_label: &str,
    warnings: &mut Vec<ProcessingWarning>,
) -> Option<ArchiveEntry> {
    let Some(file_mime) = embedded_entry_mime(data, &filename, child_config) else {
        warnings.push(embedded_objects_warning(
            source_label,
            format!(
                "Skipped embedded file '{}': MIME type could not be determined",
                filename
            ),
        ));
        return None;
    };

    match crate::core::extractor::extract_bytes(data, &file_mime, child_config).await {
        Ok(result) => Some(ArchiveEntry {
            path: filename,
            mime_type: file_mime,
            result: Box::new(result),
        }),
        Err(e) => {
            warnings.push(embedded_objects_warning(
                source_label,
                format!("Failed to extract embedded '{}': {}", filename, e),
            ));
            None
        }
    }
}

/// Attempt to identify and unwrap an OLE (CFB) compound-file embedded object.
///
/// Two shapes are recognized:
/// - A "Package" stream: the OLE wrapper carries a modern Office document (e.g. an
///   embedded `.xlsx` chart source) verbatim as an OPC/ZIP package in a stream named
///   `Package`. The stream bytes are returned (owned) as-is with their detected MIME type.
/// - A legacy binary root stream (`WordDocument`, `PowerPoint Document`, `Workbook`, or
///   `Book`): the OLE container itself *is* the legacy `.doc`/`.ppt`/`.xls` document, so
///   the original bytes are handed back with the matching legacy MIME type for the
///   existing OLE-aware extractors to parse (borrowed, not copied).
///
/// Returns `None` when the container can't be opened or none of the above streams are
/// present, so the caller can fall back to a "format identification not supported"
/// warning instead of silently dropping the object.
///
/// Only compiled when the `cfb` dependency is guaranteed active (via `office`, `hwp`, or
/// `email`); other feature combinations (e.g. `excel` alone, which also calls this
/// module) keep the pre-existing warn-and-skip behavior.
#[cfg(any(feature = "office", feature = "hwp", feature = "email"))]
pub(crate) fn extract_ole_embedded_object<'a>(
    data: &'a [u8],
    config: &ExtractionConfig,
) -> Option<(Cow<'a, [u8]>, String)> {
    let mut compound_file = cfb::CompoundFile::open(Cursor::new(data)).ok()?;

    if compound_file.exists("Package") {
        let buf = crate::extraction::ole::OleReader::new(data.len())
            .read_stream(&mut compound_file, "Package")
            .ok()?;
        if buf.is_empty() {
            return None;
        }
        let limits = config.security_limits.clone().unwrap_or_default();
        let mime = crate::core::mime::detect_mime_type_from_bytes_with_limits(&buf, &limits).ok()?;
        return Some((Cow::Owned(buf), mime));
    }

    let legacy_mime = if compound_file.exists("WordDocument") {
        "application/msword"
    } else if compound_file.exists("PowerPoint Document") {
        "application/vnd.ms-powerpoint"
    } else if compound_file.exists("Workbook") || compound_file.exists("Book") {
        "application/vnd.ms-excel"
    } else {
        return None;
    };

    Some((Cow::Borrowed(data), legacy_mime.to_string()))
}

/// Fallback used when the `cfb` dependency isn't active for the enabled feature set
/// (e.g. `excel` without `office`/`hwp`/`email`): OLE objects are always reported as
/// unidentifiable rather than attempting extraction.
#[cfg(not(any(feature = "office", feature = "hwp", feature = "email")))]
pub(crate) fn extract_ole_embedded_object<'a>(
    _data: &'a [u8],
    _config: &ExtractionConfig,
) -> Option<(Cow<'a, [u8]>, String)> {
    None
}

#[cfg(all(test, feature = "office"))]
mod tests;
