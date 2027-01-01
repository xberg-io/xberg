//! Plain text from the single-text-range subset of Microsoft Works 2000 files.
//!
//! This reader accepts the `CHNKINK` Works 2000 container and one bounded UTF-16LE `TEXT`
//! range. It does not interpret formatting, text boxes, tables, headers, footnotes, or embedded
//! objects; unsupported control characters are rejected instead of silently discarded.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::mime::LEGACY_WORKS_MIME_TYPE;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::security::{SecurityBudget, SecurityError};
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use async_trait::async_trait;
use std::io::{Cursor, Read, Seek, SeekFrom};

const WORKS2000_MAGIC: &[u8; 7] = b"CHNKINK";
const INDEX_OFFSET: usize = 0x18;
const INDEX_HEADER_SIZE: usize = 8;
const INDEX_RECORD_SIZE: usize = 24;
const INDEX_END: u32 = u32::MAX;
const TEXT_READ_BUFFER_BYTES: usize = 8192;
const CONTENTS_STREAM: &str = "CONTENTS";
const COMPOBJ_STREAM: &str = "\u{1}CompObj";

/// Extracts the plain text run from a Works 2000 `.wps` document.
#[cfg_attr(alef, alef(skip))]
pub(crate) struct WorksExtractor;

impl Plugin for WorksExtractor {
    fn name(&self) -> &str {
        "works-extractor"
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
impl InternalDocumentExtractor for WorksExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        _mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        crate::cancellation::check_cancelled(config.runtime.cancel_token.as_ref())?;
        let limits = config.security_limits.clone().unwrap_or_default();
        let mut budget = SecurityBudget::from_config(config);
        let text = read_works_text(content, limits.max_archive_size, &mut budget)?;

        let mut builder = InternalDocumentBuilder::new("works2000");
        builder.set_mime_type(LEGACY_WORKS_MIME_TYPE);
        for paragraph in text.split("\n\n") {
            crate::cancellation::check_cancelled(config.runtime.cancel_token.as_ref())?;
            let paragraph = paragraph.trim();
            if !paragraph.is_empty() {
                builder.push_paragraph(paragraph, vec![], None, None);
            }
        }
        Ok(builder.build())
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[LEGACY_WORKS_MIME_TYPE]
    }
}

fn read_works_text(content: &[u8], max_bytes: usize, budget: &mut SecurityBudget) -> Result<String> {
    if content.len() > max_bytes {
        return Err(SecurityError::ArchiveTooLarge {
            size: content.len() as u64,
            max: max_bytes,
        }
        .into());
    }
    let mut compound = cfb::OpenOptions::new()
        .max_buffer_size(1024)
        .open_with(Cursor::new(content))?;
    compound
        .open_stream(COMPOBJ_STREAM)
        .map_err(|error| crate::XbergError::parsing(format!("Missing Works compound-object stream: {error}")))?;
    let mut contents = compound.open_stream(CONTENTS_STREAM).map_err(|error| {
        crate::XbergError::parsing(format!("Failed to open Works stream '{CONTENTS_STREAM}': {error}"))
    })?;
    let stream_len = contents.len();
    if stream_len > content.len() as u64 {
        return Err(SecurityError::ArchiveTooLarge {
            size: stream_len,
            max: content.len(),
        }
        .into());
    }
    parse_works2000_stream(&mut contents, stream_len, budget)
}

fn parse_works2000_stream<R: Read + Seek>(
    stream: &mut R,
    stream_len: u64,
    budget: &mut SecurityBudget,
) -> Result<String> {
    let (offset, length) = find_text_range(stream, stream_len, budget)?;
    decode_text_range(stream, offset, length, budget)
}

fn find_text_range<R: Read + Seek>(
    stream: &mut R,
    stream_len: u64,
    budget: &mut SecurityBudget,
) -> Result<(u64, usize)> {
    stream
        .seek(SeekFrom::Start(0))
        .map_err(|error| crate::XbergError::parsing(format!("Failed to seek Works stream: {error}")))?;
    let mut magic = [0; WORKS2000_MAGIC.len()];
    stream
        .read_exact(&mut magic)
        .map_err(|error| crate::XbergError::parsing(format!("Failed to read Works header: {error}")))?;
    if &magic != WORKS2000_MAGIC {
        return Err(crate::XbergError::UnsupportedFormat(
            "Only Microsoft Works 2000 text documents are supported".to_string(),
        ));
    }
    let index_end = INDEX_OFFSET + INDEX_HEADER_SIZE;
    if index_end as u64 > stream_len {
        return Err(crate::XbergError::parsing("Truncated Works index header"));
    }
    stream
        .seek(SeekFrom::Start(INDEX_OFFSET as u64))
        .map_err(|error| crate::XbergError::parsing(format!("Failed to seek Works index: {error}")))?;
    let mut index_header = [0; INDEX_HEADER_SIZE];
    stream
        .read_exact(&mut index_header)
        .map_err(|error| crate::XbergError::parsing(format!("Failed to read Works index header: {error}")))?;
    let count = read_u16(&index_header, 2)? as usize;
    let next = read_u32(&index_header, 4)?;
    if next != INDEX_END {
        return Err(crate::XbergError::UnsupportedFormat(
            "Linked Works 2000 indexes are not supported".to_string(),
        ));
    }
    let record_bytes = count
        .checked_mul(INDEX_RECORD_SIZE)
        .ok_or_else(|| crate::XbergError::parsing("Works index record count overflows its bound"))?;
    let records_end = index_end
        .checked_add(record_bytes)
        .filter(|end| *end as u64 <= stream_len)
        .ok_or_else(|| crate::XbergError::parsing("Truncated Works index records"))?;
    let mut text_range = None;
    for _ in 0..count {
        budget.step()?;
        let mut record = [0; INDEX_RECORD_SIZE];
        stream
            .read_exact(&mut record)
            .map_err(|error| crate::XbergError::parsing(format!("Failed to read Works index entry: {error}")))?;
        if read_u16(&record, 0)? as usize != INDEX_RECORD_SIZE {
            return Err(crate::XbergError::parsing("Invalid Works index record size"));
        }
        if let Some(range) = text_range_from_record(&record, records_end, stream_len)?
            && text_range.replace(range).is_some()
        {
            return Err(crate::XbergError::UnsupportedFormat(
                "Multiple Works text ranges are not supported".to_string(),
            ));
        }
    }

    text_range.ok_or_else(|| crate::XbergError::parsing("Works document has no text range"))
}

fn text_range_from_record(record: &[u8], records_end: usize, stream_len: u64) -> Result<Option<(u64, usize)>> {
    if &record[2..6] != b"TEXT" && &record[12..16] != b"TEXT" {
        return Ok(None);
    }
    if &record[2..6] != b"TEXT" || &record[12..16] != b"TEXT" || read_u16(record, 6)? != 0 {
        return Err(crate::XbergError::parsing("Invalid Works text index entry"));
    }
    let offset = usize::try_from(read_u32(record, 16)?)
        .map_err(|_| crate::XbergError::parsing("Works text offset is not addressable"))?;
    let length = usize::try_from(read_u32(record, 20)?)
        .map_err(|_| crate::XbergError::parsing("Works text length is not addressable"))?;
    let end = offset
        .checked_add(length)
        .ok_or_else(|| crate::XbergError::parsing("Works text range overflows"))?;
    if offset < records_end {
        return Err(crate::XbergError::parsing(
            "Works text range overlaps its index records",
        ));
    }
    if length % 2 != 0 {
        return Err(crate::XbergError::parsing("Works UTF-16LE text range has odd length"));
    }
    if end as u64 > stream_len {
        return Err(crate::XbergError::parsing("Works text range exceeds CONTENTS"));
    }
    Ok(Some((offset as u64, length)))
}

fn decode_text_range<R: Read + Seek>(
    stream: &mut R,
    offset: u64,
    length: usize,
    budget: &mut SecurityBudget,
) -> Result<String> {
    stream
        .seek(SeekFrom::Start(offset))
        .map_err(|error| crate::XbergError::parsing(format!("Failed to seek Works text: {error}")))?;
    let mut remaining = length;
    let mut buffer = [0; TEXT_READ_BUFFER_BYTES];
    let mut text = String::new();
    let mut high_surrogate = None;
    let mut previous_was_cr = false;
    while remaining > 0 {
        let read_len = remaining.min(buffer.len());
        stream
            .read_exact(&mut buffer[..read_len])
            .map_err(|error| crate::XbergError::parsing(format!("Failed to read Works text: {error}")))?;
        remaining -= read_len;
        let (pairs, _) = buffer[..read_len].as_chunks::<2>();
        for &pair in pairs {
            let unit = u16::from_le_bytes(pair);
            let character = match (high_surrogate.take(), unit) {
                (Some(high), low @ 0xdc00..=0xdfff) => {
                    let scalar = 0x10000 + (((high as u32 - 0xd800) << 10) | (low as u32 - 0xdc00));
                    char::from_u32(scalar)
                        .ok_or_else(|| crate::XbergError::parsing("Invalid Works UTF-16LE surrogate pair"))?
                }
                (Some(_), _) => return Err(crate::XbergError::parsing("Invalid Works UTF-16LE surrogate pair")),
                (None, high @ 0xd800..=0xdbff) => {
                    high_surrogate = Some(high);
                    continue;
                }
                (None, 0xdc00..=0xdfff) => {
                    return Err(crate::XbergError::parsing("Unpaired Works UTF-16LE low surrogate"));
                }
                (None, scalar) => char::from_u32(scalar as u32)
                    .ok_or_else(|| crate::XbergError::parsing("Invalid Works UTF-16LE scalar"))?,
            };
            budget.step()?;
            if unsupported_control(character) {
                return Err(crate::XbergError::UnsupportedFormat(
                    "Works text contains unsupported control or object characters".to_string(),
                ));
            }
            if character == '\n' && previous_was_cr {
                previous_was_cr = false;
                continue;
            }
            let normalized = if character == '\r' { '\n' } else { character };
            previous_was_cr = character == '\r';
            budget.account_text(normalized.len_utf8())?;
            text.push(normalized);
        }
    }
    if high_surrogate.is_some() {
        return Err(crate::XbergError::parsing("Unpaired Works UTF-16LE high surrogate"));
    }
    Ok(text)
}

fn unsupported_control(character: char) -> bool {
    character == '\0' || (character.is_control() && !matches!(character, '\r' | '\n' | '\t')) || character == '\u{fffc}'
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16> {
    let end = offset
        .checked_add(2)
        .ok_or_else(|| crate::XbergError::parsing("Works field offset overflow"))?;
    let bytes = bytes
        .get(offset..end)
        .ok_or_else(|| crate::XbergError::parsing("Truncated Works field"))?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| crate::XbergError::parsing("Works field offset overflow"))?;
    let bytes = bytes
        .get(offset..end)
        .ok_or_else(|| crate::XbergError::parsing("Truncated Works field"))?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_contents(contents: &[u8]) -> Result<String> {
        let config = ExtractionConfig::default();
        let mut budget = SecurityBudget::from_config(&config);
        parse_works2000_stream(&mut Cursor::new(contents), contents.len() as u64, &mut budget)
    }

    type FixtureRecord<'a> = (&'a [u8; 4], &'a [u8; 4], u16, &'a [u8]);

    fn contents(records: &[FixtureRecord<'_>]) -> Vec<u8> {
        let records_start = INDEX_OFFSET + INDEX_HEADER_SIZE;
        let index_end = records_start + records.len() * INDEX_RECORD_SIZE;
        let text_len = records.iter().map(|record| record.3.len()).sum::<usize>();
        let mut bytes = vec![0; index_end + text_len];
        bytes[..WORKS2000_MAGIC.len()].copy_from_slice(WORKS2000_MAGIC);
        bytes[INDEX_OFFSET + 2..INDEX_OFFSET + 4].copy_from_slice(&(records.len() as u16).to_le_bytes());
        bytes[INDEX_OFFSET + 4..INDEX_OFFSET + 8].copy_from_slice(&INDEX_END.to_le_bytes());
        let mut payload_offset = index_end;
        for (index, (name, kind, id, payload)) in records.iter().enumerate() {
            let record_offset = records_start + index * INDEX_RECORD_SIZE;
            bytes[record_offset..record_offset + 2].copy_from_slice(&(INDEX_RECORD_SIZE as u16).to_le_bytes());
            bytes[record_offset + 2..record_offset + 6].copy_from_slice(*name);
            bytes[record_offset + 6..record_offset + 8].copy_from_slice(&id.to_le_bytes());
            bytes[record_offset + 12..record_offset + 16].copy_from_slice(*kind);
            bytes[record_offset + 16..record_offset + 20].copy_from_slice(&(payload_offset as u32).to_le_bytes());
            bytes[record_offset + 20..record_offset + 24].copy_from_slice(&(payload.len() as u32).to_le_bytes());
            bytes[payload_offset..payload_offset + payload.len()].copy_from_slice(payload);
            payload_offset += payload.len();
        }
        bytes
    }

    fn utf16(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn parses_one_utf16_text_range_and_preserves_line_breaks() {
        let payload = utf16("Works text\r\nsecond line\tend");
        let bytes = contents(&[(b"TEXT", b"TEXT", 0, &payload)]);
        assert_eq!(parse_contents(&bytes).unwrap(), "Works text\nsecond line\tend");
    }

    #[test]
    fn rejects_other_works_versions_and_linked_index_blocks() {
        let mut bytes = contents(&[(b"TEXT", b"TEXT", 0, &utf16("plain"))]);
        bytes[..7].copy_from_slice(b"CHNKWKS");
        assert!(matches!(
            parse_contents(&bytes),
            Err(crate::XbergError::UnsupportedFormat(_))
        ));

        bytes[..7].copy_from_slice(WORKS2000_MAGIC);
        bytes[INDEX_OFFSET + 4..INDEX_OFFSET + 8].copy_from_slice(&0_u32.to_le_bytes());
        assert!(matches!(
            parse_contents(&bytes),
            Err(crate::XbergError::UnsupportedFormat(_))
        ));
    }

    #[test]
    fn rejects_duplicate_missing_out_of_bounds_and_odd_text_ranges() {
        let payload = utf16("plain");
        let duplicate = contents(&[(b"TEXT", b"TEXT", 0, &payload), (b"TEXT", b"TEXT", 0, &payload)]);
        assert!(matches!(
            parse_contents(&duplicate),
            Err(crate::XbergError::UnsupportedFormat(_))
        ));

        let missing = contents(&[(b"FDPP", b"FDPP", 0, &payload)]);
        assert!(parse_contents(&missing).is_err());

        let mut out_of_bounds = contents(&[(b"TEXT", b"TEXT", 0, &payload)]);
        let record_offset = INDEX_OFFSET + INDEX_HEADER_SIZE;
        out_of_bounds[record_offset + 16..record_offset + 20].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse_contents(&out_of_bounds).is_err());

        let odd = contents(&[(b"TEXT", b"TEXT", 0, b"abc")]);
        assert!(parse_contents(&odd).is_err());

        let mut bad_record_size = contents(&[(b"TEXT", b"TEXT", 0, &payload)]);
        bad_record_size[INDEX_OFFSET + INDEX_HEADER_SIZE..INDEX_OFFSET + INDEX_HEADER_SIZE + 2]
            .copy_from_slice(&23_u16.to_le_bytes());
        assert!(parse_contents(&bad_record_size).is_err());
    }

    #[test]
    fn rejects_invalid_utf16_and_object_controls() {
        let surrogate = contents(&[(b"TEXT", b"TEXT", 0, &[0x00, 0xd8])]);
        assert!(parse_contents(&surrogate).is_err());

        let object = contents(&[(b"TEXT", b"TEXT", 0, &utf16("text\u{fffc}"))]);
        assert!(matches!(
            parse_contents(&object),
            Err(crate::XbergError::UnsupportedFormat(_))
        ));
    }

    #[test]
    fn decodes_a_surrogate_pair_across_the_read_buffer_boundary() {
        let text = format!("{}😀tail", "a".repeat(TEXT_READ_BUFFER_BYTES / 2 - 1));
        let bytes = contents(&[(b"TEXT", b"TEXT", 0, &utf16(&text))]);
        assert_eq!(parse_contents(&bytes).unwrap(), text);
    }

    #[test]
    fn reads_only_the_named_compound_streams() {
        use std::io::Write;

        let contents = contents(&[(b"TEXT", b"TEXT", 0, &utf16("synthetic Works text"))]);
        let mut compound = cfb::CompoundFile::create(Cursor::new(Vec::new())).expect("create compound file");
        compound
            .create_stream(format!("/{CONTENTS_STREAM}"))
            .expect("create CONTENTS")
            .write_all(&contents)
            .expect("write CONTENTS");
        compound
            .create_stream(format!("/{COMPOBJ_STREAM}"))
            .expect("create CompObj")
            .write_all(b"synthetic metadata")
            .expect("write CompObj");
        compound.flush().expect("flush compound file");

        let bytes = compound.into_inner().into_inner();
        let config = ExtractionConfig::default();
        let mut budget = SecurityBudget::from_config(&config);
        assert_eq!(
            read_works_text(&bytes, bytes.len(), &mut budget).unwrap(),
            "synthetic Works text"
        );
        let mut budget = SecurityBudget::from_config(&config);
        let error = read_works_text(&bytes, bytes.len() - 1, &mut budget).unwrap_err();
        assert!(matches!(
            error,
            crate::XbergError::Security { source: Some(source), .. }
                if matches!(source.downcast_ref::<SecurityError>(),
                    Some(SecurityError::ArchiveTooLarge { size, max })
                        if *size == bytes.len() as u64 && *max == bytes.len() - 1)
        ));

        let mut missing_metadata = cfb::CompoundFile::create(Cursor::new(Vec::new())).expect("create compound file");
        missing_metadata
            .create_stream(format!("/{CONTENTS_STREAM}"))
            .expect("create CONTENTS")
            .write_all(&contents)
            .expect("write CONTENTS");
        let mut budget = SecurityBudget::from_config(&config);
        let missing_metadata = missing_metadata.into_inner().into_inner();
        assert!(read_works_text(&missing_metadata, missing_metadata.len(), &mut budget).is_err());
    }

    #[test]
    fn charges_streamed_text_against_output_and_iteration_budgets() {
        use std::io::Write;

        let contents = contents(&[(b"TEXT", b"TEXT", 0, &utf16("plain"))]);
        let mut compound = cfb::CompoundFile::create(Cursor::new(Vec::new())).expect("create compound file");
        compound
            .create_stream(format!("/{CONTENTS_STREAM}"))
            .expect("create CONTENTS")
            .write_all(&contents)
            .expect("write CONTENTS");
        compound
            .create_stream(format!("/{COMPOBJ_STREAM}"))
            .expect("create CompObj")
            .write_all(b"synthetic metadata")
            .expect("write CompObj");
        let bytes = compound.into_inner().into_inner();

        let config = ExtractionConfig {
            security_limits: Some(crate::security::SecurityLimits {
                max_content_size: 4,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut budget = SecurityBudget::from_config(&config);
        let error = read_works_text(&bytes, bytes.len(), &mut budget).unwrap_err();
        assert!(matches!(
            error,
            crate::XbergError::Security { source: Some(source), .. }
                if matches!(source.downcast_ref::<crate::security::SecurityError>(),
                    Some(crate::security::SecurityError::ContentTooLarge { size: 5, max: 4 }))
        ));

        let config = ExtractionConfig {
            security_limits: Some(crate::security::SecurityLimits {
                max_iterations: 3,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut budget = SecurityBudget::from_config(&config);
        let error = read_works_text(&bytes, bytes.len(), &mut budget).unwrap_err();
        assert!(matches!(
            error,
            crate::XbergError::Security { source: Some(source), .. }
                if matches!(source.downcast_ref::<crate::security::SecurityError>(),
                    Some(crate::security::SecurityError::TooManyIterations { count: 4, max: 3 }))
        ));
    }
}
