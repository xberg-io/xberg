//! Reads the pages of one column chunk.

use std::borrow::Cow;
use std::io::Read;

use super::encoding::{Dictionary, HybridDecoder, Value, ValueDecoder, take_prefixed};
use super::metadata::{Codec, Column, ColumnChunk};
use super::thrift::Reader;
use super::{Budget, MAGIC, malformed, unsupported};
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
    let wrong_size = || malformed("a page does not have its declared size");
    // Every decoder writes into a buffer of exactly the charged size.
    let output = match codec {
        Codec::Uncompressed => return Ok(Cow::Borrowed(data)),
        Codec::Snappy => {
            // The block carries its own length.
            if snap::raw::decompress_len(data).map_err(|_| failed())? != size {
                return Err(wrong_size());
            }
            let mut output = vec![0; size];
            snap::raw::Decoder::new()
                .decompress(data, &mut output)
                .map_err(|_| failed())?;
            output
        }
        Codec::Gzip => {
            let mut output = vec![0; size];
            let mut decoder = flate2::read::MultiGzDecoder::new(data);
            decoder.read_exact(&mut output).map_err(|error| match error.kind() {
                std::io::ErrorKind::UnexpectedEof => wrong_size(),
                _ => failed(),
            })?;
            if decoder.read(&mut [0]).map_err(|_| failed())? != 0 {
                return Err(wrong_size());
            }
            output
        }
        #[cfg(not(target_arch = "wasm32"))]
        Codec::Zstd => {
            check_zstd_frames(data)?;
            let mut output = vec![0; size];
            // One-shot decoding uses the output as its window, so the window size that a frame
            // declares allocates nothing. The context has a fixed size. Longer output fails.
            if zstd::bulk::decompress_to_buffer(data, &mut output).map_err(|_| failed())? != size {
                return Err(wrong_size());
            }
            output
        }
        #[cfg(target_arch = "wasm32")]
        Codec::Zstd => return Err(unsupported("Zstandard compression is not supported on wasm")),
    };
    Ok(Cow::Owned(output))
}

/// Refuses frames from before Zstandard 0.8. The library decodes them with separate old decoders, whose
/// memory use is not checked here, and Parquet has never allowed them.
#[cfg(not(target_arch = "wasm32"))]
fn check_zstd_frames(mut data: &[u8]) -> Result<()> {
    const FRAME: u32 = 0xfd2f_b528;
    /// The first of 16 magic numbers for frames without content.
    const SKIPPABLE_FRAME: u32 = 0x184d_2a50;
    while !data.is_empty() {
        let magic = data.first_chunk().map(|bytes| u32::from_le_bytes(*bytes));
        if !magic.is_some_and(|magic| magic == FRAME || magic & !0xf == SKIPPABLE_FRAME) {
            return Err(unsupported("a page is not in the current Zstandard format"));
        }
        data = zstd::zstd_safe::find_frame_compressed_size(data)
            .ok()
            .and_then(|len| data.get(len..))
            .ok_or_else(|| malformed("a page cannot be decompressed"))?;
    }
    Ok(())
}

/// Reads one column of one row group.
pub(super) struct ColumnReader<'c, 'a> {
    /// The file from the next page to the next chunk, or to the footer after the last chunk.
    data: &'a [u8],
    /// How much of `data` belongs to this chunk.
    chunk_len: usize,
    omits_dictionary_header: bool,
    column: &'c Column<'a>,
    codec: Codec,
    row_count: usize,
}

impl<'c, 'a> ColumnReader<'c, 'a> {
    pub(super) fn new(data: &'a [u8], column: &'c Column<'a>, chunk: &ColumnChunk, row_count: usize) -> Result<Self> {
        let data = data
            .get(chunk.start..)
            .filter(|data| chunk.start >= MAGIC.len() && chunk.size <= data.len())
            .ok_or_else(|| malformed("a column chunk is outside the file"))?;
        // `next_start` is past `start`.
        let boundary = chunk.next_start.map_or(data.len(), |next| next - chunk.start);
        let data = &data[..boundary.min(data.len())];
        Ok(Self {
            data,
            chunk_len: chunk.size.min(data.len()),
            omits_dictionary_header: chunk.omits_dictionary_header,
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
            let mut reader = Reader::new(&self.data[..self.chunk_len]);
            let header = parse_page_header(&mut reader, &mut budget.security)?;
            let header_len = reader.position();
            // parquet-mr before 1.2.9 leaves the header of the dictionary page, which comes first, out
            // of the chunk size (PARQUET-816). The chunk is longer by exactly that header.
            if std::mem::take(&mut self.omits_dictionary_header) && header.kind == PageKind::Dictionary {
                self.chunk_len = (self.chunk_len + header_len).min(self.data.len());
            }
            let page_len = header_len
                .checked_add(header.compressed_size)
                .filter(|len| *len <= self.chunk_len)
                .ok_or_else(|| malformed("a page is longer than its column chunk"))?;
            budget.charge_page(page_len)?;
            let (page, rest) = self.data.split_at(page_len);
            let body = &page[header_len..];
            self.data = rest;
            self.chunk_len -= page_len;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::ExtractionConfig;
    use crate::extractors::parquet::metadata::FileMetadata;
    use crate::extractors::parquet::split_footer;
    use crate::security::SecurityLimits;

    fn budget() -> Budget {
        Budget::new(&SecurityLimits::default(), &ExtractionConfig::default(), 1 << 20)
    }

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::read::GzEncoder::new(data, flate2::Compression::default());
        let mut output = Vec::new();
        encoder.read_to_end(&mut output).unwrap();
        output
    }

    #[test]
    fn a_page_is_decompressed_into_exactly_the_charged_size() {
        let text = b"oak elm ash yew".repeat(100);
        let mut pages = vec![
            (Codec::Snappy, snap::raw::Encoder::new().compress_vec(&text).unwrap()),
            (Codec::Gzip, gzip(&text)),
            // Two members. The first one ends at a size that is tried below.
            (Codec::Gzip, [gzip(&text[..700]), gzip(&text[700..])].concat()),
        ];
        #[cfg(not(target_arch = "wasm32"))]
        pages.push((Codec::Zstd, zstd::bulk::compress(&text, 3).unwrap()));
        for (codec, page) in pages {
            let mut budget = budget();
            let Cow::Owned(output) = decompress(codec, &page, text.len(), &mut budget).unwrap() else {
                panic!("{codec:?} should allocate its output");
            };
            assert_eq!(output, text, "{codec:?}");
            assert_eq!(output.capacity(), budget.decompressed, "{codec:?}");
            for size in [0, 700, text.len() - 1, text.len() + 1] {
                assert!(
                    decompress(codec, &page, size, &mut budget).is_err(),
                    "{codec:?} as {size}"
                );
            }
            let truncated = &page[..page.len() - 1];
            assert!(
                decompress(codec, truncated, text.len(), &mut budget).is_err(),
                "{codec:?}"
            );
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_zstandard_frame_cannot_size_the_window_or_the_workspace() {
        // A frame of one raw block that declares a 2 GiB window and no content size.
        let mut frame = vec![0x28, 0xb5, 0x2f, 0xfd, 0x00, (31 - 10) << 3];
        frame.extend([4 << 3 | 1, 0, 0]);
        frame.extend(b"yews");
        assert_eq!(&*decompress(Codec::Zstd, &frame, 4, &mut budget()).unwrap(), b"yews");
        assert!(decompress(Codec::Zstd, &frame, 3, &mut budget()).is_err());

        // The same call as in `decompress`, on a context whose size can be read.
        let mut context = zstd::zstd_safe::DCtx::create();
        let before = context.sizeof();
        assert_eq!(context.decompress(&mut [0; 4][..], &frame).unwrap(), 4);
        assert_eq!(context.sizeof(), before);
        assert!(before < 256 * 1024, "the context takes {before} bytes");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn only_current_zstandard_frames_are_decoded() {
        let frame = zstd::bulk::compress(b"yews", 3).unwrap();
        let skippable = [0x5f, 0x2a, 0x4d, 0x18, 2, 0, 0, 0, 7, 7];
        let pages = [frame.clone(), skippable.to_vec(), frame.clone()].concat();
        assert_eq!(
            &*decompress(Codec::Zstd, &pages, 8, &mut budget()).unwrap(),
            b"yewsyews"
        );
        // The magic numbers of versions 0.1 to 0.7.
        let old = [
            0x1eb5_2ffd_u32,
            0xfd2f_b522,
            0xfd2f_b523,
            0xfd2f_b524,
            0xfd2f_b525,
            0xfd2f_b526,
            0xfd2f_b527,
        ];
        for magic in old {
            let mut page = frame.clone();
            page.extend(magic.to_le_bytes());
            page.extend([0; 16]);
            for page in [&page[..], &page[frame.len()..]] {
                let error = decompress(Codec::Zstd, page, 4, &mut budget()).unwrap_err().to_string();
                assert!(error.contains("current Zstandard format"), "{magic:x}: {error}");
            }
        }
    }

    /// The cells of a chunk that are not null.
    fn read(data: &[u8], column: &Column<'_>, chunk: &ColumnChunk, rows: usize) -> Result<Vec<String>> {
        let mut cells = Vec::new();
        ColumnReader::new(data, column, chunk, rows)?.read(&mut budget(), |row, value, _| {
            cells.push(format!("{row} {value:?}"));
            Ok(())
        })?;
        Ok(cells)
    }

    #[test]
    fn a_column_is_read_only_from_its_own_chunk() {
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/parquet");
        let (mut with_dictionary, mut without_dictionary) = (0, 0);
        for name in [
            "orchards",
            "every_type",
            "int96",
            "nested",
            "rows_dictionary_snappy_v1",
            "rows_dictionary_zstd_v2",
            "rows_plain_gzip_v1",
            "rows_plain_none_v2",
            "rows_delta_zstd_v2",
            "rows_delta_length_v1",
        ] {
            let file = std::fs::read(fixtures.join(name).with_extension("parquet")).unwrap();
            let (data, footer) = split_footer(&file).unwrap();
            let security = &mut budget().security;
            let metadata = FileMetadata::parse(footer, security).unwrap();
            let mut groups = metadata.row_groups().unwrap();
            while let Some(group) = groups.next_group(&metadata.columns, security).unwrap() {
                for (column, chunk) in metadata.columns.iter().zip(&group.chunks) {
                    let context = format!("{name}, column {:?}", column.name);
                    let expected = read(data, column, chunk, group.row_count).expect(&context);
                    // Nothing after the declared end is needed.
                    let end = chunk.start + chunk.size;
                    assert_eq!(
                        read(&data[..end], column, chunk, group.row_count).expect(&context),
                        expected
                    );

                    let mut reader = Reader::new(&data[chunk.start..end]);
                    let header = parse_page_header(&mut reader, security).unwrap();
                    // What parquet-mr before 1.2.9 leaves out of the size.
                    let slack = if header.kind == PageKind::Dictionary {
                        with_dictionary += 1;
                        reader.position()
                    } else {
                        without_dictionary += 1;
                        0
                    };
                    let shorter = |missing| ColumnChunk {
                        size: chunk.size - missing,
                        omits_dictionary_header: true,
                        ..*chunk
                    };
                    assert_eq!(
                        read(data, column, &shorter(slack), group.row_count).expect(&context),
                        expected
                    );
                    assert!(
                        read(data, column, &shorter(slack + 1), group.row_count).is_err(),
                        "{context} should not read past its chunk"
                    );
                    if slack > 0 {
                        let other_writer = ColumnChunk {
                            omits_dictionary_header: false,
                            ..shorter(slack)
                        };
                        assert!(read(data, column, &other_writer, group.row_count).is_err(), "{context}");
                    }
                    // The next chunk is a boundary that neither the size nor the exception can cross.
                    assert!(chunk.next_start.is_none_or(|next| next == end), "{context}");
                    for (next_start, fits) in [(end, true), (end - 1, false)] {
                        let clipped = ColumnChunk {
                            size: data.len() - chunk.start,
                            omits_dictionary_header: true,
                            next_start: Some(next_start),
                            ..*chunk
                        };
                        let result = read(data, column, &clipped, group.row_count);
                        assert_eq!(result.is_ok(), fits, "{context}");
                    }
                    for outside in [
                        ColumnChunk { start: 3, ..*chunk },
                        ColumnChunk {
                            start: usize::MAX,
                            ..*chunk
                        },
                        ColumnChunk {
                            size: data.len() - chunk.start + 1,
                            ..*chunk
                        },
                        ColumnChunk {
                            size: usize::MAX,
                            ..*chunk
                        },
                    ] {
                        let error = read(data, column, &outside, group.row_count).unwrap_err();
                        assert!(error.to_string().contains("outside the file"), "{context}: {error}");
                    }
                }
            }
        }
        assert!(with_dictionary > 0 && without_dictionary > 0);
    }
}
