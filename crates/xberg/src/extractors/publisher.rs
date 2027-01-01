//! Text extraction for a bounded Publisher 2002-layout Quill variant.

use std::io::{Cursor, Read, Seek, SeekFrom};
use std::ops::Range;

use async_trait::async_trait;

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::mime::PUBLISHER_MIME_TYPE;
use crate::error::XbergError;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::security::{SecurityBudget, SecurityError};
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;

const CONTENTS: &str = "/Contents";
const QUILL: &str = "/Quill/QuillSub/CONTENTS";
const ESCHER: &str = "/Escher/EscherStm";
const QUILL_HEADER_LEN: usize = 0x20;
const DESCRIPTOR_LEN: usize = 24;
const MAX_DESCRIPTORS: usize = 20;
const CFB_STREAM_BUFFER_LEN: usize = 1024;

fn document_header(compound: &mut cfb::CompoundFile<impl Read + Seek>) -> Result<()> {
    let mut signature = [0; 4];
    compound.open_stream(CONTENTS)?.read_exact(&mut signature)?;
    if signature != [0xe8, 0xac, 0x2c, 0] || !compound.is_stream(ESCHER) {
        return Err(XbergError::parsing("Unsupported Publisher document layout"));
    }
    Ok(())
}

fn quill_text_range(mut quill: impl Read, stream_len: usize) -> Result<Range<usize>> {
    let mut header = [0; QUILL_HEADER_LEN];
    quill.read_exact(&mut header)?;
    let count = usize::from(u16::from_le_bytes([header[0x1a], header[0x1b]]));
    let directory_end = QUILL_HEADER_LEN + count * DESCRIPTOR_LEN;
    if !header.starts_with(b"CHNKINK ")
        || header[0x1c..] != u32::MAX.to_le_bytes()
        || !(1..=MAX_DESCRIPTORS).contains(&count)
        || directory_end > stream_len
    {
        return Err(XbergError::parsing("Unsupported Publisher Quill directory"));
    }

    let mut text_range = None;
    for _ in 0..count {
        let mut entry = [0; DESCRIPTOR_LEN];
        quill.read_exact(&mut entry)?;
        let offset = u32::from_le_bytes([entry[16], entry[17], entry[18], entry[19]]) as usize;
        let length = u32::from_le_bytes([entry[20], entry[21], entry[22], entry[23]]) as usize;
        let end = offset
            .checked_add(length)
            .filter(|&end| end <= stream_len)
            .ok_or_else(|| XbergError::parsing("Publisher Quill record lies outside its stream"))?;
        if u16::from_le_bytes([entry[0], entry[1]]) != DESCRIPTOR_LEN as u16 {
            return Err(XbergError::parsing("Unrecognized Publisher Quill descriptor"));
        }
        let text_name = &entry[2..6] == b"TEXT";
        let text_kind = &entry[12..16] == b"TEXT";
        if !text_name && !text_kind {
            continue;
        }
        if !text_name || !text_kind || text_range.is_some() || offset < directory_end || !length.is_multiple_of(2) {
            return Err(XbergError::parsing("Invalid Publisher Quill text descriptor"));
        }
        text_range = Some(offset..end);
    }
    text_range.ok_or_else(|| XbergError::parsing("Publisher Quill text descriptor is missing"))
}

/// The fixed stream headers and this reader's text descriptor shape are checked
/// before content-based MIME routing. This only reads the small directory.
pub(crate) fn is_supported(mut compound: cfb::CompoundFile<impl Read + Seek>) -> bool {
    if document_header(&mut compound).is_err() {
        return false;
    }
    let Ok(stream) = compound.open_stream(QUILL) else {
        return false;
    };
    usize::try_from(stream.len()).is_ok_and(|len| quill_text_range(stream, len).is_ok())
}

fn extract_quill(content: &[u8], config: &ExtractionConfig) -> Result<InternalDocument> {
    let limits = config.security_limits.clone().unwrap_or_default();
    let mut budget = SecurityBudget::from_config(config);
    crate::cancellation::check_cancelled(config.runtime.cancel_token.as_ref())?;
    if content.len() > limits.max_archive_size {
        return Err(SecurityError::ArchiveTooLarge {
            size: content.len() as u64,
            max: limits.max_archive_size,
        }
        .into());
    }

    let mut compound = cfb::OpenOptions::new()
        .max_buffer_size(CFB_STREAM_BUFFER_LEN)
        .open_with(Cursor::new(content))?;
    document_header(&mut compound)?;
    let quill = compound.open_stream(QUILL)?;
    let stream_len = quill.len();
    if stream_len > content.len() as u64 {
        return Err(SecurityError::ArchiveTooLarge {
            size: stream_len,
            max: content.len(),
        }
        .into());
    }
    let text = read_quill_text(quill, stream_len as usize, &mut budget)?;
    let mut builder = InternalDocumentBuilder::new("publisher");
    for paragraph in text.split('\n').filter(|paragraph| !paragraph.is_empty()) {
        builder.push_paragraph(paragraph, Vec::new(), None, None);
    }
    let mut document = builder.build();
    document.mime_type = PUBLISHER_MIME_TYPE.to_owned();
    Ok(document)
}

fn read_quill_text(mut quill: impl Read + Seek, stream_len: usize, budget: &mut SecurityBudget) -> Result<String> {
    let range = quill_text_range(&mut quill, stream_len)?;
    quill.seek(SeekFrom::Start(range.start as u64))?;
    decode_quill_text(quill, range.len(), budget)
}

fn decode_quill_text(input: impl Read, length: usize, budget: &mut SecurityBudget) -> Result<String> {
    if !length.is_multiple_of(2) {
        return Err(XbergError::parsing("Publisher Quill text has a partial UTF-16LE unit"));
    }
    let mut input = input.take(length as u64);
    let mut text = String::new();
    while input.limit() != 0 {
        budget.step()?;
        let mut bytes = [0; 2];
        input.read_exact(&mut bytes)?;
        let first = u16::from_le_bytes(bytes);
        let second = if (0xd800..=0xdbff).contains(&first) {
            if input.limit() == 0 {
                return Err(XbergError::parsing("Publisher Quill text is not UTF-16LE"));
            }
            input.read_exact(&mut bytes)?;
            Some(u16::from_le_bytes(bytes))
        } else {
            None
        };
        let Some(Ok(value)) = char::decode_utf16(std::iter::once(first).chain(second)).next() else {
            return Err(XbergError::parsing("Publisher Quill text is not UTF-16LE"));
        };
        let value = if value == '\r' { '\n' } else { value };
        budget.account_text(value.len_utf8())?;
        text.push(value);
    }
    Ok(text)
}

pub(crate) struct PublisherExtractor;

impl Plugin for PublisherExtractor {
    fn name(&self) -> &str {
        "publisher-extractor"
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
impl InternalDocumentExtractor for PublisherExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        _mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_quill(content, config)
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[PUBLISHER_MIME_TYPE]
    }
}

#[cfg(test)]
#[path = "publisher_tests.rs"]
mod tests;
