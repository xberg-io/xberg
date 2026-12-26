/// HWP record, file-header, and body-text parsers.
///
/// Consolidated from hwpers parser/record.rs, parser/header.rs, and
/// parser/body_text.rs.
use super::equation;
use super::error::{HwpError, Result};
use super::model::{
    CharShape, EQUATION_PLACEHOLDER, HwpTable, ParaText, Paragraph, Section, fill_next_equation_placeholder,
};
use super::reader::{StreamReader, decompress_stream};
use ahash::AHashSet;

// ---------------------------------------------------------------------------

const HWP_SIGNATURE: &[u8] = b"HWP Document File";

/// The 256-byte file header at the start of every HWP 5.0 document.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone)]
pub struct FileHeader {
    /// Flags word from bytes 36–39 (little-endian u32): bit 0 = compressed, bit 1 = encrypted.
    pub flags: u32,
}

impl FileHeader {
    pub(crate) fn parse(data: Vec<u8>) -> Result<Self> {
        if data.len() < 256 {
            return Err(HwpError::InvalidFormat(
                "FileHeader must be at least 256 bytes".to_string(),
            ));
        }

        if &data[..17] != HWP_SIGNATURE {
            return Err(HwpError::InvalidFormat("Invalid HWP signature".to_string()));
        }

        let flags = u32::from_le_bytes([data[36], data[37], data[38], data[39]]);

        Ok(Self { flags })
    }

    /// Whether section streams are zlib/deflate-compressed.
    pub(crate) fn is_compressed(&self) -> bool {
        (self.flags & 0x01) != 0
    }

    /// Whether the document is password-encrypted.
    pub(crate) fn is_encrypted(&self) -> bool {
        (self.flags & 0x02) != 0
    }
}

/// A single HWP binary record decoded from a stream.
///
/// Each record starts with a 32-bit packed header containing the tag ID,
/// nesting level, and payload size; followed by the raw payload bytes.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug)]
pub struct Record {
    /// Tag identifier (10-bit value from the packed record header).
    pub tag_id: u16,
    /// Nesting level (10-bit value from the packed record header). Body-text records
    /// nested inside a control (table cells, embedded objects) carry a level higher
    /// than their containing paragraph; used to find where a table/cell ends (#105).
    pub level: u16,
    /// Raw payload bytes for this record.
    pub data: Vec<u8>,
}

impl Record {
    pub(crate) fn parse(reader: &mut StreamReader) -> Result<Self> {
        if reader.remaining() < 4 {
            return Err(HwpError::ParseError("Not enough data for record header".to_string()));
        }

        let header = reader.read_u32()?;
        let tag_id = (header & 0x3FF) as u16;
        let level = ((header >> 10) & 0x3FF) as u16;
        let mut size = header >> 20;

        if size == 0xFFF {
            size = reader.read_u32()?;
        }

        let data_size = size as usize;
        if data_size > reader.remaining() {
            return Err(HwpError::ParseError(format!(
                "Record size {data_size} exceeds remaining data {}",
                reader.remaining()
            )));
        }

        let data = reader.read_bytes(data_size)?;
        Ok(Self { tag_id, level, data })
    }

    /// Return a fresh `StreamReader` over this record's data bytes.
    pub(crate) fn data_reader(&self) -> StreamReader {
        StreamReader::new(self.data.clone())
    }
}

/// HWPTAG_BEGIN as defined by the HWP 5.x specification.
const HWPTAG_BEGIN: u16 = 0x010;

/// HWP 5.x body-text record tag: paragraph header (HWPTAG_BEGIN + 50 = 0x42).
///
/// Confirmed against a genuine HWP 5.0 document (`test_documents/hwp/styled_document.hwp`):
/// level-0 records at this tag ID carry a fixed 24-byte payload matching the spec's
/// paragraph-header layout, and are followed by tag `0x43` records holding readable
/// UTF-16LE paragraph text — cross-checked against the independently published `unhwp`
/// crate's `TagId::ParaHeader = 66`. The previous value here (`HWPTAG_BEGIN + 64` =
/// `0x50`) never matched any record in that document, so every paragraph's text was
/// silently dropped rather than truncated (#236) — worse than truncation, since no
/// warning could even fire for a loop that "succeeded" by finding nothing to do.
const TAG_PARA_HEADER: u16 = HWPTAG_BEGIN + 50;
/// HWP 5.x body-text record tag: paragraph text, UTF-16LE (HWPTAG_BEGIN + 51 = 0x43).
///
/// See [`TAG_PARA_HEADER`] for how this value was verified. Note this also matches the
/// tag number already named in `ParaText::from_record`'s doc comment ("tag 0x43"),
/// which was inconsistent with the old `0x51` constant used here — independent
/// evidence the intended value was always `0x43`.
const TAG_PARA_TEXT: u16 = HWPTAG_BEGIN + 51;
/// HWP 5.x body-text record tag: list header, marks the start of a table cell's
/// content list (HWPTAG_BEGIN + 56 = 0x48).
const TAG_LIST_HEADER: u16 = HWPTAG_BEGIN + 56;
/// HWP 5.x body-text record tag: table properties (HWPTAG_BEGIN + 61 = 0x4D).
const TAG_TABLE: u16 = HWPTAG_BEGIN + 61;
/// HWP 5.x body-text record tag: equation-editor script (HWPTAG_BEGIN + 72 = 0x58).
const TAG_EQEDIT: u16 = HWPTAG_BEGIN + 72;

/// Maximum row or column count accepted for a single table dimension.
///
/// Real HWP tables (financial reports, schedules, tables of contents) run to at most a
/// few hundred rows or columns; 1,000 gives generous headroom over anything actually
/// authored while still rejecting values anywhere near the field's `u16::MAX` range
/// (65,535), which no legitimate document needs and which alone already makes the grid
/// allocation in [`parse_table_at`] unbounded.
const MAX_TABLE_DIMENSION: usize = 1_000;

/// Deepest table nesting read as tables of their own. A table nested deeper than this
/// keeps its text in the cell that holds it, so a crafted chain of nested controls
/// cannot recurse without bound.
const MAX_NESTED_TABLE_DEPTH: usize = 8;

/// How a table is read: a top-level table keeps whatever cells it can place, while a
/// nested table is read as a table only if every cell and every line of its text finds a
/// place; otherwise it stays text in the cell that holds it, as before nested tables were
/// read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TablePlacement {
    BestEffort,
    Complete,
}

/// HWP 5.x body-text record tag: the paragraph's character-shape runs (HWPTAG_BEGIN + 52 = 0x44), each a
/// `u32` start position in the UTF-16 code units of the `PARA_TEXT` record and a `u32` character shape ID.
const TAG_PARA_CHAR_SHAPE: u16 = HWPTAG_BEGIN + 52;

/// `HWPTAG_CHAR_SHAPE` in the DocInfo stream: one record for each character shape, in ID order.
const TAG_CHAR_SHAPE_INFO: u16 = HWPTAG_BEGIN + 5;
/// Offset of the attribute word in a `HWPTAG_CHAR_SHAPE` record: it follows seven per-language face IDs
/// (`u16`), ratios, spacings, relative sizes and positions (one byte each) and the base size (`i32`).
const CHAR_SHAPE_ATTRIBUTES_OFFSET: usize = 46;
/// `HWPTAG_BIN_DATA` in the DocInfo stream: one record for each BinData item.
pub(crate) const TAG_BIN_DATA: u16 = HWPTAG_BEGIN + 2;

/// The BinData ID in a stream name such as `BIN000A.png`, which is the ID in hexadecimal.
pub(crate) fn bin_data_id(stream_name: &str) -> Option<u16> {
    let digits = stream_name.strip_prefix("BIN")?;
    let digits = digits.split_once('.').map_or(digits, |(digits, _)| digits);
    u16::from_str_radix(digits, 16).ok()
}

/// What extraction reads from the DocInfo stream.
pub(crate) struct DocInfo {
    /// The character shapes, indexed by shape ID.
    pub(crate) char_shapes: Vec<CharShape>,
    /// The compression setting of each embedded or storage BinData item that states one, by BinData ID:
    /// `true` for compressed, `false` for stored. An item that follows the document's default (bits 4-5
    /// of its properties are 0) is left out.
    pub(crate) bin_data_compression: std::collections::HashMap<u16, bool>,
}

/// Reads the records of an (already inflated) DocInfo stream, up to the first one that cannot be decoded.
pub(crate) fn parse_doc_info(data: Vec<u8>) -> DocInfo {
    let mut reader = StreamReader::new(data);
    let mut doc_info = DocInfo {
        char_shapes: Vec::new(),
        bin_data_compression: std::collections::HashMap::new(),
    };

    while reader.remaining() >= 4 {
        let Ok(record) = Record::parse(&mut reader) else {
            break;
        };
        match record.tag_id {
            // A record too short to hold the attributes still takes its ID, so later shapes keep theirs.
            TAG_CHAR_SHAPE_INFO => doc_info.char_shapes.push(parse_char_shape(&record.data)),
            TAG_BIN_DATA if record.data.len() >= 4 => {
                let properties = u16::from_le_bytes([record.data[0], record.data[1]]);
                // Type 1 (EMBEDDING) and 2 (STORAGE) carry a BinData ID; type 0 (LINK) has no stream.
                if !matches!(properties & 0x000F, 1 | 2) {
                    continue;
                }
                let id = u16::from_le_bytes([record.data[2], record.data[3]]);
                match (properties >> 4) & 0x3 {
                    1 => doc_info.bin_data_compression.insert(id, true),
                    2 => doc_info.bin_data_compression.insert(id, false),
                    _ => None,
                };
            }
            _ => {}
        }
    }

    doc_info
}

/// Attribute bit 0 is italic, bit 1 bold, bits 2-3 the underline kind (1 below the text, 3 above it).
fn parse_char_shape(data: &[u8]) -> CharShape {
    let Some(&[a, b, c, d]) = data.get(CHAR_SHAPE_ATTRIBUTES_OFFSET..CHAR_SHAPE_ATTRIBUTES_OFFSET + 4) else {
        return CharShape::default();
    };
    let attributes = u32::from_le_bytes([a, b, c, d]);
    CharShape {
        italic: (attributes & 0x01) != 0,
        bold: (attributes & 0x02) != 0,
        underline: matches!((attributes >> 2) & 0x3, 1 | 3),
    }
}

/// Decodes the script from a `HWPTAG_EQEDIT` record.
///
/// Record layout (cross-checked against the independently published `unhwp` crate,
/// which cites the HWP 5.0 spec, pyhwp, and hwp-rs for the same layout): a `u32`
/// property field, then a `u16` character count, then that many UTF-16LE code units
/// holding the equation script. Trailing fields (font, baseline, color, version) are
/// not needed for text extraction.
fn parse_eqedit_script(data: &[u8]) -> Option<String> {
    if data.len() < 6 {
        return None;
    }
    let char_count = u16::from_le_bytes([data[4], data[5]]) as usize;
    let script_bytes = data.get(6..6 + char_count * 2)?;
    let units: Vec<u16> = script_bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    Some(String::from_utf16_lossy(&units).trim().to_string())
}

/// Parse a raw (possibly compressed) BodyText/SectionN stream.
///
/// Returns the list of sections found (always exactly one — a single flat record
/// stream never contains more than one `Section`, matching the pre-existing
/// behavior). Any record the byte stream fails to decode stops parsing and appends a
/// human-readable entry to `warnings` naming how much was abandoned, rather than
/// failing silently (#236).
///
/// A compressed section may inflate to at most `section_limit` bytes and at most
/// `*decompressed_budget` (the bytes still allowed across all sections); the budget is
/// reduced by what this section inflated to. `cell_budget` is the table cells still allowed
/// across all sections; a table that does not fit is skipped with a warning.
pub(crate) fn parse_body_text(
    data: Vec<u8>,
    is_compressed: bool,
    stream_name: &str,
    warnings: &mut Vec<String>,
    section_limit: usize,
    decompressed_budget: &mut usize,
    cell_budget: &mut usize,
) -> Result<Vec<Section>> {
    let data = if is_compressed {
        let out = decompress_stream(&data, section_limit.min(*decompressed_budget))?;
        *decompressed_budget -= out.len();
        out
    } else {
        data
    };

    let mut reader = StreamReader::new(data);
    let mut records: Vec<Record> = Vec::new();
    loop {
        if reader.remaining() < 4 {
            break;
        }
        match Record::parse(&mut reader) {
            Ok(record) => records.push(record),
            Err(e) => {
                warnings.push(format!(
                    "HWP body-text parsing in '{stream_name}' stopped after {} record(s); \
                     {} remaining byte(s) were not parsed and their content is missing: {e}",
                    records.len(),
                    reader.remaining()
                ));
                break;
            }
        }
    }

    let (paragraphs, tables) = parse_records_into_paragraphs_and_tables(&records, warnings, stream_name, cell_budget);

    Ok(vec![Section { paragraphs, tables }])
}

/// Walks a flat, already-collected record list, building paragraphs and (via
/// [`TAG_TABLE`]) tables. Equation scripts (`TAG_EQEDIT`) fill the placeholder left by
/// [`ParaText::from_record`] in the most recently decoded paragraph text.
fn parse_records_into_paragraphs_and_tables(
    records: &[Record],
    warnings: &mut Vec<String>,
    stream_name: &str,
    cell_budget: &mut usize,
) -> (Vec<Paragraph>, Vec<HwpTable>) {
    let mut paragraphs: Vec<Paragraph> = Vec::new();
    let mut tables: Vec<HwpTable> = Vec::new();
    let mut current_paragraph: Option<Paragraph> = None;
    // The open paragraph's `PARA_TEXT` record, against which its character-shape positions are counted.
    let mut current_text_record: Option<&Record> = None;

    let mut idx = 0;
    while idx < records.len() {
        let record = &records[idx];

        match record.tag_id {
            TAG_PARA_HEADER => {
                if let Some(para) = current_paragraph.take() {
                    paragraphs.push(para);
                }
                current_paragraph = Some(Paragraph::default());
                current_text_record = None;
            }
            TAG_PARA_TEXT => {
                if let Some(ref mut para) = current_paragraph
                    && let Ok(text) = ParaText::from_record(record)
                {
                    para.text = Some(text);
                    current_text_record = Some(record);
                }
            }
            TAG_PARA_CHAR_SHAPE => {
                if let (Some(para), Some(text_record)) = (current_paragraph.as_mut(), current_text_record) {
                    para.char_shape_runs = parse_char_shape_runs(record, text_record);
                }
            }
            TAG_EQEDIT => apply_eqedit_record(record, &mut current_paragraph, warnings, stream_name),
            TAG_TABLE => {
                let table_level = record.level;
                let table_end = find_block_end(records, idx, table_level);
                let mut nested = Vec::new();
                if let Some(mut table) = parse_table_at(
                    &records[idx..table_end],
                    0,
                    &mut nested,
                    cell_budget,
                    TablePlacement::BestEffort,
                ) {
                    // The open paragraph anchors the table, so the table follows it.
                    let paragraphs_before = paragraphs.len() + usize::from(current_paragraph.is_some());
                    table.paragraphs_before = paragraphs_before;
                    // A table nested in a cell sits where the table that holds it sits.
                    for inner in &mut nested {
                        inner.paragraphs_before = paragraphs_before;
                    }
                    tables.push(table);
                } else if let Some((rows, cols)) = table_dimensions(record) {
                    warnings.push(format!(
                        "HWP table of {rows} rows and {cols} columns in '{stream_name}' exceeds the table size \
                         limits and was skipped"
                    ));
                }
                // A table nested in a cell is read right after the table that holds it.
                tables.append(&mut nested);
                idx = table_end;
                continue;
            }
            _ => {}
        }

        idx += 1;
    }

    if let Some(para) = current_paragraph {
        paragraphs.push(para);
    }
    paragraphs.iter_mut().for_each(drop_unfilled_equation_slots);

    (paragraphs, tables)
}

/// Reads a `PARA_CHAR_SHAPE` record as (byte offset in the decoded paragraph text, character shape ID)
/// runs. `text_record` is the paragraph's `PARA_TEXT` record.
fn parse_char_shape_runs(record: &Record, text_record: &Record) -> Vec<(u32, u16)> {
    let mut runs: Vec<(u32, u16)> = record
        .data
        .as_chunks::<8>()
        .0
        .iter()
        .map(|&[p0, p1, p2, p3, s0, s1, s2, s3]| {
            let shape_id = u32::from_le_bytes([s0, s1, s2, s3]);
            // An ID past the table's range names no shape; the run still ends the one before it.
            let shape_id = u16::try_from(shape_id).unwrap_or(u16::MAX);
            (u32::from_le_bytes([p0, p1, p2, p3]), shape_id)
        })
        .collect();
    runs.sort_by_key(|run| run.0);
    match ParaText::map_to_byte_offsets(text_record, &mut runs) {
        Ok(()) => runs,
        Err(_) => Vec::new(),
    }
}

/// Decodes a `TAG_EQEDIT` record's equation script and places its LaTeX rendering into the
/// current paragraph, or starts a new orphan paragraph for it if none is open (#99).
fn apply_eqedit_record(
    record: &Record,
    current_paragraph: &mut Option<Paragraph>,
    warnings: &mut Vec<String>,
    stream_name: &str,
) {
    let Some(script) = parse_eqedit_script(&record.data) else {
        return;
    };
    let latex = equation::to_latex(&script);
    let replacement = format!("${latex}$");

    match current_paragraph {
        Some(para) => {
            // Common case: fill the placeholder the inline "eqed" control
            // reserved in this paragraph's own text. Computed before the
            // branch because a pattern guard cannot borrow mutably.
            para.equations.push(latex.clone());
            let filled_at = para
                .text
                .as_mut()
                .and_then(|text| fill_next_equation_placeholder(&mut text.content, &replacement));
            if let Some(position) = filled_at {
                // Runs that start after the placeholder move with the text that follows it.
                for (start, _) in &mut para.char_shape_runs {
                    if *start as usize > position {
                        *start = (*start as usize - EQUATION_PLACEHOLDER.len_utf8() + replacement.len()) as u32;
                    }
                }
            } else {
                let existing = para.text.take().map(|t| t.content).unwrap_or_default();
                warnings.push(format!(
                    "HWP equation in '{stream_name}' had no reserved inline slot; \
                     its LaTeX rendering was appended to the paragraph instead of placed inline"
                ));
                para.text = Some(super::model::ParaText {
                    content: format!("{existing}{replacement}"),
                });
            }
        }
        // Orphan EqEdit with no open paragraph to anchor to — start one
        // rather than dropping the equation (#99).
        None => {
            *current_paragraph = Some(Paragraph {
                text: Some(super::model::ParaText { content: replacement }),
                equations: vec![latex],
                ..Paragraph::default()
            });
        }
    }
}

/// Removes the slots no `TAG_EQEDIT` record filled, so no placeholder character reaches the text.
fn drop_unfilled_equation_slots(para: &mut Paragraph) {
    let Some(text) = para.text.as_mut() else {
        return;
    };
    while let Some(position) = fill_next_equation_placeholder(&mut text.content, "") {
        for (start, _) in &mut para.char_shape_runs {
            if *start as usize > position {
                *start -= EQUATION_PLACEHOLDER.len_utf8() as u32;
            }
        }
    }
}

/// Finds the end (exclusive) of the block starting at `records[start_idx]`: the index
/// of the first later record whose level drops below `base_level`, or `records.len()`
/// if none does.
fn find_block_end(records: &[Record], start_idx: usize, base_level: u16) -> usize {
    for (i, record) in records.iter().enumerate().skip(start_idx + 1) {
        if record.level < base_level {
            return i;
        }
    }
    records.len()
}

/// Finds the end (exclusive) of a table cell: the next `TAG_LIST_HEADER` at the same
/// level (the next cell), or a record whose level drops below the cell's level (end of
/// table).
fn find_cell_end(records: &[Record], start_idx: usize, cell_level: u16) -> usize {
    for (i, record) in records.iter().enumerate().skip(start_idx + 1) {
        if record.level < cell_level {
            return i;
        }
        if record.level == cell_level && record.tag_id == TAG_LIST_HEADER {
            return i;
        }
    }
    records.len()
}

/// The row and column counts a `TAG_TABLE` record declares; `None` when it declares no grid.
fn table_dimensions(record: &Record) -> Option<(usize, usize)> {
    let data = record.data.get(..8)?;
    let row_count = u16::from_le_bytes([data[4], data[5]]) as usize;
    let col_count = u16::from_le_bytes([data[6], data[7]]) as usize;
    (row_count > 0 && col_count > 0).then_some((row_count, col_count))
}

/// Parses a `TAG_TABLE` record and its nested `TAG_LIST_HEADER` cells (`records[0]`
/// must be the `TAG_TABLE` record itself, as produced by [`find_block_end`]).
///
/// Table record layout (cross-checked against `unhwp`, itself cross-checked against
/// pyhwp): offset 0-3 ctrl-id (`"tbl "`), offset 4-5 row count (`u16`), offset 6-7
/// column count (`u16`). Cell (`TAG_LIST_HEADER`) layout: offset 8-9 column index,
/// offset 10-11 row index, offset 12-13 column span, offset 14-15 row span (all
/// `u16`).
///
/// Tables nested in its cells, at most [`MAX_NESTED_TABLE_DEPTH`] deep, are appended to
/// `nested` depth first, in the order they are read, and their text stays out of the
/// cell that holds them. Each table's grid is debited from `cell_budget`, which a
/// top-level table shares with every table nested in it, so nesting cannot multiply the
/// per-table bound. With [`TablePlacement::Complete`] the table is refused (`None`) when
/// a cell header is short, a cell is addressed outside the grid or twice, or text sits
/// outside every cell, so the caller can keep that text in the holding cell instead. A
/// refused table gets its own cells back; the grid is allocated only once it is accepted.
fn parse_table_at(
    records: &[Record],
    depth: usize,
    nested: &mut Vec<HwpTable>,
    cell_budget: &mut usize,
    placement: TablePlacement,
) -> Option<HwpTable> {
    let table_record = records.first()?;
    if table_record.tag_id != TAG_TABLE {
        return None;
    }
    let (row_count, col_count) = table_dimensions(table_record)?;
    if row_count > MAX_TABLE_DIMENSION || col_count > MAX_TABLE_DIMENSION {
        // `row_count` and `col_count` are two independent u16 fields straight from the
        // file (up to 65,535 each), and the grid below allocates row_count * col_count
        // `String`s. Left unchecked, a crafted `tbl ` record with both fields near
        // u16::MAX (65,535 x 65,535 = ~4.29 billion cells, ~103 GB) forces an
        // allocation abort that kills the process — not a recoverable `Result::Err`.
        // A per-dimension cap alone is not sufficient (two values each just under
        // MAX_TABLE_DIMENSION could still multiply past any sane budget), so the
        // cell budget below applies too. Skip only this table and keep parsing the rest of the
        // section/document, matching the `row_count == 0 || col_count == 0` guard
        // above and this crate's preserve-partial-results-on-failure rule: the
        // caller (`parse_body_text`, at the `TAG_TABLE` match arm) treats `None` as
        // "no table here" and continues from `table_end`, not as a fatal error.
        return None;
    }
    let cells = row_count * col_count;
    if cells > *cell_budget {
        return None;
    }
    *cell_budget -= cells;

    // Tables nested in this one join `nested` only once this table is accepted.
    let mut found = Vec::new();
    let Some(texts) = read_table_cells(
        records,
        (row_count, col_count),
        depth,
        &mut found,
        cell_budget,
        placement,
    ) else {
        *cell_budget += cells;
        return None;
    };
    let mut grid: Vec<Vec<String>> = vec![vec![String::new(); col_count]; row_count];
    let mut equations = Vec::new();
    for mut cell in texts {
        equations.append(&mut cell.equations);
        grid[cell.row][cell.col] = cell.text;
    }

    nested.append(&mut found);
    Some(HwpTable {
        rows: grid,
        paragraphs_before: 0,
        equations,
    })
}

/// Every cell of the table at `records[0]` that falls inside its
/// `(rows, columns)` grid, in record order; `None` when [`parse_table_at`] refuses the table.
fn read_table_cells(
    records: &[Record],
    (row_count, col_count): (usize, usize),
    depth: usize,
    found: &mut Vec<HwpTable>,
    cell_budget: &mut usize,
    placement: TablePlacement,
) -> Option<Vec<CellText>> {
    let complete = placement == TablePlacement::Complete;
    let mut texts = Vec::new();
    let mut placed = AHashSet::new();

    let mut i = 1;
    while i < records.len() {
        let record = &records[i];
        if record.tag_id == TAG_LIST_HEADER {
            let cell_level = record.level;
            let cell_end = find_cell_end(records, i, cell_level);
            match parse_cell_at(&records[i..cell_end], depth, found, cell_budget) {
                // Text before the cell's first paragraph header has no paragraph to join;
                // the cell keeps it only as text in the cell that holds this table.
                Some(cell) if complete && cell.unplaced_text => return None,
                Some(cell) if cell.row < row_count && cell.col < col_count => {
                    if complete && !placed.insert((cell.row, cell.col)) {
                        return None;
                    }
                    texts.push(cell);
                }
                _ if complete => return None,
                _ => {}
            }
            i = cell_end;
        } else {
            if complete && record.tag_id == TAG_PARA_TEXT {
                return None;
            }
            i += 1;
        }
    }

    Some(texts)
}

/// Parses one table cell (`records[0]` must be its `TAG_LIST_HEADER`), returning its
/// address, text and equations. A table nested in the cell goes to `nested` (see
/// [`parse_table_at`]) instead of into the cell's text.
fn parse_cell_at(
    records: &[Record],
    depth: usize,
    nested: &mut Vec<HwpTable>,
    cell_budget: &mut usize,
) -> Option<CellText> {
    let list_header = records.first()?;
    if list_header.data.len() < 16 {
        return None;
    }
    let col = u16::from_le_bytes([list_header.data[8], list_header.data[9]]) as usize;
    let row = u16::from_le_bytes([list_header.data[10], list_header.data[11]]) as usize;

    let mut lines: Vec<String> = Vec::new();
    let mut equations: Vec<String> = Vec::new();
    let mut current: Option<Paragraph> = None;
    let mut unplaced_text = false;
    let mut text_only_until = 0;
    let mut i = 1;
    while i < records.len() {
        let record = &records[i];
        if record.tag_id == TAG_TABLE && depth < MAX_NESTED_TABLE_DEPTH && i >= text_only_until {
            let table_end = find_block_end(records, i, record.level);
            let mut deeper = Vec::new();
            if let Some(table) = parse_table_at(
                &records[i..table_end],
                depth + 1,
                &mut deeper,
                cell_budget,
                TablePlacement::Complete,
            ) {
                nested.push(table);
                nested.append(&mut deeper);
                i = table_end;
                continue;
            }
            // A nested table that cannot be read, or not read whole, keeps its text in this
            // cell, as before, and so does everything under it: tables inside it are not
            // extracted, and its records are walked once instead of searched again for
            // every table among them.
            text_only_until = table_end;
        }
        i += 1;
        match record.tag_id {
            TAG_PARA_HEADER => {
                if let Some(para) = current.take() {
                    push_cell_line(&mut lines, &mut equations, para);
                }
                current = Some(Paragraph::default());
            }
            TAG_PARA_TEXT => match current {
                Some(ref mut para) => {
                    if let Ok(text) = ParaText::from_record(record) {
                        para.text = Some(text);
                    }
                }
                None => unplaced_text = true,
            },
            // The one warning this can raise, for a script with no slot, reports no loss, so it is not
            // carried out of the table. ~keep
            TAG_EQEDIT => apply_eqedit_record(record, &mut current, &mut Vec::new(), "table cell"),
            _ => {}
        }
    }
    if let Some(para) = current {
        push_cell_line(&mut lines, &mut equations, para);
    }

    Some(CellText {
        row,
        col,
        text: lines.join("\n"),
        equations,
        unplaced_text,
    })
}

/// Adds the text and equations of a finished cell paragraph, if it has any.
fn push_cell_line(lines: &mut Vec<String>, equations: &mut Vec<String>, mut para: Paragraph) {
    drop_unfilled_equation_slots(&mut para);
    equations.append(&mut para.equations);
    if let Some(text) = para.text {
        lines.push(text.content);
    }
}

/// One table cell read by [`parse_cell_at`].
struct CellText {
    row: usize,
    col: usize,
    text: String,
    /// The LaTeX of every equation in `text`.
    equations: Vec<String>,
    /// The cell had paragraph text before any paragraph header, which this cell drops.
    unplaced_text: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The default `max_table_cells`.
    const MAX_TABLE_CELLS: usize = 100_000;

    #[test]
    fn test_hwp_extract_converted_output() {
        let path =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/hwp/converted_output.hwp");
        if !path.exists() {
            println!("Skipping: test document not found at {}", path.display());
            return;
        }
        let bytes = std::fs::read(&path).expect("read file");
        let _doc = crate::extraction::hwp::extract_hwp_document(
            &bytes,
            &crate::extractors::security::SecurityLimits::default(),
        )
        .expect("HWP extraction should succeed");
    }

    #[test]
    fn test_hwp_tag_constants() {
        assert_eq!(super::TAG_PARA_HEADER, 0x42);
        assert_eq!(super::TAG_PARA_TEXT, 0x43);
        assert_eq!(super::TAG_PARA_CHAR_SHAPE, 0x44);
        assert_eq!(super::TAG_LIST_HEADER, 0x48);
        assert_eq!(super::TAG_TABLE, 0x4D);
        assert_eq!(super::TAG_EQEDIT, 0x58);
    }

    fn utf16le(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
    }

    fn record_header(tag_id: u16, level: u16, size: u32) -> Vec<u8> {
        let packed = (tag_id as u32 & 0x3FF) | ((level as u32 & 0x3FF) << 10) | ((size.min(0xFFE)) << 20);
        packed.to_le_bytes().to_vec()
    }

    fn make_record(tag_id: u16, level: u16, data: &[u8]) -> Vec<u8> {
        let mut out = record_header(tag_id, level, data.len() as u32);
        out.extend_from_slice(data);
        out
    }

    #[test]
    fn should_stop_and_warn_on_malformed_record_instead_of_silently_truncating() {
        // A record header that claims more payload bytes than actually follow.
        let mut stream = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
        stream.extend_from_slice(&utf16le("first paragraph"));
        // A record header claiming a huge size with no matching payload.
        let bad_header = record_header(TAG_PARA_TEXT, 1, 5000);
        stream.extend_from_slice(&bad_header);

        let mut warnings = Vec::new();
        let sections = parse_body_text(
            stream,
            false,
            "Section0",
            &mut warnings,
            usize::MAX,
            &mut { usize::MAX },
            &mut { MAX_TABLE_CELLS },
        )
        .expect("parse must not error");

        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("Section0"));
        assert!(warnings[0].contains("stopped after"));
        // The one well-formed paragraph parsed before the malformed record must
        // still be preserved (partial results, not an all-or-nothing failure).
        assert_eq!(sections[0].paragraphs.len(), 1);
    }

    #[test]
    fn should_extract_paragraph_header_and_text_at_verified_tag_ids() {
        let mut stream = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
        stream.extend(make_record(TAG_PARA_TEXT, 1, &utf16le("Hello, HWP")));

        let mut warnings = Vec::new();
        let sections = parse_body_text(
            stream,
            false,
            "Section0",
            &mut warnings,
            usize::MAX,
            &mut { usize::MAX },
            &mut { MAX_TABLE_CELLS },
        )
        .unwrap();

        assert!(warnings.is_empty());
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].paragraphs.len(), 1);
        assert_eq!(
            sections[0].paragraphs[0].text.as_ref().map(|t| t.content.as_str()),
            Some("Hello, HWP")
        );
    }

    #[test]
    fn should_preserve_text_after_char_controls_in_body_and_cell_paragraphs() {
        let mut stream = make_record(TAG_PARA_HEADER, 0, &[0; 24]);
        stream.extend(make_record(TAG_PARA_TEXT, 1, &utf16le("보고서\u{18}가나다라마바사 끝")));
        stream.extend(make_record(TAG_TABLE, 1, &table_record_data(1, 1)));
        let mut cell = [0; 16];
        cell[12..14].copy_from_slice(&1u16.to_le_bytes()); // column span
        cell[14..16].copy_from_slice(&1u16.to_le_bytes()); // row span
        stream.extend(make_record(TAG_LIST_HEADER, 1, &cell));
        stream.extend(make_record(TAG_PARA_HEADER, 2, &[0; 24]));
        stream.extend(make_record(TAG_PARA_TEXT, 3, &utf16le("마감\u{1e}오후 12:00")));

        let mut warnings = Vec::new();
        let mut budget = usize::MAX;
        let sections = parse_body_text(stream, false, "Section0", &mut warnings, budget, &mut budget, &mut {
            MAX_TABLE_CELLS
        })
        .unwrap();

        assert!(warnings.is_empty());
        assert_eq!(
            sections[0].paragraphs[0].text.as_ref().unwrap().content,
            "보고서-가나다라마바사 끝"
        );
        assert_eq!(sections[0].tables[0].rows, [["마감 오후 12:00"]]);
    }

    /// `HWPTAG_BEGIN + 67` is a curve drawing record, so its points are not character-shape runs.
    #[test]
    fn should_not_read_character_shape_runs_from_a_curve_record() {
        let curve: Vec<u8> = [2u32, 0, 0, 1, 10, 10].iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut stream = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
        stream.extend(make_record(TAG_PARA_TEXT, 1, &utf16le("Curved")));
        stream.extend(make_record(HWPTAG_BEGIN + 67, 2, &curve));

        let mut warnings = Vec::new();
        let mut budget = usize::MAX;
        let sections = parse_body_text(stream, false, "Section0", &mut warnings, budget, &mut budget, &mut {
            MAX_TABLE_CELLS
        })
        .unwrap();

        assert!(warnings.is_empty());
        assert_eq!(sections[0].paragraphs.len(), 1);
        assert_eq!(sections[0].paragraphs[0].char_shape_runs, []);
    }

    /// `HWPTAG_BEGIN + 66` is a polygon drawing record, so its points are not an outline level.
    #[test]
    fn should_not_read_an_outline_level_from_a_polygon_record() {
        let mut stream = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
        stream.extend(make_record(TAG_PARA_TEXT, 1, &utf16le("Polygon")));
        stream.extend(make_record(HWPTAG_BEGIN + 66, 2, &[3u8; 20]));

        let mut warnings = Vec::new();
        let mut budget = usize::MAX;
        let sections = parse_body_text(stream, false, "Section0", &mut warnings, budget, &mut budget, &mut {
            MAX_TABLE_CELLS
        })
        .unwrap();

        assert!(warnings.is_empty());
        assert_eq!(sections[0].paragraphs.len(), 1);
        assert_eq!(sections[0].paragraphs[0].outline_level, 0);
    }

    fn char_shape_run_data(runs: &[(u32, u32)]) -> Vec<u8> {
        runs.iter()
            .flat_map(|&(position, shape_id)| [position, shape_id])
            .flat_map(u32::to_le_bytes)
            .collect()
    }

    /// An eight-unit extended control with the given control ID bytes.
    fn extended_control(id: &[u8; 4]) -> Vec<u8> {
        let mut units = 0x000Bu16.to_le_bytes().to_vec();
        units.extend_from_slice(id);
        units.extend_from_slice(&[0u8; 8]);
        units.extend_from_slice(&0x000Bu16.to_le_bytes());
        units
    }

    fn annotations_of(stream: Vec<u8>) -> (String, Vec<(u32, u32)>) {
        let mut warnings = Vec::new();
        let mut budget = usize::MAX;
        let sections = parse_body_text(stream, false, "Section0", &mut warnings, budget, &mut budget, &mut {
            MAX_TABLE_CELLS
        })
        .unwrap();
        let document = crate::extraction::hwp::model::HwpDocument {
            sections,
            char_shapes: vec![
                CharShape::default(),
                CharShape {
                    bold: true,
                    ..CharShape::default()
                },
            ],
            ..Default::default()
        };
        let internal = crate::extractors::hwp::build_hwp_internal_document(&document);
        let element = &internal.elements[0];
        assert!(
            element
                .annotations
                .iter()
                .all(|a| matches!(a.kind, crate::types::document_structure::AnnotationKind::Bold))
        );
        let ranges = element.annotations.iter().map(|a| (a.start, a.end)).collect();
        (element.text.clone(), ranges)
    }

    #[test]
    fn should_count_character_shape_positions_in_the_raw_text_units() {
        // Units: "가 " at 0-1, a table control at 2-9, "bold" at 10-13, " tail" from 14.
        let mut text = utf16le("가 ");
        text.extend(extended_control(b" lbt"));
        text.extend(utf16le("bold tail"));
        let mut stream = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
        stream.extend(make_record(TAG_PARA_TEXT, 1, &text));
        stream.extend(make_record(
            TAG_PARA_CHAR_SHAPE,
            1,
            &char_shape_run_data(&[(0, 0), (10, 1), (14, 0)]),
        ));

        let (content, ranges) = annotations_of(stream);

        assert_eq!(content, "가 bold tail");
        assert_eq!(ranges, vec![(4, 8)]);
    }

    #[test]
    fn should_keep_character_shape_runs_in_place_when_an_equation_is_filled_in() {
        // Units: "a " at 0-1, the equation control at 2-9, " bold" at 10-14.
        let mut text = utf16le("a ");
        text.extend(extended_control(b"deqe"));
        text.extend(utf16le(" bold"));
        let script: Vec<u16> = "a OVER b".encode_utf16().collect();
        let mut eqedit = 0u32.to_le_bytes().to_vec();
        eqedit.extend_from_slice(&(script.len() as u16).to_le_bytes());
        eqedit.extend(script.iter().flat_map(|u| u.to_le_bytes()));

        let mut stream = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
        stream.extend(make_record(TAG_PARA_TEXT, 1, &text));
        stream.extend(make_record(
            TAG_PARA_CHAR_SHAPE,
            1,
            &char_shape_run_data(&[(0, 0), (11, 1)]),
        ));
        stream.extend(make_record(TAG_EQEDIT, 2, &eqedit));

        let (content, ranges) = annotations_of(stream);

        assert_eq!(content, "a $\\frac{a}{b}$ bold");
        assert_eq!(ranges, vec![(16, 20)]);
    }

    #[test]
    fn should_fill_inline_equation_slot_with_latex() {
        let mut para_text_data = utf16le("Result: ");
        para_text_data.extend_from_slice(&0x000Bu16.to_le_bytes());
        para_text_data.extend_from_slice(b"deqe");
        para_text_data.extend_from_slice(&[0u8; 10]);
        para_text_data.extend_from_slice(&utf16le(" done"));

        let mut eqedit_data = 0u32.to_le_bytes().to_vec();
        let script = "a OVER b";
        let units: Vec<u16> = script.encode_utf16().collect();
        eqedit_data.extend_from_slice(&(units.len() as u16).to_le_bytes());
        for u in units {
            eqedit_data.extend_from_slice(&u.to_le_bytes());
        }

        let mut stream = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
        stream.extend(make_record(TAG_PARA_TEXT, 1, &para_text_data));
        stream.extend(make_record(TAG_EQEDIT, 1, &eqedit_data));

        let mut warnings = Vec::new();
        let sections = parse_body_text(
            stream,
            false,
            "Section0",
            &mut warnings,
            usize::MAX,
            &mut { usize::MAX },
            &mut { MAX_TABLE_CELLS },
        )
        .unwrap();

        assert!(warnings.is_empty());
        let text = sections[0].paragraphs[0].text.as_ref().unwrap();
        assert_eq!(text.content, "Result: $\\frac{a}{b}$ done");
    }

    #[test]
    fn should_fill_table_cell_equations_and_drop_unfilled_slots() {
        let mut anchored = utf16le("x = ");
        anchored.extend(extended_control(b"deqe"));
        let script: Vec<u16> = "a OVER b".encode_utf16().collect();
        let mut eqedit = 0u32.to_le_bytes().to_vec();
        eqedit.extend_from_slice(&(script.len() as u16).to_le_bytes());
        eqedit.extend(script.iter().flat_map(|u| u.to_le_bytes()));

        let mut stream = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
        stream.extend(make_record(TAG_TABLE, 1, &table_record_data(1, 2)));
        for (col, filled) in [(0u16, true), (1, false)] {
            let mut cell = [0; 16];
            cell[8..10].copy_from_slice(&col.to_le_bytes());
            stream.extend(make_record(TAG_LIST_HEADER, 1, &cell));
            stream.extend(make_record(TAG_PARA_HEADER, 2, &[0; 24]));
            stream.extend(make_record(TAG_PARA_TEXT, 3, &anchored));
            if filled {
                stream.extend(make_record(TAG_EQEDIT, 3, &eqedit));
            }
        }
        stream.extend(make_record(TAG_PARA_HEADER, 0, &[0u8; 24]));
        stream.extend(make_record(TAG_PARA_TEXT, 1, &anchored));

        let mut warnings = Vec::new();
        let mut budget = usize::MAX;
        let sections = parse_body_text(stream, false, "Section0", &mut warnings, budget, &mut budget, &mut {
            MAX_TABLE_CELLS
        })
        .unwrap();

        assert_eq!(sections[0].tables[0].rows, [["x = $\\frac{a}{b}$", "x = "]]);
        assert_eq!(sections[0].tables[0].equations, ["\\frac{a}{b}"]);
        assert_eq!(sections[0].paragraphs[1].text.as_ref().unwrap().content, "x = ");
    }

    #[test]
    fn should_list_a_cell_equation_that_has_no_paragraph_header() {
        let script: Vec<u16> = "a OVER b".encode_utf16().collect();
        let mut eqedit = 0u32.to_le_bytes().to_vec();
        eqedit.extend_from_slice(&(script.len() as u16).to_le_bytes());
        eqedit.extend(script.iter().flat_map(|u| u.to_le_bytes()));

        let mut stream = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
        stream.extend(make_record(TAG_TABLE, 1, &table_record_data(1, 1)));
        stream.extend(cell_header(1, 0, 0));
        stream.extend(make_record(TAG_EQEDIT, 2, &eqedit));

        let tables = parse_tables(stream);

        assert_eq!(tables[0].rows, [["$\\frac{a}{b}$"]]);
        assert_eq!(tables[0].equations, ["\\frac{a}{b}"]);
    }

    #[test]
    fn should_extract_table_rows_and_cell_text_without_swallowing_trailing_paragraph() {
        // Realistic nesting: a paragraph anchors the table (the table's own records
        // sit one level deeper than their anchoring paragraph, matching `unhwp`'s
        // documented "table cells are at the SAME level as the Table record"), and a
        // further top-level paragraph follows the table. This exercises
        // `find_block_end` actually finding the table's end instead of it degenerating
        // to "the rest of the stream" — a table record sitting at level 0 could never
        // be distinguished from a trailing paragraph this way (no level is < 0), but
        // that only matters for a table anchored directly at the document's top level,
        // which HWP's own control-anchoring model does not produce.
        let mut stream = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
        stream.extend(make_record(TAG_PARA_TEXT, 1, &utf16le("Table:")));

        let mut table_data = vec![b' ', b'l', b'b', b't']; // ctrl-id "tbl " reversed
        table_data.extend_from_slice(&2u16.to_le_bytes()); // rows
        table_data.extend_from_slice(&2u16.to_le_bytes()); // cols
        stream.extend(make_record(TAG_TABLE, 1, &table_data));

        for (row, col, text) in [(0u16, 0u16, "Name"), (0, 1, "Age"), (1, 0, "Alice"), (1, 1, "30")] {
            let mut list_header = vec![0u8; 16];
            list_header[8..10].copy_from_slice(&col.to_le_bytes());
            list_header[10..12].copy_from_slice(&row.to_le_bytes());
            list_header[12..14].copy_from_slice(&1u16.to_le_bytes());
            list_header[14..16].copy_from_slice(&1u16.to_le_bytes());
            stream.extend(make_record(TAG_LIST_HEADER, 1, &list_header));
            stream.extend(make_record(TAG_PARA_HEADER, 2, &[0u8; 24]));
            stream.extend(make_record(TAG_PARA_TEXT, 3, &utf16le(text)));
        }

        stream.extend(make_record(TAG_PARA_HEADER, 0, &[0u8; 24]));
        stream.extend(make_record(TAG_PARA_TEXT, 1, &utf16le("After table")));

        let mut warnings = Vec::new();
        let sections = parse_body_text(
            stream,
            false,
            "Section0",
            &mut warnings,
            usize::MAX,
            &mut { usize::MAX },
            &mut { MAX_TABLE_CELLS },
        )
        .unwrap();

        assert!(warnings.is_empty());
        assert_eq!(sections[0].tables.len(), 1);
        assert_eq!(
            sections[0].tables[0].rows,
            vec![
                vec!["Name".to_string(), "Age".to_string()],
                vec!["Alice".to_string(), "30".to_string()],
            ]
        );

        let paragraph_texts: Vec<&str> = sections[0]
            .paragraphs
            .iter()
            .map(|p| p.text.as_ref().map(|t| t.content.as_str()).unwrap_or(""))
            .collect();
        assert_eq!(paragraph_texts, vec!["Table:", "After table"]);
    }

    #[test]
    fn should_record_how_many_paragraphs_come_before_each_table() {
        // Two paragraphs, then a third that anchors a one-cell table, then a fourth.
        let mut stream = Vec::new();
        for text in ["Title", "Body"] {
            stream.extend(make_record(TAG_PARA_HEADER, 0, &[0u8; 24]));
            stream.extend(make_record(TAG_PARA_TEXT, 1, &utf16le(text)));
        }
        stream.extend(make_record(TAG_PARA_HEADER, 0, &[0u8; 24]));
        stream.extend(make_record(TAG_TABLE, 1, &table_record_data(1, 1)));
        let mut list_header = vec![0u8; 16];
        list_header[12..14].copy_from_slice(&1u16.to_le_bytes());
        list_header[14..16].copy_from_slice(&1u16.to_le_bytes());
        stream.extend(make_record(TAG_LIST_HEADER, 1, &list_header));
        stream.extend(make_record(TAG_PARA_HEADER, 2, &[0u8; 24]));
        stream.extend(make_record(TAG_PARA_TEXT, 3, &utf16le("Cell")));
        stream.extend(make_record(TAG_PARA_HEADER, 0, &[0u8; 24]));
        stream.extend(make_record(TAG_PARA_TEXT, 1, &utf16le("After table")));

        let mut warnings = Vec::new();
        let sections = parse_body_text(
            stream,
            false,
            "Section0",
            &mut warnings,
            usize::MAX,
            &mut { usize::MAX },
            &mut { MAX_TABLE_CELLS },
        )
        .unwrap();

        assert_eq!(sections[0].paragraphs.len(), 4);
        assert_eq!(sections[0].tables.len(), 1);
        assert_eq!(sections[0].tables[0].paragraphs_before, 3);
    }

    /// A one-cell table anchored in the open paragraph, laid out as Hancom writes it: the
    /// control header at level 1, the `TAG_TABLE` record and its `TAG_LIST_HEADER` cell at
    /// (0, 0) at level 2, and the cell's paragraph holding `text` below them. The control
    /// header closes the previous table's block, so tables can follow one another.
    fn one_cell_table(text: &str) -> Vec<u8> {
        const TAG_CTRL_HEADER: u16 = HWPTAG_BEGIN + 55;
        let mut records = make_record(TAG_CTRL_HEADER, 1, b" lbt");
        records.extend(make_record(TAG_TABLE, 2, &table_record_data(1, 1)));
        let mut list_header = vec![0u8; 16];
        list_header[12..14].copy_from_slice(&1u16.to_le_bytes());
        list_header[14..16].copy_from_slice(&1u16.to_le_bytes());
        records.extend(make_record(TAG_LIST_HEADER, 2, &list_header));
        records.extend(make_record(TAG_PARA_HEADER, 3, &[0u8; 24]));
        records.extend(make_record(TAG_PARA_TEXT, 4, &utf16le(text)));
        records
    }

    fn paragraph_records(text: &str) -> Vec<u8> {
        let mut records = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
        records.extend(make_record(TAG_PARA_TEXT, 1, &utf16le(text)));
        records
    }

    #[test]
    fn should_record_the_same_position_for_two_tables_in_one_paragraph() {
        let mut stream = paragraph_records("Intro");
        stream.extend(make_record(TAG_PARA_HEADER, 0, &[0u8; 24]));
        stream.extend(one_cell_table("first"));
        stream.extend(one_cell_table("second"));
        stream.extend(paragraph_records("Outro"));

        let mut warnings = Vec::new();
        let sections = parse_body_text(
            stream,
            false,
            "Section0",
            &mut warnings,
            usize::MAX,
            &mut { usize::MAX },
            &mut { MAX_TABLE_CELLS },
        )
        .unwrap();

        let tables = &sections[0].tables;
        assert_eq!(tables.len(), 2);
        assert_eq!(tables[0].rows, vec![vec!["first".to_string()]]);
        assert_eq!(tables[1].rows, vec![vec!["second".to_string()]]);
        assert_eq!(tables[0].paragraphs_before, 2);
        assert_eq!(tables[1].paragraphs_before, 2);
    }

    #[test]
    fn should_place_parsed_tables_in_reading_order_through_the_extractor() {
        // Parser and extractor together: P1 [T1] P2 P3 [T2] P4.
        let mut stream = paragraph_records("P1");
        stream.extend(make_record(TAG_PARA_HEADER, 0, &[0u8; 24]));
        stream.extend(one_cell_table("T1"));
        stream.extend(paragraph_records("P2"));
        stream.extend(make_record(TAG_PARA_HEADER, 0, &[0u8; 24]));
        stream.extend(make_record(TAG_PARA_TEXT, 1, &utf16le("P3")));
        stream.extend(one_cell_table("T2"));
        stream.extend(paragraph_records("P4"));

        let mut warnings = Vec::new();
        let sections = parse_body_text(
            stream,
            false,
            "Section0",
            &mut warnings,
            usize::MAX,
            &mut { usize::MAX },
            &mut { MAX_TABLE_CELLS },
        )
        .unwrap();
        let document = crate::extraction::hwp::model::HwpDocument {
            sections,
            ..Default::default()
        };

        let internal = crate::extractors::hwp::build_hwp_internal_document(&document);
        let order: Vec<String> = internal
            .elements
            .iter()
            .filter_map(|element| match element.kind {
                crate::types::internal::ElementKind::Table { table_index } => {
                    Some(format!("table:{}", internal.tables[table_index as usize].cells[0][0]))
                }
                _ if element.text.is_empty() => None,
                _ => Some(element.text.clone()),
            })
            .collect();

        assert_eq!(order, vec!["P1", "table:T1", "P2", "P3", "table:T2", "P4"]);
    }

    /// Builds a bare `TAG_TABLE` record's payload: ctrl-id `"tbl "` (stored
    /// byte-reversed, per [`parse_table_at`]'s doc comment) followed by the row and
    /// column counts as little-endian `u16`s. No `TAG_LIST_HEADER` cells follow, which
    /// is fine for the size-rejection tests below — the grid is (or would be)
    /// allocated purely from these two fields, before any cell is ever read.
    fn table_record_data(row_count: u16, col_count: u16) -> Vec<u8> {
        let mut data = vec![b' ', b'l', b'b', b't']; // ctrl-id "tbl " reversed
        data.extend_from_slice(&row_count.to_le_bytes());
        data.extend_from_slice(&col_count.to_le_bytes());
        data
    }

    /// A `TAG_LIST_HEADER` cell at `level`, placed at `(row, col)` with no span.
    fn cell_header(level: u16, row: u16, col: u16) -> Vec<u8> {
        let mut list_header = vec![0u8; 16];
        list_header[8..10].copy_from_slice(&col.to_le_bytes());
        list_header[10..12].copy_from_slice(&row.to_le_bytes());
        list_header[12..14].copy_from_slice(&1u16.to_le_bytes());
        list_header[14..16].copy_from_slice(&1u16.to_le_bytes());
        make_record(TAG_LIST_HEADER, level, &list_header)
    }

    #[test]
    fn should_read_a_table_nested_in_a_cell_as_a_table_of_its_own() {
        // A 1 x 2 table whose second cell holds a paragraph and a 1 x 2 table.
        let mut stream = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
        stream.extend(make_record(TAG_TABLE, 1, &table_record_data(1, 2)));
        stream.extend(cell_header(1, 0, 0));
        stream.extend(make_record(TAG_PARA_HEADER, 2, &[0u8; 24]));
        stream.extend(make_record(TAG_PARA_TEXT, 3, &utf16le("예산")));
        stream.extend(cell_header(1, 0, 1));
        stream.extend(make_record(TAG_PARA_HEADER, 2, &[0u8; 24]));
        stream.extend(make_record(TAG_PARA_TEXT, 3, &utf16le("세부 내역")));
        stream.extend(make_record(TAG_PARA_HEADER, 2, &[0u8; 24]));
        stream.extend(make_record(TAG_TABLE, 3, &table_record_data(1, 2)));
        for (col, text) in [(0u16, "인건비"), (1, "120")] {
            stream.extend(cell_header(3, 0, col));
            stream.extend(make_record(TAG_PARA_HEADER, 4, &[0u8; 24]));
            stream.extend(make_record(TAG_PARA_TEXT, 5, &utf16le(text)));
        }
        stream.extend(make_record(TAG_PARA_HEADER, 0, &[0u8; 24]));
        stream.extend(make_record(TAG_PARA_TEXT, 1, &utf16le("After table")));

        let mut warnings = Vec::new();
        let sections = parse_body_text(
            stream,
            false,
            "Section0",
            &mut warnings,
            usize::MAX,
            &mut { usize::MAX },
            &mut { MAX_TABLE_CELLS },
        )
        .unwrap();

        let tables: Vec<&Vec<Vec<String>>> = sections[0].tables.iter().map(|t| &t.rows).collect();
        assert_eq!(
            tables,
            vec![
                &vec![vec!["예산".to_string(), "세부 내역".to_string()]],
                &vec![vec!["인건비".to_string(), "120".to_string()]],
            ]
        );
        let last = sections[0].paragraphs.last().and_then(|p| p.text.as_ref());
        assert_eq!(last.map(|t| t.content.as_str()), Some("After table"));
    }

    #[test]
    fn should_give_a_nested_table_the_position_of_the_table_that_holds_it() {
        // Two paragraphs, then a third that anchors a table holding a nested table, then
        // a fourth: both tables follow the third paragraph.
        let mut stream = Vec::new();
        for text in ["Title", "Body"] {
            stream.extend(make_record(TAG_PARA_HEADER, 0, &[0u8; 24]));
            stream.extend(make_record(TAG_PARA_TEXT, 1, &utf16le(text)));
        }
        stream.extend(make_record(TAG_PARA_HEADER, 0, &[0u8; 24]));
        stream.extend(make_record(TAG_TABLE, 1, &table_record_data(1, 1)));
        stream.extend(cell_header(1, 0, 0));
        stream.extend(make_record(TAG_PARA_HEADER, 2, &[0u8; 24]));
        stream.extend(make_record(TAG_TABLE, 3, &table_record_data(1, 1)));
        stream.extend(cell_header(3, 0, 0));
        stream.extend(make_record(TAG_PARA_HEADER, 4, &[0u8; 24]));
        stream.extend(make_record(TAG_PARA_TEXT, 5, &utf16le("inner")));
        stream.extend(make_record(TAG_PARA_HEADER, 0, &[0u8; 24]));
        stream.extend(make_record(TAG_PARA_TEXT, 1, &utf16le("After table")));

        let tables = parse_tables(stream);

        assert_eq!(tables.len(), 2);
        assert_eq!(tables[1].rows, vec![vec!["inner".to_string()]]);
        assert_eq!(
            tables.iter().map(|t| t.paragraphs_before).collect::<Vec<_>>(),
            vec![3, 3]
        );
    }

    #[test]
    fn should_keep_text_of_a_rejected_nested_table_and_its_children_in_the_cell() {
        // The outer cell holds a nested table with zero rows (rejected) whose block
        // contains a valid 1 x 1 table: both keep their text in the outer cell.
        let mut stream = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
        stream.extend(make_record(TAG_TABLE, 1, &table_record_data(1, 1)));
        stream.extend(cell_header(1, 0, 0));
        stream.extend(make_record(TAG_PARA_HEADER, 2, &[0u8; 24]));
        stream.extend(make_record(TAG_TABLE, 3, &table_record_data(0, 1)));
        stream.extend(cell_header(3, 0, 0));
        stream.extend(make_record(TAG_PARA_HEADER, 4, &[0u8; 24]));
        stream.extend(make_record(TAG_PARA_TEXT, 5, &utf16le("rejected")));
        stream.extend(make_record(TAG_PARA_HEADER, 4, &[0u8; 24]));
        stream.extend(make_record(TAG_TABLE, 5, &table_record_data(1, 1)));
        stream.extend(cell_header(5, 0, 0));
        stream.extend(make_record(TAG_PARA_HEADER, 6, &[0u8; 24]));
        stream.extend(make_record(TAG_PARA_TEXT, 7, &utf16le("inner")));

        let mut warnings = Vec::new();
        let sections = parse_body_text(
            stream,
            false,
            "Section0",
            &mut warnings,
            usize::MAX,
            &mut { usize::MAX },
            &mut { MAX_TABLE_CELLS },
        )
        .unwrap();

        assert_eq!(sections[0].tables.len(), 1, "only the outer table is a table");
        assert_eq!(sections[0].tables[0].rows, vec![vec!["rejected\ninner".to_string()]]);
    }

    #[test]
    fn should_share_the_document_cell_limit_across_top_level_tables() {
        // A table's records run to the next lower level, so each table has its own paragraph.
        let mut stream = Vec::new();
        for _ in 0..3 {
            stream.extend(make_record(TAG_PARA_HEADER, 0, &[0u8; 24]));
            stream.extend(make_record(TAG_TABLE, 1, &table_record_data(2, 2)));
        }
        let mut warnings = Vec::new();
        let mut table_cells = 8;

        let sections = parse_body_text(
            stream,
            false,
            "Section0",
            &mut warnings,
            usize::MAX,
            &mut { usize::MAX },
            &mut table_cells,
        )
        .expect("parse");

        assert_eq!(sections[0].tables.len(), 2);
        assert_eq!(table_cells, 0);
        assert_eq!(
            warnings,
            ["HWP table of 2 rows and 2 columns in 'Section0' exceeds the table size limits and was skipped"]
        );
    }

    fn parse_tables(stream: Vec<u8>) -> Vec<HwpTable> {
        let mut warnings = Vec::new();
        let mut sections = parse_body_text(
            stream,
            false,
            "Section0",
            &mut warnings,
            usize::MAX,
            &mut { usize::MAX },
            &mut { MAX_TABLE_CELLS },
        )
        .unwrap();
        std::mem::take(&mut sections[0].tables)
    }

    /// A 1 x 1 table whose cell holds `holder` and then a 1 x 2 nested table built from
    /// `nested_body` (the nested `TAG_TABLE` is at level 3, its cells at level 3).
    fn table_holding(nested_body: Vec<u8>) -> Vec<u8> {
        let mut stream = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
        stream.extend(make_record(TAG_TABLE, 1, &table_record_data(1, 1)));
        stream.extend(cell_header(1, 0, 0));
        stream.extend(make_record(TAG_PARA_HEADER, 2, &[0u8; 24]));
        stream.extend(make_record(TAG_PARA_TEXT, 3, &utf16le("holder")));
        stream.extend(make_record(TAG_PARA_HEADER, 2, &[0u8; 24]));
        stream.extend(make_record(TAG_TABLE, 3, &table_record_data(1, 2)));
        stream.extend(nested_body);
        stream
    }

    fn nested_cell(header: Vec<u8>, text: &str) -> Vec<u8> {
        let mut records = header;
        records.extend(make_record(TAG_PARA_HEADER, 4, &[0u8; 24]));
        records.extend(make_record(TAG_PARA_TEXT, 5, &utf16le(text)));
        records
    }

    #[test]
    fn should_keep_a_nested_table_as_cell_text_when_it_cannot_place_every_record() {
        let cases: Vec<(&str, Vec<u8>)> = vec![
            (
                "a cell addressed outside the grid",
                [
                    nested_cell(cell_header(3, 0, 0), "a"),
                    nested_cell(cell_header(3, 0, 5), "b"),
                ]
                .concat(),
            ),
            (
                "two cells at one address",
                [
                    nested_cell(cell_header(3, 0, 0), "a"),
                    nested_cell(cell_header(3, 0, 0), "b"),
                ]
                .concat(),
            ),
            (
                "a paragraph before the first cell",
                [
                    make_record(TAG_PARA_HEADER, 4, &[0u8; 24]),
                    make_record(TAG_PARA_TEXT, 5, &utf16le("a")),
                    nested_cell(cell_header(3, 0, 0), "b"),
                ]
                .concat(),
            ),
            (
                "paragraph text before a cell's first paragraph header",
                [
                    cell_header(3, 0, 0),
                    make_record(TAG_PARA_TEXT, 4, &utf16le("a")),
                    nested_cell(cell_header(3, 0, 1), "b"),
                ]
                .concat(),
            ),
            (
                "a short cell header",
                [
                    nested_cell(cell_header(3, 0, 0), "a"),
                    nested_cell(make_record(TAG_LIST_HEADER, 3, &[0u8; 10]), "b"),
                ]
                .concat(),
            ),
        ];
        for (case, body) in cases {
            let tables = parse_tables(table_holding(body));
            assert_eq!(tables.len(), 1, "{case}: the nested table stays text");
            assert_eq!(tables[0].rows, vec![vec!["holder\na\nb".to_string()]], "{case}");
        }
    }

    #[test]
    fn should_read_tables_nine_deep_and_keep_the_tenth_as_text() {
        // A chain of ten 1 x 1 tables, each cell holding "Lk" and the next table.
        let mut stream = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
        for depth in 0u16..10 {
            let level = 1 + depth * 2;
            stream.extend(make_record(TAG_TABLE, level, &table_record_data(1, 1)));
            stream.extend(cell_header(level, 0, 0));
            stream.extend(make_record(TAG_PARA_HEADER, level + 1, &[0u8; 24]));
            stream.extend(make_record(TAG_PARA_TEXT, level + 2, &utf16le(&format!("L{depth}"))));
            stream.extend(make_record(TAG_PARA_HEADER, level + 1, &[0u8; 24]));
        }

        let tables = parse_tables(stream);

        // The top-level table and eight nested levels are tables; the table at depth 9
        // keeps its text in the cell of the table at depth 8.
        assert_eq!(tables.len(), 1 + MAX_NESTED_TABLE_DEPTH);
        assert_eq!(tables[0].rows, vec![vec!["L0".to_string()]]);
        assert_eq!(tables[MAX_NESTED_TABLE_DEPTH].rows, vec![vec!["L8\nL9".to_string()]]);
    }

    #[test]
    fn should_list_nested_tables_depth_first() {
        // A 1 x 2 table: cell A holds table A, which holds table A1; cell B holds table B.
        let one_cell = |level: u16, text: &str| -> Vec<u8> {
            let mut records = make_record(TAG_TABLE, level, &table_record_data(1, 1));
            records.extend(cell_header(level, 0, 0));
            records.extend(make_record(TAG_PARA_HEADER, level + 1, &[0u8; 24]));
            records.extend(make_record(TAG_PARA_TEXT, level + 2, &utf16le(text)));
            records
        };
        let mut stream = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
        stream.extend(make_record(TAG_TABLE, 1, &table_record_data(1, 2)));
        stream.extend(cell_header(1, 0, 0));
        stream.extend(make_record(TAG_PARA_HEADER, 2, &[0u8; 24]));
        stream.extend(one_cell(3, "A"));
        stream.extend(make_record(TAG_PARA_HEADER, 4, &[0u8; 24]));
        stream.extend(one_cell(5, "A1"));
        stream.extend(cell_header(1, 0, 1));
        stream.extend(make_record(TAG_PARA_HEADER, 2, &[0u8; 24]));
        stream.extend(one_cell(3, "B"));

        let tables = parse_tables(stream);

        let first_cells: Vec<&str> = tables.iter().map(|t| t.rows[0][0].as_str()).collect();
        assert_eq!(first_cells, vec!["", "A", "A1", "B"]);
    }

    #[test]
    fn should_share_one_cell_budget_between_a_table_and_the_tables_nested_in_it() {
        // A 1 x 1 table whose cell holds twelve 10 x 1,000 tables with no cells. Each is
        // within the per-table bound, but together they exceed it: only those that fit
        // in what the outer table left (100,000 - 1) are tables.
        let mut stream = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
        stream.extend(make_record(TAG_TABLE, 1, &table_record_data(1, 1)));
        stream.extend(cell_header(1, 0, 0));
        for _ in 0..12 {
            stream.extend(make_record(TAG_PARA_HEADER, 2, &[0u8; 24]));
            stream.extend(make_record(TAG_TABLE, 3, &table_record_data(10, 1_000)));
        }

        let tables = parse_tables(stream);

        assert_eq!(tables.len(), 1 + 9, "nine 10,000-cell tables fit in 99,999 cells");
    }

    #[test]
    fn should_return_the_cells_of_a_refused_nested_table_to_the_budget() {
        // A 1 x 1 table whose cell holds a 1 x 3 table with no cell for its paragraph text,
        // so it is refused, and then a 1 x 2 table that fits only in the three cells left.
        let mut stream = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
        stream.extend(make_record(TAG_TABLE, 1, &table_record_data(1, 1)));
        stream.extend(cell_header(1, 0, 0));
        stream.extend(make_record(TAG_PARA_HEADER, 2, &[0u8; 24]));
        stream.extend(make_record(TAG_TABLE, 3, &table_record_data(1, 3)));
        stream.extend(make_record(TAG_PARA_TEXT, 4, &utf16le("loose")));
        stream.extend(make_record(TAG_PARA_HEADER, 2, &[0u8; 24]));
        stream.extend(make_record(TAG_TABLE, 3, &table_record_data(1, 2)));
        let mut cell_budget = 4;

        let sections = parse_body_text(
            stream,
            false,
            "Section0",
            &mut Vec::new(),
            usize::MAX,
            &mut { usize::MAX },
            &mut cell_budget,
        )
        .expect("parse must not error");

        let widths: Vec<usize> = sections[0].tables.iter().map(|table| table.rows[0].len()).collect();
        assert_eq!(widths, vec![1, 2]);
        assert_eq!(cell_budget, 1);
    }

    #[test]
    fn should_share_one_cell_budget_across_sections_and_warn_about_a_skipped_table() {
        let section = || {
            let mut stream = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
            stream.extend(make_record(TAG_TABLE, 1, &table_record_data(1, 2)));
            stream
        };
        let mut warnings = Vec::new();
        let mut cell_budget = 3;
        let mut tables = Vec::new();

        for name in ["Section0", "Section1"] {
            let mut sections = parse_body_text(
                section(),
                false,
                name,
                &mut warnings,
                usize::MAX,
                &mut { usize::MAX },
                &mut cell_budget,
            )
            .expect("parse must not error");
            tables.append(&mut sections[0].tables);
        }

        assert_eq!(tables.len(), 1);
        assert_eq!(
            warnings,
            vec!["HWP table of 1 rows and 2 columns in 'Section1' exceeds the table size limits and was skipped"]
        );
    }

    #[test]
    fn should_reject_table_with_maximal_row_and_column_counts_without_allocating() {
        // The defect this guards: row_count and col_count are two independent u16
        // fields read straight from the file (parser.rs offsets 4..6 and 6..8), and
        // the unfixed code computes `vec![vec![String::new(); col_count]; row_count]`
        // with no upper bound. 0xFFFF x 0xFFFF is ~4.29 billion cells (~103 GB), which
        // aborts the process on allocation failure rather than returning an error —
        // so a test that only checked "does this return an error" could never fail
        // against the unfixed code (it never returns at all) — it would hang/abort
        // the whole test process instead. This test relies on the fixed early-return
        // in `parse_table_at` running before the `vec![vec![...]; ...]` line, so it
        // only passes because that line is never reached; against the unfixed code
        // it would attempt the multi-gigabyte allocation directly (no cell records
        // are needed for that, since the grid is sized from the table header alone).
        let table_data = table_record_data(0xFFFF, 0xFFFF);
        let records = vec![Record {
            tag_id: TAG_TABLE,
            level: 1,
            data: table_data,
        }];

        let table = parse_table_at(
            &records,
            0,
            &mut Vec::new(),
            &mut { MAX_TABLE_CELLS },
            TablePlacement::BestEffort,
        );

        assert!(
            table.is_none(),
            "a table claiming {}x{} cells must be rejected, not allocated",
            0xFFFFu16,
            0xFFFFu16
        );
    }

    #[test]
    fn should_reject_table_at_maximal_dimensions_via_full_body_text_pipeline() {
        // Same shape as the malformed-record test above, but driven through
        // `parse_body_text` end-to-end so the fix is proven at the same call site the
        // real extractor uses (parser.rs:311), and to show the rest of the document
        // survives: a paragraph before and after the oversized table must both still
        // come through.
        let mut stream = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
        stream.extend(make_record(TAG_PARA_TEXT, 1, &utf16le("Before table")));
        stream.extend(make_record(TAG_TABLE, 1, &table_record_data(0xFFFF, 0xFFFF)));
        stream.extend(make_record(TAG_PARA_HEADER, 0, &[0u8; 24]));
        stream.extend(make_record(TAG_PARA_TEXT, 1, &utf16le("After table")));

        let mut warnings = Vec::new();
        let sections = parse_body_text(
            stream,
            false,
            "Section0",
            &mut warnings,
            usize::MAX,
            &mut { usize::MAX },
            &mut { MAX_TABLE_CELLS },
        )
        .expect("parse must not error");

        assert!(sections[0].tables.is_empty(), "the oversized table must be dropped");
        let paragraph_texts: Vec<&str> = sections[0]
            .paragraphs
            .iter()
            .map(|p| p.text.as_ref().map(|t| t.content.as_str()).unwrap_or(""))
            .collect();
        assert_eq!(paragraph_texts, vec!["Before table", "After table"]);
    }

    #[test]
    fn should_reject_table_just_over_the_total_cell_cap_even_under_the_per_dimension_cap() {
        // Both dimensions individually satisfy MAX_TABLE_DIMENSION (1_000), but their
        // product (1_000_000) exceeds MAX_TABLE_CELLS (100_000). A per-dimension cap
        // alone would let this through.
        let row_count = 1_000u16;
        let col_count = 1_000u16;
        assert!((row_count as usize) <= MAX_TABLE_DIMENSION);
        assert!((col_count as usize) <= MAX_TABLE_DIMENSION);
        assert!((row_count as usize) * (col_count as usize) > MAX_TABLE_CELLS);

        let records = vec![Record {
            tag_id: TAG_TABLE,
            level: 1,
            data: table_record_data(row_count, col_count),
        }];

        assert!(
            parse_table_at(
                &records,
                0,
                &mut Vec::new(),
                &mut { MAX_TABLE_CELLS },
                TablePlacement::BestEffort
            )
            .is_none()
        );
    }

    #[test]
    fn should_accept_table_exactly_at_the_total_cell_cap() {
        // 316 x 316 = 99,856 <= MAX_TABLE_CELLS (100_000), and each dimension is well
        // under MAX_TABLE_DIMENSION, so this must be accepted and produce a grid of
        // exactly the requested shape.
        let row_count = 316u16;
        let col_count = 316u16;
        assert!((row_count as usize) * (col_count as usize) <= MAX_TABLE_CELLS);

        let records = vec![Record {
            tag_id: TAG_TABLE,
            level: 1,
            data: table_record_data(row_count, col_count),
        }];

        let table = parse_table_at(
            &records,
            0,
            &mut Vec::new(),
            &mut { MAX_TABLE_CELLS },
            TablePlacement::BestEffort,
        )
        .expect("a table at the cap must still parse");
        assert_eq!(table.rows.len(), row_count as usize);
        assert_eq!(table.rows[0].len(), col_count as usize);
    }

    #[test]
    fn should_still_parse_an_ordinary_small_table_to_the_same_grid_as_before() {
        // Positive control: an over-eager cap would silently drop real, small tables.
        // This mirrors `should_extract_table_rows_and_cell_text_without_swallowing_trailing_paragraph`
        // and asserts the exact cell contents, not just the dimensions.
        let mut stream = make_record(TAG_PARA_HEADER, 0, &[0u8; 24]);
        stream.extend(make_record(TAG_PARA_TEXT, 1, &utf16le("Table:")));
        stream.extend(make_record(TAG_TABLE, 1, &table_record_data(3, 4)));

        let mut expected: Vec<Vec<String>> = vec![vec![String::new(); 4]; 3];
        for (row, col, text) in [
            (0u16, 0u16, "R0C0"),
            (0, 1, "R0C1"),
            (0, 2, "R0C2"),
            (0, 3, "R0C3"),
            (1, 0, "R1C0"),
            (2, 3, "R2C3"),
        ] {
            let mut list_header = vec![0u8; 16];
            list_header[8..10].copy_from_slice(&col.to_le_bytes());
            list_header[10..12].copy_from_slice(&row.to_le_bytes());
            list_header[12..14].copy_from_slice(&1u16.to_le_bytes());
            list_header[14..16].copy_from_slice(&1u16.to_le_bytes());
            stream.extend(make_record(TAG_LIST_HEADER, 1, &list_header));
            stream.extend(make_record(TAG_PARA_HEADER, 2, &[0u8; 24]));
            stream.extend(make_record(TAG_PARA_TEXT, 3, &utf16le(text)));
            expected[row as usize][col as usize] = text.to_string();
        }

        let mut warnings = Vec::new();
        let sections = parse_body_text(
            stream,
            false,
            "Section0",
            &mut warnings,
            usize::MAX,
            &mut { usize::MAX },
            &mut { MAX_TABLE_CELLS },
        )
        .unwrap();

        assert!(warnings.is_empty());
        assert_eq!(sections[0].tables.len(), 1);
        assert_eq!(sections[0].tables[0].rows, expected);
    }
}
