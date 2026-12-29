//! Extract ordinary HTML topics from compiled Microsoft HTML Help.

mod index;

use std::borrow::Cow;
use std::cell::Cell;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::ops::Range;

use async_trait::async_trait;
use bytes::Bytes;
use chm_rs::Chm;

use crate::cancellation::CancellationToken;
use crate::core::config::ExtractionConfig;
use crate::core::diagnostics::push_warning;
use crate::extractors::security::{
    ARCHIVE_RATIO_FLOOR, ArchiveBudget, SecurityError, SecurityLimits, charge_child_output, is_cancelled,
};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::{ArchiveEntry, ArchiveMetadata, FormatMetadata, ProcessingWarning, internal::InternalDocument};
use crate::{Result, XbergError};

const MIME: &str = "application/vnd.ms-htmlhelp";
const SOURCE: &str = "chm";
// Indexing builds a tree before exposing any entries. Cap bytes fed to it
// independently of the size of the archive's topic data.
const INDEX_BYTES: usize = 1024 * 1024;
// LZX random access may decode earlier frames, each requiring source I/O.
// Count source operations as well as bytes to bound that otherwise hidden work.
const WORK_STEPS: usize = 65_536;

pub(crate) struct ChmExtractor;

impl Plugin for ChmExtractor {
    fn name(&self) -> &str {
        "chm-extractor"
    }

    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_owned()
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

struct ReadBudget<'a> {
    cancel: Option<&'a CancellationToken>,
    shared: &'a ArchiveBudget,
    indexing: Cell<bool>,
    read: Cell<usize>,
    steps: Cell<usize>,
    frames: Cell<usize>,
    index: index::IndexGuard<'a>,
    compressed: Cell<Option<Range<u64>>>,
    index_limit: usize,
    byte_limit: usize,
    step_limit: usize,
}

impl<'a> ReadBudget<'a> {
    fn new(limits: &'a SecurityLimits, cancel: Option<&'a CancellationToken>, shared: &'a ArchiveBudget) -> Self {
        Self {
            cancel,
            shared,
            indexing: Cell::new(true),
            read: Cell::new(0),
            steps: Cell::new(0),
            frames: Cell::new(0),
            index: index::IndexGuard::new(limits, WORK_STEPS.min(limits.max_iterations)),
            compressed: Cell::new(None),
            index_limit: INDEX_BYTES.min(limits.max_archive_size).min(limits.max_content_size),
            byte_limit: limits.max_archive_size,
            step_limit: WORK_STEPS.min(limits.max_iterations),
        }
    }

    fn step(&self) -> io::Result<()> {
        if self.cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(io::Error::other(SecurityError::Cancelled));
        }
        let count = self.steps.get().saturating_add(1);
        if count > self.step_limit {
            return Err(io::Error::other(SecurityError::TooManyIterations {
                count,
                max: self.step_limit,
            }));
        }
        self.steps.set(count);
        Ok(())
    }

    fn charge_source(&self, start: u64, bytes: &[u8]) -> io::Result<()> {
        if self.indexing.get() {
            return self.index.check_read(bytes);
        }
        let compressed = self.compressed.take();
        let end = start.saturating_add(bytes.len() as u64);
        let reads_lzx = !bytes.is_empty()
            && compressed
                .as_ref()
                .is_some_and(|range| start < range.end && end > range.start);
        self.compressed.set(compressed);
        if reads_lzx {
            // chm-rs 0.3.0 issues one such source read for each LZX frame
            // it decodes, including preceding frames and a final-frame retry.
            let decoded = self.frames.get().saturating_add(index::LZX_FRAME_BYTES);
            if decoded > self.byte_limit {
                return Err(io::Error::other(SecurityError::ArchiveTooLarge {
                    size: decoded as u64,
                    max: self.byte_limit,
                }));
            }
            // The topic reservation covers its returned buffer. This separate
            // charge covers the frame decode, including bytes never returned.
            self.shared
                .charge_decompressed(index::LZX_FRAME_BYTES)
                .map_err(io::Error::other)?;
            self.frames.set(decoded);
        }
        Ok(())
    }
}

struct SourceReader<'a> {
    cursor: Cursor<&'a [u8]>,
    work: &'a ReadBudget<'a>,
}

impl Read for SourceReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.work.step()?;
        let limit = if self.work.indexing.get() {
            self.work.index_limit
        } else {
            self.work.byte_limit
        };
        let size = self.work.read.get().saturating_add(buf.len());
        if size > limit {
            return Err(io::Error::other(SecurityError::ArchiveTooLarge {
                size: size as u64,
                max: limit,
            }));
        }
        let position = self.cursor.position();
        let archive = self.cursor.get_ref();
        let start = usize::try_from(position).unwrap_or(usize::MAX).min(archive.len());
        let end = start.saturating_add(buf.len()).min(archive.len());
        self.work.charge_source(position, &archive[start..end])?;
        let n = self.cursor.read(buf)?;
        self.work.read.set(self.work.read.get() + n);
        Ok(n)
    }
}

impl Seek for SourceReader<'_> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.work.step()?;
        self.cursor.seek(position)
    }
}

fn read_error(error: io::Error) -> XbergError {
    if let Some(security) = error.get_ref().and_then(|inner| inner.downcast_ref::<SecurityError>()) {
        return security.clone().into();
    }
    XbergError::parsing(format!("Failed to read CHM: {error}"))
}

fn local_path<'a>(path: &'a [u8], limits: &SecurityLimits) -> Option<(&'a str, String)> {
    let path = std::str::from_utf8(path).ok()?.strip_prefix('/')?;
    if path.len() > limits.max_entity_length || path.contains(['\\', ':', '?', '#']) {
        return None;
    }
    let mut depth = 0;
    for component in path.split('/') {
        depth += 1;
        if depth > limits.max_nesting_depth
            || matches!(component, "" | "." | "..")
            || component.chars().any(char::is_control)
        {
            return None;
        }
    }
    Some((path, path.to_ascii_lowercase()))
}

struct PreparedChm {
    topics: Vec<(String, Vec<u8>)>,
    metadata: ArchiveMetadata,
    html_count: usize,
    warnings: Vec<ProcessingWarning>,
    cacheable: bool,
}

impl PreparedChm {
    fn read_topic(&mut self, path: &str, len: u64, reader: io::Result<impl Read>) -> Result<()> {
        let mut bytes = Vec::new();
        let read = reader.and_then(|reader| reader.take(len).read_to_end(&mut bytes));
        let warning = match read {
            Ok(_) if bytes.len() as u64 == len => {
                self.topics.push((path.to_owned(), bytes));
                return Ok(());
            }
            Ok(_) => format!("CHM topic '{path}' ended early"),
            Err(error) => match read_error(error) {
                error @ (XbergError::Cancelled | XbergError::Security { .. }) => return Err(error),
                error => format!("Skipped CHM topic '{path}': {error}"),
            },
        };
        self.cacheable = false;
        push_warning(&mut self.warnings, SOURCE, warning);
        Ok(())
    }
}

/// CHM has no packed lengths per topic, so validate the aggregate against the entire file.
fn check_archive_ratio(packed: u64, unpacked: u64, limit: usize) -> Result<()> {
    if unpacked >= ARCHIVE_RATIO_FLOOR && u128::from(unpacked) > u128::from(packed) * limit as u128 {
        let ratio = if packed == 0 {
            f64::INFINITY
        } else {
            unpacked as f64 / packed as f64
        };
        return Err(SecurityError::ZipBombDetected {
            compressed_size: packed,
            uncompressed_size: unpacked,
            ratio,
        }
        .into());
    }
    Ok(())
}

fn read_chm(content: &[u8], config: &ExtractionConfig, child_config: &ExtractionConfig) -> Result<PreparedChm> {
    let limits = config.security_limits.clone().unwrap_or_default();
    if content.len() > limits.max_archive_size {
        return Err(SecurityError::ArchiveTooLarge {
            size: content.len() as u64,
            max: limits.max_archive_size,
        }
        .into());
    }
    let shared = child_config
        .runtime
        .archive_budget
        .as_deref()
        .expect("container child budget");
    let work = ReadBudget::new(&limits, config.runtime.cancel_token.as_ref(), shared);
    let archive = Chm::from_source(SourceReader {
        cursor: Cursor::new(content),
        work: &work,
    })
    .map_err(read_error)?;
    let parser_lengths = index::LZX_METADATA.map(|path| archive.entry(path).map(|entry| entry.len()));
    work.compressed.set(
        work.index
            .compressed_range(content, parser_lengths)
            .map_err(read_error)?,
    );
    work.indexing.set(false);

    let mut files = 0usize;
    let mut candidates = Vec::new();
    for entry in archive.root_entry().children_tree() {
        work.step().map_err(read_error)?;
        if entry.is_dir() {
            continue;
        }
        files += 1;
        if files > limits.max_files_in_archive {
            return Err(SecurityError::TooManyFiles {
                count: files,
                max: limits.max_files_in_archive,
            }
            .into());
        }
        if !entry.is_internal()
            && let Some((path, folded)) = local_path(entry.path().as_bytes(), &limits)
        {
            candidates.push((folded, path.to_owned(), entry));
        }
    }
    candidates.sort_by(|left, right| left.0.cmp(&right.0).then(left.1.cmp(&right.1)));

    let mut admitted_topics = Vec::new();
    let mut declared_topic_bytes = 0u64;
    let mut file_list = Vec::new();
    let mut warnings = Vec::new();
    let mut total_size = 0u64;
    let mut html_count = 0usize;
    for group in candidates.chunk_by(|left, right| left.0 == right.0) {
        work.step().map_err(read_error)?;
        let [(folded, path, entry)] = group else {
            push_warning(
                &mut warnings,
                SOURCE,
                format!("Skipped ambiguous CHM member '{}'", group[0].1),
            );
            continue;
        };
        file_list.push(path.clone());
        total_size = total_size.saturating_add(entry.len());
        if ![".html", ".htm", ".xhtml"]
            .iter()
            .any(|extension| folded.ends_with(*extension))
        {
            continue;
        }
        html_count += 1;
        if config.max_archive_depth == 0 || entry.is_empty() {
            continue;
        }

        let limit = limits.max_content_size as u64;
        if entry.len() > limit {
            push_warning(
                &mut warnings,
                SOURCE,
                format!("Skipped CHM topic '{path}': exceeds {limit} bytes"),
            );
            continue;
        }
        declared_topic_bytes = declared_topic_bytes
            .checked_add(entry.len())
            .ok_or(SecurityError::ArchiveTooLarge {
                size: u64::MAX,
                max: limits.max_archive_size,
            })?;
        admitted_topics.push((path, entry));
    }
    check_archive_ratio(content.len() as u64, declared_topic_bytes, limits.max_compression_ratio)?;

    let mut prepared = PreparedChm {
        metadata: ArchiveMetadata {
            format: Cow::Borrowed("CHM"),
            file_count: u32::try_from(file_list.len()).unwrap_or(u32::MAX),
            file_list,
            total_size,
            compressed_size: Some(content.len() as u64),
        },
        topics: Vec::new(),
        html_count,
        warnings,
        cacheable: true,
    };
    for (path, entry) in admitted_topics {
        work.step().map_err(read_error)?;
        // Reserve before starting the read, so concurrent siblings cannot
        // both spend the same remaining bytes. Failed reads keep the charge.
        if let Err(error) = shared.charge_decompressed(entry.len() as usize) {
            prepared.cacheable = false;
            push_warning(
                &mut prepared.warnings,
                SOURCE,
                format!("Skipped CHM topic '{path}': {error}"),
            );
            continue;
        }
        prepared.read_topic(path, entry.len(), archive.open_entry(entry))?;
    }
    Ok(prepared)
}

fn warn_failed_topic(warnings: &mut Vec<ProcessingWarning>, path: &str, error: &XbergError) {
    crate::core::extractor::cacheability::block_publication_after_stage_failure(error);
    push_warning(
        warnings,
        SOURCE,
        format!("Failed to extract CHM topic '{path}': {error}"),
    );
}

async fn finish_chm(prepared: PreparedChm, config: &ExtractionConfig) -> Result<InternalDocument> {
    let PreparedChm {
        topics,
        metadata,
        html_count,
        mut warnings,
        cacheable,
    } = prepared;
    if !cacheable {
        crate::core::extractor::cacheability::block_publication_after_untyped_stage_failure();
    }
    let mut builder = InternalDocumentBuilder::new("chm");
    let mut children = Vec::new();
    builder.push_paragraph(
        &format!("CHM help archive ({html_count} HTML topics)"),
        vec![],
        None,
        None,
    );
    for (path, bytes) in topics {
        if is_cancelled(config) {
            return Err(XbergError::Cancelled);
        }
        match Box::pin(crate::core::extractor::extract_bytes(&bytes, "text/html", config)).await {
            Err(XbergError::Cancelled) => return Err(XbergError::Cancelled),
            Err(error) => warn_failed_topic(&mut warnings, &path, &error),
            Ok(result) => {
                if let Err(error) = charge_child_output(config, result.content.len()) {
                    crate::core::extractor::cacheability::block_publication_after_untyped_stage_failure();
                    push_warning(
                        &mut warnings,
                        SOURCE,
                        format!("Skipped CHM topic '{path}' and remaining topics: {error}"),
                    );
                    break;
                }
                builder.push_heading(2, &path, None, None);
                if !result.content.is_empty() {
                    builder.push_paragraph(&result.content, vec![], None, None);
                }
                children.push(ArchiveEntry {
                    path,
                    mime_type: "text/html".to_owned(),
                    result: Box::new(result),
                });
            }
        }
    }
    let mut doc = builder.build();
    doc.mime_type = MIME.to_owned();
    doc.metadata.format = Some(FormatMetadata::Archive(metadata));
    doc.processing_warnings = warnings;
    if !children.is_empty() {
        doc.children = Some(children);
    }
    Ok(doc)
}

async fn extract_chm(content: &[u8], shared: Option<Bytes>, config: &ExtractionConfig) -> Result<InternalDocument> {
    let child_config = config.child_for_container();
    let prepared = crate::core::runtime::offload_cpu(
        content.len(),
        || {
            let bytes = crate::core::io::owned_or_copy(shared, content);
            let config = config.clone();
            let child_config = child_config.clone();
            move || read_chm(&bytes, &config, &child_config)
        },
        || read_chm(content, config, &child_config),
    )
    .await?;
    finish_chm(prepared, &child_config).await
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for ChmExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        _mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_chm(content, None, config).await
    }

    async fn extract_shared(
        &self,
        content: Bytes,
        _mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_chm(&content, Some(content.clone()), config).await
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    async fn extract_path(
        &self,
        path: &std::path::Path,
        _mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let path = path.to_owned();
        let config = config.clone();
        let child_config = config.child_for_container();
        let read_config = child_config.clone();
        let span = tracing::Span::current();
        let prepared = tokio::task::spawn_blocking(move || {
            let _guard = span.entered();
            let bytes = crate::core::io::open_file_bytes(&path)?;
            read_chm(&bytes, &config, &read_config)
        })
        .await
        .map_err(crate::core::runtime::join_error)??;
        finish_chm(prepared, &child_config).await
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[MIME]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn quad(bytes: &mut [u8], offset: usize, value: u64) {
        bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn encint(bytes: &mut Vec<u8>, value: usize) {
        let digits = (usize::BITS - value.leading_zeros()).max(1).div_ceil(7);
        for digit in (0..digits).rev() {
            let data = ((value >> (digit * 7)) & 0x7f) as u8;
            bytes.push(if digit == 0 { data } else { data | 0x80 });
        }
    }

    fn listing_entry(listing: &mut Vec<u8>, path: &str, section: usize, offset: usize, len: usize) {
        encint(listing, path.len());
        listing.extend_from_slice(path.as_bytes());
        for value in [section, offset, len] {
            encint(listing, value);
        }
    }

    // One ITSF v3 archive directory with one PMGL page and static HTML pages.
    fn synthetic_chm() -> Vec<u8> {
        synthetic_chm_with_lzx_version(2)
    }

    fn synthetic_chm_with_lzx_version(version: u32) -> Vec<u8> {
        const ITSF: usize = 0x60;
        const ITSP: usize = 0x54;
        const PMGL: usize = 0x1000;
        const STORED: &[u8] = b"<html><body><p>Stored topic.</p></body></html>";
        const COMPRESSED: &[u8] = b"<html><body><p>LZX topic.</p></body></html>";

        // A reset followed by an LZX uncompressed block. Its first 28 bits are
        // Intel translation flag (0), block kind (3), and 24-bit block length.
        let header = (3 << 24) | COMPRESSED.len() as u32;
        let mut frame = Vec::new();
        frame.extend_from_slice(&((header >> 12) as u16).to_le_bytes());
        frame.extend_from_slice(&((header << 4) as u16).to_le_bytes());
        frame.extend([1u32; 3].into_iter().flat_map(u32::to_le_bytes));
        frame.extend_from_slice(COMPRESSED);
        if COMPRESSED.len() % 2 != 0 {
            frame.push(0);
        }

        let mut control = [0; 24];
        word(&mut control, 0, 6);
        control[4..8].copy_from_slice(b"LZXC");
        word(&mut control, 8, version);
        word(&mut control, 12, 1);
        word(&mut control, 16, 1);
        word(&mut control, 20, 1);

        let mut reset = [0; 48];
        word(&mut reset, 0, 2);
        word(&mut reset, 4, 1);
        word(&mut reset, 8, 8);
        word(&mut reset, 12, 40);
        quad(&mut reset, 16, COMPRESSED.len() as u64);
        quad(&mut reset, 24, frame.len() as u64);
        quad(&mut reset, 32, 32_768);

        let mut listing = vec![0; 20];
        listing[..4].copy_from_slice(b"PMGL");
        word(&mut listing, 12, u32::MAX);
        word(&mut listing, 16, u32::MAX);
        listing_entry(&mut listing, "/z.html", 0, 0, STORED.len());
        listing_entry(&mut listing, "/A.xhtml", 1, 0, COMPRESSED.len());
        let mut stored = STORED.to_vec();
        for (path, data) in [
            ("::DataSpace/Storage/MSCompressed/ControlData", control.as_slice()),
            ("::DataSpace/Storage/MSCompressed/Content", frame.as_slice()),
            (
                "::DataSpace/Storage/MSCompressed/Transform/{7FC28940-9D31-11D0-9B27-00A0C91E9C7C}/InstanceData/ResetTable",
                reset.as_slice(),
            ),
            ("/index.hhc", b"<html>Not a topic.</html>".as_slice()),
        ] {
            listing_entry(&mut listing, path, 0, stored.len(), data.len());
            stored.extend_from_slice(data);
        }
        let free = PMGL - listing.len();
        word(&mut listing, 4, free as u32);
        listing.resize(PMGL, 0);
        listing[PMGL - 2..].copy_from_slice(&6u16.to_le_bytes());

        let mut bytes = vec![0; ITSF + ITSP];
        bytes[..4].copy_from_slice(b"ITSF");
        word(&mut bytes, 4, 3);
        word(&mut bytes, 8, ITSF as u32);
        quad(&mut bytes, 0x48, ITSF as u64);
        quad(&mut bytes, 0x50, (ITSP + PMGL) as u64);
        quad(&mut bytes, 0x58, (ITSF + ITSP + PMGL) as u64);
        bytes[ITSF..ITSF + 4].copy_from_slice(b"ITSP");
        word(&mut bytes, ITSF + 4, 1);
        word(&mut bytes, ITSF + 8, ITSP as u32);
        word(&mut bytes, ITSF + 0x10, PMGL as u32);
        word(&mut bytes, ITSF + 0x2c, 1);
        bytes.extend(listing);
        bytes.extend(stored);
        bytes
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn chm_routes_topics_to_html_and_honors_archive_depth() {
        let bytes = synthetic_chm();
        for (depth, expected) in [(1, 2), (0, 0)] {
            let config = ExtractionConfig {
                max_archive_depth: depth,
                ..Default::default()
            };
            let doc = ChmExtractor.extract_content(&bytes, MIME, &config).await.unwrap();
            let children = doc.children.as_deref().unwrap_or_default();
            assert_eq!(children.len(), expected);
            if let Some(first) = children.first() {
                assert_eq!(first.path, "A.xhtml");
                assert!(first.result.content.contains("LZX topic."));
                assert!(
                    doc.elements
                        .iter()
                        .any(|element| element.text.contains("Stored topic."))
                );
            }
        }
    }

    #[test]
    fn chm_requires_unique_stored_lzx_metadata() {
        fn page(entries: &[(&str, usize)]) -> Vec<u8> {
            let mut page = vec![0; 20];
            page[..4].copy_from_slice(b"PMGL");
            for &(path, section) in entries {
                listing_entry(&mut page, path, section, 0, 4);
            }
            // The final two bytes hold the count used by the index guard.
            word(&mut page, 4, 2);
            page.extend_from_slice(&(entries.len() as u16).to_le_bytes());
            page
        }

        let limits = SecurityLimits::default();
        for path in index::LZX_METADATA {
            let path = std::str::from_utf8(path).unwrap();
            let other_case = path.to_ascii_lowercase();
            assert!(
                index::IndexGuard::new(&limits, 100)
                    .check_read(&page(&[(path, 0)]))
                    .is_ok()
            );
            assert!(
                index::IndexGuard::new(&limits, 100)
                    .check_read(&page(&[(path, 0), (&other_case, 0)]))
                    .is_err(),
                "duplicate {path}"
            );
            assert!(
                index::IndexGuard::new(&limits, 100)
                    .check_read(&page(&[(path, 1)]))
                    .is_err(),
                "non-stored {path}"
            );
        }
    }

    #[test]
    fn chm_charges_a_complete_lzx_frame_before_reading_a_small_topic() {
        let bytes = synthetic_chm();
        let limit = bytes.len() + 1024;
        assert!(limit < index::LZX_FRAME_BYTES);
        let config = ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_archive_size: limit,
                ..Default::default()
            }),
            ..Default::default()
        };
        let error = read_chm(&bytes, &config, &config.child_for_container())
            .err()
            .expect("one LZX frame exceeds the configured decoding budget");
        let XbergError::Security {
            source: Some(source), ..
        } = error
        else {
            panic!("expected a typed decoding-budget error");
        };
        assert!(matches!(
            source.downcast_ref::<SecurityError>(),
            Some(SecurityError::ArchiveTooLarge { size, max }) if *size == index::LZX_FRAME_BYTES as u64 && *max == limit
        ));
    }

    #[test]
    fn chm_reserves_lzx_work_against_the_inherited_archive_budget() {
        let mut config = ExtractionConfig::default();
        config.runtime.archive_budget = Some(std::sync::Arc::new(ArchiveBudget::new(&SecurityLimits {
            max_archive_size: index::LZX_FRAME_BYTES,
            ..Default::default()
        })));
        let bytes = synthetic_chm();
        let error = read_chm(&bytes, &config, &config.child_for_container())
            .err()
            .expect("the inherited budget fits the small topic but not its LZX frame");
        let XbergError::Security {
            source: Some(source), ..
        } = error
        else {
            panic!("expected a typed inherited decoding-budget error");
        };
        assert!(matches!(
            source.downcast_ref::<SecurityError>(),
            Some(SecurityError::ArchiveTooLarge { size, max })
                if *size > index::LZX_FRAME_BYTES as u64 && *max == index::LZX_FRAME_BYTES
        ));
    }

    #[test]
    fn chm_lzx_frame_respects_prior_archive_charges() {
        use std::sync::Arc;

        let bytes = synthetic_chm();
        let limits = SecurityLimits {
            max_archive_size: 3 * index::LZX_FRAME_BYTES,
            ..Default::default()
        };
        let mut config = ExtractionConfig::default();
        config.runtime.archive_budget = Some(Arc::new(ArchiveBudget::new(&limits)));
        let clean = read_chm(&bytes, &config, &config.child_for_container()).unwrap();
        assert!(clean.cacheable);
        assert_eq!(clean.topics.len(), 2);
        assert!(clean.warnings.is_empty());

        let precharged = Arc::new(ArchiveBudget::new(&limits));
        let topic_space = 128;
        precharged
            .charge_decompressed(limits.max_archive_size - topic_space)
            .unwrap();
        config.runtime.archive_budget = Some(Arc::clone(&precharged));
        let error = read_chm(&bytes, &config, &config.child_for_container())
            .err()
            .expect("the shared budget fits the small topic but not its LZX frame");
        let XbergError::Security {
            source: Some(source), ..
        } = error
        else {
            panic!("expected a typed inherited decoding-budget error");
        };
        assert!(matches!(
            source.downcast_ref::<SecurityError>(),
            Some(SecurityError::ArchiveTooLarge { size, max })
                if *size > limits.max_archive_size as u64 && *max == limits.max_archive_size
        ));
        assert!(precharged.remaining_decompressed() < topic_space);
    }

    #[test]
    fn chm_checks_the_whole_archive_ratio_at_the_zip_floor() {
        let floor = ARCHIVE_RATIO_FLOOR;
        assert!(check_archive_ratio(floor / 2 - 1, floor - 1, 2).is_ok());
        assert!(check_archive_ratio(floor / 2, floor, 2).is_ok());
        let error = check_archive_ratio(floor / 2 - 1, floor, 2).unwrap_err();
        let XbergError::Security {
            source: Some(source), ..
        } = error
        else {
            panic!("expected a typed archive ratio error");
        };
        assert!(matches!(
            source.downcast_ref::<SecurityError>(),
            Some(SecurityError::ZipBombDetected { compressed_size, uncompressed_size, .. })
                if *compressed_size == floor / 2 - 1 && *uncompressed_size == floor
        ));
        assert!(check_archive_ratio(u64::MAX, u64::MAX, usize::MAX).is_ok());
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn chm_failed_topic_keeps_partial_results_out_of_cache() {
        use crate::core::extractor::cacheability;

        cacheability::scope(async {
            let mut warnings = Vec::new();
            assert!(cacheability::can_publish_outer_result());
            warn_failed_topic(&mut warnings, "failed.html", &XbergError::parsing("synthetic failure"));
            assert_eq!(warnings.len(), 1);
            assert!(warnings[0].message.contains("failed.html"));
            assert!(!cacheability::can_publish_outer_result());
        })
        .await;
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn chm_short_topic_read_keeps_partial_results_out_of_cache() {
        use crate::core::extractor::cacheability;

        let config = ExtractionConfig::default();
        let child_config = config.child_for_container();
        let bytes = synthetic_chm();
        let mut prepared = read_chm(&bytes, &config, &child_config).unwrap();
        assert!(prepared.cacheable);
        // The pinned stored reader normally turns premature EOF into an I/O
        // error. Exercise the clean-short fallback with a bounded reader.
        prepared
            .read_topic("short.html", 10, Ok(Cursor::new(b"short")))
            .unwrap();
        cacheability::scope(async {
            let doc = finish_chm(prepared, &child_config).await.unwrap();
            assert!(
                doc.processing_warnings
                    .iter()
                    .any(|warning| warning.message.contains("short.html' ended early"))
            );
            assert!(doc.children.is_some_and(|children| children.len() == 2));
            assert!(!cacheability::can_publish_outer_result());
        })
        .await;
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn chm_lzx_read_failure_keeps_stored_sibling_without_caching() {
        use crate::core::extractor::cacheability;

        cacheability::scope(async {
            let bytes = synthetic_chm_with_lzx_version(3);
            let doc = ChmExtractor
                .extract_content(&bytes, MIME, &ExtractionConfig::default())
                .await
                .unwrap();
            assert!(
                doc.processing_warnings
                    .iter()
                    .any(|warning| warning.message.contains("unsupported LZXC control version"))
            );
            let children = doc.children.unwrap();
            assert_eq!(children.len(), 1);
            assert_eq!(children[0].path, "z.html");
            assert!(!cacheability::can_publish_outer_result());
        })
        .await;
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn chm_inherited_budget_refusals_do_not_publish_partial_results() {
        use crate::core::extractor::cacheability;
        use std::sync::Arc;

        let mut config = ExtractionConfig::default();
        config.runtime.archive_budget = Some(Arc::new(ArchiveBudget::new(&SecurityLimits {
            max_archive_size: 1,
            ..Default::default()
        })));
        cacheability::scope(async {
            let bytes = synthetic_chm();
            let doc = ChmExtractor.extract_content(&bytes, MIME, &config).await.unwrap();
            assert!(doc.children.is_none());
            assert!(!cacheability::can_publish_outer_result());
        })
        .await;
    }

    #[test]
    fn chm_reads_html_topics_in_stable_order_under_the_index_budget() {
        let bytes = synthetic_chm();
        assert_eq!(crate::core::mime::detect_mime_type_from_bytes(&bytes).unwrap(), MIME);
        let config = ExtractionConfig::default();
        let prepared = read_chm(&bytes, &config, &config.child_for_container()).unwrap();
        assert_eq!(
            prepared
                .topics
                .iter()
                .map(|(path, _)| path.as_str())
                .collect::<Vec<_>>(),
            ["A.xhtml", "z.html"]
        );
        assert!(
            std::str::from_utf8(&prepared.topics[0].1)
                .unwrap()
                .contains("LZX topic.")
        );
        assert!(
            std::str::from_utf8(&prepared.topics[1].1)
                .unwrap()
                .contains("Stored topic.")
        );
        assert!(prepared.warnings.is_empty());
        assert_eq!(prepared.metadata.file_list, ["A.xhtml", "index.hhc", "z.html"]);

        for limits in [
            SecurityLimits {
                max_content_size: 1024,
                ..Default::default()
            },
            SecurityLimits {
                max_iterations: 2,
                ..Default::default()
            },
            SecurityLimits {
                max_files_in_archive: 5,
                ..Default::default()
            },
            SecurityLimits {
                max_nesting_depth: 1,
                ..Default::default()
            },
        ] {
            let config = ExtractionConfig {
                security_limits: Some(limits),
                ..Default::default()
            };
            assert!(matches!(
                read_chm(&bytes, &config, &config.child_for_container()),
                Err(XbergError::Security { .. })
            ));
        }
    }
}
