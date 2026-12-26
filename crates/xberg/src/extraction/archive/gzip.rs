//! Gzip decompression and extraction.
//!
//! Provides functions for decompressing gzip files and extracting
//! metadata and text content from the compressed data.
//!
//! When a gzip file contains a TAR archive (e.g., .tar.gz files),
//! this module automatically detects the TAR format and delegates
//! to the TAR extraction functions.

use super::{ArchiveEntry, ArchiveMetadata, DecompressedBudget, MemberContents};
use crate::error::{Result, XbergError};
use crate::extractors::security::SecurityLimits;
use ahash::AHashMap;
use flate2::bufread::GzDecoder;
use std::io::{self, Read};

const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];
/// The member name of a stream that stores none, or one that is not UTF-8.
const UNNAMED_MEMBER: &str = "compressed_content";

/// Every member of a gzip stream as one byte stream.
///
/// Unlike `flate2`'s `MultiGzDecoder`, input after a member that does not start another one (zero
/// padding from block writers, appended signatures) ends the stream instead of failing it.
struct GzipMembers<'a> {
    member: GzDecoder<&'a [u8]>,
}

impl Read for GzipMembers<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let read = self.member.read(buf)?;
            if read > 0 || buf.is_empty() {
                return Ok(read);
            }
            let rest: &[u8] = self.member.get_ref();
            if !rest.starts_with(&GZIP_MAGIC) {
                if rest.iter().any(|&byte| byte != 0) {
                    tracing::warn!(
                        ignored_bytes = rest.len(),
                        "data after the gzip stream is not extracted"
                    );
                }
                return Ok(0);
            }
            self.member = GzDecoder::new(rest);
        }
    }
}

/// Check if data looks like a TAR archive (has "ustar" magic at offset 257).
///
/// The TAR format has a standard USTAR header starting at offset 257,
/// which helps identify TAR archives that have been gzip-compressed.
fn is_tar_archive(data: &[u8]) -> bool {
    data.len() > 262 && &data[257..262] == b"ustar"
}

/// Whether bytes that are not UTF-8, and have no name to say what they are, are text in another
/// encoding: they hold no control byte that text does not use, and content detection finds no
/// binary format in them.
fn looks_like_legacy_text(data: &[u8], limits: &SecurityLimits) -> bool {
    let has_binary_byte = data
        .iter()
        .any(|&byte| byte < 0x20 && !matches!(byte, b'\t' | b'\n' | b'\r' | 0x0C | 0x1B));
    !has_binary_byte
        && crate::core::mime::detect_mime_type_from_bytes_with_limits(data, limits).map_or(true, |mime| {
            mime.starts_with("text/")
                || matches!(
                    mime.as_str(),
                    "application/octet-stream" | "application/json" | "application/xml"
                )
        })
}

/// Decompress gzip bytes with a size limit to prevent decompression bombs.
fn decompress_gzip_limited(bytes: &[u8], budget: &mut DecompressedBudget<'_>) -> Result<(Vec<u8>, String)> {
    let mut decoder = GzipMembers {
        member: GzDecoder::new(bytes),
    };
    let filename = decoder
        .member
        .header()
        .and_then(|header| header.filename())
        .and_then(|name| std::str::from_utf8(name).ok())
        .unwrap_or(UNNAMED_MEMBER)
        .to_owned();
    let mut decompressed = Vec::new();
    budget
        .read_member(&mut decoder, &mut decompressed, None, &filename)?
        .map_err(|e| XbergError::parsing(format!("Failed to decompress gzip: {e}")))?;
    Ok((decompressed, filename))
}

/// Decompress gzip bytes, returning the raw decompressed data.
#[cfg(test)]
pub(crate) fn decompress_gzip(bytes: &[u8], limits: &SecurityLimits) -> Result<Vec<u8>> {
    decompress_gzip_limited(bytes, &mut DecompressedBudget::new(limits.max_archive_size as u64)).map(|(data, _)| data)
}

/// Extract both metadata and text content from gzip in a single decompression pass.
///
/// This avoids the overhead of decompressing the data multiple times when both
/// metadata and text content are needed.
///
/// If the decompressed data is a TAR archive, delegates to TAR extraction functions.
#[cfg(test)]
pub(crate) fn extract_gzip(
    bytes: &[u8],
    limits: &SecurityLimits,
) -> Result<(ArchiveMetadata, AHashMap<String, String>)> {
    let (decompressed, filename) =
        decompress_gzip_limited(bytes, &mut DecompressedBudget::new(limits.max_archive_size as u64))?;

    if is_tar_archive(&decompressed) {
        let mut metadata = super::tar::extract_tar_metadata(&decompressed, limits)?;
        metadata.format = "GZIP+TAR".to_string();
        let contents = super::tar::extract_tar_text_content(
            &decompressed,
            limits,
            &mut DecompressedBudget::new(limits.max_archive_size as u64),
        )?;
        return Ok((metadata, contents));
    }

    let size = decompressed.len() as u64;

    let metadata = ArchiveMetadata {
        format: "GZIP".to_string(),
        file_list: vec![ArchiveEntry {
            path: filename.clone(),
            size,
            is_dir: false,
        }],
        file_count: 1,
        total_size: size,
    };

    let mut contents = AHashMap::new();
    if let Ok(text) = String::from_utf8(decompressed) {
        contents.insert(filename, text);
    }

    Ok((metadata, contents))
}

/// Extract metadata from a gzip-compressed file.
///
/// Gzip wraps a single stream, so the metadata contains one entry
/// with the original filename (from gzip header) and decompressed size.
///
/// If the decompressed data is a TAR archive, delegates to TAR extraction.
#[cfg(test)]
pub(crate) fn extract_gzip_metadata(bytes: &[u8], limits: &SecurityLimits) -> Result<ArchiveMetadata> {
    let (decompressed, filename) =
        decompress_gzip_limited(bytes, &mut DecompressedBudget::new(limits.max_archive_size as u64))?;

    if is_tar_archive(&decompressed) {
        let mut metadata = super::tar::extract_tar_metadata(&decompressed, limits)?;
        metadata.format = "GZIP+TAR".to_string();
        return Ok(metadata);
    }

    let size = decompressed.len() as u64;

    Ok(ArchiveMetadata {
        format: "GZIP".to_string(),
        file_list: vec![ArchiveEntry {
            path: filename,
            size,
            is_dir: false,
        }],
        file_count: 1,
        total_size: size,
    })
}

/// Extract text content from a gzip-compressed file.
///
/// Decompresses and attempts to read the result as UTF-8 text.
///
/// If the decompressed data is a TAR archive, delegates to TAR extraction.
#[cfg(test)]
pub(crate) fn extract_gzip_text_content(bytes: &[u8], limits: &SecurityLimits) -> Result<AHashMap<String, String>> {
    let (decompressed, filename) =
        decompress_gzip_limited(bytes, &mut DecompressedBudget::new(limits.max_archive_size as u64))?;

    if is_tar_archive(&decompressed) {
        return super::tar::extract_tar_text_content(
            &decompressed,
            limits,
            &mut DecompressedBudget::new(limits.max_archive_size as u64),
        );
    }

    let mut contents = AHashMap::new();
    if let Ok(text) = String::from_utf8(decompressed) {
        contents.insert(filename, text);
    }

    Ok(contents)
}

/// Return type for `extract_gzip_with_bytes`: metadata, text content map, and raw file bytes map.
type GzipWithBytesResult = (ArchiveMetadata, AHashMap<String, String>, AHashMap<String, Vec<u8>>);

/// Extract metadata, text content, and raw file bytes from gzip in a single pass.
///
/// Similar to `extract_gzip` but also returns the raw file bytes for recursive extraction.
/// For TAR-within-GZIP, delegates to TAR file bytes extraction.
pub(crate) fn extract_gzip_with_bytes(
    bytes: &[u8],
    limits: &SecurityLimits,
    budget: &mut DecompressedBudget<'_>,
) -> Result<GzipWithBytesResult> {
    let (decompressed, filename) = decompress_gzip_limited(bytes, budget)?;

    if is_tar_archive(&decompressed) {
        let mut metadata = super::tar::extract_tar_metadata(&decompressed, limits)?;
        metadata.format = "GZIP+TAR".to_string();
        // The inflated TAR already covers stored bytes. Charge only sparse expansion to the shared budget. ~keep
        let mut member_budget = DecompressedBudget::new(limits.max_archive_size as u64);
        let members = super::tar::extract_tar_members(
            &decompressed,
            limits,
            &mut member_budget,
            Some(budget),
            Some(limits.max_content_size as u64),
        )?;
        return Ok((metadata, members.text, members.bytes));
    }

    let size = decompressed.len() as u64;

    let metadata = ArchiveMetadata {
        format: "GZIP".to_string(),
        file_list: vec![ArchiveEntry {
            path: filename.clone(),
            size,
            is_dir: false,
        }],
        file_count: 1,
        total_size: size,
    };

    let text_limit = limits.max_content_size as u64;
    let mut members = MemberContents::new(Some(text_limit));
    if members.text_limit(&filename).is_some() {
        members.insert(filename, decompressed, "GZIP")?;
    } else {
        // The stored file name is optional, so UTF-8 data is text whatever it is called. ~keep
        match String::from_utf8(decompressed) {
            Ok(text) => members.insert_text(filename, text, text_limit, "GZIP")?,
            Err(error) => {
                let data = error.into_bytes();
                if filename == UNNAMED_MEMBER && looks_like_legacy_text(&data, limits) {
                    let text = super::decode_archive_text(&data, &filename);
                    members.insert_text(filename.clone(), text, text_limit, "GZIP")?;
                }
                members.bytes.insert(filename, data);
            }
        }
    }

    Ok((metadata, members.text, members.bytes))
}
