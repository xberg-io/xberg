//! Files built byte by byte, for the claims no real writer makes.

use super::*;
use crate::security::ArchiveBudget;

const INT32: u64 = 1;
const BYTE_ARRAY: u64 = 6;
const SNAPPY: u64 = 1;
const UNCOMPRESSED: u64 = 0;

/// Writes Thrift compact structs whose fields are in ascending order.
#[derive(Default)]
struct Writer {
    bytes: Vec<u8>,
    last_id: u8,
}

fn varint(mut value: u64) -> Vec<u8> {
    let mut bytes = Vec::new();
    while value >= 0x80 {
        bytes.push(value as u8 | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
    bytes
}

impl Writer {
    fn header(&mut self, id: u8, kind: u8) {
        self.bytes.push((id - self.last_id) << 4 | kind);
        self.last_id = id;
    }

    fn int(mut self, id: u8, kind: u8, value: u64) -> Self {
        self.header(id, kind);
        self.bytes.extend(varint(value << 1));
        self
    }

    fn i32(self, id: u8, value: u64) -> Self {
        self.int(id, 5, value)
    }

    fn i64(self, id: u8, value: u64) -> Self {
        self.int(id, 6, value)
    }

    fn string(mut self, id: u8, value: &str) -> Self {
        self.header(id, 8);
        self.bytes.extend(varint(value.len() as u64));
        self.bytes.extend(value.as_bytes());
        self
    }

    fn structure(mut self, id: u8, value: Self) -> Self {
        self.header(id, 12);
        self.bytes.extend(value.end());
        self
    }

    fn list(mut self, id: u8, values: Vec<Self>) -> Self {
        self.header(id, 9);
        self.bytes.push((values.len() as u8) << 4 | 12);
        self.bytes.extend(values.into_iter().flat_map(Self::end));
        self
    }

    fn end(mut self) -> Vec<u8> {
        self.bytes.push(0);
        self.bytes
    }
}

fn thrift() -> Writer {
    Writer::default()
}

/// A plain-encoded version 1 data page.
fn data_page(values: u64, uncompressed_size: usize, body: &[u8]) -> Vec<u8> {
    let details = thrift().i32(1, values).i32(2, 0).i32(3, 3).i32(4, 3);
    let mut page = thrift()
        .i32(1, 0)
        .i32(2, uncompressed_size as u64)
        .i32(3, body.len() as u64)
        .structure(5, details)
        .end();
    page.extend(body);
    page
}

/// A file with one required column, whose row groups all point at the same pages.
fn file(physical: u64, codec: u64, rows: u64, group_rows: &[u64], pages: &[u8]) -> Vec<u8> {
    file_by("", pages.len(), physical, codec, rows, group_rows, pages)
}

/// As [`file`], with the name of the writer and the chunk size it declares.
fn file_by(
    writer: &str,
    chunk_size: usize,
    physical: u64,
    codec: u64,
    rows: u64,
    group_rows: &[u64],
    pages: &[u8],
) -> Vec<u8> {
    let schema = vec![
        thrift().string(4, "schema").i32(5, 1),
        thrift().i32(1, physical).i32(3, 0).string(4, "value"),
    ];
    let groups = group_rows
        .iter()
        .map(|rows| {
            let chunk = thrift()
                .i32(1, physical)
                .i32(4, codec)
                .i64(7, chunk_size as u64)
                .i64(9, MAGIC.len() as u64);
            thrift().list(1, vec![thrift().structure(3, chunk)]).i64(3, *rows)
        })
        .collect();
    let footer = thrift()
        .i32(1, 1)
        .list(2, schema)
        .i64(3, rows)
        .list(4, groups)
        .string(6, writer)
        .end();
    let mut bytes = MAGIC.to_vec();
    bytes.extend(pages);
    bytes.extend(&footer);
    bytes.extend((footer.len() as u32).to_le_bytes());
    bytes.extend(MAGIC);
    bytes
}

fn extract_cells(bytes: &[u8]) -> Result<Vec<Vec<String>>> {
    let mut document = extract_document(bytes, &ExtractionConfig::default())?;
    Ok(std::mem::take(&mut document.tables[0].cells))
}

fn security_error(result: Result<Vec<Vec<String>>>) -> SecurityError {
    match result {
        Err(XbergError::Security {
            source: Some(source), ..
        }) => *source.downcast().expect("the source should be a SecurityError"),
        other => panic!("expected a security error, got {other:?}"),
    }
}

fn assert_malformed(bytes: &[u8], message: &str) {
    let error = extract_cells(bytes).expect_err(message).to_string();
    assert!(error.contains(message), "{error} should contain {message:?}");
}

#[test]
fn a_built_file_reads_back() {
    let body = [7_i32.to_le_bytes(), (-1_i32).to_le_bytes()].concat();
    let page = data_page(2, body.len(), &body);
    let bytes = file(INT32, UNCOMPRESSED, 2, &[0, 2], &page);
    assert_eq!(extract_cells(&bytes).unwrap(), [["value"], ["7"], ["-1"]]);
}

#[test]
fn row_groups_cannot_share_a_page() {
    let page = data_page(1, 4, &[0; 4]);
    assert_malformed(
        &file(INT32, UNCOMPRESSED, 2, &[1, 1], &page),
        "its column chunks overlap",
    );
}

#[test]
fn a_short_chunk_size_is_accepted_only_from_the_writers_that_had_the_bug() {
    let mut pages = thrift()
        .i32(1, 2)
        .i32(2, 4)
        .i32(3, 4)
        .structure(7, thrift().i32(1, 1).i32(2, 0))
        .end();
    let header_len = pages.len();
    pages.extend(7_i32.to_le_bytes());
    // One run of two values at index 0, encoded as RLE_DICTIONARY.
    let details = thrift().i32(1, 2).i32(2, 8).i32(3, 3).i32(4, 3);
    pages.extend(thrift().i32(1, 0).i32(2, 3).i32(3, 3).structure(5, details).end());
    pages.extend([1, 2 << 1, 0]);

    let extract = |writer, missing| {
        let bytes = file_by(writer, pages.len() - missing, INT32, UNCOMPRESSED, 2, &[2], &pages);
        extract_cells(&bytes)
    };
    let expected = [["value"], ["7"], ["7"]];
    assert_eq!(extract("parquet-mr version 1.2.9", 0).unwrap(), expected);
    assert_eq!(extract("parquet-mr version 1.2.8", header_len).unwrap(), expected);
    assert!(extract("parquet-mr version 1.2.8", header_len + 1).is_err());
    assert!(extract("parquet-mr version 1.2.9", header_len).is_err());
}

#[test]
fn declared_rows_are_refused_before_they_are_allocated() {
    for rows in [1 << 20, 1 << 61] {
        let bytes = file(INT32, UNCOMPRESSED, rows, &[rows], &[]);
        assert!(matches!(
            security_error(extract_cells(&bytes)),
            SecurityError::TooManyCells { .. }
        ));
    }
    let page = data_page(1, 4, &[0; 4]);
    assert_malformed(
        &file(INT32, UNCOMPRESSED, 1, &[1, 1], &page),
        "more rows than the footer declares",
    );
    assert_malformed(&file(INT32, UNCOMPRESSED, 2, &[1], &page), "declares 2 rows");
}

#[test]
fn declared_page_sizes_are_refused_before_they_are_allocated() {
    let huge = i32::MAX as usize;
    let bytes = file(INT32, SNAPPY, 1, &[1], &data_page(1, huge, &[0; 8]));
    assert!(matches!(
        security_error(extract_cells(&bytes)),
        SecurityError::ContentTooLarge { size, .. } if size == huge
    ));
    // The Snappy block claims 4 GiB where the page header claims four bytes.
    let bytes = file(
        INT32,
        SNAPPY,
        1,
        &[1],
        &data_page(1, 4, &[0xff, 0xff, 0xff, 0xff, 0x0f, 0]),
    );
    assert_malformed(&bytes, "does not have its declared size");
    let mut page = data_page(1, 4, &[0; 4]);
    page.truncate(page.len() - 1);
    assert!(extract_cells(&file(INT32, UNCOMPRESSED, 1, &[1], &page)).is_err());
}

#[test]
fn a_page_cannot_hold_more_values_than_rows_or_fewer_than_it_declares() {
    let page = data_page(3, 12, &[0; 12]);
    assert_malformed(
        &file(INT32, UNCOMPRESSED, 2, &[2], &page),
        "more values than its row group has rows",
    );
    let page = data_page(2, 4, &[0; 4]);
    assert_malformed(&file(INT32, UNCOMPRESSED, 2, &[2], &page), "ends before its last value");
    let page = data_page(1, 4, &1_000_u32.to_le_bytes());
    assert_malformed(
        &file(BYTE_ARRAY, UNCOMPRESSED, 1, &[1], &page),
        "ends before its last value",
    );
}

#[test]
fn an_unannotated_byte_column_is_text_until_a_value_is_not() {
    let column = |values: &[&[u8]]| {
        let body: Vec<u8> = values
            .iter()
            .flat_map(|value| [&(value.len() as u32).to_le_bytes(), *value].concat())
            .collect();
        let rows = values.len() as u64;
        let bytes = file(
            BYTE_ARRAY,
            UNCOMPRESSED,
            rows,
            &[rows],
            &data_page(rows, body.len(), &body),
        );
        extract_cells(&bytes).unwrap()[1..].concat()
    };
    assert_eq!(column(&[b"oak", "b\u{fc}che".as_bytes()]), ["oak", "b\u{fc}che"]);
    assert_eq!(
        column(&[b"oak", b"\xff\x00", b"elm"]),
        ["[BLOB: 3 bytes]", "[BLOB: 2 bytes]", "[BLOB: 3 bytes]"]
    );
}

#[test]
fn a_file_inside_a_container_uses_the_budget_of_the_container() {
    let body = snap::raw::Encoder::new().compress_vec(&[0; 4]).unwrap();
    let bytes = file(INT32, SNAPPY, 1, &[1], &data_page(1, 4, &body));
    let container = Arc::new(ArchiveBudget::new(&SecurityLimits {
        max_archive_size: 6,
        ..SecurityLimits::default()
    }));
    let mut config = ExtractionConfig::default();
    config.runtime.archive_budget = Some(Arc::clone(&container));
    extract_document(&bytes, &config).unwrap();
    assert_eq!(container.remaining_decompressed(), 2);
    assert!(extract_document(&bytes, &config).is_err());
}

#[test]
fn a_cancelled_extraction_stops() {
    let token = crate::cancellation::CancellationToken::new();
    token.cancel();
    let mut config = ExtractionConfig::default();
    config.runtime.cancel_token = Some(token);
    let bytes = file(INT32, UNCOMPRESSED, 1, &[1], &data_page(1, 4, &[0; 4]));
    assert!(matches!(extract_document(&bytes, &config), Err(XbergError::Cancelled)));
}

#[test]
fn corrupt_bytes_fail_without_a_panic() {
    let config = ExtractionConfig {
        security_limits: Some(SecurityLimits {
            max_content_size: 64 * 1024,
            max_archive_size: 256 * 1024,
            max_table_cells: 1_000,
            max_iterations: 100_000,
            ..SecurityLimits::default()
        }),
        ..ExtractionConfig::default()
    };
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/parquet");
    for name in [
        "every_type",
        "nested",
        "rows_dictionary_zstd_v2",
        "rows_delta_zstd_v2",
        "rows_delta_length_v1",
    ] {
        let original = std::fs::read(fixtures.join(name).with_extension("parquet")).unwrap();
        extract_document(&original, &config).unwrap();
        for index in 0..original.len() {
            for mask in [0x01, 0x80, 0xff] {
                let mut bytes = original.clone();
                bytes[index] ^= mask;
                // A changed value can still make a valid file; a panic or an endless loop fails the test.
                if let Err(error) = extract_document(&bytes, &config) {
                    assert!(
                        matches!(error, XbergError::Parsing { .. } | XbergError::Security { .. }),
                        "{name} with byte {index} changed: {error:?}"
                    );
                }
            }
        }
    }
}
