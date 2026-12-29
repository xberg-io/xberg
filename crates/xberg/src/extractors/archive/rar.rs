//! Single-volume RAR5 inventory and extraction of stored regular files.

use std::{
    collections::HashSet,
    io::{self, Cursor, Read, Seek, SeekFrom},
    sync::Arc,
};

use async_trait::async_trait;
use bytes::Bytes;
use rars::{Archive, ArchiveReadOptions, ArchiveReader, rar50::Block};

use super::{ArchiveContents, ExtractedMembers, budgeted_limits, build_archive_doc, build_archive_doc_inner};
use crate::cancellation::CancellationToken;
use crate::core::{
    config::ExtractionConfig,
    mime::{RAR_MIME_TYPE, RAR5_SIGNATURE},
};
use crate::extraction::archive::{ArchiveEntry, ArchiveMetadata, MemberContents};
use crate::extractors::security::{ArchiveBudget, SecurityError, SecurityLimits};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::internal::InternalDocument;
use crate::{Result, XbergError};

const FORMAT: &str = "RAR5";
const HEADER_BYTES: usize = 16 * 1024 * 1024;
const READ_CHUNK: usize = 16 * 1024;

pub(crate) struct Rar5Extractor;

impl Plugin for Rar5Extractor {
    fn name(&self) -> &str {
        "rar5-extractor"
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

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for Rar5Extractor {
    async fn extract_content(&self, content: &[u8], _: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
        extract(content, None, config).await
    }

    async fn extract_shared(&self, content: Bytes, _: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
        extract(&content, Some(content.clone()), config).await
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[RAR_MIME_TYPE, "application/x-rar-compressed", "application/x-rar"]
    }

    fn priority(&self) -> i32 {
        50
    }
}

async fn extract(content: &[u8], shared: Option<Bytes>, config: &ExtractionConfig) -> Result<InternalDocument> {
    let (limits, budget) = budgeted_limits(config);
    if content.len() > limits.max_archive_size {
        return Err(SecurityError::ArchiveTooLarge {
            size: content.len() as u64,
            max: limits.max_archive_size,
        }
        .into());
    }
    let contents = crate::core::runtime::offload_cpu(
        usize::MAX,
        || {
            let bytes = crate::core::io::owned_or_copy(shared.clone(), content);
            let config = config.clone();
            let limits = limits.clone();
            let budget = Arc::clone(&budget);
            move || read_rar(bytes, &config, &limits, &budget)
        },
        || {
            read_rar(
                crate::core::io::owned_or_copy(shared.clone(), content),
                config,
                &limits,
                &budget,
            )
        },
    )
    .await?;
    if config.max_archive_depth == 0 {
        return Ok(build_archive_doc_inner(
            contents.extraction_metadata,
            ExtractedMembers {
                text: Vec::new(),
                children: Vec::new(),
                warnings: Vec::new(),
            },
            FORMAT,
            RAR_MIME_TYPE,
        ));
    }
    Ok(build_archive_doc(contents, FORMAT, RAR_MIME_TYPE, config, &budget, 0).await)
}

struct Source {
    cursor: Cursor<Bytes>,
    cancel: Option<CancellationToken>,
}

impl Source {
    fn check(&self) -> io::Result<()> {
        if self.cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return Err(io::Error::other(SecurityError::Cancelled));
        }
        Ok(())
    }
}

impl Read for Source {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.check()?;
        let limit = bytes.len().min(READ_CHUNK);
        self.cursor.read(&mut bytes[..limit])
    }
}

impl Seek for Source {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.check()?;
        self.cursor.seek(position)
    }
}

fn invalid(message: impl std::fmt::Display) -> XbergError {
    XbergError::parsing(format!("Invalid or unsupported RAR5 archive: {message}"))
}

fn cancelled(config: &ExtractionConfig) -> bool {
    config
        .runtime
        .cancel_token
        .as_ref()
        .is_some_and(CancellationToken::is_cancelled)
}

fn read_error(error: impl std::fmt::Display, config: &ExtractionConfig) -> XbergError {
    if cancelled(config) {
        XbergError::Cancelled
    } else {
        invalid(error)
    }
}

fn read_header_error(error: rars::Error, config: &ExtractionConfig) -> XbergError {
    if let Some(detail) = error.limit_detail() {
        let count = usize::try_from(detail.required).unwrap_or(usize::MAX);
        let max = usize::try_from(detail.limit).unwrap_or(usize::MAX);
        match detail.kind {
            rars::LimitKind::HeaderCount => return SecurityError::TooManyIterations { count, max }.into(),
            rars::LimitKind::HeaderBytes => return SecurityError::ContentTooLarge { size: count, max }.into(),
            _ => {}
        }
    }
    read_error(error, config)
}

fn work_limit(count: usize, limits: &SecurityLimits) -> Result<()> {
    if count > limits.max_iterations {
        return Err(SecurityError::TooManyIterations {
            count,
            max: limits.max_iterations,
        }
        .into());
    }
    Ok(())
}

fn final_volume_end(fields: &[u8]) -> bool {
    // The pinned reader tolerates a missing end-flags vint. Require a real zero
    // value, including any format-permitted leading continuation bytes.
    fields
        .split_last()
        .is_some_and(|(&last, prefix)| last == 0 && prefix.len() < 10 && prefix.iter().all(|&byte| byte == 0x80))
}

fn read_rar(
    bytes: Bytes,
    config: &ExtractionConfig,
    limits: &SecurityLimits,
    budget: &ArchiveBudget,
) -> Result<ArchiveContents> {
    if !bytes.starts_with(RAR5_SIGNATURE) {
        return Err(invalid("expected a RAR5 signature at the start of the file"));
    }
    let input_len = bytes.len();
    let source = Source {
        cursor: Cursor::new(bytes.clone()),
        cancel: config.runtime.cancel_token.clone(),
    };
    let max_headers = limits
        .max_files_in_archive
        .saturating_mul(2)
        .saturating_add(2)
        .min(limits.max_iterations);
    let options = ArchiveReadOptions::new()
        .with_max_header_count(max_headers as u64)
        .with_max_header_bytes(HEADER_BYTES.min(limits.max_content_size).min(input_len) as u64);
    let archive =
        ArchiveReader::read_reader_with_options(source, options).map_err(|error| read_header_error(error, config))?;
    let Archive::Rar50Plus(headers) = &archive else {
        return Err(invalid("expected a RAR5 archive"));
    };
    if headers.main.is_volume()
        || headers.main.volume_number.is_some()
        || headers.main.is_solid()
        || headers.main.encrypted_headers
    {
        return Err(invalid("split, solid, and encrypted archives are unsupported"));
    }
    if archive.truncation().is_some()
        || !archive.header_damage().is_empty()
        || !matches!(headers.blocks.last(), Some(Block::End(end))
            if !end.has_next_volume() && end.block.data_range.is_empty()
                && end.block.data_range.end == input_len
                && bytes.get(end.block.header_range.clone()).is_some_and(final_volume_end))
    {
        return Err(invalid("expected one complete volume ending at the archive boundary"));
    }

    let mut files = Vec::new();
    let mut paths = HashSet::new();
    let mut total_size = 0u64;
    let mut work = headers.blocks.len().saturating_add(1);
    let mut previous_end = headers.main.block.data_range.end;
    for block in &headers.blocks {
        work = work.saturating_add(1);
        work_limit(work, limits)?;
        if cancelled(config) {
            return Err(XbergError::Cancelled);
        }
        let file = match block {
            Block::File(file) => file,
            Block::End(_) => break,
            Block::Service(service)
                if !service.encrypted
                    && !service.is_split_before()
                    && !service.is_split_after()
                    && service.block.data_range.start >= previous_end
                    && service.block.data_range.end <= input_len =>
            {
                previous_end = service.block.data_range.end;
                continue;
            }
            _ => return Err(invalid("unsupported archive block")),
        };
        if files.len() == limits.max_files_in_archive {
            return Err(SecurityError::TooManyFiles {
                count: files.len().saturating_add(1),
                max: limits.max_files_in_archive,
            }
            .into());
        }
        let size = file
            .known_unpacked_size()
            .ok_or_else(|| invalid("unknown member length"))?;
        let range = &file.block.data_range;
        if file.encrypted
            || file.is_redirection()
            || file.is_split_before()
            || file.is_split_after()
            || file.is_solid()
            || !file.is_stored()
            // RAR 7 shares the signature but uses a different algorithm-version field.
            || file.compression_info & 0x3f != 0
            || (file.is_directory() && size != 0)
            || size != file.packed_size()
            || range.start < previous_end
            || range.end > input_len
            || size != range.len() as u64
        {
            return Err(invalid("expected a stored, unencrypted, independent file or directory"));
        }
        previous_end = range.end;
        let name = std::str::from_utf8(file.name_bytes()).map_err(invalid)?;
        if name.len() > limits.max_entity_length {
            return Err(SecurityError::EntityTooLong {
                length: name.len(),
                max: limits.max_entity_length,
            }
            .into());
        }
        let relative = name.trim_end_matches(['/', '\\']);
        if !file.is_directory() && relative != name {
            return Err(invalid("a file name must not end with a directory separator"));
        }
        let mut depth = 0;
        for component in relative.split(['/', '\\']) {
            depth += 1;
            if depth > limits.max_nesting_depth {
                return Err(SecurityError::NestingTooDeep {
                    depth,
                    max: limits.max_nesting_depth,
                }
                .into());
            }
            if matches!(component, "" | "." | "..")
                || component.contains(':')
                || component.chars().any(char::is_control)
            {
                return Err(invalid("invalid member path"));
            }
        }
        let path = relative.replace('\\', "/");
        let entry = ArchiveEntry {
            path: name.to_owned(),
            size,
            is_dir: file.is_directory(),
        };
        if !paths.insert(path) {
            return Err(invalid("duplicate member path"));
        }
        total_size = total_size
            .checked_add(size)
            .ok_or_else(|| invalid("declared archive size overflow"))?;
        if total_size > limits.max_archive_size as u64 {
            return Err(SecurityError::ArchiveTooLarge {
                size: total_size,
                max: limits.max_archive_size,
            }
            .into());
        }
        if !entry.is_dir && config.max_archive_depth != 0 {
            if size > limits.max_content_size as u64 {
                return Err(SecurityError::ContentTooLarge {
                    size: range.len(),
                    max: limits.max_content_size,
                }
                .into());
            }
            // open_member walks the bounded archive index from the start for each file.
            let chunks = range.len().div_ceil(READ_CHUNK).saturating_add(1);
            work = work.saturating_add(headers.blocks.len()).saturating_add(chunks);
        }
        files.push(entry);
    }
    work_limit(work, limits)?;

    let mut members = MemberContents::new(Some(limits.max_content_size as u64));
    if config.max_archive_depth != 0 {
        for (index, entry) in files.iter().enumerate().filter(|(_, file)| !file.is_dir) {
            if cancelled(config) {
                return Err(XbergError::Cancelled);
            }
            let size = entry.size as usize;
            budget.charge_decompressed(size)?;
            let options = ArchiveReadOptions::new().with_max_member_output_bytes(entry.size);
            let mut reader = archive
                .open_member(index, options)
                .map_err(|error| read_error(error, config))?;
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(size)
                .map_err(|_| invalid("could not allocate member buffer"))?;
            let mut chunk = [0; READ_CHUNK];
            loop {
                // Stored readers verify integrity on the final sequential read, including at EOF for empty files.
                let count = reader.read(&mut chunk).map_err(|error| read_error(error, config))?;
                if count == 0 {
                    break;
                }
                if cancelled(config) {
                    return Err(XbergError::Cancelled);
                }
                if count > size.saturating_sub(bytes.len()) {
                    return Err(invalid("member read exceeded declared length"));
                }
                bytes.extend_from_slice(&chunk[..count]);
            }
            if bytes.len() != size {
                return Err(invalid("member ended before its declared length"));
            }
            members.insert(entry.path.clone(), bytes, FORMAT)?;
        }
    }

    Ok(ArchiveContents {
        extraction_metadata: ArchiveMetadata {
            format: FORMAT.to_owned(),
            file_count: files.len(),
            file_list: files,
            total_size,
        },
        text_contents: members.text,
        file_bytes: members.bytes,
        skipped_paths: members.skipped_paths,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = u32::MAX;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & (0u32.wrapping_sub(crc & 1)));
            }
        }
        !crc
    }

    fn header(out: &mut Vec<u8>, fields: &[u8]) {
        assert!(fields.len() < 128);
        let mut data = vec![fields.len() as u8];
        data.extend_from_slice(fields);
        out.extend_from_slice(&crc32(&data).to_le_bytes());
        out.extend_from_slice(&data);
    }

    fn fixture(main_flags: u8) -> Bytes {
        let mut output = RAR5_SIGNATURE.to_vec();
        header(&mut output, &[1, 0, main_flags]);
        let name = b"folder/note.txt";
        let text = b"Synthetic stored text.";
        // File header, inline payload, known size, CRC, method 0, Windows attributes.
        let mut file = vec![2, 2, text.len() as u8, 4, text.len() as u8, 32];
        file.extend_from_slice(&crc32(text).to_le_bytes());
        file.extend_from_slice(&[0, 0, name.len() as u8]);
        file.extend_from_slice(name);
        header(&mut output, &file);
        output.extend_from_slice(text);
        header(&mut output, &[5, 0, 0]);
        Bytes::from(output)
    }

    #[test]
    fn stored_rar5_lists_and_reads_a_verified_member() {
        let config = ExtractionConfig {
            max_archive_depth: 1,
            ..Default::default()
        };
        let (limits, budget) = budgeted_limits(&config);
        let bytes = fixture(0);
        assert_eq!(
            crate::core::mime::detect_mime_type_from_bytes(&bytes).unwrap(),
            RAR_MIME_TYPE
        );
        let contents = read_rar(bytes.clone(), &config, &limits, &budget).unwrap();
        assert_eq!(contents.extraction_metadata.file_list[0].path, "folder/note.txt");
        assert_eq!(contents.text_contents["folder/note.txt"], "Synthetic stored text.");
        assert_eq!(limits.max_archive_size - budget.remaining_decompressed(), 22);

        let metadata_only = ExtractionConfig {
            max_archive_depth: 0,
            ..Default::default()
        };
        let (limits, budget) = budgeted_limits(&metadata_only);
        let contents = read_rar(bytes, &metadata_only, &limits, &budget).unwrap();
        assert_eq!(contents.extraction_metadata.file_count, 1);
        assert!(contents.text_contents.is_empty());
        assert_eq!(budget.remaining_decompressed(), limits.max_archive_size);
    }

    #[test]
    fn stored_rar5_refuses_unsupported_profiles_before_spending_the_budget() {
        let config = ExtractionConfig {
            max_archive_depth: 1,
            ..Default::default()
        };
        let (limits, budget) = budgeted_limits(&config);
        for flags in [1, 4] {
            let error = read_rar(fixture(flags), &config, &limits, &budget).err().unwrap();
            assert!(error.to_string().contains("split, solid, and encrypted"), "{error}");
        }
        let limits = SecurityLimits {
            max_iterations: 7,
            ..limits
        };
        let error = read_rar(fixture(0), &config, &limits, &budget).err().unwrap();
        assert!(matches!(error, XbergError::Security { .. }));
        assert_eq!(budget.remaining_decompressed(), limits.max_archive_size);
    }

    #[test]
    fn stored_rar5_checks_cancellation_before_payload_reads() {
        let token = CancellationToken::new();
        token.cancel();
        let mut config = ExtractionConfig::default();
        config.runtime.cancel_token = Some(token);
        let (limits, budget) = budgeted_limits(&config);
        assert!(matches!(
            read_rar(fixture(0), &config, &limits, &budget),
            Err(XbergError::Cancelled)
        ));
        assert_eq!(budget.remaining_decompressed(), limits.max_archive_size);
    }
}
