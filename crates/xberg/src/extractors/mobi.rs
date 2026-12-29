//! Text from unencrypted MOBI6 books with UTF-8 markup and no record trailers.

use async_trait::async_trait;
use bytes::Bytes;

use crate::core::{
    config::ExtractionConfig,
    mime::{MOBI_MIME_TYPE, MOBI_PDB_SIGNATURE, MOBI_PDB_SIGNATURE_OFFSET},
};
use crate::extractors::{
    html::HtmlExtractor,
    security::{SecurityBudget, SecurityError, SecurityLimits, is_cancelled},
};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::internal::InternalDocument;
use crate::{Result, XbergError};

const PDB_HEADER: usize = 78;
const PDB_RECORD: usize = 8;
const PALMDOC_HEADER: usize = 16;
const MAX_TEXT_RECORD: usize = 4096;

pub(crate) struct MobiExtractor;

impl Plugin for MobiExtractor {
    fn name(&self) -> &str {
        "mobi-extractor"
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
impl InternalDocumentExtractor for MobiExtractor {
    async fn extract_content(&self, content: &[u8], _: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
        extract(content, None, config).await
    }

    async fn extract_shared(&self, content: Bytes, _: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
        extract(&content, Some(content.clone()), config).await
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[MOBI_MIME_TYPE]
    }
}

async fn extract(content: &[u8], shared: Option<Bytes>, config: &ExtractionConfig) -> Result<InternalDocument> {
    let limits = config.security_limits.clone().unwrap_or_default();
    if content.len() > limits.max_archive_size {
        return Err(SecurityError::ArchiveTooLarge {
            size: content.len() as u64,
            max: limits.max_archive_size,
        }
        .into());
    }
    let html = crate::core::runtime::offload_cpu(
        content.len(),
        || {
            let input = crate::core::io::owned_or_copy(shared, content);
            let config = config.clone();
            let limits = limits.clone();
            move || decode(&input, &config, &limits)
        },
        || decode(content, config, &limits),
    )
    .await?;
    if is_cancelled(config) {
        return Err(XbergError::Cancelled);
    }
    let mut doc = HtmlExtractor::new()
        .extract_shared(html.into(), "text/html", config)
        .await?;
    doc.mime_type = MOBI_MIME_TYPE.to_owned();
    Ok(doc)
}

fn invalid(message: &'static str) -> XbergError {
    XbergError::parsing(format!("Invalid or unsupported MOBI6: {message}"))
}

fn field<const N: usize>(data: &[u8], offset: usize) -> Result<[u8; N]> {
    data.get(offset..)
        .and_then(|tail| tail.first_chunk::<N>())
        .copied()
        .ok_or_else(|| invalid("truncated header"))
}

fn word(data: &[u8], offset: usize) -> Result<u16> {
    Ok(u16::from_be_bytes(field(data, offset)?))
}

fn long(data: &[u8], offset: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(field(data, offset)?))
}

struct Records<'a> {
    data: &'a [u8],
    table: &'a [u8],
}

impl<'a> Records<'a> {
    fn parse(data: &'a [u8], limits: &SecurityLimits, budget: &mut SecurityBudget) -> Result<Self> {
        if !data
            .get(MOBI_PDB_SIGNATURE_OFFSET..)
            .is_some_and(|header| header.starts_with(MOBI_PDB_SIGNATURE))
            || word(data, 32)? & 1 != 0
            || long(data, 52)? != 0
            || long(data, 56)? != 0
            || long(data, 72)? != 0
        {
            return Err(invalid("expected a single BOOKMOBI record database"));
        }
        let count = usize::from(word(data, 76)?);
        if count < 2 {
            return Err(invalid("missing header or text records"));
        }
        if count > limits.max_files_in_archive {
            return Err(SecurityError::TooManyFiles {
                count,
                max: limits.max_files_in_archive,
            }
            .into());
        }
        let table_end = PDB_HEADER + count * PDB_RECORD;
        let table = data
            .get(PDB_HEADER..table_end)
            .ok_or_else(|| invalid("truncated record directory"))?;
        let mut previous = table_end - 1;
        for entry in table.chunks_exact(PDB_RECORD) {
            budget.step()?;
            let offset = long(entry, 0)? as usize;
            if offset <= previous || offset > data.len() {
                return Err(invalid("record offsets must increase within the file"));
            }
            previous = offset;
        }
        Ok(Self { data, table })
    }

    fn len(&self) -> usize {
        self.table.len() / PDB_RECORD
    }

    fn get(&self, index: usize) -> Result<&'a [u8]> {
        let start = long(self.table, index * PDB_RECORD)? as usize;
        let end = if index + 1 == self.len() {
            self.data.len()
        } else {
            long(self.table, (index + 1) * PDB_RECORD)? as usize
        };
        Ok(&self.data[start..end])
    }

    fn is_regular(&self, index: usize) -> bool {
        // Do not surface deleted or private Palm database records.
        self.table[index * PDB_RECORD + 4] & 0x90 == 0
    }
}

fn check_exth(record: &[u8], end: usize, budget: &mut SecurityBudget) -> Result<()> {
    let tail = &record[end..];
    let has_exth = long(record, 128)? & 0x40 != 0;
    if has_exth != tail.starts_with(b"EXTH") {
        return Err(invalid("inconsistent EXTH header"));
    }
    if !has_exth {
        return Ok(());
    }
    let length = long(tail, 4)? as usize;
    let count = long(tail, 8)? as usize;
    let mut records = tail.get(12..length).ok_or_else(|| invalid("truncated EXTH metadata"))?;
    if count > records.len() / 8 {
        return Err(invalid("EXTH entry count exceeds its region"));
    }
    for _ in 0..count {
        budget.step()?;
        let kind = long(records, 0)?;
        let length = long(records, 4)? as usize;
        if length < 8 || length > records.len() {
            return Err(invalid("invalid EXTH entry length"));
        }
        // EXTH 121 is a second rendition's boundary. The all-ones value
        // explicitly means no boundary, and must occupy exactly four bytes.
        if kind == 121 && (length != 12 || long(records, 8)? != u32::MAX) {
            return Err(invalid("hybrid KF8 books are unsupported"));
        }
        records = &records[length..];
    }
    if records.len() > 3 || records.iter().any(|&byte| byte != 0) {
        return Err(invalid("unsupported EXTH framing"));
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum PalmToken<'a> {
    Byte(u8),
    Literal(&'a [u8]),
    SpacePair(u8),
    Copy { distance: usize, len: usize },
}

impl PalmToken<'_> {
    fn len(self) -> usize {
        match self {
            Self::Byte(_) => 1,
            Self::Literal(bytes) => bytes.len(),
            Self::SpacePair(_) => 2,
            Self::Copy { len, .. } => len,
        }
    }

    fn append(self, output: &mut Vec<u8>) {
        match self {
            Self::Byte(byte) => output.push(byte),
            Self::Literal(bytes) => output.extend_from_slice(bytes),
            Self::SpacePair(byte) => output.extend_from_slice(&[b' ', byte]),
            Self::Copy { distance, len } => {
                for _ in 0..len {
                    output.push(output[output.len() - distance]);
                }
            }
        }
    }
}

fn walk_palmdoc(record: &[u8], limit: usize, mut visit: impl FnMut(PalmToken<'_>) -> Result<()>) -> Result<usize> {
    let mut input = record;
    let mut produced = 0usize;
    while let Some((&byte, rest)) = input.split_first() {
        input = rest;
        let token = match byte {
            0 | 9..=0x7f => PalmToken::Byte(byte),
            1..=8 => {
                let (literal, rest) = input
                    .split_at_checked(byte as usize)
                    .ok_or_else(|| invalid("truncated PalmDOC literal run"))?;
                input = rest;
                PalmToken::Literal(literal)
            }
            0x80..=0xbf => {
                let (&next, rest) = input.split_first().ok_or_else(|| invalid("truncated PalmDOC match"))?;
                input = rest;
                let pair = usize::from(u16::from_be_bytes([byte, next]));
                let distance = (pair >> 3) & 0x7ff;
                if distance == 0 || distance > produced {
                    return Err(invalid("PalmDOC match outside its text record"));
                }
                PalmToken::Copy {
                    distance,
                    len: (pair & 7) + 3,
                }
            }
            _ => PalmToken::SpacePair(byte ^ 0x80),
        };
        produced += token.len();
        if produced > limit {
            return Err(invalid("decoded PalmDOC record exceeds its declared limit"));
        }
        visit(token)?;
    }
    Ok(produced)
}

fn decode(data: &[u8], config: &ExtractionConfig, limits: &SecurityLimits) -> Result<Vec<u8>> {
    let mut budget = SecurityBudget::from_limits(limits).with_cancel(config.runtime.cancel_token.as_ref());
    let records = Records::parse(data, limits, &mut budget)?;
    let header = records.get(0)?;
    let compression = word(header, 0)?;
    let text_len = long(header, 4)? as usize;
    let text_count = usize::from(word(header, 8)?);
    let record_max = usize::from(word(header, 10)?);
    let mobi_end = (long(header, 20)? as usize)
        .checked_add(PALMDOC_HEADER)
        .filter(|&end| (244..=header.len()).contains(&end))
        .ok_or_else(|| invalid("expected a complete MOBI6 header with record flags"))?;
    if !records.is_regular(0)
        || !matches!(compression, 1 | 2)
        || word(header, 12)? != 0
        || header.get(PALMDOC_HEADER..20) != Some(b"MOBI".as_slice())
        || !matches!(long(header, 24)?, 2 | 518)
        || long(header, 28)? != 65001
        || long(header, 36)? != 6
        || long(header, 168)? != u32::MAX
        || long(header, 172)? != 0
        || long(header, 176)? != 0
        || long(header, 180)? != 0
        || word(header, 242)? != 0
    {
        return Err(invalid(
            "expected unencrypted UTF-8 MOBI6 book or HTML, without record trailers",
        ));
    }
    if text_count == 0 || text_count >= records.len() || !(1..=MAX_TEXT_RECORD).contains(&record_max) {
        return Err(invalid("unsupported text directory or record size"));
    }
    if text_len > limits.max_archive_size {
        return Err(SecurityError::ArchiveTooLarge {
            size: text_len as u64,
            max: limits.max_archive_size,
        }
        .into());
    }
    if text_len > limits.max_content_size {
        return Err(SecurityError::ContentTooLarge {
            size: text_len,
            max: limits.max_content_size,
        }
        .into());
    }
    check_exth(header, mobi_end, &mut budget)?;

    // Verify every text record and its exact expansion before reserving output.
    // Charge both walks up front. The emitting walk still polls cancellation.
    let mut verified_len = 0usize;
    for index in 1..=text_count {
        budget.step()?;
        budget.step()?;
        if !records.is_regular(index) {
            return Err(invalid("deleted or private text record"));
        }
        let record = records.get(index)?;
        let limit = record_max.min(text_len - verified_len);
        let len = if compression == 2 {
            walk_palmdoc(record, limit, |_| {
                budget.step()?;
                budget.step()?;
                Ok(())
            })?
        } else {
            if record.len() > limit {
                return Err(invalid("uncompressed text record exceeds its declared limit"));
            }
            record.len()
        };
        verified_len += len;
    }
    if verified_len != text_len {
        return Err(invalid("text length does not match the record directory"));
    }
    if let Some(shared) = &config.runtime.archive_budget {
        shared.charge_decompressed(text_len)?;
    }
    let mut html = Vec::new();
    html.try_reserve_exact(text_len)
        .map_err(|_| invalid("could not allocate verified text buffer"))?;
    for index in 1..=text_count {
        if is_cancelled(config) {
            return Err(XbergError::Cancelled);
        }
        let record = records.get(index)?;
        if compression == 2 {
            walk_palmdoc(record, record_max, |token| {
                if is_cancelled(config) {
                    return Err(XbergError::Cancelled);
                }
                token.append(&mut html);
                Ok(())
            })?;
        } else {
            html.extend_from_slice(record);
        }
    }
    std::str::from_utf8(&html).map_err(|_| invalid("invalid UTF-8 in the text stream"))?;
    Ok(html)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn set16(bytes: &mut [u8], offset: usize, value: u16) {
        bytes[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
    }

    fn set32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
    }

    fn fixture(records: &[&[u8]], compression: u16, text_len: u32, text_count: u16, exth: &[u8]) -> Vec<u8> {
        let count = records.len() + 1;
        let mut data = vec![0; PDB_HEADER + count * PDB_RECORD + 2];
        data[60..68].copy_from_slice(MOBI_PDB_SIGNATURE);
        set16(&mut data, 76, count as u16);
        let mut offset = data.len();
        set32(&mut data, PDB_HEADER, offset as u32);

        let mut header = vec![0; 248];
        set16(&mut header, 0, compression);
        set32(&mut header, 4, text_len);
        set16(&mut header, 8, text_count);
        set16(&mut header, 10, MAX_TEXT_RECORD as u16);
        header[16..20].copy_from_slice(b"MOBI");
        set32(&mut header, 20, 232);
        set32(&mut header, 24, 2);
        set32(&mut header, 28, 65001);
        set32(&mut header, 36, 6);
        set32(&mut header, 168, u32::MAX);
        if !exth.is_empty() {
            set32(&mut header, 128, 0x40);
            header.extend_from_slice(exth);
        }
        offset += header.len();
        data.extend_from_slice(&header);
        for (index, record) in records.iter().enumerate() {
            set32(&mut data, PDB_HEADER + (index + 1) * PDB_RECORD, offset as u32);
            offset += record.len();
            data.extend_from_slice(record);
        }
        data
    }

    #[test]
    fn mobi6_unverified_marker_preserves_the_plain_text_route() {
        let mut text = [b' '; 96];
        text[..15].copy_from_slice(b"Quarterly notes");
        text[60..68].copy_from_slice(MOBI_PDB_SIGNATURE);
        assert_eq!(
            crate::core::mime::detect_mime_type_from_bytes(&text).unwrap(),
            "text/plain"
        );
    }

    #[test]
    fn mobi6_file_detection_reads_marker_past_the_sniff_prefix() {
        use crate::core::{
            config::MimeDetectionPolicy,
            mime::{detect_mime_type_from_bytes, detect_or_validate_file},
        };

        let mut records = vec![b"x".as_slice(); 500];
        records[0] = b"hello";
        let data = fixture(&records, 1, 5, 1, &[]);
        assert_eq!(u32::from_be_bytes(data[78..82].try_into().unwrap()), 4088);
        assert_eq!(detect_mime_type_from_bytes(&data).unwrap(), MOBI_MIME_TYPE);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.bin");
        std::fs::write(&path, &data).unwrap();
        for policy in [MimeDetectionPolicy::PreferContent, MimeDetectionPolicy::ContentOnly] {
            let mut file = std::fs::File::open(&path).unwrap();
            assert_eq!(
                detect_or_validate_file(&path, &mut file, None, policy, &SecurityLimits::default()).unwrap(),
                MOBI_MIME_TYPE
            );
        }

        // A claimed first record outside the file must never trigger a large read.
        let mut truncated = data;
        set32(&mut truncated, 78, u32::MAX);
        assert_ne!(
            detect_mime_type_from_bytes(&truncated).ok().as_deref(),
            Some(MOBI_MIME_TYPE)
        );
        std::fs::write(&path, &truncated).unwrap();
        let mut file = std::fs::File::open(&path).unwrap();
        assert_ne!(
            detect_or_validate_file(
                &path,
                &mut file,
                None,
                MimeDetectionPolicy::ContentOnly,
                &SecurityLimits::default()
            )
            .ok()
            .as_deref(),
            Some(MOBI_MIME_TYPE)
        );
    }

    #[test]
    fn mobi6_decodes_text_records_in_order_and_ignores_resources() {
        let config = ExtractionConfig::default();
        let data = fixture(&[b"<p>first ", b"second</p>", b"unused resource"], 1, 19, 2, &[]);
        assert_eq!(
            crate::core::mime::detect_mime_type_from_bytes(&data).unwrap(),
            MOBI_MIME_TYPE
        );
        assert_eq!(
            decode(&data, &config, &SecurityLimits::default()).unwrap(),
            b"<p>first second</p>"
        );
    }

    #[test]
    fn mobi6_palmdoc_preserves_overlapping_matches() {
        let config = ExtractionConfig::default();
        // Distance one and length five copies the initial A five more times.
        let record = b"<p>A\x80\x0a</p>";
        let data = fixture(&[record], 2, 13, 1, &[]);
        assert_eq!(
            decode(&data, &config, &SecurityLimits::default()).unwrap(),
            b"<p>AAAAAA</p>"
        );

        // A two-byte literal run followed by the space-and-character shorthand.
        let record = b"<p>\x02\xc3\xa9\xc1</p>";
        let data = fixture(&[record], 2, 11, 1, &[]);
        assert_eq!(
            decode(&data, &config, &SecurityLimits::default()).unwrap(),
            "<p>é A</p>".as_bytes()
        );
    }

    #[test]
    fn mobi6_rejects_unadmitted_profiles_before_charging_nested_budget() {
        use crate::extractors::security::ArchiveBudget;

        let limits = SecurityLimits::default();
        let mut config = ExtractionConfig::default();
        let shared = Arc::new(ArchiveBudget::new(&limits));
        config.runtime.archive_budget = Some(Arc::clone(&shared));
        let base = fixture(&[b"<p>text</p>"], 1, 11, 1, &[]);
        let header = PDB_HEADER + 2 * PDB_RECORD + 2;
        for (offset, value) in [(0, 17480), (12, 1), (242, 1)] {
            let mut data = base.clone();
            set16(&mut data, header + offset, value);
            assert!(decode(&data, &config, &limits).is_err());
        }
        let mut exth = vec![0; 24];
        exth[..4].copy_from_slice(b"EXTH");
        set32(&mut exth, 4, 24);
        set32(&mut exth, 8, 1);
        set32(&mut exth, 12, 121);
        set32(&mut exth, 16, 12);
        set32(&mut exth, 20, 2);
        let hybrid = fixture(&[b"<p>text</p>"], 1, 11, 1, &exth);
        assert!(
            decode(&hybrid, &config, &limits)
                .unwrap_err()
                .to_string()
                .contains("hybrid KF8")
        );
        assert_eq!(shared.remaining_decompressed(), limits.max_archive_size);
    }

    #[test]
    fn mobi6_checks_length_work_and_cancellation_during_preflight() {
        let config = ExtractionConfig::default();
        let data = fixture(&[b"<p>text</p>"], 2, 11, 1, &[]);
        for limits in [
            SecurityLimits {
                max_content_size: 10,
                ..Default::default()
            },
            SecurityLimits {
                max_iterations: 10,
                ..Default::default()
            },
        ] {
            assert!(matches!(
                decode(&data, &config, &limits),
                Err(XbergError::Security { .. })
            ));
        }
        let truncated_text = fixture(&[b"<p>text</p>"], 1, 12, 1, &[]);
        assert!(decode(&truncated_text, &config, &SecurityLimits::default()).is_err());
        let mut config = config;
        let cancel = crate::cancellation::CancellationToken::new();
        cancel.cancel();
        config.runtime.cancel_token = Some(cancel);
        assert!(matches!(
            decode(&data, &config, &SecurityLimits::default()),
            Err(XbergError::Cancelled)
        ));
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn mobi6_routes_decoded_markup_through_html_extraction() {
        let html = b"<html><body><h1>Sample heading</h1><p>Sample text.</p></body></html>";
        let input = fixture(&[html], 1, html.len() as u32, 1, &[]);
        let doc = MobiExtractor
            .extract_content(&input, MOBI_MIME_TYPE, &ExtractionConfig::default())
            .await
            .unwrap();
        assert_eq!(doc.mime_type, MOBI_MIME_TYPE);
        assert!(
            doc.elements
                .iter()
                .any(|element| element.text.contains("Sample heading"))
        );
        assert!(doc.elements.iter().any(|element| element.text.contains("Sample text.")));
    }
}
