//! The footer: schema, row groups and column chunks.

use super::thrift::{Field, List, Reader};
use super::{malformed, unsupported};
use crate::Result;
use crate::security::SecurityBudget;

/// Omitted columns named in the warning. The rest are only counted.
const MAX_NAMED_OMISSIONS: usize = 5;
/// Characters of a column name shown in a message.
const MAX_SHOWN_NAME: usize = 64;
/// Widest precision Parquet writers use for a decimal (256 bits).
const MAX_DECIMAL_PRECISION: usize = 76;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Physical {
    Boolean,
    Int32,
    Int64,
    Int96,
    Float,
    Double,
    ByteArray,
    FixedLenByteArray(usize),
}

impl Physical {
    fn from_code(code: i32, type_length: Option<usize>) -> Result<Self> {
        Ok(match code {
            0 => Self::Boolean,
            1 => Self::Int32,
            2 => Self::Int64,
            3 => Self::Int96,
            4 => Self::Float,
            5 => Self::Double,
            6 => Self::ByteArray,
            7 => Self::FixedLenByteArray(
                type_length
                    .filter(|length| *length > 0)
                    .ok_or_else(|| malformed("a fixed-length column has no length"))?,
            ),
            _ => return Err(malformed(format!("unknown physical type {code}"))),
        })
    }

    /// The size of one value, or `None` for booleans and variable-length values.
    pub(super) fn width(self) -> Option<usize> {
        match self {
            Self::Boolean | Self::ByteArray => None,
            Self::Int32 | Self::Float => Some(4),
            Self::Int64 | Self::Double => Some(8),
            Self::Int96 => Some(12),
            Self::FixedLenByteArray(length) => Some(length),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TimeUnit {
    Millis,
    Micros,
    Nanos,
}

/// What the stored value means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Logical {
    None,
    Text,
    Binary,
    Unsigned,
    Decimal { scale: usize },
    Date,
    Time { unit: TimeUnit },
    Timestamp { unit: TimeUnit, utc: bool },
    Uuid,
    Float16,
    Interval,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Column<'a> {
    pub(super) name: &'a str,
    pub(super) physical: Physical,
    pub(super) logical: Logical,
    pub(super) optional: bool,
}

/// A column name for a message, cut short before it is escaped.
pub(super) fn quoted(name: &str) -> String {
    match name.char_indices().nth(MAX_SHOWN_NAME) {
        Some((end, _)) => format!("{:?}...", &name[..end]),
        None => format!("{name:?}"),
    }
}

/// The columns that are not extracted.
#[derive(Debug, Default)]
pub(super) struct Omitted<'a> {
    names: Vec<&'a str>,
    pub(super) count: usize,
}

impl<'a> Omitted<'a> {
    fn push(&mut self, name: &'a str) {
        if self.names.len() < MAX_NAMED_OMISSIONS {
            self.names.push(name);
        }
        self.count += 1;
    }

    pub(super) fn describe(&self) -> String {
        let names = self
            .names
            .iter()
            .map(|name| quoted(name))
            .collect::<Vec<_>>()
            .join(", ");
        match self.count - self.names.len() {
            0 => names,
            rest => format!("{names}, and {rest} more"),
        }
    }
}

#[derive(Debug)]
pub(super) struct FileMetadata<'a> {
    /// The extracted columns, in file order.
    pub(super) columns: Vec<Column<'a>>,
    pub(super) omitted_columns: Omitted<'a>,
    pub(super) row_count: usize,
    /// For each extracted column, the position of its chunk in a row group.
    leaves: Vec<usize>,
    leaf_count: usize,
    /// Where the chunks of every column start, extracted or not, in ascending order. A chunk takes at
    /// least five bytes of the footer, so this stays in proportion to the file.
    chunk_starts: Vec<usize>,
    /// Whether the writer leaves the header of a dictionary page out of the chunk size.
    omits_dictionary_header: bool,
    row_groups: Option<(Reader<'a>, List)>,
}

#[derive(Debug, Default)]
struct SchemaElement<'a> {
    physical: Option<i32>,
    type_length: Option<usize>,
    repetition: Option<i32>,
    name: &'a str,
    children: usize,
    converted: Option<i32>,
    scale: Option<i32>,
    precision: Option<i32>,
    logical: Option<Logical>,
}

#[derive(Debug, Default)]
struct Schema<'a> {
    columns: Vec<Column<'a>>,
    omitted: Omitted<'a>,
    leaves: Vec<usize>,
    leaf_count: usize,
}

impl<'a> FileMetadata<'a> {
    pub(super) fn parse(footer: &'a [u8], budget: &mut SecurityBudget) -> Result<Self> {
        let mut reader = Reader::new(footer);
        let mut schema = None;
        let mut row_count = None;
        let mut row_groups = None;
        let mut chunk_starts = Vec::new();
        let mut omits_dictionary_header = false;
        let mut last_id = 0;
        while let Some(field) = reader.field(&mut last_id, budget)? {
            match field.id {
                2 => schema = Some(parse_schema(&mut reader, field, budget)?),
                3 => row_count = Some(reader.size64(field)?),
                4 => {
                    // Row groups are read one at a time later. Only the chunk positions are kept.
                    let list = reader.struct_list(field)?;
                    row_groups = Some((reader, list));
                    for _ in 0..list.len {
                        scan_row_group(&mut reader, &mut chunk_starts, budget)?;
                    }
                }
                6 => omits_dictionary_header = is_parquet_mr_before_1_2_9(reader.string(field)?),
                _ => reader.skip(field, budget)?,
            }
        }
        chunk_starts.sort_unstable();
        let Schema {
            columns,
            omitted,
            leaves,
            leaf_count,
        } = schema.ok_or_else(|| malformed("the footer has no schema"))?;
        Ok(Self {
            columns,
            omitted_columns: omitted,
            row_count: row_count.ok_or_else(|| malformed("the footer has no row count"))?,
            leaves,
            leaf_count,
            chunk_starts,
            omits_dictionary_header,
            row_groups,
        })
    }

    pub(super) fn row_groups(&self) -> Result<RowGroups<'_, 'a>> {
        let (reader, list) = self
            .row_groups
            .ok_or_else(|| malformed("the footer has no row groups"))?;
        Ok(RowGroups {
            metadata: self,
            reader,
            remaining_groups: list.len,
            remaining_rows: self.row_count,
        })
    }
}

/// Adds the start of each column chunk of a row group in this file to `starts`.
fn scan_row_group(reader: &mut Reader<'_>, starts: &mut Vec<usize>, budget: &mut SecurityBudget) -> Result<()> {
    let mut last_id = 0;
    while let Some(field) = reader.field(&mut last_id, budget)? {
        if field.id == 1 {
            let list = reader.struct_list(field)?;
            for _ in 0..list.len {
                starts.extend(scan_column_chunk(reader, budget)?);
            }
        } else {
            reader.skip(field, budget)?;
        }
    }
    Ok(())
}

/// The start of a column chunk, or `None` when the footer does not give one in this file.
fn scan_column_chunk(reader: &mut Reader<'_>, budget: &mut SecurityBudget) -> Result<Option<usize>> {
    let mut in_other_file = false;
    let mut offsets = PageOffsets::default();
    let mut last_id = 0;
    while let Some(field) = reader.field(&mut last_id, budget)? {
        match field.id {
            1 => {
                in_other_file = true;
                reader.skip(field, budget)?;
            }
            3 => {
                reader.structure(field)?;
                let mut last_id = 0;
                while let Some(field) = reader.field(&mut last_id, budget)? {
                    if !offsets.read(field, reader)? {
                        reader.skip(field, budget)?;
                    }
                }
            }
            _ => reader.skip(field, budget)?,
        }
    }
    Ok(offsets.start().filter(|_| !in_other_file))
}

/// The offsets in the metadata of a column chunk.
#[derive(Default)]
struct PageOffsets {
    data: Option<usize>,
    dictionary: Option<usize>,
}

impl PageOffsets {
    /// Reads `field` if it is one of the offsets, and tells whether it was.
    fn read(&mut self, field: Field, reader: &mut Reader<'_>) -> Result<bool> {
        match field.id {
            9 => self.data = Some(reader.size64(field)?),
            11 => self.dictionary = Some(reader.size64(field)?),
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Where the first page starts.
    fn start(&self) -> Option<usize> {
        let data = self.data?;
        // Some writers store zero, or the data page offset, when there is no dictionary.
        Some(
            self.dictionary
                .filter(|start| (1..data).contains(start))
                .unwrap_or(data),
        )
    }
}

/// Whether the file has the wrong chunk sizes of PARQUET-816. The first versions did not write their
/// number.
fn is_parquet_mr_before_1_2_9(created_by: &str) -> bool {
    let Some(rest) = created_by.strip_prefix("parquet-mr") else {
        return false;
    };
    let Some(version) = rest.strip_prefix(" version ") else {
        return rest.is_empty();
    };
    let mut parts = version
        .split(|character: char| !character.is_ascii_digit())
        .map_while(|part| part.parse::<u32>().ok());
    let mut next = || parts.next();
    match (next(), next(), next()) {
        (Some(major), Some(minor), patch) => (major, minor, patch.unwrap_or(0)) < (1, 2, 9),
        _ => false,
    }
}

fn parse_schema<'a>(reader: &mut Reader<'a>, field: Field, budget: &mut SecurityBudget) -> Result<Schema<'a>> {
    let list = reader.struct_list(field)?;
    let mut remaining = list.len;
    let mut next = |reader: &mut Reader<'a>, budget: &mut SecurityBudget| {
        remaining = remaining
            .checked_sub(1)
            .ok_or_else(|| malformed("the schema tree is incomplete"))?;
        parse_schema_element(reader, budget)
    };

    let root = next(reader, budget)?;
    let mut schema = Schema::default();
    for _ in 0..root.children {
        let element = next(reader, budget)?;
        if element.children == 0 && element.repetition != Some(REPEATED) {
            // Bounds the column list by `max_table_cells`; the rows are charged once they are known.
            if schema.columns.len() >= budget.max_table_cells() {
                budget.add_cells(schema.columns.len() + 1)?;
            }
            schema.columns.push(element.column()?);
            schema.leaves.push(schema.leaf_count);
            schema.leaf_count += 1;
            continue;
        }
        schema.omitted.push(element.name);
        // Walk the rest of this subtree to count its leaves.
        let mut pending = element.children;
        if pending == 0 {
            schema.leaf_count += 1;
        }
        while pending > 0 {
            let child = next(reader, budget)?;
            if child.children == 0 {
                schema.leaf_count += 1;
            }
            pending = (pending - 1)
                .checked_add(child.children)
                .ok_or_else(|| malformed("the schema tree is too large"))?;
        }
    }
    if remaining > 0 {
        return Err(malformed("the schema has elements outside its tree"));
    }
    Ok(schema)
}

/// `FieldRepetitionType::OPTIONAL`.
const OPTIONAL: i32 = 1;
/// `FieldRepetitionType::REPEATED`.
const REPEATED: i32 = 2;

fn parse_schema_element<'a>(reader: &mut Reader<'a>, budget: &mut SecurityBudget) -> Result<SchemaElement<'a>> {
    let mut element = SchemaElement::default();
    let mut last_id = 0;
    while let Some(field) = reader.field(&mut last_id, budget)? {
        match field.id {
            1 => element.physical = Some(reader.i32(field)?),
            2 => element.type_length = Some(reader.size32(field)?),
            3 => element.repetition = Some(reader.i32(field)?),
            4 => element.name = reader.string(field)?,
            5 => element.children = reader.size32(field)?,
            6 => element.converted = Some(reader.i32(field)?),
            7 => element.scale = Some(reader.i32(field)?),
            8 => element.precision = Some(reader.i32(field)?),
            10 => {
                reader.structure(field)?;
                element.logical = parse_logical_type(reader, budget)?;
            }
            _ => reader.skip(field, budget)?,
        }
    }
    Ok(element)
}

/// Reads the `LogicalType` union. `None` when the type adds nothing to the physical one.
fn parse_logical_type(reader: &mut Reader<'_>, budget: &mut SecurityBudget) -> Result<Option<Logical>> {
    let mut logical = None;
    let mut last_id = 0;
    while let Some(field) = reader.field(&mut last_id, budget)? {
        logical = match field.id {
            5 | 7 | 8 | 10 => {
                reader.structure(field)?;
                parse_parameters(field.id, reader, budget)?
            }
            id => {
                reader.skip(field, budget)?;
                match id {
                    // STRING, ENUM and JSON.
                    1 | 4 | 12 => Some(Logical::Text),
                    6 => Some(Logical::Date),
                    // BSON, GEOMETRY and GEOGRAPHY.
                    13 | 17 | 18 => Some(Logical::Binary),
                    14 => Some(Logical::Uuid),
                    15 => Some(Logical::Float16),
                    _ => None,
                }
            }
        };
    }
    Ok(logical)
}

/// Reads the parameters of a DECIMAL (5), TIME (7), TIMESTAMP (8) or INTEGER (10) logical type.
fn parse_parameters(id: i16, reader: &mut Reader<'_>, budget: &mut SecurityBudget) -> Result<Option<Logical>> {
    let mut scale = 0;
    let mut precision = 0;
    let mut flag = false;
    let mut unit = None;
    let mut last_id = 0;
    while let Some(field) = reader.field(&mut last_id, budget)? {
        match (id, field.id) {
            (5, 1) => scale = reader.i32(field)?,
            (5, 2) => precision = reader.i32(field)?,
            (7 | 8, 1) | (10, 2) => flag = reader.bool(field)?,
            (7 | 8, 2) => {
                reader.structure(field)?;
                unit = parse_time_unit(reader, budget)?;
            }
            (10, 1) => {
                reader.i8(field)?;
            }
            _ => reader.skip(field, budget)?,
        }
    }
    let known_unit = || unit.ok_or_else(|| malformed("a time column has no known unit"));
    Ok(match id {
        5 => Some(decimal(scale, precision)?),
        7 => Some(Logical::Time { unit: known_unit()? }),
        8 => Some(Logical::Timestamp {
            unit: known_unit()?,
            utc: flag,
        }),
        // The flag is `isSigned`.
        _ => (!flag).then_some(Logical::Unsigned),
    })
}

fn parse_time_unit(reader: &mut Reader<'_>, budget: &mut SecurityBudget) -> Result<Option<TimeUnit>> {
    let mut unit = None;
    let mut last_id = 0;
    while let Some(field) = reader.field(&mut last_id, budget)? {
        reader.skip(field, budget)?;
        unit = match field.id {
            1 => Some(TimeUnit::Millis),
            2 => Some(TimeUnit::Micros),
            3 => Some(TimeUnit::Nanos),
            _ => None,
        };
    }
    Ok(unit)
}

fn decimal(scale: i32, precision: i32) -> Result<Logical> {
    let valid = usize::try_from(precision)
        .ok()
        .filter(|precision| (1..=MAX_DECIMAL_PRECISION).contains(precision))
        .zip(usize::try_from(scale).ok())
        .filter(|(precision, scale)| scale <= precision);
    match valid {
        Some((_, scale)) => Ok(Logical::Decimal { scale }),
        None => Err(unsupported(format!(
            "a decimal column has precision {precision} and scale {scale}"
        ))),
    }
}

impl<'a> SchemaElement<'a> {
    fn column(self) -> Result<Column<'a>> {
        let code = self
            .physical
            .ok_or_else(|| malformed(format!("column {} has no type", quoted(self.name))))?;
        let logical = match self.logical {
            Some(logical) => logical,
            None => self.converted_type()?,
        };
        Ok(Column {
            name: self.name,
            physical: Physical::from_code(code, self.type_length)?,
            logical,
            optional: self.repetition == Some(OPTIONAL),
        })
    }

    /// The meaning given by the older `ConvertedType` annotation.
    fn converted_type(&self) -> Result<Logical> {
        let timestamp = |unit| Logical::Timestamp { unit, utc: true };
        Ok(match self.converted {
            // UTF8, ENUM and JSON.
            Some(0 | 4 | 19) => Logical::Text,
            Some(5) => decimal(self.scale.unwrap_or(0), self.precision.unwrap_or(0))?,
            Some(6) => Logical::Date,
            Some(7) => Logical::Time { unit: TimeUnit::Millis },
            Some(8) => Logical::Time { unit: TimeUnit::Micros },
            Some(9) => timestamp(TimeUnit::Millis),
            Some(10) => timestamp(TimeUnit::Micros),
            Some(11..=14) => Logical::Unsigned,
            Some(20) => Logical::Binary,
            Some(21) => Logical::Interval,
            _ => Logical::None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Codec {
    Uncompressed,
    Snappy,
    Gzip,
    Zstd,
}

impl Codec {
    fn from_code(code: i32) -> Result<Self> {
        let name = match code {
            0 => return Ok(Self::Uncompressed),
            1 => return Ok(Self::Snappy),
            2 => return Ok(Self::Gzip),
            6 => return Ok(Self::Zstd),
            3 => "LZO",
            4 => "Brotli",
            5 => "LZ4",
            7 => "LZ4_RAW",
            _ => return Err(malformed(format!("unknown compression codec {code}"))),
        };
        Err(unsupported(format!(
            "{name} compression is not supported; rewrite the file with Snappy, gzip, Zstandard or no compression"
        )))
    }
}

/// Where the pages of one column of one row group are, as the footer declares it.
#[derive(Clone, Copy, Debug)]
pub(super) struct ColumnChunk {
    pub(super) codec: Codec,
    pub(super) start: usize,
    /// The bytes of all pages with their headers.
    pub(super) size: usize,
    /// Whether `size` lacks the header of a leading dictionary page.
    pub(super) omits_dictionary_header: bool,
    /// Where the next chunk in the file starts, whichever column it belongs to.
    pub(super) next_start: Option<usize>,
}

#[derive(Debug)]
pub(super) struct RowGroup {
    pub(super) row_count: usize,
    /// One chunk for each extracted column.
    pub(super) chunks: Vec<ColumnChunk>,
}

/// Reads the row groups one at a time.
pub(super) struct RowGroups<'m, 'a> {
    metadata: &'m FileMetadata<'a>,
    reader: Reader<'a>,
    remaining_groups: usize,
    remaining_rows: usize,
}

impl RowGroups<'_, '_> {
    pub(super) fn next_group(
        &mut self,
        columns: &[Column<'_>],
        budget: &mut SecurityBudget,
    ) -> Result<Option<RowGroup>> {
        let Some(remaining) = self.remaining_groups.checked_sub(1) else {
            return Ok(None);
        };
        self.remaining_groups = remaining;
        let mut row_count = None;
        let mut chunks = Vec::new();
        let mut last_id = 0;
        while let Some(field) = self.reader.field(&mut last_id, budget)? {
            match field.id {
                1 => chunks = self.column_chunks(field, columns, budget)?,
                3 => row_count = Some(self.reader.size64(field)?),
                _ => self.reader.skip(field, budget)?,
            }
        }
        let row_count = row_count.ok_or_else(|| malformed("a row group has no row count"))?;
        self.remaining_rows = self
            .remaining_rows
            .checked_sub(row_count)
            .ok_or_else(|| malformed("the row groups hold more rows than the footer declares"))?;
        if row_count > 0 && chunks.len() != columns.len() {
            return Err(malformed("a row group has no column chunks"));
        }
        Ok(Some(RowGroup { row_count, chunks }))
    }

    fn column_chunks(
        &mut self,
        field: Field,
        columns: &[Column<'_>],
        budget: &mut SecurityBudget,
    ) -> Result<Vec<ColumnChunk>> {
        let list = self.reader.struct_list(field)?;
        if list.len != self.metadata.leaf_count {
            return Err(malformed("a row group does not have one chunk for each column"));
        }
        let mut chunks = Vec::with_capacity(columns.len());
        for index in 0..list.len {
            if self.metadata.leaves.get(chunks.len()) == Some(&index) {
                let name = columns[chunks.len()].name;
                let mut chunk = parse_column_chunk(&mut self.reader, name, budget)?;
                let starts = &self.metadata.chunk_starts;
                let next = starts.partition_point(|start| *start <= chunk.start);
                chunk.next_start = starts.get(next).copied();
                chunk.omits_dictionary_header = self.metadata.omits_dictionary_header;
                chunks.push(chunk);
            } else {
                self.reader.skip_struct(budget)?;
            }
        }
        Ok(chunks)
    }
}

fn parse_column_chunk(reader: &mut Reader<'_>, name: &str, budget: &mut SecurityBudget) -> Result<ColumnChunk> {
    let mut chunk = None;
    let mut last_id = 0;
    while let Some(field) = reader.field(&mut last_id, budget)? {
        match field.id {
            1 => {
                return Err(unsupported(format!(
                    "column {} is stored in another file",
                    quoted(name)
                )));
            }
            3 => {
                reader.structure(field)?;
                chunk = Some(parse_column_metadata(reader, budget)?);
            }
            8 | 9 => return Err(unsupported(format!("column {} is encrypted", quoted(name)))),
            _ => reader.skip(field, budget)?,
        }
    }
    chunk.ok_or_else(|| malformed(format!("column {} has no metadata", quoted(name))))
}

fn parse_column_metadata(reader: &mut Reader<'_>, budget: &mut SecurityBudget) -> Result<ColumnChunk> {
    let mut codec = None;
    let mut size = None;
    let mut offsets = PageOffsets::default();
    let mut last_id = 0;
    while let Some(field) = reader.field(&mut last_id, budget)? {
        match field.id {
            4 => codec = Some(Codec::from_code(reader.i32(field)?)?),
            7 => size = Some(reader.size64(field)?),
            _ => {
                if !offsets.read(field, reader)? {
                    reader.skip(field, budget)?;
                }
            }
        }
    }
    Ok(ColumnChunk {
        codec: codec.ok_or_else(|| malformed("a column chunk has no compression codec"))?,
        start: offsets
            .start()
            .ok_or_else(|| malformed("a column chunk has no data page offset"))?,
        size: size.ok_or_else(|| malformed("a column chunk has no size"))?,
        omits_dictionary_header: false,
        next_start: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_column_names_are_cut_in_messages() {
        let mut omitted = Omitted::default();
        let name = "\u{7f}".repeat(100_000);
        omitted.push("tags");
        omitted.push(&name);
        let expected = format!("\"tags\", \"{}\"...", "\\u{7f}".repeat(MAX_SHOWN_NAME));
        assert_eq!(omitted.describe(), expected);
        assert_eq!(
            quoted(&"\u{fc}".repeat(MAX_SHOWN_NAME)),
            format!("{:?}", "\u{fc}".repeat(MAX_SHOWN_NAME))
        );
    }

    #[test]
    fn only_parquet_mr_before_1_2_9_has_short_chunk_sizes() {
        for writer in [
            "parquet-mr",
            "parquet-mr version 1.2.8",
            "parquet-mr version 1.2.8 (build abc)",
            "parquet-mr version 1.0-SNAPSHOT",
        ] {
            assert!(is_parquet_mr_before_1_2_9(writer), "{writer}");
        }
        for writer in [
            "",
            "parquet-mr version 1.2.9",
            "parquet-mr version 1.13.1 (build abc)",
            "parquet-mr version x",
            "parquet-mrs",
            "parquet-cpp version 1.2.8",
        ] {
            assert!(!is_parquet_mr_before_1_2_9(writer), "{writer}");
        }
    }
}
