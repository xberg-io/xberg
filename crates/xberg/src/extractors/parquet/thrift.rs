//! A borrowing reader for the Thrift compact protocol, which Parquet uses for its metadata.
//!
//! It allocates nothing: strings are slices of the input, and a list is handed out element by
//! element after its length was checked against the bytes that remain.

use super::malformed;
use crate::Result;
use crate::security::SecurityBudget;

/// Nesting of the values [`Reader::skip`] steps over. Parquet's own metadata nests far less.
const MAX_SKIP_DEPTH: usize = 32;

const TYPE_STOP: u8 = 0;
const TYPE_TRUE: u8 = 1;
const TYPE_FALSE: u8 = 2;
const TYPE_BYTE: u8 = 3;
const TYPE_I16: u8 = 4;
const TYPE_I32: u8 = 5;
const TYPE_I64: u8 = 6;
const TYPE_DOUBLE: u8 = 7;
const TYPE_BINARY: u8 = 8;
const TYPE_LIST: u8 = 9;
const TYPE_SET: u8 = 10;
const TYPE_MAP: u8 = 11;
const TYPE_STRUCT: u8 = 12;
const TYPE_UUID: u8 = 13;

/// A field header: its id within the struct and its wire type.
#[derive(Clone, Copy, Debug)]
pub(super) struct Field {
    pub(super) id: i16,
    kind: u8,
}

/// A list header.
#[derive(Clone, Copy, Debug)]
pub(super) struct List {
    pub(super) len: usize,
    kind: u8,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Reader<'a> {
    data: &'a [u8],
    position: usize,
}

/// Reads an unsigned LEB128 integer of at most 64 bits.
pub(super) fn read_varint(data: &[u8], position: &mut usize) -> Result<u64> {
    let mut value = 0_u64;
    for shift in (0..u64::BITS).step_by(7) {
        let byte = *data
            .get(*position)
            .ok_or_else(|| malformed("an integer is truncated"))?;
        *position += 1;
        let bits = u64::from(byte & 0x7f);
        if bits << shift >> shift != bits {
            break;
        }
        value |= bits << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(malformed("an integer is longer than 64 bits"))
}

pub(super) fn zigzag(value: u64) -> i64 {
    (value >> 1) as i64 ^ -((value & 1) as i64)
}

impl<'a> Reader<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }

    pub(super) fn position(&self) -> usize {
        self.position
    }

    fn remaining(&self) -> usize {
        self.data.len() - self.position
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        if len > self.remaining() {
            return Err(malformed("a metadata value is truncated"));
        }
        let bytes = &self.data[self.position..self.position + len];
        self.position += len;
        Ok(bytes)
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    /// The next field of the current struct, or `None` at its end. `last_id` starts at zero.
    pub(super) fn field(&mut self, last_id: &mut i16, budget: &mut SecurityBudget) -> Result<Option<Field>> {
        budget.step()?;
        let header = self.byte()?;
        let kind = header & 0x0f;
        if kind == TYPE_STOP {
            return Ok(None);
        }
        let delta = i16::from(header >> 4);
        let id = if delta == 0 {
            i16::try_from(zigzag(read_varint(self.data, &mut self.position)?)).ok()
        } else {
            last_id.checked_add(delta)
        }
        .ok_or_else(|| malformed("a metadata field id is out of range"))?;
        *last_id = id;
        Ok(Some(Field { id, kind }))
    }

    pub(super) fn bool(&mut self, field: Field) -> Result<bool> {
        match field.kind {
            TYPE_TRUE => Ok(true),
            TYPE_FALSE => Ok(false),
            _ => Err(wrong_type(field)),
        }
    }

    pub(super) fn i8(&mut self, field: Field) -> Result<i8> {
        expect(field, TYPE_BYTE)?;
        Ok(self.byte()? as i8)
    }

    pub(super) fn i32(&mut self, field: Field) -> Result<i32> {
        expect(field, TYPE_I32)?;
        i32::try_from(zigzag(read_varint(self.data, &mut self.position)?))
            .map_err(|_| malformed("a metadata integer is out of range"))
    }

    pub(super) fn i64(&mut self, field: Field) -> Result<i64> {
        expect(field, TYPE_I64)?;
        Ok(zigzag(read_varint(self.data, &mut self.position)?))
    }

    /// An `i32` that counts or measures something.
    pub(super) fn size32(&mut self, field: Field) -> Result<usize> {
        usize::try_from(self.i32(field)?).map_err(|_| malformed("a metadata size is negative"))
    }

    /// An `i64` that counts or measures something.
    pub(super) fn size64(&mut self, field: Field) -> Result<usize> {
        usize::try_from(self.i64(field)?).map_err(|_| malformed("a metadata size is out of range"))
    }

    pub(super) fn string(&mut self, field: Field) -> Result<&'a str> {
        expect(field, TYPE_BINARY)?;
        let len = self.length()?;
        std::str::from_utf8(self.take(len)?).map_err(|_| malformed("a metadata string is not valid UTF-8"))
    }

    pub(super) fn structure(&self, field: Field) -> Result<()> {
        expect(field, TYPE_STRUCT)
    }

    /// The header of a list of structs.
    pub(super) fn struct_list(&mut self, field: Field) -> Result<List> {
        expect(field, TYPE_LIST)?;
        let list = self.list_header()?;
        if list.len > 0 && list.kind != TYPE_STRUCT {
            return Err(malformed("a metadata list holds the wrong type"));
        }
        Ok(list)
    }

    fn length(&mut self) -> Result<usize> {
        // Every encoded element takes at least one byte, so a longer length cannot be satisfied.
        usize::try_from(read_varint(self.data, &mut self.position)?)
            .ok()
            .filter(|len| *len <= self.remaining())
            .ok_or_else(|| malformed("a metadata length exceeds the file"))
    }

    fn list_header(&mut self) -> Result<List> {
        let header = self.byte()?;
        let len = match header >> 4 {
            0x0f => self.length()?,
            short => usize::from(short),
        };
        Ok(List {
            len,
            kind: header & 0x0f,
        })
    }

    /// Step over the value of `field`.
    pub(super) fn skip(&mut self, field: Field, budget: &mut SecurityBudget) -> Result<()> {
        if matches!(field.kind, TYPE_TRUE | TYPE_FALSE) {
            // A boolean field keeps its value in the header.
            return Ok(());
        }
        self.skip_value(field.kind, 0, budget)
    }

    /// Step over one element of a list of structs.
    pub(super) fn skip_struct(&mut self, budget: &mut SecurityBudget) -> Result<()> {
        self.skip_value(TYPE_STRUCT, 0, budget)
    }

    fn skip_value(&mut self, kind: u8, depth: usize, budget: &mut SecurityBudget) -> Result<()> {
        if depth > MAX_SKIP_DEPTH {
            return Err(malformed("the metadata is nested too deeply"));
        }
        budget.step()?;
        match kind {
            TYPE_TRUE | TYPE_FALSE | TYPE_BYTE => {
                self.byte()?;
            }
            TYPE_I16 | TYPE_I32 | TYPE_I64 => {
                read_varint(self.data, &mut self.position)?;
            }
            TYPE_DOUBLE => {
                self.take(size_of::<f64>())?;
            }
            TYPE_UUID => {
                self.take(16)?;
            }
            TYPE_BINARY => {
                let len = self.length()?;
                self.take(len)?;
            }
            TYPE_LIST | TYPE_SET => {
                let list = self.list_header()?;
                for _ in 0..list.len {
                    self.skip_value(list.kind, depth + 1, budget)?;
                }
            }
            TYPE_MAP => {
                let len = self.length()?;
                if len > 0 {
                    let kinds = self.byte()?;
                    for _ in 0..len {
                        self.skip_value(kinds >> 4, depth + 1, budget)?;
                        self.skip_value(kinds & 0x0f, depth + 1, budget)?;
                    }
                }
            }
            TYPE_STRUCT => {
                let mut last_id = 0;
                while let Some(field) = self.field(&mut last_id, budget)? {
                    if !matches!(field.kind, TYPE_TRUE | TYPE_FALSE) {
                        self.skip_value(field.kind, depth + 1, budget)?;
                    }
                }
            }
            _ => return Err(malformed("a metadata value has an unknown type")),
        }
        Ok(())
    }
}

fn wrong_type(field: Field) -> crate::XbergError {
    malformed(format!("metadata field {} has the wrong type", field.id))
}

fn expect(field: Field, kind: u8) -> Result<()> {
    if field.kind == kind {
        Ok(())
    } else {
        Err(wrong_type(field))
    }
}
