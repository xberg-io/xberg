//! Limits applied before chm-rs builds the directory tree.

use std::{cell::Cell, io, ops::Range};

use crate::extractors::security::{SecurityError, SecurityLimits};

pub(super) const LZX_METADATA: [&[u8]; 3] = [
    b"::DataSpace/Storage/MSCompressed/Content",
    b"::DataSpace/Storage/MSCompressed/ControlData",
    b"::DataSpace/Storage/MSCompressed/Transform/{7FC28940-9D31-11D0-9B27-00A0C91E9C7C}/InstanceData/ResetTable",
];
pub(super) const LZX_FRAME_BYTES: usize = 32 * 1024;

pub(super) struct IndexGuard<'a> {
    limits: &'a SecurityLimits,
    max_components: usize,
    entries: Cell<usize>,
    components: Cell<usize>,
    lzx: Cell<[Option<(u64, u64)>; LZX_METADATA.len()]>,
}

impl<'a> IndexGuard<'a> {
    pub(super) fn new(limits: &'a SecurityLimits, max_components: usize) -> Self {
        Self {
            limits,
            max_components,
            entries: Cell::new(0),
            components: Cell::new(0),
            lzx: Cell::new([None; LZX_METADATA.len()]),
        }
    }

    /// The pinned library reads each PMGL page in full before parsing its entries.
    /// Check just the listing records here; the library still owns traversal and indexing.
    pub(super) fn check_read(&self, bytes: &[u8]) -> io::Result<()> {
        if !bytes.starts_with(b"PMGL") {
            return Ok(());
        }
        let count = u16::from_le_bytes(field(bytes, bytes.len().saturating_sub(2))?) as usize;
        let free = u32::from_le_bytes(field(bytes, 4)?) as usize;
        let end = bytes
            .len()
            .checked_sub(free)
            .filter(|_| free >= 2)
            .ok_or_else(invalid)?;
        let mut listing = bytes.get(20..end).ok_or_else(invalid)?;

        let total_entries = self.entries.get().saturating_add(count);
        if total_entries > self.limits.max_files_in_archive {
            return Err(io::Error::other(SecurityError::TooManyFiles {
                count: total_entries,
                max: self.limits.max_files_in_archive,
            }));
        }
        self.entries.set(total_entries);

        for _ in 0..count {
            let path_len = usize::try_from(integer(&mut listing)?).map_err(|_| invalid())?;
            if path_len > self.limits.max_entity_length {
                return Err(io::Error::other(SecurityError::EntityTooLong {
                    length: path_len,
                    max: self.limits.max_entity_length,
                }));
            }
            let (path, rest) = listing.split_at_checked(path_len).ok_or_else(invalid)?;
            listing = rest;
            // Each slash can create an index node, even for synthesized directories.
            let depth = path
                .strip_prefix(b"/")
                .unwrap_or(path)
                .split_inclusive(|&byte| byte == b'/')
                .count();
            if depth > self.limits.max_nesting_depth {
                return Err(io::Error::other(SecurityError::NestingTooDeep {
                    depth,
                    max: self.limits.max_nesting_depth,
                }));
            }
            let components = self.components.get().saturating_add(depth.max(1));
            if components > self.max_components {
                return Err(io::Error::other(SecurityError::TooManyIterations {
                    count: components,
                    max: self.max_components,
                }));
            }
            self.components.set(components);

            let section = integer(&mut listing)?;
            let offset = integer(&mut listing)?;
            let len = integer(&mut listing)?;
            if let Some(slot) = LZX_METADATA.iter().position(|name| path.eq_ignore_ascii_case(name)) {
                let mut entries = self.lzx.get();
                if section != 0 || entries[slot].is_some() {
                    return Err(invalid());
                }
                entries[slot] = Some((offset, len));
                self.lzx.set(entries);
            }
        }
        if !listing.is_empty() {
            return Err(invalid());
        }
        Ok(())
    }

    /// Match the reader's data-section addressing and reject an interval that
    /// would not point wholly into the physical stored data.
    pub(super) fn compressed_range(
        &self,
        file: &[u8],
        parser_lengths: [Option<u64>; LZX_METADATA.len()],
    ) -> io::Result<Option<Range<u64>>> {
        let entries = self.lzx.get();
        if entries.map(|entry| entry.map(|(_, len)| len)) != parser_lengths {
            return Err(invalid());
        }
        if entries.iter().all(Option::is_none) {
            return Ok(None);
        }
        let dir_start = u64::from_le_bytes(field(file, 0x48)?);
        let dir_size = u64::from_le_bytes(field(file, 0x50)?);
        let dir_end = dir_start.checked_add(dir_size).ok_or_else(invalid)?;
        let data_start = match u32::from_le_bytes(field(file, 4)?) {
            2 => dir_end,
            3 => u64::from_le_bytes(field(file, 0x58)?),
            _ => return Err(invalid()),
        };
        if data_start < dir_end {
            return Err(invalid());
        }
        let mut content = None;
        for (index, entry) in entries.into_iter().enumerate() {
            if let Some((offset, len)) = entry {
                let start = data_start.checked_add(offset).ok_or_else(invalid)?;
                let end = start
                    .checked_add(len)
                    .filter(|end| *end <= file.len() as u64)
                    .ok_or_else(invalid)?;
                if index == 0 {
                    content = Some(start..end);
                }
            }
        }
        Ok(content)
    }
}

fn field<const N: usize>(data: &[u8], offset: usize) -> io::Result<[u8; N]> {
    data.get(offset..)
        .and_then(|tail| tail.get(..N))
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(invalid)
}

fn integer(data: &mut &[u8]) -> io::Result<u64> {
    let mut value = 0u64;
    for _ in 0..10 {
        let (&byte, rest) = data.split_first().ok_or_else(invalid)?;
        *data = rest;
        value = value.checked_mul(128).ok_or_else(invalid)? | u64::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(invalid())
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid or ambiguous CHM directory layout")
}
