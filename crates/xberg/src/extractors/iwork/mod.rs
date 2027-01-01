//! Apple iWork format extractors (.pages, .numbers, .key)
//!
//! Supports the modern iWork format (2013+):
//! - `.pages`   — Apple Pages word processor
//! - `.numbers` — Apple Numbers spreadsheet
//! - `.key`     — Apple Keynote presentation
//!
//! ## IWA Container Format
//!
//! Modern iWork files are ZIP archives containing `.iwa` (iWork Archive) files.
//! Each `.iwa` file is:
//! 1. Snappy-compressed using Apple's non-standard framing
//!    (no stream identifier chunk, no CRC-32C — raw Snappy blocks).
//! 2. The decompressed payload is a sequence of protobuf `TSP.ArchiveInfo`-framed
//!    messages from which text strings are extracted using raw wire parsing.

mod embedded;
pub mod keynote;
pub mod numbers;
pub mod pages;

use crate::Result;
use crate::error::XbergError;
use crate::extraction::package::{Package, optional};
use crate::security::{SecurityBudget, SecurityError, SecurityLimits, StringGrowthValidator, ZipBombValidator};
use crate::text::utf8_validation;
use std::io::{Cursor, Read, Seek};

/// Maximum size for an individual IWA file to guard against decompression bombs.
const MAX_IWA_DECOMPRESSED_SIZE: usize = 64 * 1024 * 1024;

/// `ProcessingWarning::source` used for every degradation reported by the iWork extractors.
pub(crate) const IWORK_WARNING_SOURCE: &str = "iwork";

/// Record that an IWA archive member could not be parsed and its content was
/// dropped from the output (#106). Callers hit this whenever `read_iwa_file`,
/// `parse_iwa_segments`, or a structured-schema decode fails for a non-Security
/// reason; a `Security` error is never routed here because it aborts the whole
/// extraction instead of skipping one member.
pub(crate) fn push_member_parse_warning(
    warnings: &mut Vec<crate::types::ProcessingWarning>,
    member: &str,
    cause: &dyn std::fmt::Display,
) {
    crate::core::diagnostics::push_warning(
        warnings,
        IWORK_WARNING_SOURCE,
        format!("Failed to parse iWork archive member '{member}'; its content was not extracted (cause: {cause})"),
    );
}

/// Document-wide budget for bytes expanded from nested IWA Snappy streams.
pub(crate) struct IwaExpansionBudget {
    growth: StringGrowthValidator,
    max_size: usize,
}

impl IwaExpansionBudget {
    pub(crate) fn from_limits(limits: &SecurityLimits) -> Self {
        Self {
            growth: StringGrowthValidator::new(limits.max_content_size),
            max_size: limits.max_content_size,
        }
    }

    fn account(&mut self, length: usize) -> Result<()> {
        self.growth.check_append(length)?;
        Ok(())
    }

    fn validate_member_size(&self, size: u64) -> Result<()> {
        let max = self.max_size.min(MAX_IWA_DECOMPRESSED_SIZE);
        if size > max as u64 {
            return Err(SecurityError::ContentTooLarge {
                size: usize::try_from(size).unwrap_or(usize::MAX),
                max,
            }
            .into());
        }
        Ok(())
    }
}

/// Validate the outer iWork ZIP before reading any package members.
pub(crate) fn validate_iwork_zip(content: &[u8], limits: &SecurityLimits) -> Result<()> {
    let cursor = Cursor::new(content);
    let mut archive =
        zip::ZipArchive::new(cursor).map_err(|e| XbergError::parsing(format!("Failed to open iWork ZIP: {e}")))?;
    ZipBombValidator::new(limits.clone()).validate(&mut archive)?;
    Ok(())
}

/// An open iWork package, shared by the reads of all its members.
pub(crate) type IworkArchive<'a> = Package<Cursor<&'a [u8]>>;

/// Open the package once, after [`validate_iwork_zip`]; each open parses the whole central
/// directory.
pub(crate) fn open_iwork_zip<'a>(content: &'a [u8], limits: &SecurityLimits) -> Result<IworkArchive<'a>> {
    open_iwork_package(Cursor::new(content), limits)
}

fn open_iwork_package<R: Read + Seek>(reader: R, limits: &SecurityLimits) -> Result<Package<R>> {
    let archive =
        zip::ZipArchive::new(reader).map_err(|e| XbergError::parsing(format!("Failed to open iWork ZIP: {e}")))?;
    Ok(Package::validated(archive, limits))
}

/// Collects all .iwa file paths from a ZIP archive.
///
/// Opens the ZIP from `content`, iterates every entry, and returns the names of
/// all entries whose path ends with `.iwa`. Entries that cannot be read are
/// silently skipped (consistent with the per-extractor `filter_map` pattern).
///
/// A package with no `.iwa` member is an error: it is written in a layout these extractors do not read,
/// and an empty result would report it as read.
pub(crate) fn collect_iwa_paths(content: &[u8]) -> Result<Vec<String>> {
    let cursor = Cursor::new(content);
    let mut archive =
        zip::ZipArchive::new(cursor).map_err(|e| XbergError::parsing(format!("Failed to open iWork ZIP: {e}")))?;

    let iwa_paths: Vec<String> = (0..archive.len())
        .filter_map(|i| {
            archive.by_index(i).ok().and_then(|f| {
                let name = f.name().ok()?.into_owned();
                if name.ends_with(".iwa") { Some(name) } else { None }
            })
        })
        .collect();

    if iwa_paths.is_empty() {
        return Err(XbergError::parsing(
            "iWork package has no .iwa member; the iWork '09 XML layout (index.xml) and packages that nest their \
             members in Index.zip are not supported",
        ));
    }

    Ok(iwa_paths)
}

/// Read and Snappy-decompress a single `.iwa` file from the ZIP archive.
///
/// Apple IWA files use a custom framing format:
/// Each block in the file is: `[type: u8][length: u24 LE][payload: length bytes]`
/// - type `0x00`: Snappy-compressed block → decompress payload with raw Snappy
/// - type `0x01`: Uncompressed block → use payload as-is
///
/// Multiple blocks are concatenated to form the decompressed IWA stream.
pub(crate) fn read_iwa_file<R: Read + Seek>(
    package: &mut Package<R>,
    path: &str,
    expansion: &mut IwaExpansionBudget,
) -> Result<Vec<u8>> {
    let not_found = || XbergError::parsing(format!("IWA file not found in archive: {path}"));

    let declared_size = package.archive_mut().by_name(path).map_err(|_| not_found())?.size();
    expansion.validate_member_size(declared_size)?;
    // The declared size is only a claim about the member, so it is also the read's ceiling.
    // GHSA-85w9-wqcq-x48r. ~keep
    let raw = package.read_member_within(path, declared_size)?.ok_or_else(not_found)?;

    decode_iwa_stream(&raw, expansion)
}

/// Decode an Apple IWA byte stream into the raw protobuf payload.
///
/// IWA framing: each block = 1 byte type + 3 bytes LE length + N bytes payload
/// - type 0x00 → Snappy-compressed, decompress with `snap::raw::Decoder`
/// - type 0x01 → Uncompressed, use as-is
pub(crate) fn decode_iwa_stream(data: &[u8], expansion: &mut IwaExpansionBudget) -> Result<Vec<u8>> {
    let mut decoder = snap::raw::Decoder::new();
    let mut output = Vec::new();
    let mut i = 0usize;

    while data.len().saturating_sub(i) >= 4 {
        let (chunk_type, payload, next) = read_iwa_chunk(data, i)?;
        i = next;
        append_iwa_chunk(chunk_type, payload, &mut decoder, &mut output, expansion)?;
    }

    if i != data.len() {
        return Err(XbergError::parsing(format!(
            "IWA stream has {} trailing framing bytes",
            data.len() - i
        )));
    }

    Ok(output)
}

fn read_iwa_chunk(data: &[u8], offset: usize) -> Result<(u8, &[u8], usize)> {
    let chunk_type = data[offset];
    let chunk_len =
        (data[offset + 1] as usize) | ((data[offset + 2] as usize) << 8) | ((data[offset + 3] as usize) << 16);
    let payload_offset = offset + 4;
    let end = payload_offset
        .checked_add(chunk_len)
        .ok_or_else(|| XbergError::parsing("IWA chunk offset overflow"))?;
    if end > data.len() {
        return Err(XbergError::parsing(format!(
            "IWA chunk out of bounds: offset={payload_offset}, chunk_len={chunk_len}, data_len={}",
            data.len()
        )));
    }
    Ok((chunk_type, &data[payload_offset..end], end))
}

fn append_iwa_chunk(
    chunk_type: u8,
    payload: &[u8],
    decoder: &mut snap::raw::Decoder,
    output: &mut Vec<u8>,
    expansion: &mut IwaExpansionBudget,
) -> Result<()> {
    match chunk_type {
        0x00 => {
            let length = snap::raw::decompress_len(payload)
                .map_err(|error| XbergError::parsing(format!("Snappy length preflight failed: {error}")))?;
            account_iwa_expansion(output.len(), length, expansion)?;
            let decompressed = decoder
                .decompress_vec(payload)
                .map_err(|error| XbergError::parsing(format!("Snappy decompression failed: {error}")))?;
            output.extend_from_slice(&decompressed);
        }
        0x01 => {
            account_iwa_expansion(output.len(), payload.len(), expansion)?;
            output.extend_from_slice(payload);
        }
        _ => {
            return Err(XbergError::parsing(format!(
                "Unknown IWA chunk type: 0x{chunk_type:02x}"
            )));
        }
    }
    Ok(())
}

fn account_iwa_expansion(current: usize, added: usize, expansion: &mut IwaExpansionBudget) -> Result<()> {
    let expanded_size = current.checked_add(added).ok_or_else(|| {
        XbergError::from(SecurityError::ContentTooLarge {
            size: usize::MAX,
            max: MAX_IWA_DECOMPRESSED_SIZE,
        })
    })?;
    if expanded_size > MAX_IWA_DECOMPRESSED_SIZE {
        return Err(SecurityError::ContentTooLarge {
            size: expanded_size,
            max: MAX_IWA_DECOMPRESSED_SIZE,
        }
        .into());
    }
    expansion.account(added)
}

/// Extract all UTF-8 text strings from a raw protobuf byte slice.
///
/// This uses a simple wire-format scanner without a full schema:
/// - Field type 2 (length-delimited) with a valid UTF-8 payload of ≥3 bytes is
///   treated as a text string candidate.
/// - We skip binary blobs (non-UTF-8) and very short noise strings.
///
/// This approach avoids the need for `prost-build` and generated proto code while
/// still extracting human-readable text reliably from iWork documents.
pub(crate) fn extract_text_from_proto(data: &[u8], budget: &mut SecurityBudget) -> Result<Vec<String>> {
    budget.enter()?;
    let result = extract_proto_fields(data, budget);
    budget.leave();
    result
}

fn extract_proto_fields(data: &[u8], budget: &mut SecurityBudget) -> Result<Vec<String>> {
    let mut texts = Vec::new();
    let mut position = 0usize;
    while position < data.len() {
        budget.step()?;
        let Some((tag, tag_length)) = read_varint(data, position) else {
            break;
        };
        position += tag_length;
        if !extract_proto_field(data, &mut position, tag & 0x7, budget, &mut texts)? {
            break;
        }
    }
    Ok(texts)
}

fn extract_proto_field(
    data: &[u8],
    position: &mut usize,
    wire_type: u64,
    budget: &mut SecurityBudget,
    texts: &mut Vec<String>,
) -> Result<bool> {
    match wire_type {
        0 => Ok(skip_proto_varint(data, position)),
        1 => {
            *position = position.saturating_add(8);
            Ok(true)
        }
        2 => extract_length_delimited_field(data, position, budget, texts),
        5 => {
            *position = position.saturating_add(4);
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn skip_proto_varint(data: &[u8], position: &mut usize) -> bool {
    let Some((_, length)) = read_varint(data, *position) else {
        return false;
    };
    *position += length;
    true
}

fn extract_length_delimited_field(
    data: &[u8],
    position: &mut usize,
    budget: &mut SecurityBudget,
    texts: &mut Vec<String>,
) -> Result<bool> {
    let Some((length, prefix_length)) = read_varint(data, *position) else {
        return Ok(false);
    };
    *position += prefix_length;
    let length =
        usize::try_from(length).map_err(|_| XbergError::parsing("protobuf length does not fit this platform"))?;
    let Some(end) = position.checked_add(length) else {
        return Err(XbergError::parsing("protobuf field offset overflow"));
    };
    if end > data.len() {
        return Ok(false);
    }
    let payload = &data[*position..end];
    *position = end;
    append_proto_text(payload, budget, texts)?;
    texts.extend(extract_text_from_proto(payload, budget)?);
    Ok(true)
}

fn append_proto_text(payload: &[u8], budget: &mut SecurityBudget, texts: &mut Vec<String>) -> Result<()> {
    let Ok(text) = utf8_validation::from_utf8(payload) else {
        return Ok(());
    };
    let trimmed = text.trim();
    // A field is accepted as text once it has *any* alphanumeric character; that
    // condition already implies non-empty, so no separate minimum-length floor
    // is applied. A byte-length floor here (previously 3) silently dropped real
    // short content — single-letter headings, numeric answers, unit labels like
    // "OK", "5", "Q1" (#107).
    if trimmed.chars().any(|character| character.is_alphanumeric()) {
        budget.check_entity(trimmed)?;
        budget.account_text(trimmed.len())?;
        texts.push(trimmed.to_string());
    }
    Ok(())
}

/// Read a protobuf varint from `data` starting at byte `pos`.
///
/// Returns `(value, bytes_consumed)` or `None` if there aren't enough bytes.
fn read_varint(data: &[u8], pos: usize) -> Option<(u64, usize)> {
    let mut result: u64 = 0;
    let mut shift = 0u32;
    let mut i = pos;

    loop {
        if i >= data.len() {
            return None;
        }
        let byte = data[i] as u64;
        i += 1;
        result |= (byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return Some((result, i - pos));
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
}

/// Extract metadata from an iWork ZIP archive.
///
/// Attempts to read `Metadata/Properties.plist` and
/// `Metadata/BuildVersionHistory.plist` from the ZIP. These files are XML plists
/// containing authorship and creation information. If the files cannot be read
/// or parsed, an empty `Metadata` is returned.
pub(crate) fn extract_metadata_from_zip(
    content: &[u8],
    limits: &SecurityLimits,
) -> Result<crate::types::metadata::Metadata> {
    let Ok(archive) = zip::ZipArchive::new(Cursor::new(content)) else {
        return Ok(crate::types::metadata::Metadata::default());
    };
    let mut package = Package::validated(archive, limits);
    let mut read = |name: &str| -> Result<Option<String>> {
        let bytes = optional(package.read_member(name))?.flatten();
        Ok(bytes.and_then(|bytes| String::from_utf8(bytes).ok()))
    };

    let mut metadata = crate::types::metadata::Metadata::default();

    if let Some(text) = read("Metadata/Properties.plist")? {
        parse_plist_metadata(&text, &mut metadata);
    }

    if let Some(text) = read("Metadata/DocumentIdentifier")? {
        let trimmed = text.trim();
        if !trimmed.is_empty() && metadata.title.is_none() {
            metadata.title = Some(trimmed.to_string());
        }
    }

    Ok(metadata)
}

/// Parse metadata fields from an XML plist string.
///
/// iWork plist metadata uses `<key>...</key><string>...</string>` pairs.
/// We extract known keys: title, author, keywords, language.
fn parse_plist_metadata(plist: &str, metadata: &mut crate::types::metadata::Metadata) {
    let mut lines = plist.lines().map(str::trim).filter(|line| !line.is_empty()).peekable();
    while let Some(line) = lines.next() {
        let Some(key) = extract_plist_tag(line, "<key>", "</key>") else {
            continue;
        };
        if let Some(value) = lines
            .peek()
            .and_then(|line| extract_plist_tag(line, "<string>", "</string>"))
        {
            apply_plist_metadata_field(key, value, metadata);
            lines.next();
        }
    }
}

/// Apply a single `<key>...</key><string>...</string>` pair to `metadata`.
fn apply_plist_metadata_field(key: &str, value: &str, metadata: &mut crate::types::metadata::Metadata) {
    match key {
        "title" | "Title" if metadata.title.is_none() => {
            metadata.title = Some(value.to_owned());
        }
        "author" | "Author" | "creator" | "Creator" => {
            let authors = metadata.authors.get_or_insert_with(Vec::new);
            if !authors.iter().any(|author| author == value) {
                authors.push(value.to_owned());
            }
        }
        "keywords" | "Keywords" => {
            merge_plist_keywords(value, metadata);
        }
        "language" | "Language" if metadata.language.is_none() => {
            metadata.language = Some(value.to_owned());
        }
        _ => {}
    }
}

/// Split a comma-separated `keywords` plist value and merge new entries into `metadata`.
fn merge_plist_keywords(value: &str, metadata: &mut crate::types::metadata::Metadata) {
    let kw = metadata.keywords.get_or_insert_with(Vec::new);
    for word in value.split(',') {
        let trimmed = word.trim();
        if !trimmed.is_empty() && !kw.iter().any(|existing| existing == trimmed) {
            kw.push(trimmed.to_owned());
        }
    }
}

/// Extract the text content of a simple XML tag, e.g. `<string>value</string>`.
fn extract_plist_tag<'a>(line: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let (_, rest) = line.split_once(open)?;
    let (content, _) = rest.split_once(close)?;
    Some(content)
}

/// Deduplicate a list of text strings while preserving order.
///
/// Only *adjacent* duplicates are collapsed. The iWork wire format sometimes
/// emits the exact same text run twice in a row as a structural artifact of
/// nested protobuf messages (see `extract_length_delimited_field`, which reads
/// a payload as text and then recurses into the same bytes looking for nested
/// fields); removing an immediate repeat like that loses nothing. Removing
/// *non-adjacent* repeats — the previous behavior, which used a `HashSet` over
/// the whole document — deleted legitimately repeated text: a heading reused
/// on two slides, a footer repeated on every page, a word that just happens to
/// appear twice. That was data loss (#101).
pub(crate) fn dedup_text(texts: Vec<String>) -> Vec<String> {
    let mut result: Vec<String> = Vec::with_capacity(texts.len());
    for text in texts {
        if result.last() != Some(&text) {
            result.push(text);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a single-member ZIP holding `payload` at `member`.
    fn build_zip_with_member(member: &str, payload: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options: zip::write::FileOptions<()> = zip::write::FileOptions::default();
        zip.start_file(member, options).unwrap();
        zip.write_all(payload).unwrap();
        zip.finish().unwrap().into_inner()
    }

    /// Rewrite `member`'s *declared* uncompressed size in both the local file header and the
    /// central directory, leaving the deflate stream and the CRC untouched. The member still
    /// reads back cleanly; only its size claim is a lie, which is what
    /// `IwaExpansionBudget::validate_member_size` -- reading the central directory -- cannot see.
    fn forge_declared_size(mut data: Vec<u8>, member: &str, forged_size: u32) -> Vec<u8> {
        let name = member.as_bytes();
        let mut patched = 0usize;
        let mut i = 0usize;
        while i + 46 <= data.len() {
            if data[i..i + 4] == *b"PK\x01\x02" {
                let name_len = u16::from_le_bytes([data[i + 28], data[i + 29]]) as usize;
                if i + 46 + name_len <= data.len() && data[i + 46..i + 46 + name_len] == *name {
                    let local_offset =
                        u32::from_le_bytes([data[i + 42], data[i + 43], data[i + 44], data[i + 45]]) as usize;
                    assert!(
                        local_offset + 26 <= data.len() && data[local_offset..local_offset + 4] == *b"PK\x03\x04",
                        "central directory entry must point at a local file header"
                    );
                    data[i + 24..i + 28].copy_from_slice(&forged_size.to_le_bytes());
                    data[local_offset + 22..local_offset + 26].copy_from_slice(&forged_size.to_le_bytes());
                    patched += 1;
                }
            }
            i += 1;
        }
        assert_eq!(patched, 1, "exactly one central-directory record must be patched");
        data
    }

    /// Frame `payload` as a single uncompressed IWA block (type `0x01` + 3-byte LE length).
    fn uncompressed_iwa_block(payload: &[u8]) -> Vec<u8> {
        let len = payload.len();
        let mut framed = vec![
            0x01,
            (len & 0xFF) as u8,
            ((len >> 8) & 0xFF) as u8,
            ((len >> 16) & 0xFF) as u8,
        ];
        framed.extend_from_slice(payload);
        framed
    }

    /// GHSA-85w9-wqcq-x48r: `validate_member_size` checks the archive's *declared* uncompressed
    /// size, and the `zip` crate puts no `Take` on the decompressed side, so `read_to_end` used
    /// to inflate a forged member without bound. A member declaring 32 bytes while carrying
    /// 1 MiB must be rejected, not read.
    ///
    /// Neutralisation that must break this test: restore `file.read_to_end(&mut raw)` in place
    /// of the bounded package read in `read_iwa_file`.
    #[test]
    fn test_read_iwa_file_rejects_member_larger_than_its_declared_size() {
        let payload = uncompressed_iwa_block(&b"B".repeat(1024 * 1024));
        let zipped = forge_declared_size(
            build_zip_with_member("Index/Document.iwa", &payload),
            "Index/Document.iwa",
            32,
        );

        let mut expansion = IwaExpansionBudget::from_limits(&SecurityLimits::default());
        let mut archive = open_iwork_zip(&zipped, &SecurityLimits::default()).expect("open");
        let result = read_iwa_file(&mut archive, "Index/Document.iwa", &mut expansion);

        assert!(
            result.is_err(),
            "a member delivering more bytes than it declared must be rejected, got {} bytes",
            result.map(|r| r.len()).unwrap_or(0)
        );
    }

    /// Positive control for the bound above: a bound that rejected every member would also pass
    /// a test that only checks `is_err()`. An honestly-declared IWA member must still decode.
    #[test]
    fn test_read_iwa_file_accepts_member_with_honest_declared_size() {
        let text = b"Honest IWA payload";
        let payload = uncompressed_iwa_block(text);
        let zipped = build_zip_with_member("Index/Document.iwa", &payload);

        let mut expansion = IwaExpansionBudget::from_limits(&SecurityLimits::default());
        let mut archive = open_iwork_zip(&zipped, &SecurityLimits::default()).expect("open");
        let decoded = read_iwa_file(&mut archive, "Index/Document.iwa", &mut expansion)
            .expect("an honestly-declared IWA member must decode");

        assert_eq!(
            decoded, text,
            "the decoded stream must be the block payload, byte for byte"
        );
    }

    const TEST_PROPERTIES_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>title</key>
  <string>Forged Size Fixture</string>
</dict></plist>"#;

    /// The `Metadata/` members are read for every iWork document with no configuration toggle.
    /// A member forging a tiny declared size is rejected rather than inflated, so it adds no
    /// metadata, where the same bytes with an honest declaration parse fine.
    #[test]
    fn test_metadata_plist_read_is_bounded_by_declared_member_size() {
        let honest = build_zip_with_member("Metadata/Properties.plist", TEST_PROPERTIES_PLIST.as_bytes());
        let forged = forge_declared_size(honest.clone(), "Metadata/Properties.plist", 8);

        assert_eq!(
            extract_metadata_from_zip(&honest, &SecurityLimits::default())
                .unwrap()
                .title
                .as_deref(),
            Some("Forged Size Fixture"),
            "an honestly-declared plist must be read in full and parsed"
        );
        assert_eq!(
            extract_metadata_from_zip(&forged, &SecurityLimits::default())
                .unwrap()
                .title,
            None,
            "a plist declaring 8 bytes must not be read past that claim"
        );
    }

    #[test]
    fn a_metadata_member_over_the_configured_limit_is_a_security_error() {
        let zipped = build_zip_with_member("Metadata/Properties.plist", TEST_PROPERTIES_PLIST.as_bytes());
        let limits = SecurityLimits {
            max_content_size: 16,
            ..SecurityLimits::default()
        };

        let error = extract_metadata_from_zip(&zipped, &limits).unwrap_err();

        assert!(matches!(error, XbergError::Security { .. }), "{error:?}");
    }

    #[test]
    fn metadata_members_can_exceed_the_old_cap_when_the_limit_allows_it() {
        let mut plist = TEST_PROPERTIES_PLIST.as_bytes().to_vec();
        plist.resize(16 * 1024 * 1024 + 1, b'\n');
        let zipped = build_zip_with_member("Metadata/Properties.plist", &plist);
        let limits = SecurityLimits {
            max_content_size: plist.len(),
            ..SecurityLimits::default()
        };

        assert_eq!(
            extract_metadata_from_zip(&zipped, &limits).unwrap().title.as_deref(),
            Some("Forged Size Fixture")
        );
    }

    #[test]
    fn test_extract_text_from_proto_basic() {
        let text = b"Hello World from iWork";
        let mut proto = vec![0x1A, text.len() as u8];
        proto.extend_from_slice(text);

        let mut budget = SecurityBudget::from_limits(&SecurityLimits::default());
        let extracted = extract_text_from_proto(&proto, &mut budget).unwrap();
        assert!(
            extracted.iter().any(|s| s.contains("Hello World")),
            "Should extract the embedded UTF-8 string: {:?}",
            extracted
        );
    }

    #[test]
    fn test_extract_text_from_proto_skips_binary() {
        let binary: Vec<u8> = (0..20).map(|i| i * 7 + 3).collect();
        let mut proto = vec![0x1A, binary.len() as u8];
        proto.extend_from_slice(&binary);

        let mut budget = SecurityBudget::from_limits(&SecurityLimits::default());
        let extracted = extract_text_from_proto(&proto, &mut budget).unwrap();
        for s in &extracted {
            assert!(
                !s.chars().all(|c| c.is_alphabetic()),
                "Binary blob should not produce clean alphabetic strings: {s}"
            );
        }
    }

    #[test]
    fn test_extract_text_from_proto_nested() {
        let inner_text = b"Nested Content";
        let mut inner = vec![0x1A, inner_text.len() as u8];
        inner.extend_from_slice(inner_text);

        let mut outer = vec![0x12, inner.len() as u8];
        outer.extend_from_slice(&inner);

        let mut budget = SecurityBudget::from_limits(&SecurityLimits::default());
        let extracted = extract_text_from_proto(&outer, &mut budget).unwrap();
        assert!(
            extracted.iter().any(|s| s.contains("Nested Content")),
            "Should extract text from nested protobuf messages: {:?}",
            extracted
        );
    }

    #[test]
    fn should_enforce_protobuf_nesting_limit() {
        let inner_text = b"Nested Content";
        let mut inner = vec![0x1A, inner_text.len() as u8];
        inner.extend_from_slice(inner_text);
        let mut outer = vec![0x12, inner.len() as u8];
        outer.extend_from_slice(&inner);
        let limits = SecurityLimits {
            max_nesting_depth: 1,
            max_xml_depth: 100,
            ..SecurityLimits::default()
        };
        let mut budget = SecurityBudget::for_iwork(&limits);

        assert!(matches!(
            extract_text_from_proto(&outer, &mut budget),
            Err(XbergError::Security { .. })
        ));
    }

    #[test]
    fn should_reject_snappy_expansion_before_decompression() {
        let expanded = vec![b'x'; 1_024];
        let compressed = snap::raw::Encoder::new().compress_vec(&expanded).unwrap();
        let mut framed = vec![0, 0, 0, 0];
        let length = compressed.len();
        framed[1] = (length & 0xff) as u8;
        framed[2] = ((length >> 8) & 0xff) as u8;
        framed[3] = ((length >> 16) & 0xff) as u8;
        framed.extend_from_slice(&compressed);
        let limits = SecurityLimits {
            max_content_size: 128,
            ..SecurityLimits::default()
        };
        let mut expansion = IwaExpansionBudget::from_limits(&limits);

        assert!(matches!(
            decode_iwa_stream(&framed, &mut expansion),
            Err(XbergError::Security { .. })
        ));
    }

    #[test]
    fn should_enforce_document_wide_iwa_expansion_budget() {
        let mut payload = vec![1, 80, 0, 0];
        payload.extend(std::iter::repeat_n(0, 80));
        let limits = SecurityLimits {
            max_content_size: 128,
            ..SecurityLimits::default()
        };
        let mut expansion = IwaExpansionBudget::from_limits(&limits);

        assert_eq!(decode_iwa_stream(&payload, &mut expansion).unwrap().len(), 80);
        assert!(matches!(
            decode_iwa_stream(&payload, &mut expansion),
            Err(XbergError::Security { .. })
        ));
    }

    #[test]
    fn should_reject_unknown_iwa_chunk_type() {
        let limits = SecurityLimits::default();
        let mut expansion = IwaExpansionBudget::from_limits(&limits);

        assert!(decode_iwa_stream(&[2, 0, 0, 0], &mut expansion).is_err());
    }

    #[test]
    fn should_reject_trailing_iwa_framing_bytes() {
        let limits = SecurityLimits::default();
        let mut expansion = IwaExpansionBudget::from_limits(&limits);

        assert!(decode_iwa_stream(&[0, 0, 0], &mut expansion).is_err());
    }

    /// Regression for #101: dedup_text must keep non-adjacent repeats. A global
    /// HashSet-based dedup previously deleted the second "Confidential" even
    /// though it is legitimately repeated content, not a wire-format artifact.
    #[test]
    fn dedup_text_keeps_non_adjacent_repeats_but_collapses_adjacent_ones() {
        let texts = vec![
            "Confidential".to_string(),
            "Confidential".to_string(), // adjacent repeat: wire-format artifact, collapse
            "Body text".to_string(),
            "Confidential".to_string(), // non-adjacent repeat: legitimate content, keep
        ];

        assert_eq!(
            dedup_text(texts),
            vec![
                "Confidential".to_string(),
                "Body text".to_string(),
                "Confidential".to_string(),
            ]
        );
    }

    #[test]
    fn dedup_text_on_empty_input_is_empty() {
        assert_eq!(dedup_text(Vec::new()), Vec::<String>::new());
    }

    /// Regression for #107: a single-character alphanumeric field (a numeric
    /// answer, a unit label) must survive, not be discarded by a byte-length floor.
    #[test]
    fn extract_text_from_proto_keeps_short_alphanumeric_strings() {
        let text = b"5";
        let mut proto = vec![0x1A, text.len() as u8];
        proto.extend_from_slice(text);

        let mut budget = SecurityBudget::from_limits(&SecurityLimits::default());
        let extracted = extract_text_from_proto(&proto, &mut budget).unwrap();

        assert_eq!(extracted, vec!["5".to_string()]);
    }

    #[test]
    fn extract_text_from_proto_drops_purely_non_alphanumeric_strings() {
        let text = b"---";
        let mut proto = vec![0x1A, text.len() as u8];
        proto.extend_from_slice(text);

        let mut budget = SecurityBudget::from_limits(&SecurityLimits::default());
        let extracted = extract_text_from_proto(&proto, &mut budget).unwrap();

        assert!(
            extracted.is_empty(),
            "punctuation-only noise should still be dropped: {extracted:?}"
        );
    }

    #[test]
    fn should_read_a_plist_tag_only_when_it_closes_after_it_opens() {
        assert_eq!(
            extract_plist_tag("</key><key>title</key>", "<key>", "</key>"),
            Some("title")
        );
        assert_eq!(extract_plist_tag("</string><string>", "<string>", "</string>"), None);
    }

    #[test]
    fn plist_values_can_follow_blank_lines_without_skipping_the_next_key() {
        let mut metadata = crate::types::metadata::Metadata::default();
        parse_plist_metadata(
            "<key>title</key>\n\n<key>author</key>\n \n<string>Sample Author</string>",
            &mut metadata,
        );
        assert_eq!(metadata.title, None);
        assert_eq!(metadata.authors, Some(vec!["Sample Author".to_owned()]));
    }

    #[test]
    fn should_reject_a_package_without_iwa_members() {
        for member in ["index.xml", "Index.zip"] {
            let error = collect_iwa_paths(&build_zip_with_member(member, b"content")).unwrap_err();

            assert!(
                matches!(&error, XbergError::Parsing { message, .. } if message.starts_with("iWork package has no .iwa member")),
                "{member}: {error:?}"
            );
        }
    }

    #[test]
    fn test_collect_iwa_paths_returns_only_iwa() {
        use std::io::Write;

        let mut buf = Vec::new();
        {
            let cursor = std::io::Cursor::new(&mut buf);
            let mut zip = zip::ZipWriter::new(cursor);
            let options = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);
            zip.start_file("Index/Document.iwa", options).unwrap();
            zip.write_all(b"fake iwa content").unwrap();
            zip.start_file("metadata.xml", options).unwrap();
            zip.write_all(b"<xml/>").unwrap();
            zip.finish().unwrap();
        }

        let paths = collect_iwa_paths(&buf).expect("Should list IWA entries");
        assert_eq!(paths.len(), 1, "Should find exactly one .iwa entry");
        assert_eq!(paths[0], "Index/Document.iwa");
    }
}
