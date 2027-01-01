//! Archive extractors for ZIP, TAR, 7z, and GZIP formats.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::mime::{TAR_BZIP2_MIME_TYPE, TAR_XZ_MIME_TYPE, TAR_ZSTD_MIME_TYPE, member_mime_type};
use crate::extraction::archive::{
    ArchiveMetadata as ExtractedMetadata, DecompressedBudget, extract_7z_members, extract_7z_metadata,
    extract_gzip_with_bytes, extract_tar_members, extract_tar_metadata, extract_zip_members, extract_zip_metadata,
    open_7z,
};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::security::{ArchiveBudget, SecurityLimits, ZipBombValidator};
use crate::types::internal::{ElementKind, InternalDocument, InternalElement, MARKDOWN_LINE_BREAKS_ATTRIBUTE};
use crate::types::metadata_keys;
use crate::types::{ArchiveMetadata, Metadata, ProcessingWarning};
use ahash::AHashMap;
use async_trait::async_trait;
use std::borrow::Cow;
use std::io::{Cursor, Read};
use std::sync::Arc;

/// `ProcessingWarning::source` used for every degradation reported by the archive extractors.
const ARCHIVE_WARNING_SOURCE: &str = "archive";

/// Build an `InternalDocument` from archive metadata and text contents.
///
/// Shared inner function — takes pre-computed children and warnings.
fn build_archive_doc_inner(
    extraction_metadata: ExtractedMetadata,
    members: ExtractedMembers,
    format_name: &'static str,
    mime_type: &str,
) -> InternalDocument {
    let ExtractedMembers {
        text,
        children,
        warnings: processing_warnings,
    } = members;
    let file_names: Vec<String> = extraction_metadata
        .file_list
        .iter()
        .map(|entry| entry.path.clone())
        .collect();

    let archive_metadata = ArchiveMetadata {
        format: Cow::Borrowed(format_name),
        file_count: extraction_metadata.file_count as u32,
        file_list: file_names,
        total_size: extraction_metadata.total_size,
        compressed_size: None,
    };

    let mut additional = AHashMap::new();
    let file_details: Vec<serde_json::Value> = extraction_metadata
        .file_list
        .iter()
        .map(|entry| {
            serde_json::json!({
                "path": entry.path,
                "size": entry.size,
                "is_dir": entry.is_dir,
            })
        })
        .collect();
    additional.insert(Cow::Borrowed(metadata_keys::FILES), serde_json::json!(file_details));

    let metadata = Metadata {
        format: Some(crate::types::FormatMetadata::Archive(archive_metadata)),
        additional,
        ..Default::default()
    };

    let mut doc = InternalDocument::new(format_name.to_lowercase());
    doc.mime_type = mime_type.to_string();
    doc.metadata = metadata;

    let mut idx = 0u32;
    let summary = format!(
        "{} Archive ({} files, {} bytes)",
        format_name, extraction_metadata.file_count, extraction_metadata.total_size
    );
    doc.push_element(InternalElement::text(ElementKind::Paragraph, summary, 0).with_index(idx));
    idx += 1;

    let mut file_list = String::from("Files:\n");
    for entry in &extraction_metadata.file_list {
        file_list.push_str(&format!("- {} ({} bytes)\n", entry.path, entry.size));
    }
    doc.push_element(lines_paragraph(file_list, idx));
    idx += 1;

    for (path, content) in text {
        let mut body = String::with_capacity(path.len() + content.len() + 10);
        body.push_str("=== ");
        body.push_str(&path);
        body.push_str(" ===\n");
        body.push_str(&content);
        drop(content);
        doc.push_element(lines_paragraph(body, idx));
        idx += 1;
    }

    doc.children = if children.is_empty() { None } else { Some(children) };
    doc.processing_warnings = processing_warnings;

    doc
}

/// A paragraph whose lines Markdown keeps: the file list, or a text member under its name.
fn lines_paragraph(text: String, index: u32) -> InternalElement {
    let mut element = InternalElement::text(ElementKind::Paragraph, text, 0).with_index(index);
    element
        .attributes
        .get_or_insert_with(AHashMap::new)
        .insert(MARKDOWN_LINE_BREAKS_ATTRIBUTE.to_string(), String::new());
    element
}

/// Returns true if `path` names an archive/tooling bookkeeping file (macOS `.DS_Store`,
/// `__MACOSX/` AppleDouble resource forks, `._`-prefixed AppleDouble sidecars, Python
/// `__pycache__/`/`.pyc`/`.pyo` bytecode, or Windows `Thumbs.db`/`desktop.ini`) rather than
/// a real document, so it can be filtered out of archive `children` before extraction.
fn is_archive_metadata_path(path: &str) -> bool {
    let components: Vec<&str> = path.split(['/', '\\']).collect();
    let basename = components.last().copied().unwrap_or(path);

    let has_bookkeeping_dir = components
        .iter()
        .any(|component| *component == "__MACOSX" || *component == "__pycache__");
    if has_bookkeeping_dir {
        return true;
    }

    if basename == ".DS_Store" || basename == "Thumbs.db" || basename == "desktop.ini" {
        return true;
    }

    if basename.starts_with("._") {
        return true;
    }

    let lower = basename.to_ascii_lowercase();
    lower.ends_with(".pyc") || lower.ends_with(".pyo")
}

/// The limits this container is read under, and the budget it charges.
///
/// The budget is the one inherited from an enclosing archive, or a fresh one sized from
/// `security_limits` when this is the outermost archive. `max_archive_size` is lowered to
/// what that budget has left, so a nested container's reads stop where the whole
/// extraction's budget ends instead of getting the full limit again.
/// Member reads spend this budget. Text conversion reuses the member buffers.
fn budgeted_limits(config: &ExtractionConfig) -> (SecurityLimits, Arc<ArchiveBudget>) {
    let mut limits = config.security_limits.clone().unwrap_or_default();
    let budget = config
        .runtime
        .archive_budget
        .clone()
        .unwrap_or_else(|| Arc::new(ArchiveBudget::new(&limits)));
    limits.max_archive_size = limits.max_archive_size.min(budget.remaining_decompressed());
    (limits, budget)
}

/// What an archive reader pulled out of the container: entry index, decoded text and raw bytes.
pub(crate) struct ArchiveContents {
    pub(crate) extraction_metadata: ExtractedMetadata,
    pub(crate) text_contents: AHashMap<String, String>,
    pub(crate) file_bytes: AHashMap<String, Vec<u8>>,
    pub(crate) skipped_paths: Vec<String>,
}

impl ArchiveContents {
    /// Take `path` out of the contents: its listing entry, text and bytes. Returns its bytes,
    /// or `None` when the member could not be read.
    #[cfg(feature = "office")]
    pub(crate) fn remove(&mut self, path: &str) -> Option<Vec<u8>> {
        self.extraction_metadata.file_list.retain(|entry| entry.path != path);
        let text = self.text_contents.remove(path);
        self.file_bytes.remove(path).or_else(|| text.map(String::into_bytes))
    }
}

/// The members of an archive as a document carries them.
pub(crate) struct ExtractedMembers {
    /// Decoded text of each text member, in archive order.
    pub(crate) text: Vec<(String, String)>,
    /// Each member extracted by its own extractor.
    pub(crate) children: Vec<crate::types::ArchiveEntry>,
    pub(crate) warnings: Vec<ProcessingWarning>,
}

/// Read a ZIP's members under the extraction's shared decompression budget.
pub(crate) fn read_zip_contents(
    content: &[u8],
    config: &ExtractionConfig,
) -> Result<(ArchiveContents, Arc<ArchiveBudget>)> {
    let (limits, budget) = budgeted_limits(config);

    let cursor = Cursor::new(content);
    let mut archive = zip::ZipArchive::new(cursor)
        .map_err(|e| crate::error::XbergError::parsing(format!("Failed to read ZIP archive: {}", e)))?;
    let validator = ZipBombValidator::new(limits.clone());
    validator
        .validate(&mut archive)
        .map_err(|e| crate::error::XbergError::validation(e.to_string()))?;

    let extraction_metadata = extract_zip_metadata(content, &limits)?;
    let mut decoder_budget = DecompressedBudget::shared(&budget);
    let members = extract_zip_members(
        content,
        &limits,
        &mut decoder_budget,
        Some(limits.max_content_size as u64),
    )?;
    Ok((
        ArchiveContents {
            extraction_metadata,
            text_contents: members.text,
            file_bytes: members.bytes,
            skipped_paths: members.skipped_paths,
        },
        budget,
    ))
}

/// Reads one container format under the extraction's shared decompression budget.
type ArchiveReader = fn(&[u8], &ExtractionConfig) -> Result<(ArchiveContents, Arc<ArchiveBudget>)>;

/// An xz stream names its own dictionary size, which is allocated before any output is produced.
/// 256 MiB is four times what `xz -9` asks for.
const XZ_MEMORY_LIMIT_KIB: u32 = 256 * 1024;

/// The tar stream inside `content`, which may be compressed with bzip2, xz or zstd. An inflated
/// stream is charged to `budget`, so nested archives share one limit.
fn decompress_tar<'a>(content: &'a [u8], limits: &SecurityLimits, budget: &ArchiveBudget) -> Result<Cow<'a, [u8]>> {
    // A plain tar is told apart first: its first member name may start like a compression magic.
    if content.get(257..262) == Some(b"ustar") {
        return Ok(Cow::Borrowed(content));
    }
    let max = limits.max_archive_size;
    let data = if content.starts_with(b"BZh") {
        read_decompressed(bzip2::read::MultiBzDecoder::new(content), max, budget)?
    } else if content.starts_with(&[0xFD, b'7', b'z', b'X', b'Z', 0x00]) {
        let decoder = lzma_rust2::XzReader::new_mem_limit(content, true, XZ_MEMORY_LIMIT_KIB);
        read_decompressed(decoder, max, budget)?
    } else if content.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let decoder = zstd::stream::read::Decoder::new(content)?;
            read_decompressed(decoder, max, budget)?
        }
        #[cfg(target_arch = "wasm32")]
        {
            return Err(crate::XbergError::UnsupportedFormat(
                "zstd-compressed TAR archives are not supported on wasm".to_string(),
            ));
        }
    } else {
        return Ok(Cow::Borrowed(content));
    };
    Ok(Cow::Owned(data))
}

/// Everything `decoder` yields, refused past `max` bytes. What was inflated is charged to
/// `budget` even when the stream is refused.
fn read_decompressed(decoder: impl std::io::Read, max: usize, budget: &ArchiveBudget) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    let read = std::io::Read::take(decoder, (max as u64).saturating_add(1)).read_to_end(&mut data);
    budget
        .charge_decompressed(data.len().min(max))
        .map_err(|e| crate::XbergError::validation(e.to_string()))?;
    read.map_err(|e| crate::XbergError::parsing(format!("Failed to decompress TAR archive: {e}")))?;
    if data.len() > max {
        return Err(crate::XbergError::validation(format!(
            "TAR archive total uncompressed size exceeds limit of {max} bytes"
        )));
    }
    Ok(data)
}

fn read_tar_contents(content: &[u8], config: &ExtractionConfig) -> Result<(ArchiveContents, Arc<ArchiveBudget>)> {
    let (limits, budget) = budgeted_limits(config);
    let tar = decompress_tar(content, &limits, &budget)?;
    let extraction_metadata = extract_tar_metadata(&tar, &limits)?;
    let text_limit = Some(limits.max_content_size as u64);
    let members = if matches!(tar, Cow::Owned(_)) {
        // The inflated stream is already charged, as for gzip: only sparse expansion adds to it. ~keep
        let member_budget = ArchiveBudget::new(&limits);
        extract_tar_members(
            &tar,
            &limits,
            &mut DecompressedBudget::shared(&member_budget),
            Some(&mut DecompressedBudget::shared(&budget)),
            text_limit,
        )?
    } else {
        extract_tar_members(
            &tar,
            &limits,
            &mut DecompressedBudget::shared(&budget),
            None,
            text_limit,
        )?
    };
    Ok((
        ArchiveContents {
            extraction_metadata,
            text_contents: members.text,
            file_bytes: members.bytes,
            skipped_paths: members.skipped_paths,
        },
        budget,
    ))
}

fn read_7z_contents(content: &[u8], config: &ExtractionConfig) -> Result<(ArchiveContents, Arc<ArchiveBudget>)> {
    let (limits, budget) = budgeted_limits(config);
    let mut archive = open_7z(content, &limits)?;
    let extraction_metadata = extract_7z_metadata(&archive, &limits)?;
    let mut decoder_budget = DecompressedBudget::shared(&budget);
    let members = extract_7z_members(&mut archive, &mut decoder_budget, Some(limits.max_content_size as u64))?;
    drop(archive);
    Ok((
        ArchiveContents {
            extraction_metadata,
            text_contents: members.text,
            file_bytes: members.bytes,
            skipped_paths: members.skipped_paths,
        },
        budget,
    ))
}

fn read_gzip_contents(content: &[u8], config: &ExtractionConfig) -> Result<(ArchiveContents, Arc<ArchiveBudget>)> {
    let (limits, budget) = budgeted_limits(config);
    let mut decoder_budget = DecompressedBudget::shared(&budget);
    let (extraction_metadata, text_contents, file_bytes) =
        extract_gzip_with_bytes(content, &limits, &mut decoder_budget)?;
    Ok((
        ArchiveContents {
            extraction_metadata,
            text_contents,
            file_bytes,
            skipped_paths: Vec::new(),
        },
        budget,
    ))
}

/// Read the container off the async worker, whatever its size (a compressed length says nothing
/// about the work), then extract its members on the caller.
async fn extract_archive(
    content: &[u8],
    owned: Option<bytes::Bytes>,
    format_name: &'static str,
    mime_type: &str,
    config: &ExtractionConfig,
    read: ArchiveReader,
) -> Result<InternalDocument> {
    let (contents, budget) = crate::core::runtime::offload_cpu(
        usize::MAX,
        || {
            let content = crate::core::io::owned_or_copy(owned, content);
            let config = config.clone();
            move || read(&content, &config)
        },
        || read(content, config),
    )
    .await?;
    Ok(build_archive_doc(contents, format_name, mime_type, config, &budget, 0).await)
}

/// Async version with recursive extraction of archive children.
async fn build_archive_doc(
    contents: ArchiveContents,
    format_name: &'static str,
    mime_type: &str,
    config: &ExtractionConfig,
    budget: &Arc<ArchiveBudget>,
    current_depth: usize,
) -> InternalDocument {
    let (extraction_metadata, members) = extract_members(contents, config, budget, current_depth).await;
    build_archive_doc_inner(extraction_metadata, members, format_name, mime_type)
}

/// Order the text members, name the members that could not be read, and, when
/// `config.max_archive_depth > current_depth`, extract each member by detecting its MIME type
/// and dispatching to the appropriate extractor.
pub(crate) async fn extract_members(
    contents: ArchiveContents,
    config: &ExtractionConfig,
    budget: &Arc<ArchiveBudget>,
    current_depth: usize,
) -> (ExtractedMetadata, ExtractedMembers) {
    let ArchiveContents {
        extraction_metadata,
        text_contents,
        file_bytes,
        skipped_paths,
    } = contents;
    let mut children = Vec::new();
    let mut processing_warnings = Vec::new();
    let mut filtered_paths: Vec<String> = Vec::new();

    // A non-directory entry that the archive index lists but whose bytes never made it
    // into `file_bytes` failed to decompress (bad CRC, truncated deflate stream, ...).
    // It is absent from the text contents *and* from `children`, so name it instead of
    // letting the document look complete (#114, #115).
    let unreadable_entries: Vec<String> = extraction_metadata
        .file_list
        .iter()
        .filter(|entry| {
            !entry.is_dir && !file_bytes.contains_key(&entry.path) && !text_contents.contains_key(&entry.path)
        })
        .map(|entry| entry.path.clone())
        .collect();
    if !unreadable_entries.is_empty() {
        let message = format!(
            "Skipped {} archive entr{} that could not be read: {}",
            unreadable_entries.len(),
            if unreadable_entries.len() == 1 { "y" } else { "ies" },
            crate::core::diagnostics::format_entry_list(&unreadable_entries)
        );
        crate::core::diagnostics::push_warning(&mut processing_warnings, ARCHIVE_WARNING_SOURCE, message);
    }

    if !skipped_paths.is_empty() {
        let message = format!(
            "Skipped the rest of each affected 7z solid block after a read failure in: {}",
            crate::core::diagnostics::format_entry_list(&skipped_paths)
        );
        crate::core::diagnostics::push_warning(&mut processing_warnings, ARCHIVE_WARNING_SOURCE, message);
    }

    let image_ocr_rules = config
        .images
        .as_ref()
        .map(|images| {
            crate::core::config::extraction::normalize_archive_image_ocr_rules(&images.archive_member_image_ocr)
        })
        .transpose();
    if let Err(error) = &image_ocr_rules {
        crate::core::diagnostics::push_warning(
            &mut processing_warnings,
            ARCHIVE_WARNING_SOURCE,
            format!("Cannot apply archive image OCR rules: {error}"),
        );
    }

    if config.max_archive_depth > current_depth
        && let Ok(image_ocr_rules) = image_ocr_rules
    {
        let image_ocr_rules = image_ocr_rules.unwrap_or_default();
        // Path order, not hash order: once the shared budget runs out, which entries were
        // extracted must not change from run to run.
        // Owned bytes are freed once their child is extracted; a text-only member is borrowed from `text_contents`.
        let text_only: Vec<(String, Cow<'_, [u8]>)> = text_contents
            .iter()
            .filter(|(path, _)| !file_bytes.contains_key(*path))
            .map(|(path, text)| (path.clone(), Cow::Borrowed(text.as_bytes())))
            .collect();
        let mut entries: Vec<(String, Cow<'_, [u8]>)> = file_bytes
            .into_iter()
            .map(|(path, bytes)| (path, Cow::Owned(bytes)))
            .chain(text_only)
            .collect();
        entries.sort_by(|(left, _), (right, _)| left.cmp(right));
        let mut child_config = config.child_for_container();
        child_config.max_archive_depth = config.max_archive_depth.saturating_sub(current_depth + 1);
        child_config.runtime.archive_budget = Some(Arc::clone(budget));

        for (path, bytes) in entries {
            // A timed-out extraction cancels this token (see
            // `ExtractionConfig::ensure_cancel_token`); each entry launches its own
            // recursive extraction, so stop starting new ones once cancelled rather
            // than working through every remaining entry.
            if config
                .runtime
                .cancel_token
                .as_ref()
                .is_some_and(crate::cancellation::CancellationToken::is_cancelled)
            {
                let message = "Extraction cancelled; remaining archive entries were not processed".to_string();
                crate::core::diagnostics::push_warning(&mut processing_warnings, ARCHIVE_WARNING_SOURCE, message);
                break;
            }

            if is_archive_metadata_path(&path) {
                filtered_paths.push(path.clone());
                continue;
            }

            let limits = child_config.security_limits.clone().unwrap_or_default();
            let Some(file_mime) = member_mime_type(&path, &bytes, None, &limits) else {
                filtered_paths.push(path.clone());
                continue;
            };

            let image_ocr = if image_ocr_rules.is_empty() {
                None
            } else {
                crate::core::config::extraction::canonical_archive_image_ocr_mime(&file_mime)
                    .ok()
                    .and_then(|mime| image_ocr_rules.get(&mime).copied())
            };
            let mut overridden_config = None;
            if let Some(enabled) = image_ocr {
                let mut member_config = child_config.clone();
                member_config.runtime.archive_member_image_ocr_override = Some(enabled);
                overridden_config = Some(member_config);
            }
            let member_config = overridden_config.as_ref().unwrap_or(&child_config);

            // Boxed: this is the recursive arm (build_archive_doc -> extract_bytes ->
            // build_archive_doc), so an unboxed child future is stored inline in this
            // one and every nesting level adds its whole size to the stack frame. A
            // single nested ZIP was already enough to overflow the stack in a debug
            // build. Heap-allocating the child keeps the per-level stack cost constant,
            // matching how every other recursive await in core::extractor is written.
            match Box::pin(crate::core::extractor::extract_bytes(&bytes, &file_mime, member_config)).await {
                Ok(result) => {
                    if let Err(error) = budget.charge_child_output(result.content.len()) {
                        let message = format!(
                            "Skipped '{}' and the remaining archive entries: extracted output across nested \
                             archives exceeds the max_content_size budget ({})",
                            path, error
                        );
                        crate::core::diagnostics::push_warning(
                            &mut processing_warnings,
                            ARCHIVE_WARNING_SOURCE,
                            message,
                        );
                        break;
                    }
                    children.push(crate::types::ArchiveEntry {
                        path: path.clone(),
                        mime_type: file_mime,
                        result: Box::new(result),
                    });
                }
                Err(e) => {
                    processing_warnings.push(ProcessingWarning {
                        source: Cow::Borrowed("archive_recursive_extraction"),
                        message: Cow::Owned(format!("Failed to extract '{}': {}", path, e)),
                    });
                }
            }
        }
    }

    if !filtered_paths.is_empty() {
        // `file_bytes` is a hash map, so its iteration order is not stable; sort so the
        // warning text is deterministic for a given archive.
        filtered_paths.sort();
        let message = format!(
            "Filtered {} bookkeeping/binary entr{} (e.g. .DS_Store, __MACOSX, __pycache__, .pyc) \
             from archive children: {}",
            filtered_paths.len(),
            if filtered_paths.len() == 1 { "y" } else { "ies" },
            crate::core::diagnostics::format_entry_list(&filtered_paths)
        );
        crate::core::diagnostics::push_warning(&mut processing_warnings, ARCHIVE_WARNING_SOURCE, message);
    }

    // `text_contents` is an `AHashMap`, and aHash randomizes iteration order per process, so
    // extracting the same archive twice produced the members in a different order each run.
    // Emit them in the archive's own order instead, which also makes the bodies agree with the
    // "Files:" listing. Members the listing does not cover sort after it by path, so the
    // ordering stays total even if the two disagree (#121).
    let listing_order: AHashMap<&str, usize> = extraction_metadata
        .file_list
        .iter()
        .enumerate()
        .map(|(position, entry)| (entry.path.as_str(), position))
        .collect();
    let mut text: Vec<(String, String)> = text_contents.into_iter().collect();
    text.sort_by(|(left, _), (right, _)| {
        let rank = |path: &String| listing_order.get(path.as_str()).copied().unwrap_or(usize::MAX);
        rank(left).cmp(&rank(right)).then_with(|| left.cmp(right))
    });

    (
        extraction_metadata,
        ExtractedMembers {
            text,
            children,
            warnings: processing_warnings,
        },
    )
}
#[cfg_attr(alef, alef(skip))]
/// ZIP archive extractor.
///
/// Extracts file lists and text content from ZIP archives.
pub struct ZipExtractor;

impl ZipExtractor {
    /// Create a new ZIP extractor.
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for ZipExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for ZipExtractor {
    fn name(&self) -> &str {
        "zip-extractor"
    }

    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for ZipExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_archive(content, None, "ZIP", mime_type, config, read_zip_contents).await
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_archive(
            &content,
            Some(content.clone()),
            "ZIP",
            mime_type,
            config,
            read_zip_contents,
        )
        .await
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["application/zip"]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg_attr(alef, alef(skip))]
/// TAR archive extractor.
///
/// Extracts file lists and text content from TAR archives.
pub struct TarExtractor;

impl TarExtractor {
    /// Create a new TAR extractor.
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for TarExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for TarExtractor {
    fn name(&self) -> &str {
        "tar-extractor"
    }

    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for TarExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_archive(content, None, "TAR", mime_type, config, read_tar_contents).await
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_archive(
            &content,
            Some(content.clone()),
            "TAR",
            mime_type,
            config,
            read_tar_contents,
        )
        .await
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[
            "application/x-tar",
            TAR_BZIP2_MIME_TYPE,
            TAR_XZ_MIME_TYPE,
            TAR_ZSTD_MIME_TYPE,
        ]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg_attr(alef, alef(skip))]
/// 7z archive extractor.
///
/// Extracts file lists and text content from 7z archives.
pub struct SevenZExtractor;

impl SevenZExtractor {
    /// Create a new 7z extractor.
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for SevenZExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for SevenZExtractor {
    fn name(&self) -> &str {
        "7z-extractor"
    }

    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for SevenZExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_archive(content, None, "7Z", mime_type, config, read_7z_contents).await
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_archive(
            &content,
            Some(content.clone()),
            "7Z",
            mime_type,
            config,
            read_7z_contents,
        )
        .await
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["application/x-7z-compressed"]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg_attr(alef, alef(skip))]
/// Gzip archive extractor.
///
/// Decompresses gzip files and extracts text content from the compressed data.
pub struct GzipExtractor;

impl GzipExtractor {
    /// Create a new gzip extractor.
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for GzipExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for GzipExtractor {
    fn name(&self) -> &str {
        "gzip-extractor"
    }

    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for GzipExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_archive(content, None, "GZIP", mime_type, config, read_gzip_contents).await
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_archive(
            &content,
            Some(content.clone()),
            "GZIP",
            mime_type,
            config,
            read_gzip_contents,
        )
        .await
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["application/gzip"]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod decompression_tests {
    use super::*;

    #[test]
    fn an_xz_stream_asking_for_a_dictionary_past_the_memory_limit_is_refused() {
        // "payload", with the block header rewritten to declare a 4 GiB dictionary.
        const XZ: &[u8] = &[
            253, 55, 122, 88, 90, 0, 0, 4, 230, 214, 180, 70, 2, 0, 33, 1, 40, 0, 0, 0, 230, 160, 17, 179, 1, 0, 6,
            112, 97, 121, 108, 111, 97, 100, 0, 0, 139, 31, 208, 131, 158, 73, 143, 55, 0, 1, 31, 7, 22, 46, 184, 115,
            31, 182, 243, 125, 1, 0, 0, 0, 0, 4, 89, 90,
        ];

        let limits = SecurityLimits::default();

        let error = decompress_tar(XZ, &limits, &ArchiveBudget::new(&limits)).expect_err("must be refused");

        assert!(error.to_string().contains("mem_limit"), "{error}");
    }

    #[test]
    fn an_inflated_tar_stream_is_charged_to_the_shared_budget() {
        let mut encoder = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::default());
        std::io::Write::write_all(&mut encoder, b"payload").expect("compress");
        let compressed = encoder.finish().expect("finish stream");

        for (max_archive_size, fits, left) in [(10, true, 3), (4, false, 0)] {
            let limits = SecurityLimits {
                max_archive_size,
                ..SecurityLimits::default()
            };
            let budget = ArchiveBudget::new(&limits);

            let inflated = decompress_tar(&compressed, &limits, &budget);

            assert_eq!(inflated.is_ok(), fits);
            assert_eq!(budget.remaining_decompressed(), left);
        }
    }
}
