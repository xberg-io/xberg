//! Bounded reading of the members of a ZIP-based document package.

// Builds without `office` use only some of the constructors and readers. ~keep
#![cfg_attr(not(feature = "office"), allow(dead_code))]

use crate::error::{Result, XbergError};
use crate::security::{SecurityError, SecurityLimits, ZipBombValidator};
#[cfg(any(feature = "office", feature = "excel", feature = "excel-wasm"))]
use crate::utils::xml_utils::package_xml_to_utf8;
use ahash::AHashSet;
use std::io::{Read, Seek};
use zip::ZipArchive;

/// A document package whose members are read under the configured [`SecurityLimits`].
///
/// A member larger than `max_content_size`, or members that together exceed
/// `max_archive_size`, are an error: a part is never returned truncated.
#[derive(Debug)]
pub(crate) struct Package<R> {
    archive: ZipArchive<R>,
    member_cap: u64,
    total_cap: u64,
    read: u64,
    /// Bytes decompressed by every read, also one that failed or repeated an earlier one.
    decompressed: u64,
    charged: AHashSet<String>,
}

impl<R: Read + Seek> Package<R> {
    /// Open the package, checking its entry count, declared total size and compression ratio.
    pub(crate) fn open(reader: R, limits: &SecurityLimits) -> Result<Self> {
        let archive = ZipArchive::new(reader).map_err(|error| XbergError::parsing(format!("ZIP error: {error}")))?;
        Self::new(archive, limits)
    }

    /// [`Self::open`] for an archive the caller has already opened.
    pub(crate) fn new(mut archive: ZipArchive<R>, limits: &SecurityLimits) -> Result<Self> {
        ZipBombValidator::new(limits.clone()).validate(&mut archive)?;
        Ok(Self::validated(archive, limits))
    }

    /// Wrap an archive that has already passed [`ZipBombValidator::validate`] under `limits`.
    pub(crate) fn validated(archive: ZipArchive<R>, limits: &SecurityLimits) -> Self {
        Self {
            archive,
            member_cap: limits.max_content_size as u64,
            total_cap: limits.max_archive_size as u64,
            read: 0,
            decompressed: 0,
            charged: AHashSet::new(),
        }
    }

    /// Wrap an already checked archive whose members are held to `member_cap` alone, for a
    /// reader with a per-member limit of its own and no limit on the total.
    #[cfg(feature = "office")]
    pub(crate) fn capped(archive: ZipArchive<R>, member_cap: u64) -> Self {
        Self {
            archive,
            member_cap,
            total_cap: u64::MAX,
            read: 0,
            decompressed: 0,
            charged: AHashSet::new(),
        }
    }

    #[cfg(any(test, feature = "excel", feature = "excel-wasm"))]
    pub(crate) fn into_archive(self) -> ZipArchive<R> {
        self.archive
    }

    /// The underlying archive, for reads that bound themselves.
    pub(crate) fn archive_mut(&mut self) -> &mut ZipArchive<R> {
        &mut self.archive
    }

    /// The largest member that can be read.
    pub(crate) fn member_cap(&self) -> u64 {
        self.member_cap
    }

    /// How many bytes all reads have decompressed so far, also reads that failed.
    #[cfg_attr(not(feature = "iwork"), allow(dead_code))]
    pub(crate) fn decompressed(&self) -> u64 {
        self.decompressed
    }

    pub(crate) fn contains(&self, name: &str) -> bool {
        self.archive.index_for_name(name).is_some()
    }

    /// The bytes of the member `name`, or `None` when the package has no such member.
    ///
    /// A member counts toward the total the first time it is read.
    pub(crate) fn read_member(&mut self, name: &str) -> Result<Option<Vec<u8>>> {
        self.read_member_within(name, u64::MAX)
    }

    /// [`Self::read_member`] with a `ceiling` on this member that applies when it is tighter
    /// than the configured limit.
    pub(crate) fn read_member_within(&mut self, name: &str, ceiling: u64) -> Result<Option<Vec<u8>>> {
        let member_cap = self.member_cap.min(ceiling);
        if !self.contains(name) {
            return Ok(None);
        }
        let charged = self.charged.contains(name);
        let remaining = if charged {
            self.total_cap
        } else {
            self.total_cap.saturating_sub(self.read)
        };
        let failed = |error: &dyn std::fmt::Display| XbergError::parsing(format!("Failed to read {name}: {error}"));
        let file = self.archive.by_name(name).map_err(|error| failed(&error))?;
        let mut bytes = Vec::new();
        let read = file
            .take(member_cap.min(remaining).saturating_add(1))
            .read_to_end(&mut bytes);
        let len = bytes.len() as u64;
        self.decompressed = self.decompressed.saturating_add(len);
        read.map_err(|error| failed(&error))?;

        if len > member_cap {
            return Err(SecurityError::ContentTooLarge {
                size: bytes.len(),
                max: member_cap as usize,
            }
            .into());
        }
        if !charged {
            if len > remaining {
                return Err(SecurityError::ArchiveTooLarge {
                    size: self.read.saturating_add(len),
                    max: self.total_cap as usize,
                }
                .into());
            }
            self.read += len;
            self.charged.insert(name.to_string());
        }
        Ok(Some(bytes))
    }

    /// [`Self::read_member`] for an XML part, decoded to UTF-8.
    #[cfg(any(feature = "office", feature = "excel", feature = "excel-wasm"))]
    pub(crate) fn read_member_to_string(&mut self, name: &str) -> Result<Option<String>> {
        self.read_member(name)?
            .map(|bytes| {
                String::from_utf8(package_xml_to_utf8(bytes))
                    .map_err(|error| XbergError::parsing(format!("Failed to read {name}: {error}")))
            })
            .transpose()
    }
}

/// `None` for a part that could not be read, for callers that go on without it. A security
/// limit is still an error.
pub(crate) fn optional<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error @ XbergError::Security { .. }) => Err(error),
        Err(_) => Ok(None),
    }
}

/// Fixtures for tests that put one part of an otherwise readable package over the member limit.
#[cfg(test)]
pub(crate) mod test_support {
    use super::SecurityLimits;
    use std::io::{Cursor, Read, Write};

    /// The member limit under which a fixture reads until one of its parts is padded.
    const MEMBER_LIMIT: usize = 64 * 1024;

    pub(crate) fn tight_limits() -> SecurityLimits {
        SecurityLimits {
            max_content_size: MEMBER_LIMIT,
            ..Default::default()
        }
    }

    /// `data` with the member `name` padded past [`tight_limits`]. The padding is white space,
    /// which leaves an XML part well-formed.
    pub(crate) fn pad_member(data: &[u8], name: &str) -> Vec<u8> {
        let mut archive = zip::ZipArchive::new(Cursor::new(data)).expect("open fixture");
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        let mut padded = false;
        for index in 0..archive.len() {
            let mut member = archive.by_index(index).expect("read member");
            let member_name = member.name().expect("member name").into_owned();
            let mut bytes = Vec::new();
            member.read_to_end(&mut bytes).expect("read member bytes");
            if member_name == name {
                bytes.resize(bytes.len() + MEMBER_LIMIT, b' ');
                padded = true;
            }
            writer.start_file(member_name, options).expect("start member");
            writer.write_all(&bytes).expect("write member");
        }
        assert!(padded, "the fixture has no member {name}");
        writer.finish().expect("finish fixture").into_inner()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    fn package(members: &[(&str, usize)], limits: &SecurityLimits) -> Package<Cursor<Vec<u8>>> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);
        for (name, len) in members {
            zip.start_file(*name, options).expect("start member");
            zip.write_all(&vec![b'x'; *len]).expect("write member");
        }
        let data = zip.finish().expect("finish archive").into_inner();
        Package::open(Cursor::new(data), limits).expect("open package")
    }

    fn security_message(result: Result<Option<Vec<u8>>>) -> String {
        match result {
            Err(XbergError::Security { message, .. }) => message,
            other => panic!("expected a security error, got {other:?}"),
        }
    }

    #[test]
    fn a_member_of_exactly_the_cap_is_read_and_one_byte_more_is_an_error() {
        let limits = SecurityLimits {
            max_content_size: 16,
            ..Default::default()
        };
        let mut package = package(&[("fits", 16), ("over", 17)], &limits);

        assert_eq!(package.read_member("fits").unwrap(), Some(vec![b'x'; 16]));
        assert_eq!(
            security_message(package.read_member("over")),
            "Content too large: 17 bytes (max: 16 bytes)"
        );
    }

    #[test]
    fn the_total_counts_each_member_once() {
        let limits = SecurityLimits {
            max_archive_size: 20,
            ..Default::default()
        };
        // Opened with a looser declared total, so that the read total is what is tested. ~keep
        let mut package = package(&[("a", 12), ("b", 9)], &SecurityLimits::default());
        package.total_cap = limits.max_archive_size as u64;

        assert_eq!(package.read_member("a").unwrap().map(|bytes| bytes.len()), Some(12));
        assert_eq!(package.read_member("a").unwrap().map(|bytes| bytes.len()), Some(12));
        assert_eq!(
            security_message(package.read_member("b")),
            "Archive too large: 21 bytes (max: 20 bytes)"
        );
    }

    #[test]
    fn a_ceiling_tighter_than_the_configured_limit_applies() {
        let mut package = package(&[("a", 9)], &SecurityLimits::default());

        assert_eq!(
            security_message(package.read_member_within("a", 8)),
            "Content too large: 9 bytes (max: 8 bytes)"
        );
        assert_eq!(package.decompressed(), 9);
        assert_eq!(package.read_member_within("a", 9).unwrap(), Some(vec![b'x'; 9]));
        assert_eq!(package.decompressed(), 18);
    }

    #[cfg(feature = "office")]
    #[test]
    fn a_capped_package_holds_each_member_to_its_cap_and_keeps_no_total() {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);
        for (name, len) in [("a", 8), ("b", 8), ("over", 9)] {
            zip.start_file(name, options).expect("start member");
            zip.write_all(&vec![b'x'; len]).expect("write member");
        }
        let data = zip.finish().expect("finish archive").into_inner();
        let mut package = Package::capped(ZipArchive::new(Cursor::new(data)).expect("open archive"), 8);

        assert_eq!(package.read_member("a").unwrap(), Some(vec![b'x'; 8]));
        assert_eq!(package.read_member("b").unwrap(), Some(vec![b'x'; 8]));
        assert_eq!(
            security_message(package.read_member("over")),
            "Content too large: 9 bytes (max: 8 bytes)"
        );
    }

    #[test]
    fn optional_drops_a_read_failure_and_keeps_a_limit_error() {
        assert_eq!(optional::<u8>(Err(XbergError::parsing("bad part"))).unwrap(), None);
        let limit = XbergError::from(SecurityError::ContentTooLarge { size: 2, max: 1 });
        assert!(matches!(optional::<u8>(Err(limit)), Err(XbergError::Security { .. })));
    }

    #[test]
    fn an_absent_member_is_none() {
        let mut package = package(&[("a", 1)], &SecurityLimits::default());

        assert_eq!(package.read_member("missing").unwrap(), None);
        #[cfg(any(feature = "office", feature = "excel", feature = "excel-wasm"))]
        assert_eq!(package.read_member_to_string("a").unwrap().as_deref(), Some("x"));
    }
}
