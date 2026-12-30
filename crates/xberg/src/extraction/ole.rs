//! Readers shared by the OLE2 compound-file formats (DOC, PPT, HWP, MSG).

#[cfg(feature = "office")]
use std::borrow::Cow;
use std::io::{self, Read, Seek};

#[cfg(any(feature = "office", feature = "hwp", feature = "hwpx"))]
use crate::core::config::ExtractionConfig;

/// Why a stream could not be read. Each format words its own error for the two cases.
#[cfg_attr(not(any(feature = "office", feature = "hwp")), allow(dead_code))]
#[derive(Debug)]
pub(crate) enum StreamError {
    Open(io::Error),
    Read(io::Error),
    /// The stream does not fit what is left of the reader's budget.
    TooLarge {
        size: u64,
        max: usize,
    },
}

/// Reads compound-file streams against one byte budget, so that the streams read from a file
/// cannot together take more memory than the cap, whatever its sector chains point at.
pub(crate) struct OleReader {
    cap: usize,
    remaining: usize,
    #[cfg_attr(not(feature = "email"), allow(dead_code))]
    refused: bool,
}

impl OleReader {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            cap,
            remaining: cap,
            refused: false,
        }
    }

    /// Read a named stream whole. A stream larger than the remaining budget is refused
    /// without being read, and costs nothing.
    pub(crate) fn read_stream<F: Read + Seek>(
        &mut self,
        comp: &mut cfb::CompoundFile<F>,
        name: &str,
    ) -> Result<Vec<u8>, StreamError> {
        let stream = comp.open_stream(name).map_err(StreamError::Open)?;
        let declared = stream.len();
        let mut data = Vec::new();
        if declared <= self.remaining as u64 {
            stream
                .take((self.remaining as u64).saturating_add(1))
                .read_to_end(&mut data)
                .map_err(StreamError::Read)?;
            if let Some(remaining) = self.remaining.checked_sub(data.len()) {
                self.remaining = remaining;
                return Ok(data);
            }
        }
        self.refused = true;
        Err(StreamError::TooLarge {
            size: declared,
            max: self.cap,
        })
    }

    /// Whether any stream was refused.
    #[cfg(feature = "email")]
    pub(crate) fn refused(&self) -> bool {
        self.refused
    }
}

/// Read a named stream of a compound file whole.
#[cfg(feature = "office")]
pub(crate) fn read_stream<F: Read + Seek>(comp: &mut cfb::CompoundFile<F>, name: &str) -> Result<Vec<u8>, StreamError> {
    OleReader::new(usize::MAX).read_stream(comp, name)
}

/// [`read_stream`] with the error the DOC and PPT extractors report.
#[cfg(feature = "office")]
pub(crate) fn read_office_stream<F: Read + Seek>(
    comp: &mut cfb::CompoundFile<F>,
    name: &str,
) -> crate::error::Result<Vec<u8>> {
    use crate::error::XbergError;

    read_stream(comp, name).map_err(|error| match error {
        StreamError::Open(e) => XbergError::parsing(format!("Failed to open stream '{name}': {e}")),
        StreamError::Read(e) => XbergError::parsing(format!("Failed to read stream '{name}': {e}")),
        StreamError::TooLarge { size, max } => {
            XbergError::parsing(format!("Stream '{name}' of {size} bytes exceeds the {max} byte limit"))
        }
    })
}

/// `VT_LPSTR`: a codepage-encoded (non-Unicode) length-prefixed string.
#[cfg(any(feature = "office", feature = "hwp"))]
pub(crate) const VT_LPSTR: u32 = 30;
/// `VT_LPWSTR`: a UTF-16LE length-prefixed string.
#[cfg(any(feature = "office", feature = "hwp"))]
pub(crate) const VT_LPWSTR: u32 = 31;
/// `VT_FILETIME`: a 64-bit Windows `FILETIME` (100ns intervals since 1601-01-01 UTC).
#[cfg(any(feature = "office", feature = "hwp"))]
pub(crate) const VT_FILETIME: u32 = 64;

/// A property value of an MS-OLEPS property set, as stored.
#[cfg(any(feature = "office", feature = "hwp"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PropertyValue<'a> {
    /// The declared bytes of a `VT_LPSTR`, terminators included.
    Lpstr(&'a [u8]),
    /// The declared UTF-16LE bytes of a `VT_LPWSTR`, terminators included.
    Lpwstr(&'a [u8]),
    /// A `VT_FILETIME`.
    #[cfg_attr(not(feature = "hwp"), allow(dead_code))]
    FileTime(u64),
}

#[cfg(feature = "office")]
impl PropertyValue<'_> {
    /// A string value up to its first NUL, as DOC and PPT read it; `None` for any other type.
    pub(crate) fn string_to_nul(self) -> Option<String> {
        match self {
            Self::Lpstr(bytes) => {
                let text = bytes.split(|&b| b == 0).next().unwrap_or_default();
                Some(String::from_utf8_lossy(text).into_owned())
            }
            Self::Lpwstr(bytes) => {
                let units: Vec<u16> = utf16le_units(bytes).take_while(|&unit| unit != 0).collect();
                Some(String::from_utf16_lossy(&units))
            }
            Self::FileTime(_) => None,
        }
    }
}

/// The code units of UTF-16LE bytes.
#[cfg(any(feature = "office", feature = "hwp"))]
pub(crate) fn utf16le_units(bytes: &[u8]) -> impl Iterator<Item = u16> + '_ {
    bytes.as_chunks::<2>().0.iter().map(|&unit| u16::from_le_bytes(unit))
}

#[cfg(any(feature = "office", feature = "hwp"))]
fn read_u32(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

/// The number of property sets a property-set stream declares.
#[cfg(any(feature = "office", feature = "hwp"))]
pub(crate) fn property_set_count(data: &[u8]) -> Option<u32> {
    read_u32(data, 24)
}

/// The `(property ID, value)` entries of the first property set of a property-set stream, in stored order.
///
/// `None` when the stream is too short to locate that set. The value is `None` when it is of another type, is an
/// empty string, or does not lie within the stream. The entries end at the first one the stream cuts short.
#[cfg(any(feature = "office", feature = "hwp"))]
pub(crate) fn parse_property_set(data: &[u8]) -> Option<impl Iterator<Item = (u32, Option<PropertyValue<'_>>)>> {
    // The stream header is 28 bytes, then the first set's 16-byte FMTID and its offset.
    let set_offset = read_u32(data, 44)? as usize;
    let count = read_u32(data, set_offset.checked_add(4)?)?;
    let entries = set_offset.checked_add(8)?;

    Some((0..count as usize).map_while(move |index| {
        let entry = entries.checked_add(index.checked_mul(8)?)?;
        let id = read_u32(data, entry)?;
        let offset = read_u32(data, entry.checked_add(4)?)? as usize;
        let value = set_offset.checked_add(offset).and_then(|at| read_value(data, at));
        Some((id, value))
    }))
}

#[cfg(any(feature = "office", feature = "hwp"))]
fn read_value(data: &[u8], at: usize) -> Option<PropertyValue<'_>> {
    let value_type = read_u32(data, at)?;
    let first = read_u32(data, at.checked_add(4)?)?;
    let start = at.checked_add(8)?;
    let string = |unit: usize| {
        let len = (first as usize).checked_mul(unit)?;
        if len == 0 {
            return None;
        }
        data.get(start..start.checked_add(len)?)
    };
    match value_type {
        VT_LPSTR => string(1).map(PropertyValue::Lpstr),
        VT_LPWSTR => string(2).map(PropertyValue::Lpwstr),
        VT_FILETIME => {
            let high = read_u32(data, start)?;
            Some(PropertyValue::FileTime((u64::from(high) << 32) | u64::from(first)))
        }
        _ => None,
    }
}

/// Convert CP1252 byte to Unicode char.
#[cfg(feature = "office")]
pub(crate) fn cp1252_to_char(b: u8) -> char {
    match b {
        0x80 => '\u{20AC}',
        0x82 => '\u{201A}',
        0x83 => '\u{0192}',
        0x84 => '\u{201E}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02C6}',
        0x89 => '\u{2030}',
        0x8A => '\u{0160}',
        0x8B => '\u{2039}',
        0x8C => '\u{0152}',
        0x8E => '\u{017D}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201C}',
        0x94 => '\u{201D}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02DC}',
        0x99 => '\u{2122}',
        0x9A => '\u{0161}',
        0x9B => '\u{203A}',
        0x9C => '\u{0153}',
        0x9E => '\u{017E}',
        0x9F => '\u{0178}',
        b => b as char,
    }
}

#[cfg(all(test, any(feature = "office", feature = "hwp")))]
mod tests {
    use super::*;

    /// A stream whose one property set, at offset 48, holds `entries` and then `values`.
    fn stream(entries: &[(u32, u32)], values: &[u32]) -> Vec<u8> {
        let mut data = vec![0u8; 44];
        data[24..28].copy_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&48u32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for &(id, offset) in entries {
            data.extend_from_slice(&id.to_le_bytes());
            data.extend_from_slice(&offset.to_le_bytes());
        }
        for value in values {
            data.extend_from_slice(&value.to_le_bytes());
        }
        data
    }

    fn properties(data: &[u8]) -> Vec<(u32, Option<PropertyValue<'_>>)> {
        parse_property_set(data).expect("property set").collect()
    }

    #[test]
    fn should_read_typed_property_values() {
        // Three entries end 32 bytes into the set.
        let data = stream(
            &[(2, 32), (3, 44), (12, 56)],
            &[
                VT_LPSTR,
                3,
                u32::from_le_bytes(*b"ab\0\0"),
                VT_LPWSTR,
                2,
                0x0062_0061,
                VT_FILETIME,
                7,
                1,
            ],
        );
        assert_eq!(
            properties(&data),
            [
                (2, Some(PropertyValue::Lpstr(b"ab\0"))),
                (3, Some(PropertyValue::Lpwstr(b"a\0b\0"))),
                (12, Some(PropertyValue::FileTime((1 << 32) | 7))),
            ]
        );
    }

    #[test]
    fn should_return_none_for_offsets_and_lengths_outside_the_stream() {
        let data = stream(
            &[(2, u32::MAX), (3, 40), (4, 48), (5, 56)],
            &[VT_LPSTR, u32::MAX, VT_LPWSTR, u32::MAX, VT_FILETIME, 7],
        );
        assert_eq!(properties(&data), [(2, None), (3, None), (4, None), (5, None)]);

        let mut far_set = stream(&[], &[]);
        far_set[44..48].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse_property_set(&far_set).is_none());
        assert!(parse_property_set(&[0u8; 47]).is_none());
    }

    #[test]
    fn should_stop_at_the_first_entry_the_stream_cuts_short() {
        let mut data = stream(&[(2, u32::MAX)], &[]);
        data[52..56].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(properties(&data), [(2, None)]);
    }
}

/// Attempt to identify and unwrap an OLE (CFB) compound-file embedded object.
///
/// Two shapes are recognized:
/// - A "Package" stream: the OLE wrapper carries a modern Office document (e.g. an
///   embedded `.xlsx` chart source) verbatim as an OPC/ZIP package in a stream named
///   `Package`. The stream bytes are returned (owned) as-is with their detected MIME type.
/// - A legacy binary root stream (`WordDocument`, `PowerPoint Document`, `Workbook`, or
///   `Book`): the OLE container itself *is* the legacy `.doc`/`.ppt`/`.xls` document, so
///   the original bytes are handed back with the matching legacy MIME type for the
///   existing OLE-aware extractors to parse (borrowed, not copied).
///
/// Returns `None` when the container can't be opened or none of the above streams are
/// present, so the caller can fall back to a "format identification not supported"
/// warning instead of silently dropping the object.
///
#[cfg(feature = "office")]
pub(crate) fn extract_ole_embedded_object<'a>(
    data: &'a [u8],
    config: &ExtractionConfig,
) -> Option<(Cow<'a, [u8]>, String)> {
    let mut compound_file = cfb::CompoundFile::open(std::io::Cursor::new(data)).ok()?;

    if compound_file.exists("Package") {
        return read_ole_package(&mut compound_file, data.len(), config).map(|(bytes, mime)| (Cow::Owned(bytes), mime));
    }

    let legacy_mime = if compound_file.exists("WordDocument") {
        "application/msword"
    } else if compound_file.exists("PowerPoint Document") {
        "application/vnd.ms-powerpoint"
    } else if compound_file.exists("Workbook") || compound_file.exists("Book") {
        "application/vnd.ms-excel"
    } else {
        return None;
    };

    Some((Cow::Borrowed(data), legacy_mime.to_string()))
}

/// Read the Package stream from an already opened OLE wrapper.
#[cfg(any(feature = "office", feature = "hwp", feature = "hwpx"))]
pub(crate) fn read_ole_package<F: Read + Seek>(
    compound_file: &mut cfb::CompoundFile<F>,
    wrapper_len: usize,
    config: &ExtractionConfig,
) -> Option<(Vec<u8>, String)> {
    read_ole_package_stream(compound_file, "Package", &mut OleReader::new(wrapper_len), config)
}

#[cfg(any(feature = "office", feature = "hwp", feature = "hwpx"))]
pub(crate) fn read_ole_package_stream<F: Read + Seek>(
    compound_file: &mut cfb::CompoundFile<F>,
    path: &str,
    reader: &mut OleReader,
    config: &ExtractionConfig,
) -> Option<(Vec<u8>, String)> {
    let buf = reader.read_stream(compound_file, path).ok()?;
    if buf.is_empty() {
        return None;
    }
    let limits = config.security_limits.clone().unwrap_or_default();
    let mime = crate::core::mime::detect_mime_type_from_bytes_with_limits(&buf, &limits).ok()?;
    Some((buf, mime))
}

#[cfg(test)]
mod reader_tests {
    use super::*;
    use std::io::{Cursor, Write};

    fn compound(streams: &[(&str, usize)]) -> cfb::CompoundFile<Cursor<Vec<u8>>> {
        let mut comp = cfb::CompoundFile::create(Cursor::new(Vec::new())).expect("create");
        for &(name, len) in streams {
            let mut stream = comp.create_stream(name).expect("stream");
            stream.write_all(&vec![7u8; len]).expect("write");
        }
        comp
    }

    #[test]
    fn should_charge_every_read_against_one_budget() {
        let mut comp = compound(&[("a", 6), ("b", 5), ("c", 4)]);
        let mut reader = OleReader::new(10);

        assert_eq!(reader.read_stream(&mut comp, "a").expect("6 of 10").len(), 6);
        assert!(matches!(
            reader.read_stream(&mut comp, "b"),
            Err(StreamError::TooLarge { size: 5, max: 10 })
        ));
        assert_eq!(reader.read_stream(&mut comp, "c").expect("4 of 4").len(), 4);
        assert!(matches!(
            reader.read_stream(&mut comp, "a"),
            Err(StreamError::TooLarge { size: 6, max: 10 })
        ));
    }
}
