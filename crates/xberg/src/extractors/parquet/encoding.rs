//! Value decoders for the page encodings.
//!
//! Each decoder borrows the page and yields one value per call, so none of them allocates from a
//! count in the file. `DELTA_BYTE_ARRAY` keeps the previous value, which is at most a page long.

use super::metadata::Physical;
use super::thrift::{read_varint, zigzag};
use super::{malformed, unsupported};
use crate::Result;

/// One stored value, before its logical type is applied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Value<'v> {
    Bool(bool),
    Int32(i32),
    Int64(i64),
    Int96([u8; 12]),
    Float(f32),
    Double(f64),
    Bytes(&'v [u8]),
}

fn truncated() -> crate::XbergError {
    malformed("a page ends before its last value")
}

fn array<const N: usize>(bytes: &[u8]) -> Result<[u8; N]> {
    bytes.try_into().map_err(|_| truncated())
}

fn take<'a>(data: &mut &'a [u8], len: usize) -> Result<&'a [u8]> {
    let (head, tail) = data.split_at_checked(len).ok_or_else(truncated)?;
    *data = tail;
    Ok(head)
}

/// Takes a value stored behind its little-endian `u32` length.
pub(super) fn take_prefixed<'a>(data: &mut &'a [u8]) -> Result<&'a [u8]> {
    let len = u32::from_le_bytes(array(take(data, size_of::<u32>())?)?);
    take(data, usize::try_from(len).map_err(|_| truncated())?)
}

/// Interprets the bytes of one fixed-width value.
fn fixed_value(physical: Physical, bytes: &[u8]) -> Result<Value<'_>> {
    Ok(match physical {
        Physical::Int32 => Value::Int32(i32::from_le_bytes(array(bytes)?)),
        Physical::Int64 => Value::Int64(i64::from_le_bytes(array(bytes)?)),
        Physical::Int96 => Value::Int96(array(bytes)?),
        Physical::Float => Value::Float(f32::from_le_bytes(array(bytes)?)),
        Physical::Double => Value::Double(f64::from_le_bytes(array(bytes)?)),
        Physical::ByteArray | Physical::FixedLenByteArray(_) => Value::Bytes(bytes),
        Physical::Boolean => return Err(malformed("a boolean value is stored as bytes")),
    })
}

/// Reads `width` (at most 64) bits starting at bit `offset`, least significant bit first.
fn read_bits(data: &[u8], offset: usize, width: u32) -> Result<u64> {
    let mut value = 0_u64;
    let mut filled = 0;
    let mut offset = offset;
    while filled < width {
        let byte = *data.get(offset / 8).ok_or_else(truncated)?;
        let shift = (offset % 8) as u32;
        let count = (8 - shift).min(width - filled);
        let bits = (u64::from(byte) >> shift) & ((1 << count) - 1);
        value |= bits << filled;
        filled += count;
        offset += count as usize;
    }
    Ok(value)
}

#[derive(Clone, Copy, Debug)]
enum Run<'a> {
    Repeated { left: usize, value: u32 },
    Packed { left: usize, data: &'a [u8], offset: usize },
}

/// The RLE / bit-packing hybrid used for definition levels, dictionary indexes and booleans.
#[derive(Clone, Copy, Debug)]
pub(super) struct HybridDecoder<'a> {
    data: &'a [u8],
    width: u32,
    run: Run<'a>,
}

impl<'a> HybridDecoder<'a> {
    pub(super) fn new(data: &'a [u8], width: u32) -> Result<Self> {
        if width > u32::BITS {
            return Err(malformed(format!("a page declares {width}-bit indexes")));
        }
        Ok(Self {
            data,
            width,
            run: Run::Repeated { left: 0, value: 0 },
        })
    }

    pub(super) fn next(&mut self) -> Result<u32> {
        loop {
            match &mut self.run {
                Run::Repeated { left, value } if *left > 0 => {
                    *left -= 1;
                    return Ok(*value);
                }
                Run::Packed { left, data, offset } if *left > 0 => {
                    let value = read_bits(data, *offset, self.width)?;
                    *left -= 1;
                    *offset += self.width as usize;
                    // `width` is at most 32.
                    return Ok(value as u32);
                }
                // Every header takes at least one byte, so empty runs cannot loop forever.
                _ => self.run = self.next_run()?,
            }
        }
    }

    fn next_run(&mut self) -> Result<Run<'a>> {
        if self.data.is_empty() {
            return Err(truncated());
        }
        let mut position = 0;
        let header = read_varint(self.data, &mut position)?;
        self.data = &self.data[position..];
        let count = usize::try_from(header >> 1).map_err(|_| malformed("a run is too long"))?;
        if header & 1 == 0 {
            let bytes = take(&mut self.data, self.width.div_ceil(8) as usize)?;
            let value = bytes
                .iter()
                .rev()
                .fold(0, |value, byte| (value << 8) | u32::from(*byte));
            return Ok(Run::Repeated { left: count, value });
        }
        // The count is in groups of eight values, so a group takes `width` bytes. The last group may
        // be cut short; reading a value that is not there fails then.
        let left = count.checked_mul(8).ok_or_else(|| malformed("a run is too long"))?;
        let len = count.saturating_mul(self.width as usize).min(self.data.len());
        let data = take(&mut self.data, len)?;
        Ok(Run::Packed { left, data, offset: 0 })
    }
}

/// `DELTA_BINARY_PACKED` integers.
#[derive(Clone, Copy, Debug)]
struct DeltaDecoder<'a> {
    /// The data after the parts already read.
    data: &'a [u8],
    miniblocks: usize,
    miniblock_len: usize,
    /// Values not yet returned.
    left: usize,
    first: bool,
    value: i64,
    min_delta: i64,
    /// Bit widths of the miniblocks of this block that are not yet read.
    widths: &'a [u8],
    width: u32,
    miniblock: &'a [u8],
    miniblock_index: usize,
}

impl<'a> DeltaDecoder<'a> {
    fn new(data: &'a [u8]) -> Result<Self> {
        let mut position = 0;
        let mut size = || {
            let value = read_varint(data, &mut position)?;
            usize::try_from(value).map_err(|_| malformed("a delta block size is out of range"))
        };
        let (block_len, miniblocks, left) = (size()?, size()?, size()?);
        let value = zigzag(read_varint(data, &mut position)?);
        let miniblock_len = block_len.checked_div(miniblocks).unwrap_or(0);
        if miniblock_len == 0 || miniblock_len % 32 != 0 || miniblock_len.checked_mul(miniblocks) != Some(block_len) {
            return Err(malformed("a delta block has an invalid size"));
        }
        Ok(Self {
            data: &data[position..],
            miniblocks,
            miniblock_len,
            left,
            first: true,
            value,
            min_delta: 0,
            widths: &[],
            width: 0,
            miniblock: &[],
            miniblock_index: miniblock_len,
        })
    }

    fn next(&mut self) -> Result<i64> {
        self.left = self.left.checked_sub(1).ok_or_else(truncated)?;
        if self.first {
            self.first = false;
            return Ok(self.value);
        }
        if self.miniblock_index == self.miniblock_len {
            self.next_miniblock()?;
        }
        let offset = self.miniblock_index * self.width as usize;
        let delta = read_bits(self.miniblock, offset, self.width)?;
        self.miniblock_index += 1;
        // The format defines the sums to wrap.
        self.value = self
            .value
            .wrapping_add(self.min_delta)
            .wrapping_add(delta.cast_signed());
        Ok(self.value)
    }

    fn next_miniblock(&mut self) -> Result<()> {
        if self.widths.is_empty() {
            let mut position = 0;
            self.min_delta = zigzag(read_varint(self.data, &mut position)?);
            self.data = &self.data[position..];
            self.widths = take(&mut self.data, self.miniblocks)?;
        }
        let (width, rest) = self.widths.split_first().ok_or_else(truncated)?;
        self.widths = rest;
        self.width = u32::from(*width);
        if self.width > u64::BITS {
            return Err(malformed("a delta block has an invalid bit width"));
        }
        // `miniblock_len` is a multiple of 32, so a miniblock is a whole number of bytes.
        let len = (self.miniblock_len / 8)
            .checked_mul(self.width as usize)
            .ok_or_else(truncated)?;
        self.miniblock = take(&mut self.data, len)?;
        self.miniblock_index = 0;
        Ok(())
    }

    /// The data after the last value. `max_values` is the number of values the page may hold.
    fn data_after(mut self, max_values: usize) -> Result<&'a [u8]> {
        if self.left > max_values {
            return Err(malformed("a page holds more lengths than values"));
        }
        while self.left > 0 {
            self.next()?;
        }
        Ok(self.data)
    }

    fn next_len(&mut self) -> Result<usize> {
        usize::try_from(self.next()?).map_err(|_| malformed("a value has a negative length"))
    }
}

/// The values of a dictionary page.
#[derive(Debug)]
pub(super) struct Dictionary {
    physical: Physical,
    data: Vec<u8>,
    len: usize,
    /// Where each variable-length entry starts. Takes no more memory than the page: an entry is at
    /// least its four-byte length. Empty for fixed-width values.
    starts: Vec<u32>,
}

impl Dictionary {
    pub(super) fn new(physical: Physical, data: Vec<u8>, len: usize) -> Result<Self> {
        let mut starts = Vec::new();
        match (physical, physical.width()) {
            (_, Some(width)) => {
                if len.checked_mul(width).is_none_or(|size| size > data.len()) {
                    return Err(truncated());
                }
            }
            (Physical::Boolean, _) => return Err(malformed("a boolean column has a dictionary")),
            _ => {
                if len > data.len() / size_of::<u32>() {
                    return Err(truncated());
                }
                starts.reserve_exact(len);
                let mut rest = data.as_slice();
                for _ in 0..len {
                    let start = u32::try_from(data.len() - rest.len())
                        .map_err(|_| unsupported("a dictionary page is larger than 4 GiB"))?;
                    starts.push(start);
                    take_prefixed(&mut rest)?;
                }
            }
        }
        Ok(Self {
            physical,
            data,
            len,
            starts,
        })
    }

    fn get(&self, index: u32) -> Result<Value<'_>> {
        let index = usize::try_from(index)
            .ok()
            .filter(|index| *index < self.len)
            .ok_or_else(|| malformed("a value refers past the end of its dictionary"))?;
        match self.physical.width() {
            Some(width) => fixed_value(self.physical, &self.data[index * width..(index + 1) * width]),
            None => {
                let mut entry = &self.data[self.starts[index] as usize..];
                Ok(Value::Bytes(take_prefixed(&mut entry)?))
            }
        }
    }
}

/// Decodes the non-null values of one data page.
#[derive(Debug)]
pub(super) enum ValueDecoder<'a> {
    Plain {
        physical: Physical,
        data: &'a [u8],
    },
    PlainBool {
        data: &'a [u8],
        index: usize,
    },
    HybridBool(HybridDecoder<'a>),
    Dictionary {
        indexes: HybridDecoder<'a>,
        dictionary: &'a Dictionary,
    },
    Delta {
        physical: Physical,
        values: DeltaInts<'a>,
    },
    DeltaLength {
        lengths: DeltaInts<'a>,
        data: &'a [u8],
    },
    DeltaPrefix {
        prefixes: DeltaInts<'a>,
        lengths: DeltaInts<'a>,
        data: &'a [u8],
        value: Vec<u8>,
    },
    ByteStreamSplit {
        physical: Physical,
        data: &'a [u8],
        count: usize,
        index: usize,
        value: Vec<u8>,
    },
}

/// Boxed so that the delta state does not set the size of every [`ValueDecoder`].
#[derive(Debug)]
pub(super) struct DeltaInts<'a>(Box<DeltaDecoder<'a>>);

impl<'a> DeltaInts<'a> {
    fn new(data: &'a [u8]) -> Result<Self> {
        DeltaDecoder::new(data).map(|decoder| Self(Box::new(decoder)))
    }
}

impl<'a> ValueDecoder<'a> {
    /// `max_values` is the number of values, null or not, that the page declares.
    pub(super) fn new(
        encoding: i32,
        physical: Physical,
        data: &'a [u8],
        dictionary: Option<&'a Dictionary>,
        max_values: usize,
    ) -> Result<Self> {
        let is_bytes = matches!(physical, Physical::ByteArray | Physical::FixedLenByteArray(_));
        Ok(match (encoding, physical) {
            (0, Physical::Boolean) => Self::PlainBool { data, index: 0 },
            (0, _) => Self::Plain { physical, data },
            // PLAIN_DICTIONARY is the older name of RLE_DICTIONARY.
            (2 | 8, _) => {
                let dictionary = dictionary.ok_or_else(|| malformed("a dictionary page is missing"))?;
                let (width, data) = data.split_first().ok_or_else(truncated)?;
                Self::Dictionary {
                    indexes: HybridDecoder::new(data, u32::from(*width))?,
                    dictionary,
                }
            }
            (3, Physical::Boolean) => {
                let mut data = data;
                Self::HybridBool(HybridDecoder::new(take_prefixed(&mut data)?, 1)?)
            }
            (5, Physical::Int32 | Physical::Int64) => Self::Delta {
                physical,
                values: DeltaInts::new(data)?,
            },
            (6, Physical::ByteArray) => {
                let lengths = DeltaInts::new(data)?;
                let data = lengths.0.data_after(max_values)?;
                Self::DeltaLength { lengths, data }
            }
            (7, _) if is_bytes => {
                let prefixes = DeltaInts::new(data)?;
                let lengths = DeltaInts::new(prefixes.0.data_after(max_values)?)?;
                let data = lengths.0.data_after(max_values)?;
                Self::DeltaPrefix {
                    prefixes,
                    lengths,
                    data,
                    value: Vec::new(),
                }
            }
            (9, _) => {
                let width = physical
                    .width()
                    .filter(|width| data.len().is_multiple_of(*width))
                    .ok_or_else(|| malformed("a byte-stream-split page has an invalid size"))?;
                Self::ByteStreamSplit {
                    physical,
                    data,
                    count: data.len() / width,
                    index: 0,
                    value: Vec::new(),
                }
            }
            (3 | 5..=7, _) => return Err(malformed("a page encoding does not fit its column type")),
            _ => return Err(unsupported(format!("page encoding {encoding}"))),
        })
    }

    pub(super) fn next(&mut self) -> Result<Value<'_>> {
        match self {
            Self::Plain { physical, data } => match physical.width() {
                Some(width) => fixed_value(*physical, take(data, width)?),
                None => Ok(Value::Bytes(take_prefixed(data)?)),
            },
            Self::PlainBool { data, index } => {
                let bit = read_bits(data, *index, 1)?;
                *index += 1;
                Ok(Value::Bool(bit == 1))
            }
            Self::HybridBool(bits) => Ok(Value::Bool(bits.next()? == 1)),
            Self::Dictionary { indexes, dictionary } => dictionary.get(indexes.next()?),
            Self::Delta { physical, values } => {
                let value = values.0.next()?;
                Ok(match physical {
                    // 32-bit sums wrap at 32 bits.
                    Physical::Int32 => Value::Int32(value as i32),
                    _ => Value::Int64(value),
                })
            }
            Self::DeltaLength { lengths, data } => Ok(Value::Bytes(take(data, lengths.0.next_len()?)?)),
            Self::DeltaPrefix {
                prefixes,
                lengths,
                data,
                value,
            } => {
                let prefix = prefixes.0.next_len()?;
                if prefix > value.len() {
                    return Err(malformed("a value shares more bytes than the previous value has"));
                }
                value.truncate(prefix);
                value.extend_from_slice(take(data, lengths.0.next_len()?)?);
                Ok(Value::Bytes(value))
            }
            Self::ByteStreamSplit {
                physical,
                data,
                count,
                index,
                value,
            } => {
                if index >= count {
                    return Err(truncated());
                }
                value.clear();
                value.extend(data.iter().skip(*index).step_by(*count));
                *index += 1;
                fixed_value(*physical, value)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hybrid_decoder_reads_repeated_and_packed_runs() {
        // The bit-packed example of the format specification (0 to 7 at three bits), after a run of
        // four sevens.
        let data = [4 << 1, 7, 0b11, 0b1000_1000, 0b1100_0110, 0b1111_1010];
        let mut decoder = HybridDecoder::new(&data, 3).unwrap();
        let values: Vec<u32> = (0..12).map(|_| decoder.next().unwrap()).collect();
        assert_eq!(values, [7, 7, 7, 7, 0, 1, 2, 3, 4, 5, 6, 7]);
        assert!(decoder.next().is_err());
    }

    #[test]
    fn hybrid_decoder_refuses_a_packed_run_without_its_data() {
        // A header for 2^40 groups and one byte of data.
        let data = [0x81, 0x80, 0x80, 0x80, 0x80, 0x40, 0xff];
        let mut decoder = HybridDecoder::new(&data, 8).unwrap();
        assert_eq!(decoder.next().unwrap(), 0xff);
        assert!(decoder.next().is_err());
        assert!(HybridDecoder::new(&data, 33).is_err());
    }

    #[test]
    fn delta_decoder_follows_the_specification_example() {
        // 7, 5, 3, 1, 2, 3, 4, 5: minimum delta -2 and relative deltas 0, 0, 0, 3, 3, 3, 3 at two bits,
        // in the first of four miniblocks of 32 values.
        let mut data = vec![0x80, 0x01, 4, 8, 14, 3, 2, 0, 0, 0, 0b1100_0000, 0b0011_1111];
        data.extend([0; 6]);
        data.push(0xaa);
        let mut decoder = DeltaDecoder::new(&data).unwrap();
        assert_eq!(decoder.data_after(8).unwrap(), [0xaa]);
        assert!(decoder.data_after(7).is_err());
        let values: Vec<i64> = (0..8).map(|_| decoder.next().unwrap()).collect();
        assert_eq!(values, [7, 5, 3, 1, 2, 3, 4, 5]);
        assert!(decoder.next().is_err());
    }

    #[test]
    fn delta_decoder_refuses_invalid_block_sizes() {
        for header in [
            &[0, 4, 1, 0][..],
            &[0x80, 0x01, 0, 1, 0],
            &[0x80, 0x01, 3, 1, 0],
            &[16, 1, 1, 0],
        ] {
            assert!(DeltaDecoder::new(header).is_err(), "{header:?}");
        }
    }

    #[test]
    fn dictionary_refuses_a_length_its_page_cannot_hold() {
        assert!(Dictionary::new(Physical::Int64, vec![0; 16], 3).is_err());
        assert!(Dictionary::new(Physical::Int64, vec![0; 16], usize::MAX).is_err());
        assert!(Dictionary::new(Physical::ByteArray, vec![0; 16], usize::MAX).is_err());
        assert!(Dictionary::new(Physical::ByteArray, vec![9, 0, 0, 0, 1], 1).is_err());
        let dictionary = Dictionary::new(Physical::ByteArray, vec![1, 0, 0, 0, b'x'], 1).unwrap();
        assert_eq!(dictionary.get(0).unwrap(), Value::Bytes(b"x"));
        assert!(dictionary.get(1).is_err());
    }
}
