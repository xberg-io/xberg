//! Binary DXF value reader: group codes with typed binary values after the sentinel.

pub(super) const BINARY_DXF_PREAMBLE_BYTES: usize = 22;
const EXTENDED_CODE_MARKER: u8 = 0xFF;

pub(super) enum BinaryNext {
    Pair(i32),
    End,
    Truncated,
    UnknownCode(i32),
}

#[derive(Clone, Copy)]
pub(super) enum BinaryValue {
    Text,
    Int16,
    Int32,
    Int64,
    Double,
    Bool,
    Chunk,
}

pub(super) fn binary_value_kind(code: i32) -> Option<BinaryValue> {
    Some(match code {
        0..=9
        | 100..=102
        | 105
        | 300..=309
        | 320..=369
        | 390..=399
        | 410..=419
        | 430..=439
        | 470..=481
        | 999
        | 1000..=1003
        | 1005..=1009 => BinaryValue::Text,
        10..=59 | 110..=149 | 210..=239 | 460..=469 | 1010..=1059 => BinaryValue::Double,
        60..=79 | 170..=179 | 270..=289 | 370..=389 | 400..=409 | 1060..=1070 => BinaryValue::Int16,
        90..=99 | 420..=459 | 1071 => BinaryValue::Int32,
        160..=169 => BinaryValue::Int64,
        290..=299 => BinaryValue::Bool,
        310..=319 | 1004 => BinaryValue::Chunk,
        _ => return None,
    })
}

/// Reads binary DXF pairs, rendering each value as the text an ASCII file would hold so the
/// entity layer sees one representation. R13 and later write every group code as a 16-bit
/// integer; R12 writes one byte, or `0xFF` and a 16-bit code for codes of 255 and above.
/// A string value is passed whole, as the ASCII reader does, so the entity layer's own cap
/// cuts it and reports the cut.
pub(super) struct BinaryReader<'a> {
    data: &'a [u8],
    position: usize,
    wide_codes: bool,
    pub(super) value: Vec<u8>,
}

impl<'a> BinaryReader<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        let position = BINARY_DXF_PREAMBLE_BYTES.min(data.len());
        // R13+ writes 16-bit codes: the first is 0 (`00 00`) or a leading 999 comment (`E7 03`).
        let wide_codes = matches!(data.get(position..position + 2), Some([0, 0] | [0xE7, 0x03]));
        Self {
            data,
            position,
            wide_codes,
            value: Vec::new(),
        }
    }

    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.position.checked_add(count)?;
        let data: &'a [u8] = self.data;
        let bytes = data.get(self.position..end)?;
        self.position = end;
        Some(bytes)
    }

    fn take_array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N).and_then(|bytes| bytes.try_into().ok())
    }

    fn read_code(&mut self) -> Option<i32> {
        if self.wide_codes {
            return self.take_array::<2>().map(|bytes| i32::from(i16::from_le_bytes(bytes)));
        }
        let [first] = self.take_array::<1>()?;
        if first == EXTENDED_CODE_MARKER {
            return self.take_array::<2>().map(|bytes| i32::from(i16::from_le_bytes(bytes)));
        }
        Some(i32::from(first))
    }

    pub(super) fn next_pair(&mut self) -> BinaryNext {
        if self.position >= self.data.len() {
            return BinaryNext::End;
        }
        let Some(code) = self.read_code() else {
            return BinaryNext::Truncated;
        };
        let Some(kind) = binary_value_kind(code) else {
            return BinaryNext::UnknownCode(code);
        };
        self.value.clear();
        let rendered = match kind {
            BinaryValue::Text => {
                let rest = &self.data[self.position..];
                let Some(length) = rest.iter().position(|byte| *byte == 0) else {
                    self.position = self.data.len();
                    return BinaryNext::Truncated;
                };
                self.position += length + 1;
                self.value.extend_from_slice(&rest[..length]);
                return BinaryNext::Pair(code);
            }
            BinaryValue::Int16 => self
                .take_array::<2>()
                .map(|bytes| i16::from_le_bytes(bytes).to_string()),
            BinaryValue::Int32 => self
                .take_array::<4>()
                .map(|bytes| i32::from_le_bytes(bytes).to_string()),
            BinaryValue::Int64 => self
                .take_array::<8>()
                .map(|bytes| i64::from_le_bytes(bytes).to_string()),
            BinaryValue::Double => self
                .take_array::<8>()
                .map(|bytes| f64::from_le_bytes(bytes).to_string()),
            BinaryValue::Bool => self.take_array::<1>().map(|[byte]| byte.to_string()),
            BinaryValue::Chunk => self
                .take_array::<1>()
                .and_then(|[length]| self.take(usize::from(length)))
                .map(|_| String::new()),
        };
        match rendered {
            Some(text) => {
                self.value.extend_from_slice(text.as_bytes());
                BinaryNext::Pair(code)
            }
            None => {
                self.position = self.data.len();
                BinaryNext::Truncated
            }
        }
    }
}
