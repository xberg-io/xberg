//! Reads the pages of one column chunk.

use std::borrow::Cow;
use std::io::Read;

use super::encoding::{Dictionary, HybridDecoder, Value, ValueDecoder, take_prefixed};
use super::metadata::{Codec, Column, ColumnChunk};
use super::thrift::Reader;
use super::{Budget, malformed, unsupported};
use crate::Result;
use crate::security::SecurityBudget;

/// The `RLE` encoding, the only one accepted for definition levels.
const LEVEL_ENCODING_RLE: i32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PageKind {
    Data,
    DataV2,
    Dictionary,
    Other,
}

#[derive(Debug)]
struct PageHeader {
    kind: PageKind,
    uncompressed_size: usize,
    compressed_size: usize,
    /// Values including nulls.
    value_count: usize,
    encoding: i32,
    level_encoding: i32,
    /// Lengths of the levels of a version 2 page, which are stored uncompressed.
    definition_len: usize,
    repetition_len: usize,
    is_compressed: bool,
}

fn parse_page_header(reader: &mut Reader<'_>, budget: &mut SecurityBudget) -> Result<PageHeader> {
    let mut page_type = None;
    let mut uncompressed_size = None;
    let mut compressed_size = None;
    let mut details = None;
    let mut header = PageHeader {
        kind: PageKind::Other,
        uncompressed_size: 0,
        compressed_size: 0,
        value_count: 0,
        encoding: 0,
        level_encoding: LEVEL_ENCODING_RLE,
        definition_len: 0,
        repetition_len: 0,
        is_compressed: true,
    };
    let mut last_id = 0;
    while let Some(field) = reader.field(&mut last_id, budget)? {
        match field.id {
            1 => page_type = Some(reader.i32(field)?),
            2 => uncompressed_size = Some(reader.size32(field)?),
            3 => compressed_size = Some(reader.size32(field)?),
            5 | 7 | 8 => {
                reader.structure(field)?;
                details = Some(field.id);
                parse_page_details(field.id, reader, &mut header, budget)?;
            }
            _ => reader.skip(field, budget)?,
        }
    }
    header.kind = match (page_type, details) {
        (Some(0), Some(5)) => PageKind::Data,
        (Some(2), Some(7)) => PageKind::Dictionary,
        (Some(3), Some(8)) => PageKind::DataV2,
        (Some(0 | 2 | 3) | None, _) => return Err(malformed("a page header is incomplete")),
        _ => PageKind::Other,
    };
    let missing = || malformed("a page header has no size");
    header.uncompressed_size = uncompressed_size.ok_or_else(missing)?;
    header.compressed_size = compressed_size.ok_or_else(missing)?;
    Ok(header)
}

/// Reads the header of a data page (5), a dictionary page (7) or a version 2 data page (8).
fn parse_page_details(
    id: i16,
    reader: &mut Reader<'_>,
    header: &mut PageHeader,
    budget: &mut SecurityBudget,
) -> Result<()> {
    let mut last_id = 0;
    while let Some(field) = reader.field(&mut last_id, budget)? {
        match (id, field.id) {
            (_, 1) => header.value_count = reader.size32(field)?,
            (5 | 7, 2) | (8, 4) => header.encoding = reader.i32(field)?,
            (5, 3) => header.level_encoding = reader.i32(field)?,
            (8, 5) => header.definition_len = reader.size32(field)?,
            (8, 6) => header.repetition_len = reader.size32(field)?,
            (8, 7) => header.is_compressed = reader.bool(field)?,
            _ => reader.skip(field, budget)?,
        }
    }
    Ok(())
}

fn decompress<'a>(codec: Codec, data: &'a [u8], size: usize, budget: &mut Budget) -> Result<Cow<'a, [u8]>> {
    if codec == Codec::Uncompressed || (data.is_empty() && size == 0) {
        return Ok(Cow::Borrowed(data));
    }
    budget.charge_decompression(data.len(), size)?;
    let failed = || malformed("a page cannot be decompressed");
    let output = match codec {
        Codec::Uncompressed => return Ok(Cow::Borrowed(data)),
        Codec::Snappy => {
            // The block carries its own length, and the decoder allocates that much.
            if snap::raw::decompress_len(data).map_err(|_| failed())? != size {
                return Err(malformed("a page does not have its declared size"));
            }
            snap::raw::Decoder::new().decompress_vec(data).map_err(|_| failed())?
        }
        Codec::Gzip => {
            let mut output = Vec::with_capacity(size);
            flate2::read::MultiGzDecoder::new(data)
                .take((size as u64).saturating_add(1))
                .read_to_end(&mut output)
                .map_err(|_| failed())?;
            output
        }
        // Fails instead of writing more than `size` bytes.
        #[cfg(not(target_arch = "wasm32"))]
        Codec::Zstd => zstd::bulk::decompress(data, size).map_err(|_| failed())?,
        #[cfg(target_arch = "wasm32")]
        Codec::Zstd => return Err(unsupported("Zstandard compression is not supported on wasm")),
    };
    if output.len() != size {
        return Err(malformed("a page does not have its declared size"));
    }
    Ok(Cow::Owned(output))
}

/// Reads one column of one row group.
pub(super) struct ColumnReader<'c, 'a> {
    /// The file from the first page of the chunk to the footer.
    data: &'a [u8],
    column: &'c Column<'a>,
    codec: Codec,
    row_count: usize,
}

impl<'c, 'a> ColumnReader<'c, 'a> {
    pub(super) fn new(data: &'a [u8], column: &'c Column<'a>, chunk: &ColumnChunk, row_count: usize) -> Result<Self> {
        // The declared chunk size is not used: some writers get it wrong. Reading stops at the last
        // row, and never goes past the footer.
        let data = data
            .get(chunk.start..)
            .ok_or_else(|| malformed("a column chunk starts outside the file"))?;
        Ok(Self {
            data,
            column,
            codec: chunk.codec,
            row_count,
        })
    }

    /// Calls `emit` with the row and value of every cell that is not null.
    pub(super) fn read(
        mut self,
        budget: &mut Budget,
        mut emit: impl FnMut(usize, Value<'_>, &mut SecurityBudget) -> Result<()>,
    ) -> Result<()> {
        let mut dictionary = None;
        let mut row = 0;
        while row < self.row_count {
            let mut reader = Reader::new(self.data);
            let header = parse_page_header(&mut reader, &mut budget.security)?;
            let (body, rest) = self.data[reader.position()..]
                .split_at_checked(header.compressed_size)
                .ok_or_else(|| malformed("a page is longer than the file"))?;
            self.data = rest;
            match header.kind {
                PageKind::Other => {}
                PageKind::Dictionary => {
                    if !matches!(header.encoding, 0 | 2) {
                        return Err(unsupported("a dictionary page is not PLAIN encoded"));
                    }
                    let page = decompress(self.codec, body, header.uncompressed_size, budget)?;
                    dictionary = Some(self.dictionary(page, header.value_count, budget)?);
                }
                PageKind::Data | PageKind::DataV2 => {
                    if header.value_count > self.row_count - row {
                        return Err(malformed("a column has more values than its row group has rows"));
                    }
                    self.read_data_page(&header, body, dictionary.as_ref(), row, budget, &mut emit)?;
                    row += header.value_count;
                }
            }
        }
        Ok(())
    }

    fn dictionary(&self, page: Cow<'_, [u8]>, len: usize, budget: &mut Budget) -> Result<Dictionary> {
        if let Cow::Borrowed(page) = &page {
            // An uncompressed page is copied here, so it counts like a decompressed one.
            budget.charge_decompression(page.len(), page.len())?;
        }
        Dictionary::new(self.column.physical, page.into_owned(), len)
    }

    fn read_data_page(
        &self,
        header: &PageHeader,
        body: &[u8],
        dictionary: Option<&Dictionary>,
        first_row: usize,
        budget: &mut Budget,
        emit: &mut impl FnMut(usize, Value<'_>, &mut SecurityBudget) -> Result<()>,
    ) -> Result<()> {
        let too_long = || malformed("the levels of a page are longer than the page");
        let page;
        let (levels, values): (&[u8], &[u8]) = if header.kind == PageKind::DataV2 {
            let levels_len = header
                .repetition_len
                .checked_add(header.definition_len)
                .ok_or_else(too_long)?;
            let (levels, values) = body.split_at_checked(levels_len).ok_or_else(too_long)?;
            let codec = if header.is_compressed {
                self.codec
            } else {
                Codec::Uncompressed
            };
            let size = header.uncompressed_size.checked_sub(levels_len).ok_or_else(too_long)?;
            page = decompress(codec, values, size, budget)?;
            (&levels[header.repetition_len..], &page)
        } else {
            page = decompress(self.codec, body, header.uncompressed_size, budget)?;
            let mut values: &[u8] = &page;
            let levels = if self.column.optional {
                if header.level_encoding != LEVEL_ENCODING_RLE {
                    return Err(unsupported("the definition levels are not RLE encoded"));
                }
                take_prefixed(&mut values)?
            } else {
                &[]
            };
            (levels, values)
        };

        let mut levels = if self.column.optional {
            Some(HybridDecoder::new(levels, 1)?)
        } else {
            None
        };
        // Created at the first value, because a page of nulls has no value section to read.
        let mut decoder = None;
        for row in first_row..first_row + header.value_count {
            if let Some(levels) = &mut levels
                && levels.next()? == 0
            {
                continue;
            }
            let decoder = match &mut decoder {
                Some(decoder) => decoder,
                None => decoder.insert(ValueDecoder::new(
                    header.encoding,
                    self.column.physical,
                    values,
                    dictionary,
                    header.value_count,
                )?),
            };
            emit(row, decoder.next()?, &mut budget.security)?;
        }
        Ok(())
    }
}
