//! dBASE (.dbf) extractor.
//!
//! Reads records from dBASE files and formats them as a markdown table.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::security::{SecurityBudget, SecurityError, SecurityLimits};
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata::{DbfFieldInfo, DbfMetadata, FormatMetadata, Metadata};
use async_trait::async_trait;
use std::borrow::Cow;
use std::io::{Cursor, Read, Seek};
use std::path::Path;
#[cfg_attr(alef, alef(skip))]
/// Extractor for dBASE (.dbf) files.
///
/// Reads all records and formats them as a markdown table with
/// column headers derived from field names.
pub struct DbfExtractor;

impl DbfExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for DbfExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for DbfExtractor {
    fn name(&self) -> &str {
        "dbf-extractor"
    }

    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

fn field_value_as_text(value: &dbase::FieldValue) -> Cow<'_, str> {
    match value {
        dbase::FieldValue::Character(Some(s)) | dbase::FieldValue::Memo(s) => Cow::Borrowed(s.trim()),
        dbase::FieldValue::Numeric(Some(n)) => Cow::Owned(n.to_string()),
        dbase::FieldValue::Logical(Some(b)) => Cow::Owned(b.to_string()),
        dbase::FieldValue::Date(Some(d)) => Cow::Owned(format!("{}-{:02}-{:02}", d.year(), d.month(), d.day())),
        dbase::FieldValue::DateTime(dt) => Cow::Owned(format_dbf_datetime(dt)),
        dbase::FieldValue::Float(Some(f)) => Cow::Owned(f.to_string()),
        dbase::FieldValue::Integer(i) => Cow::Owned(i.to_string()),
        dbase::FieldValue::Currency(c) => Cow::Owned(format!("{c:.2}")),
        dbase::FieldValue::Double(d) => Cow::Owned(d.to_string()),
        _ => Cow::Borrowed(""),
    }
}

/// Render a dBASE `DateTime` field (#108). Previously unmatched in
/// `field_value_as_text`, so every `DateTime` field silently rendered as an
/// empty string instead of its date and time.
fn format_dbf_datetime(value: &dbase::DateTime) -> String {
    let date = value.date();
    let time = value.time();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        date.year(),
        date.month(),
        date.day(),
        time.hours(),
        time.minutes(),
        time.seconds()
    )
}

/// Parsed dBASE data: field names, field types, and rows of string values.
struct DbfParsed {
    field_names: Vec<String>,
    field_types: Vec<String>,
    rows: Vec<Vec<String>>,
    record_count: usize,
}

/// Map a dbase FieldType to a descriptive string.
fn field_type_name(value: &dbase::FieldValue) -> &'static str {
    match value {
        dbase::FieldValue::Character(_) => "Character",
        dbase::FieldValue::Numeric(_) => "Numeric",
        dbase::FieldValue::Logical(_) => "Logical",
        dbase::FieldValue::Date(_) => "Date",
        dbase::FieldValue::DateTime(_) => "DateTime",
        dbase::FieldValue::Float(_) => "Float",
        dbase::FieldValue::Integer(_) => "Integer",
        dbase::FieldValue::Currency(_) => "Currency",
        dbase::FieldValue::Double(_) => "Double",
        dbase::FieldValue::Memo(_) => "Memo",
    }
}

/// Parse a dBASE file once, returning field names, types, and row data.
///
/// Memo (`.dbt`/`.fpt`) fields cannot be resolved here: a memo field only
/// stores a block pointer into the sidecar file, and this entry point has no
/// filesystem access to find it. A document with memo fields but no sidecar
/// fails outright (matches the underlying `dbase` crate's behavior). Reading
/// from a real path goes through [`parse_dbf_with_memo`] instead (#109).
fn parse_dbf(content: &[u8], limits: &SecurityLimits) -> Result<DbfParsed> {
    check_input_size(content.len(), limits)?;
    let reader = dbase::Reader::new(Cursor::new(content))
        .map_err(|e| crate::XbergError::parsing(format!("Failed to open dBASE file: {e}")))?;
    parse_dbf_records(reader, limits)
}

/// Parse a dBASE file together with its memo sidecar, resolving `Memo` fields
/// to their actual text instead of failing on `MissingMemoFile` (#109).
fn parse_dbf_with_memo(content: &[u8], memo: &[u8], limits: &SecurityLimits) -> Result<DbfParsed> {
    let reader = dbase::ReaderBuilder::new()
        .build_with_memo(Cursor::new(content), Cursor::new(memo))
        .map_err(|e| crate::XbergError::parsing(format!("Failed to open dBASE file with memo: {e}")))?;
    parse_dbf_records(reader, limits)
}

/// One record's values in field-declaration order.
///
/// `dbase::Record` keys values by field name in a `HashMap`: iterating it does
/// not follow the header order, and two fields sharing a name collapse into one.
struct OrderedRecord(Vec<dbase::FieldValue>);

impl dbase::ReadableRecord for OrderedRecord {
    fn read_using<Source, MemoSource>(
        field_iterator: &mut dbase::FieldIterator<Source, MemoSource>,
    ) -> std::result::Result<Self, dbase::FieldError>
    where
        Source: Read + Seek,
        MemoSource: Read + Seek,
    {
        field_iterator
            .map(|field| field.map(|named| named.value))
            .collect::<std::result::Result<_, _>>()
            .map(Self)
    }
}

/// Shared record-reading logic for both the memo-less and memo-aware readers.
fn parse_dbf_records<T: Read + Seek>(mut reader: dbase::Reader<T>, limits: &SecurityLimits) -> Result<DbfParsed> {
    let mut budget = SecurityBudget::from_limits(limits);
    let field_count = reader.fields().len();
    budget.add_cells(field_count)?;
    let mut field_names = Vec::with_capacity(field_count);
    for field in reader.fields() {
        budget.account_text(field.name().len())?;
        field_names.push(field.name().to_string());
    }
    let mut field_types: Vec<String> = vec!["Unknown".to_string(); field_count];
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut record_count = 0;
    for record in reader.iter_records_as::<OrderedRecord>() {
        let OrderedRecord(values) =
            record.map_err(|e| crate::XbergError::parsing(format!("Failed to read dBASE records: {e}")))?;
        if field_count == 0 {
            record_count += 1;
            continue;
        }
        budget.add_cells(field_count)?;
        let mut row = Vec::with_capacity(field_count);
        for (col_idx, v) in values.into_iter().enumerate() {
            if record_count == 0 && col_idx < field_types.len() {
                field_types[col_idx] = field_type_name(&v).to_string();
            }
            let text = field_value_as_text(&v);
            budget.account_text(text.len())?;
            row.push(text.into_owned());
        }
        rows.push(row);
        record_count += 1;
    }

    Ok(DbfParsed {
        field_names,
        field_types,
        rows,
        record_count,
    })
}

fn check_input_size(size: usize, limits: &SecurityLimits) -> Result<()> {
    if size > limits.max_content_size {
        return Err(SecurityError::ContentTooLarge {
            size,
            max: limits.max_content_size,
        }
        .into());
    }
    Ok(())
}

fn read_dbf_file(path: &Path, limits: &SecurityLimits) -> Result<Vec<u8>> {
    let file = std::fs::File::open(path)?;
    let size = usize::try_from(file.metadata()?.len()).unwrap_or(usize::MAX);
    check_input_size(size, limits)?;
    let mut bytes = Vec::new();
    file.take((limits.max_content_size as u64).saturating_add(1))
        .read_to_end(&mut bytes)?;
    check_input_size(bytes.len(), limits)?;
    Ok(bytes)
}

/// Memo sidecar extensions tried, in order: dBASE III/IV (`.dbt`), FoxPro
/// (`.fpt`), and their uppercase forms (relevant on case-sensitive filesystems).
const MEMO_SIDECAR_EXTENSIONS: &[&str] = &["dbt", "DBT", "fpt", "FPT"];

/// Locate and read a `.dbf` file's memo sidecar next to it on disk, if any
/// (#109). A sidecar is read only when it resolves into the directory of the
/// `.dbf` path, or of the file that path resolves to. Returns `Ok(None)` when
/// there is no such sidecar — the caller falls back to memo-less parsing,
/// matching prior behavior for `.dbf` files that never had a memo file.
fn read_memo_sidecar(dbf_path: &Path, limits: &SecurityLimits) -> Result<Option<Vec<u8>>> {
    let named_dir = dbf_path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    for extension in MEMO_SIDECAR_EXTENSIONS {
        let candidate = dbf_path.with_extension(extension);
        if !candidate.is_file() {
            continue;
        }
        let resolved = std::fs::canonicalize(&candidate)?;
        if resolved.parent() != Some(std::fs::canonicalize(named_dir)?.as_path())
            && resolved.parent() != std::fs::canonicalize(dbf_path)?.parent()
        {
            tracing::warn!("skipping a dBASE memo file that resolves outside the directory of its .dbf file");
            continue;
        }
        return read_dbf_file(&resolved, limits).map(Some);
    }
    Ok(None)
}

fn build_dbf_internal_document(parsed: &DbfParsed) -> InternalDocument {
    let mut builder = InternalDocumentBuilder::new("dbf");

    if parsed.field_names.is_empty() {
        return builder.build();
    }

    let mut table_rows: Vec<Vec<String>> = Vec::with_capacity(parsed.rows.len() + 1);
    table_rows.push(parsed.field_names.clone());
    table_rows.extend(parsed.rows.iter().cloned());

    builder.push_table_from_cells(&table_rows, None, None);
    builder.build()
}

/// Build the final `InternalDocument` (table + `DbfMetadata`) from parsed rows.
/// Shared by the bytes-only and path-based (memo-aware) entry points.
fn finish_dbf_document(parsed: &DbfParsed, mime_type: &str) -> InternalDocument {
    let fields: Vec<DbfFieldInfo> = parsed
        .field_names
        .iter()
        .zip(parsed.field_types.iter())
        .map(|(name, ftype)| DbfFieldInfo {
            name: name.clone(),
            field_type: ftype.clone(),
        })
        .collect();

    let dbf_metadata = DbfMetadata {
        record_count: parsed.record_count,
        field_count: parsed.field_names.len(),
        fields,
    };

    let mut doc = build_dbf_internal_document(parsed);
    doc.mime_type = mime_type.to_string();
    doc.metadata = Metadata {
        format: Some(FormatMetadata::Dbf(dbf_metadata)),
        ..Default::default()
    };
    doc
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for DbfExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let limits = config.security_limits.clone().unwrap_or_default();
        let parsed = parse_dbf(content, &limits)?;
        Ok(finish_dbf_document(&parsed, mime_type))
    }

    /// Reads a `.dbf` file from disk and, when a `.dbt`/`.fpt` memo sidecar
    /// sits next to it, resolves `Memo` fields to their full text instead of
    /// failing on `MissingMemoFile` (#109). Falls back to memo-less parsing
    /// when there is no sidecar, matching `extract_content`'s behavior.
    async fn extract_path(&self, path: &Path, mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
        let limits = config.security_limits.clone().unwrap_or_default();
        let dbf_bytes = read_dbf_file(path, &limits)?;
        let memo_bytes = read_memo_sidecar(path, &limits)?;
        let parsed = match &memo_bytes {
            Some(memo) => {
                // The cache key describes the table file, not the sidecar beside it. ~keep
                crate::core::extractor::cacheability::block_outer_result_publication();
                parse_dbf_with_memo(&dbf_bytes, memo, &limits)?
            }
            None => parse_dbf(&dbf_bytes, &limits)?,
        };
        Ok(finish_dbf_document(&parsed, mime_type))
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["application/vnd.dbf"]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dbf_extractor_plugin_interface() {
        let extractor = DbfExtractor::new();
        assert_eq!(extractor.name(), "dbf-extractor");
        assert_eq!(extractor.version(), env!("CARGO_PKG_VERSION"));
        assert_eq!(extractor.priority(), 50);
        assert_eq!(extractor.supported_mime_types(), &["application/vnd.dbf"]);
    }

    #[test]
    fn test_dbf_extractor_initialize_shutdown() {
        let extractor = DbfExtractor::new();
        assert!(extractor.initialize().is_ok());
        assert!(extractor.shutdown().is_ok());
    }

    /// Record types for the round-trip fixtures below.
    ///
    /// `dbase_record!` expands to `Result<_, FieldError>`. The parent module has
    /// `use crate::Result` in scope — a one-parameter alias — which would shadow
    /// `std::result::Result` inside the expansion and fail to compile. Declaring the
    /// records in a module that does not glob-import the crate prelude keeps the
    /// macro's `Result` meaning the standard one.
    mod dbase_records {
        dbase::dbase_record! {
            pub struct DateTimeRecord { pub ts: dbase::DateTime }
        }

        dbase::dbase_record! {
            pub struct MemoIndexRecord { pub notes: String }
        }

        dbase::dbase_record! {
            pub struct StationRecord {
                pub name: String,
                pub riders: f64,
                pub open: bool,
                pub opened: dbase::Date,
            }
        }

        dbase::dbase_record! {
            pub struct TwoCodesRecord { pub first: String, pub second: String }
        }
    }
    use dbase_records::{DateTimeRecord, MemoIndexRecord, StationRecord, TwoCodesRecord};

    const STATION_COUNT: u32 = 20;

    fn write_dbf<R: dbase::WritableRecord>(table_info: dbase::TableInfo, records: &[R]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::<u8>::new());
        {
            let mut file = dbase::File::create_new(&mut cursor, table_info).unwrap();
            file.append_records(records).unwrap();
        }
        cursor.into_inner()
    }

    /// Four fields of four different types, so a row read in any order other
    /// than the declared one is visible both in the cells and in the types.
    fn stations_dbf() -> Vec<u8> {
        let table_info = dbase::TableWriterBuilder::new()
            .add_character_field("NAME".try_into().unwrap(), 20)
            .add_numeric_field("RIDERS".try_into().unwrap(), 10, 0)
            .add_logical_field("OPEN".try_into().unwrap())
            .add_date_field("OPENED".try_into().unwrap())
            .build_table_info();
        let records: Vec<StationRecord> = (1..=STATION_COUNT)
            .map(|i| StationRecord {
                name: format!("station-{i}"),
                riders: f64::from(i * 100),
                open: i.is_multiple_of(2),
                opened: dbase::Date::new(i, 1, 2024).unwrap(),
            })
            .collect();
        write_dbf(table_info, &records)
    }

    fn expected_station_row(i: u32) -> Vec<String> {
        vec![
            format!("station-{i}"),
            (i * 100).to_string(),
            i.is_multiple_of(2).to_string(),
            format!("2024-01-{i:02}"),
        ]
    }

    /// Regression for #108: a `DateTime` field previously fell through to the
    /// catch-all `_ => String::new()` arm in `field_value_as_text` and
    /// `field_type_name`, rendering as an empty cell with type "Unknown".
    #[test]
    fn should_render_datetime_field_instead_of_dropping_it() {
        let date = dbase::Date::new(15, 3, 2024).unwrap();
        let time = dbase::Time::new(9, 30, 5).unwrap();
        let value = dbase::FieldValue::DateTime(dbase::DateTime::new(date, time));

        assert_eq!(field_value_as_text(&value), "2024-03-15 09:30:05");
        assert_eq!(field_type_name(&value), "DateTime");
    }

    #[test]
    fn should_parse_dbf_file_with_datetime_field() {
        let date = dbase::Date::new(15, 3, 2024).unwrap();
        let time = dbase::Time::new(9, 30, 5).unwrap();
        let dt = dbase::DateTime::new(date, time);

        let mut cursor = Cursor::new(Vec::<u8>::new());
        let table_info = dbase::TableWriterBuilder::new()
            .add_datetime_field("TS".try_into().unwrap())
            .build_table_info();
        {
            let mut file = dbase::File::create_new(&mut cursor, table_info).unwrap();
            file.append_records(&[DateTimeRecord { ts: dt }]).unwrap();
        }
        let dbf_bytes = cursor.into_inner();

        let parsed = parse_dbf(&dbf_bytes, &SecurityLimits::default()).unwrap();

        assert_eq!(parsed.field_types, vec!["DateTime".to_string()]);
        assert_eq!(parsed.rows, vec![vec!["2024-03-15 09:30:05".to_string()]]);
    }

    /// Builds a minimal dBase III (with-memo) `.dbf` + `.dbt` pair.
    ///
    /// The writer only supports Character fields, but the on-disk record
    /// layout is identical for `'C'` and `'M'` fields — only the type byte
    /// (field descriptor offset `32 + 11`, per the dBase III file format) and
    /// its interpretation differ. A Character field written as `"1"` already
    /// produces the space-padded ASCII block-index text dBase III expects for
    /// a memo pointer, so patching the version and type bytes turns a valid
    /// Character-field `.dbf` into a valid Memo-field one.
    fn dbf_with_memo_fixture(memo_text: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let mut cursor = Cursor::new(Vec::<u8>::new());
        let table_info = dbase::TableWriterBuilder::new()
            .add_character_field("NOTES".try_into().unwrap(), 10)
            .build_table_info();
        {
            let mut file = dbase::File::create_new(&mut cursor, table_info).unwrap();
            file.append_records(&[MemoIndexRecord { notes: "1".to_string() }])
                .unwrap();
        }
        let mut dbf_bytes = cursor.into_inner();
        dbf_bytes[0] = 0x83; // dBase III WITH memo
        dbf_bytes[32 + 11] = b'M'; // field type: Character -> Memo ~keep

        // .dbt sidecar: a 6-byte header (next free block = 2, block size = 64)
        // padded to fill block 0, then block 1 holds the memo text terminated
        // by 0x1A.
        const BLOCK_SIZE: usize = 64;
        let mut dbt_bytes = vec![0_u8; BLOCK_SIZE * 2];
        dbt_bytes[0..4].copy_from_slice(&2_u32.to_le_bytes());
        dbt_bytes[4..6].copy_from_slice(&(BLOCK_SIZE as u16).to_le_bytes());
        dbt_bytes[BLOCK_SIZE..BLOCK_SIZE + memo_text.len()].copy_from_slice(memo_text);
        dbt_bytes[BLOCK_SIZE + memo_text.len()] = 0x1A;

        (dbf_bytes, dbt_bytes)
    }

    /// Regression for #109: a `.dbf` with a `Memo` field and its `.dbt`
    /// sidecar must resolve to the full memo text, not fail or render empty.
    #[test]
    fn should_resolve_memo_text_when_sidecar_bytes_are_supplied() {
        let (dbf_bytes, dbt_bytes) = dbf_with_memo_fixture(b"This is the long memo body.");

        let parsed = parse_dbf_with_memo(&dbf_bytes, &dbt_bytes, &SecurityLimits::default()).unwrap();

        assert_eq!(parsed.field_types, vec!["Memo".to_string()]);
        assert_eq!(parsed.rows, vec![vec!["This is the long memo body.".to_string()]]);
    }

    #[test]
    fn retained_memo_text_counts_trimmed_bytes_and_column_name() {
        let (dbf_bytes, dbt_bytes) = dbf_with_memo_fixture(b"  Survey notes.  ");
        let expected = "Survey notes.";
        let size = "NOTES".len() + expected.len();
        let limits = |max_content_size| SecurityLimits {
            max_content_size,
            ..Default::default()
        };
        let parsed = parse_dbf_with_memo(&dbf_bytes, &dbt_bytes, &limits(size)).unwrap();
        assert_eq!(parsed.field_names, ["NOTES"]);
        assert_eq!(parsed.rows, [vec![expected.to_string()]]);
        assert_content_limit(
            parse_dbf_with_memo(&dbf_bytes, &dbt_bytes, &limits(size - 1))
                .err()
                .expect("one fewer byte must refuse the memo"),
            size,
            size - 1,
        );
    }

    fn assert_content_limit(error: crate::XbergError, size: usize, max: usize) {
        let crate::XbergError::Security {
            source: Some(source), ..
        } = error
        else {
            panic!("expected a security error, got {error:?}");
        };
        assert!(matches!(
            source.downcast_ref::<SecurityError>(),
            Some(SecurityError::ContentTooLarge { size: actual_size, max: actual_max })
                if (*actual_size, *actual_max) == (size, max)
        ));
    }

    #[test]
    fn memo_sidecar_path_checks_the_opened_file_size() {
        let (dbf_bytes, dbt_bytes) = dbf_with_memo_fixture(b"Survey notes.");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("survey.dbf");
        std::fs::write(&path, dbf_bytes).unwrap();
        std::fs::write(path.with_extension("dbt"), &dbt_bytes).unwrap();
        let size = dbt_bytes.len();
        let limits = |max_content_size| SecurityLimits {
            max_content_size,
            ..Default::default()
        };

        assert_eq!(read_memo_sidecar(&path, &limits(size)).unwrap(), Some(dbt_bytes));
        assert_content_limit(read_memo_sidecar(&path, &limits(size - 1)).unwrap_err(), size, size - 1);
    }

    /// Without the sidecar, a `Memo` field cannot be resolved at all — this
    /// documents the existing (unchanged) failure mode of the bytes-only path,
    /// which has no way to discover a sidecar file.
    #[test]
    fn parse_dbf_without_memo_sidecar_fails_on_a_memo_field() {
        let (dbf_bytes, _dbt_bytes) = dbf_with_memo_fixture(b"unreachable");

        assert!(parse_dbf(&dbf_bytes, &SecurityLimits::default()).is_err());
    }

    /// Regression for #1968: `dbase::Record` stores a row in a freshly seeded
    /// `HashMap`, so walking it yielded each row's values in a different order
    /// from the header.
    #[test]
    fn should_keep_every_row_in_field_declaration_order() {
        let parsed = parse_dbf(&stations_dbf(), &SecurityLimits::default()).unwrap();

        assert_eq!(parsed.field_names, vec!["NAME", "RIDERS", "OPEN", "OPENED"]);
        let expected_rows: Vec<Vec<String>> = (1..=STATION_COUNT).map(expected_station_row).collect();
        assert_eq!(parsed.rows, expected_rows);
    }

    #[test]
    fn should_report_field_types_in_field_declaration_order() {
        let parsed = parse_dbf(&stations_dbf(), &SecurityLimits::default()).unwrap();

        assert_eq!(parsed.field_types, vec!["Character", "Numeric", "Logical", "Date"]);
    }

    #[test]
    fn should_charge_header_and_active_records_to_the_table_budget() {
        let mut bytes = stations_dbf();
        let first_record = usize::from(u16::from_le_bytes([bytes[8], bytes[9]]));
        bytes[first_record] = b'*';
        let limits = |max_table_cells| SecurityLimits {
            max_table_cells,
            ..SecurityLimits::default()
        };

        assert!(matches!(
            parse_dbf(&bytes, &limits(79)),
            Err(crate::XbergError::Security { .. })
        ));
        let parsed = parse_dbf(&bytes, &limits(80)).unwrap();
        assert_eq!(parsed.record_count, 19);
        assert_eq!(parsed.rows.len(), 19);
        assert_eq!(parsed.rows[0], expected_station_row(2));
        assert_eq!(parsed.field_types, vec!["Character", "Numeric", "Logical", "Date"]);
    }

    /// Regression for #1968: neither the dBASE format nor the `dbase` reader
    /// rejects repeated field names, and a name-keyed record kept only one of
    /// the two values.
    #[test]
    fn should_keep_both_values_of_fields_sharing_a_name() {
        let table_info = dbase::TableWriterBuilder::new()
            .add_character_field("CODE".try_into().unwrap(), 10)
            .add_character_field("CODE".try_into().unwrap(), 10)
            .build_table_info();
        let dbf_bytes = write_dbf(
            table_info,
            &[TwoCodesRecord {
                first: "first".to_string(),
                second: "second".to_string(),
            }],
        );

        let parsed = parse_dbf(&dbf_bytes, &SecurityLimits::default()).unwrap();

        assert_eq!(parsed.field_names, vec!["CODE", "CODE"]);
        assert_eq!(parsed.rows, vec![vec!["first".to_string(), "second".to_string()]]);
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn should_align_extracted_cells_and_field_metadata_with_the_header() {
        let extractor = DbfExtractor::new();
        let doc = extractor
            .extract_content(&stations_dbf(), "application/x-dbf", &ExtractionConfig::default())
            .await
            .unwrap();

        let cells = &doc.tables[0].cells;
        assert_eq!(cells[0], vec!["NAME", "RIDERS", "OPEN", "OPENED"]);
        let expected_rows: Vec<Vec<String>> = (1..=STATION_COUNT).map(expected_station_row).collect();
        assert_eq!(cells[1..], expected_rows[..]);

        let Some(FormatMetadata::Dbf(metadata)) = &doc.metadata.format else {
            panic!("expected dBASE metadata, got {:?}", doc.metadata.format);
        };
        let fields: Vec<(&str, &str)> = metadata
            .fields
            .iter()
            .map(|field| (field.name.as_str(), field.field_type.as_str()))
            .collect();
        assert_eq!(
            fields,
            vec![
                ("NAME", "Character"),
                ("RIDERS", "Numeric"),
                ("OPEN", "Logical"),
                ("OPENED", "Date"),
            ]
        );
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn extract_path_resolves_memo_sidecar_next_to_the_dbf_file() {
        let (dbf_bytes, dbt_bytes) = dbf_with_memo_fixture(b"Sidecar-resolved memo text.");

        let dir = tempfile::tempdir().unwrap();
        let dbf_path = dir.path().join("report.dbf");
        std::fs::write(&dbf_path, &dbf_bytes).unwrap();
        std::fs::write(dir.path().join("report.dbt"), &dbt_bytes).unwrap();

        let extractor = DbfExtractor::new();
        let config = ExtractionConfig::default();
        let doc = extractor
            .extract_path(&dbf_path, "application/x-dbf", &config)
            .await
            .unwrap();

        // DBF rows are emitted as a table, so the memo text lands in the table's cells
        // (and its rendered markdown), not in an element's own `text`.
        let rendered: String = doc
            .tables
            .iter()
            .map(crate::table_to_markdown)
            .collect::<Vec<_>>()
            .join("");
        assert!(
            rendered.contains("Sidecar-resolved memo text."),
            "memo content from the .dbt sidecar must appear in the extracted document: {rendered:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn should_read_a_memo_file_only_when_it_resolves_into_the_dbf_directory() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let dbf_path = dir.path().join("report.dbf");
        let sidecar = dir.path().join("report.dbt");
        std::fs::write(&dbf_path, b"dbf").unwrap();
        std::fs::write(dir.path().join("stored.memo"), b"beside").unwrap();
        std::fs::write(other.path().join("stored.memo"), b"elsewhere").unwrap();
        let limits = SecurityLimits::default();

        std::os::unix::fs::symlink(other.path().join("stored.memo"), &sidecar).unwrap();
        assert_eq!(read_memo_sidecar(&dbf_path, &limits).unwrap(), None);

        std::fs::remove_file(&sidecar).unwrap();
        std::os::unix::fs::symlink(dir.path().join("stored.memo"), &sidecar).unwrap();
        assert_eq!(read_memo_sidecar(&dbf_path, &limits).unwrap(), Some(b"beside".to_vec()));
    }

    #[cfg(unix)]
    #[test]
    fn should_read_a_memo_file_beside_a_linked_dbf_file() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let dbf_path = dir.path().join("report.dbf");
        std::fs::write(other.path().join("stored.dbf"), b"dbf").unwrap();
        std::os::unix::fs::symlink(other.path().join("stored.dbf"), &dbf_path).unwrap();
        std::fs::write(dir.path().join("report.dbt"), b"beside").unwrap();

        assert_eq!(
            read_memo_sidecar(&dbf_path, &SecurityLimits::default()).unwrap(),
            Some(b"beside".to_vec())
        );
    }

    #[cfg(unix)]
    #[test]
    fn should_read_a_memo_file_in_the_directory_a_linked_dbf_file_resolves_into() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let dbf_path = dir.path().join("report.dbf");
        std::fs::write(other.path().join("stored.dbf"), b"dbf").unwrap();
        std::fs::write(other.path().join("stored.dbt"), b"beside-target").unwrap();
        std::os::unix::fs::symlink(other.path().join("stored.dbf"), &dbf_path).unwrap();
        std::os::unix::fs::symlink(other.path().join("stored.dbt"), dir.path().join("report.dbt")).unwrap();

        assert_eq!(
            read_memo_sidecar(&dbf_path, &SecurityLimits::default()).unwrap(),
            Some(b"beside-target".to_vec())
        );
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn a_changed_memo_sidecar_is_read_again_with_caching_on() {
        let dir = tempfile::tempdir().unwrap();
        let dbf_path = dir.path().join("report.dbf");
        let config = ExtractionConfig {
            use_cache: true,
            cache_namespace: Some(format!(
                "dbf-memo-{}",
                dir.path().file_name().unwrap().to_str().unwrap()
            )),
            ..Default::default()
        }
        .with_plugin_set(std::sync::Arc::new(crate::plugins::set::PluginSet::cached_for_test()));

        for memo in ["first memo text", "second memo text"] {
            let (dbf_bytes, dbt_bytes) = dbf_with_memo_fixture(memo.as_bytes());
            std::fs::write(&dbf_path, &dbf_bytes).unwrap();
            std::fs::write(dir.path().join("report.dbt"), &dbt_bytes).unwrap();

            let input = crate::core::config::ExtractInput::from_uri(dbf_path.to_string_lossy());
            let output = crate::extract(input, &config).await.unwrap();

            let cells = &output.results[0].tables[0].cells;
            assert_eq!(cells[1], [memo]);
        }
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn extract_path_without_sidecar_falls_back_to_memo_less_parsing() {
        let content = b"not a dbf file";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plain.dbf");
        std::fs::write(&path, content).unwrap();

        let extractor = DbfExtractor::new();
        let config = ExtractionConfig::default();
        let result = extractor.extract_path(&path, "application/x-dbf", &config).await;

        assert!(result.is_err(), "a non-DBF file must still fail to parse");
    }
}
