//! Checked little-endian reads over untrusted bytes.

use super::{OneNoteError, Result};

/// A 128-bit identifier and a counter: the ExtendedGUID of MS-ONESTORE and the ExGuid of MS-FSSHTTPB.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(super) struct ObjectId {
    pub(super) guid: [u8; 16],
    pub(super) value: u32,
}

impl ObjectId {
    pub(super) const NIL: Self = Self {
        guid: [0; 16],
        value: 0,
    };

    /// Stands for a reference the file does not define. A file can hold the same bytes, so lookups
    /// refuse it before they search.
    pub(super) const UNRESOLVED: Self = Self {
        guid: [0xFF; 16],
        value: u32::MAX,
    };

    pub(super) fn is_nil(&self) -> bool {
        self.guid == [0; 16]
    }
}

#[derive(Clone)]
pub(super) struct Cursor<'a> {
    rest: &'a [u8],
}

impl<'a> Cursor<'a> {
    pub(super) const EMPTY: Self = Self { rest: &[] };

    pub(super) fn new(bytes: &'a [u8]) -> Self {
        Self { rest: bytes }
    }

    pub(super) fn remaining(&self) -> usize {
        self.rest.len()
    }

    pub(super) fn peek(&self) -> Option<u8> {
        self.rest.first().copied()
    }

    pub(super) fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (head, tail) = self
            .rest
            .split_at_checked(len)
            .ok_or(OneNoteError::Malformed("a structure runs past the end of its data"))?;
        self.rest = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut out = [0; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    /// An unsigned integer of `width` bytes, at most eight.
    pub(super) fn uint(&mut self, width: usize) -> Result<u64> {
        let mut out = [0; 8];
        out[..width].copy_from_slice(self.take(width)?);
        Ok(u64::from_le_bytes(out))
    }

    pub(super) fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    pub(super) fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    pub(super) fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    pub(super) fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    pub(super) fn guid(&mut self) -> Result<[u8; 16]> {
        self.array()
    }

    /// A count or length that must fit the address space.
    pub(super) fn len_u32(&mut self) -> Result<usize> {
        to_usize(u64::from(self.u32()?))
    }
}

pub(super) fn to_usize(value: u64) -> Result<usize> {
    usize::try_from(value).map_err(|_| OneNoteError::Malformed("a length or offset is out of range"))
}
