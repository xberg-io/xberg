//! Table-related types for document extraction.

use super::document_structure::{TableGrid, TextAnnotation};
use super::extraction::BoundingBox;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[cfg_attr(not(feature = "ocr-pipeline"), allow(dead_code))]
/// Takes the tables out of their `Arc`s: an unshared table moves, a shared one is cloned.
pub(crate) fn into_owned_tables(tables: Vec<Arc<Table>>) -> Vec<Table> {
    tables.into_iter().map(Arc::unwrap_or_clone).collect()
}

#[cfg_attr(
    not(any(feature = "ocr", all(feature = "ocr-pipeline", not(target_arch = "wasm32")))),
    allow(dead_code)
)]
/// Runs `edit` over the tables as a plain `Vec<Table>` and puts the result back. Only a table
/// that was shared is cloned; the rest move out of and back into their `Arc`.
pub(crate) fn edit_tables<R>(tables: &mut Vec<Arc<Table>>, edit: impl FnOnce(&mut Vec<Table>) -> R) -> R {
    let mut owned = into_owned_tables(std::mem::take(tables));
    let out = edit(&mut owned);
    *tables = owned.into_iter().map(Arc::new).collect();
    out
}

/// Extracted table structure.
///
/// Represents a table detected and extracted from a document (PDF, image, etc.).
/// Tables are converted to both structured cell data and Markdown format.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct Table {
    /// Table cells as a 2D vector (rows × columns)
    pub cells: Vec<Vec<String>>,
    /// Page number where the table was found (1-indexed)
    pub page_number: u32,
    /// Bounding box of the table's position in the page's coordinate frame. Only populated
    /// when position data is available from the producing extractor.
    ///
    /// The box always uses the same frame as the rest of the page's geometry:
    ///
    /// - On PDF pages, **PDF points with a bottom-left origin** in raw PDF user space
    ///   (x0=left, y0=bottom, x1=right, y1=top; y increases upward). The page frame record
    ///   (`pdf_page_coordinate_frames` / `metadata.additional.pdf_page_coordinate_frames`)
    ///   names the MediaBox lower-left origin (which may be non-zero or negative), unswapped
    ///   extent and `/Rotate`. Native PDF tables already use this frame; tables from OCR or
    ///   layout-detection routes are converted from their raster pixels into it, including
    ///   the MediaBox origin offset and the top-left to bottom-left flip.
    /// - On standalone image pages (a bare PNG/JPEG/TIFF with no backing PDF page), the
    ///   page frame is the processed OCR raster: **raster pixels with a top-left origin**
    ///   (x0=left, y0=top, x1=right, y1=bottom; y increases downward), matching
    ///   `OcrElement` geometry and the page's OCR coordinate frame.
    /// - Formats without page geometry leave this field `None`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(default)]
    #[cfg_attr(feature = "api", schema(nullable = false))]
    pub bounding_box: Option<BoundingBox>,

    /// Stable identifier shared by every `tables[]` entry that represents a
    /// fragment of the same physical table.
    ///
    /// Assigned deterministically by the extraction pipeline (e.g. a
    /// sequential `"table-N"` in document order); never derived from
    /// randomness or wall-clock time, so the same input document always
    /// produces the same ids. Consumers can use it to reconcile the markdown
    /// blocks in `content` / `pages[].content` / `chunks[].content` with the
    /// structured entries in `tables[]`. `None` when the extractor did not
    /// assign one.
    ///
    /// The id is not unique per entry. Fragments on one page are merged into a
    /// single entry, but a table that runs over a page break stays one entry per
    /// page. On PDF pages read from the text layer those entries share an id when
    /// the extractor builds the page structure (Markdown, Djot or HTML output,
    /// the document structure or element results); a plain-text extraction
    /// without it does not link them. They are linked only when they are the last and first tables of
    /// consecutive pages, have the same columns and left and right edges, have
    /// no body text or heading between them, and the later one repeats the
    /// header or, where there is no header to repeat, continues the cell types.
    /// Entries that are not linked can still belong to one table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table_id: Option<String>,

    /// Paragraph styles carried by individual cells, for the cells that have one.
    ///
    /// Sparse and flat on purpose. A DOCX banner row -- row 0, one cell spanning the grid,
    /// styled `Heading1`..`Heading6` -- is what Word's navigation pane and a `TOC` field treat
    /// as the document outline, but as a table cell it reached consumers as anonymous text
    /// (GH#1587). `cells` keeps the bare text: prefixing it with `#` would put a markdown
    /// heading inside a table cell, which is invalid where it lands and would change text every
    /// existing consumer already reads. This list is the signal instead.
    ///
    /// Entries are only emitted for cells that actually carry a style, so an ordinary table
    /// serialises exactly as it did before. Indices are into `cells`. ~keep
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cell_styles: Vec<TableCellStyle>,

    /// Declared column header labels for this fragment.
    ///
    /// These may describe the first row of `cells` or be inherited from a sibling
    /// fragment (see `table_id`) whose header row is absent here, so a single
    /// fragment is interpretable in isolation. `None` when no column headers
    /// could be determined.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<Vec<String>>,

    /// Whether the first row of `cells` can be a header row.
    ///
    /// `false` when the extractor proved the table has none (native-PDF, Org and Typst tables
    /// without a header row, CSV without a detected header): Markdown then has an empty header row
    /// and no cell is marked as a header. `true` does not by itself declare a header; `columns`
    /// does. Absent in JSON from earlier releases, which reads as `true`.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub has_header: bool,

    /// Inline equations and inline markup (emphasis, code, links, scripts, underline and
    /// strikethrough) of individual cells, for the cells that have one.
    ///
    /// Sparse and flat like [`Table::cell_styles`]: `cells` keeps the plain text, and
    /// [`crate::table_to_markdown`] applies these on top of it. Entries are ordered by row and
    /// column. ~keep
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cell_annotations: Vec<TableCellAnnotation>,

    /// Internal: what the OCR read of the page holds at this table. `None` for a table with no such
    /// read, and in every derived document. It is never serialized. `pub` because callers build a table with
    /// `..Default::default()`, which a private field forbids. ~keep
    #[doc(hidden)]
    #[serde(skip)]
    #[cfg_attr(feature = "api", schema(ignore))]
    #[cfg_attr(alef, alef(skip))]
    pub ocr_read: TableOcrRead,
}

/// The place of an OCR read on a [`Table`]. Any two are equal, on purpose: the read is a note for
/// the page assembly and not content of the table. A table fresh from an OCR backend must equal the
/// same table built by hand, or read back from JSON, where the read is absent. ~keep
#[doc(hidden)]
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default)]
pub struct TableOcrRead(pub(crate) Option<Arc<OcrTableRead>>);

impl TableOcrRead {
    #[cfg(all(pdf_ocr, feature = "layout-detection"))]
    pub(crate) fn recognized_layout(rows: Vec<Vec<LayoutOcrWord>>) -> Self {
        Self(Some(Arc::new(OcrTableRead {
            layout_words: Some(rows),
            ..Default::default()
        })))
    }

    /// The same record with the words that the cells of the table print and whether these are all of
    /// them. `layout_words` keeps its rows: it leaves words out where a line of the page is not proven,
    /// and these words are every word of the cells. ~keep
    #[cfg(all(pdf_ocr, feature = "layout-detection"))]
    pub(crate) fn with_cell_words(mut self, (cell_words, cell_words_complete): (Vec<OcrCellWord>, bool)) -> Self {
        if let Some(read) = self.0.as_mut() {
            let read = Arc::make_mut(read);
            (read.cell_words, read.cell_words_complete) = (cell_words, cell_words_complete);
        }
        self
    }

    #[cfg(feature = "pdf")]
    pub(crate) fn layout_words(&self) -> Option<&[Vec<LayoutOcrWord>]> {
        self.0.as_deref()?.layout_words.as_deref()
    }

    #[cfg(feature = "pdf")]
    pub(crate) fn backend_read(&self) -> Option<&OcrTableRead> {
        self.0.as_deref().filter(|read| read.layout_words.is_none())
    }
}

impl PartialEq for TableOcrRead {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// Forget the words that the cells of each table print. A step that turns or mirrors the frame of a
/// read calls this: the places of the words are parts of the frame as it was read, and after the
/// step they point at other words of the page. A table without these words stays on the page and
/// holds no word of another table. A step that only scales the frame keeps them. ~keep
#[cfg(pdf_ocr)]
#[track_caller]
pub(crate) fn forget_ocr_cell_words(tables: &mut [Arc<Table>]) {
    let trace = std::env::var_os("XBERG_PROOF_6136_TABLES").is_some();
    let (records_before, words_before, complete_before) =
        tables
            .iter()
            .fold((0_usize, 0_usize, 0_usize), |(records, words, complete), table| {
                let Some(read) = table.ocr_read.0.as_deref() else {
                    return (records, words, complete);
                };
                (
                    records + usize::from(!read.cell_words.is_empty() || read.cell_words_complete),
                    words + read.cell_words.len(),
                    complete + usize::from(read.cell_words_complete),
                )
            });
    if trace && records_before != 0 {
        eprintln!(
            "proof6136 transform=forget_ocr_cell_words caller_line={} tables={} records_before={records_before} words_before={words_before} complete_before={complete_before}",
            std::panic::Location::caller().line(),
            tables.len()
        );
    }
    for table in tables.iter_mut() {
        let has_words = |read: &Arc<OcrTableRead>| !read.cell_words.is_empty() || read.cell_words_complete;
        if table.ocr_read.0.as_ref().is_some_and(has_words)
            && let Some(read) = Arc::make_mut(table).ocr_read.0.as_mut()
        {
            let read = Arc::make_mut(read);
            read.cell_words.clear();
            read.cell_words_complete = false;
        }
    }
    if trace && records_before != 0 {
        let records_after = tables
            .iter()
            .filter(|table| {
                table
                    .ocr_read
                    .0
                    .as_deref()
                    .is_some_and(|read| !read.cell_words.is_empty() || read.cell_words_complete)
            })
            .count();
        eprintln!(
            "proof6136 transform=forget_ocr_cell_words caller_line={} records_after={records_after}",
            std::panic::Location::caller().line()
        );
    }
}

/// The lines of an OCR read of a page, sorted by their place at one table of that page. The page
/// assembly drops a line of text only when this record shows that the table prints it. ~keep
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct OcrTableRead {
    /// Source words printed by a recognized layout table, grouped by the original physical row.
    /// An empty receipt still identifies a layout table whose paragraph ownership is unproved.
    #[cfg(feature = "pdf")]
    pub layout_words: Option<Vec<Vec<LayoutOcrWord>>>,
    /// The lines with their centre in the box of the table.
    pub inside: Vec<String>,
    /// All other lines of the page.
    pub outside: Vec<String>,
    /// The words of `outside` with their own centre in the box.
    pub strays: Vec<String>,
    /// The words of the read that the cells of the table print, each with its place on the page. A
    /// word in doubt is not here: the read has it more often at the table than the cells print it.
    pub cell_words: Vec<OcrCellWord>,
    /// Whether `cell_words` holds every word that the cells print. Only such a table can leave the
    /// page for another table that holds its words.
    pub cell_words_complete: bool,
}

/// One word of an OCR read with its place on the page: `[left, top, right, bottom]` as parts of
/// the page side, where 65535 is the full side. Two tables that print the same word of the read
/// hold the same text at the same place, whatever frame each of them was built in. ~keep
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OcrCellWord {
    pub text: String,
    pub bounds: [u16; 4],
}

/// Each helper is built only where a table records its words: in the OCR backends, and where the layout
/// model builds a table from OCR words. The `ocr` module holds both callers, and it needs `ocr` or
/// `ocr-wasm`; the layout model records the words of a table only for a PDF page. ~keep
impl OcrCellWord {
    /// `bounds` are `[left, top, right, bottom]` in a frame of `width` by `height`.
    #[cfg(any(feature = "ocr", all(feature = "layout-detection", feature = "ocr-wasm")))]
    pub(crate) fn placed(text: &str, bounds: [f64; 4], (width, height): (f64, f64)) -> Self {
        let part = |value: f64, side: f64| (value / side * 65535.0).round().clamp(0.0, 65535.0) as u16;
        Self {
            text: text.trim().to_string(),
            bounds: [
                part(bounds[0], width),
                part(bounds[1], height),
                part(bounds[2], width),
                part(bounds[3], height),
            ],
        }
    }

    /// The words of `at_table`, the words of the read at a table, that `cells` print, and whether these
    /// are all the words of the cells. A word that the read has more often at the table than the cells
    /// print it is left out, each copy of it: the table does not say which copy it dropped. Cells that
    /// print no word have no record to complete. ~keep
    #[cfg(any(
        feature = "ocr",
        all(feature = "layout-detection", feature = "ocr-wasm", feature = "pdf")
    ))]
    pub(crate) fn printed_by(cells: &[Vec<String>], at_table: Vec<Self>) -> (Vec<Self>, bool) {
        use std::collections::HashMap;
        let mut printed: HashMap<&str, usize> = HashMap::new();
        for word in cells.iter().flatten().flat_map(|cell| cell.split_whitespace()) {
            *printed.entry(word).or_default() += 1;
        }
        let mut read: HashMap<String, usize> = HashMap::new();
        for word in &at_table {
            *read.entry(word.text.clone()).or_default() += 1;
        }
        let complete = !printed.is_empty() && printed.iter().all(|(word, count)| read.get(*word) == Some(count));
        let is_printed = |word: &Self| printed.get(&*word.text).is_some_and(|count| read[&word.text] <= *count);
        (at_table.into_iter().filter(is_printed).collect(), complete)
    }
}

/// A positioned source word actually assigned to a retained layout table cell.
#[cfg(any(
    feature = "pdf",
    all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm"))
))]
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LayoutOcrWord {
    pub(crate) text: Box<str>,
    pub(crate) bounds: BoundingBox,
}

/// An inline annotation of a single table cell's text, located by grid position.
///
/// `annotation` holds byte offsets into `cells[row][col]`. See [`Table::cell_annotations`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct TableCellAnnotation {
    /// Zero-indexed row of the annotated cell.
    pub row: u32,
    /// Zero-indexed column of the annotated cell.
    pub col: u32,
    /// The annotated byte range and its kind.
    pub annotation: TextAnnotation,
}

fn default_true() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

impl Default for Table {
    fn default() -> Self {
        Self {
            cells: Vec::new(),
            page_number: 0,
            bounding_box: None,
            table_id: None,
            cell_styles: Vec::new(),
            columns: None,
            has_header: true,
            cell_annotations: Vec::new(),
            ocr_read: TableOcrRead::default(),
        }
    }
}

/// Render a table as a GitHub-flavoured Markdown pipe table.
///
/// A pure function of the serialized [`Table`] fields (`cells`, `has_header` and
/// `cell_annotations`), so it returns the same text before and after a JSON round trip. Every row
/// is padded to the widest row, and `|` and line breaks inside a cell are escaped. An empty grid
/// renders as the empty string.
///
/// A table with `cell_annotations` is written by the document renderer, which also escapes
/// Markdown punctuation in its cells, whatever `ExtractionConfig::escape_markdown` was.
/// Annotations of other kinds than the ones [`Table::cell_annotations`] lists, and ranges that do
/// not fit their cell, are not applied.
pub fn table_to_markdown(table: &Table) -> String {
    crate::rendering::table_to_markdown(table)
}

impl Table {
    /// Drop the annotations of cells whose text differs from `before`: their byte ranges no
    /// longer index it.
    #[cfg_attr(
        not(any(
            feature = "redaction",
            feature = "translation",
            feature = "ocr",
            feature = "ocr-wasm",
            feature = "ocr-pipeline"
        )),
        allow(dead_code)
    )]
    pub(crate) fn drop_stale_cell_annotations(&mut self, before: &[Vec<String>]) {
        fn cell<'a>(grid: &'a [Vec<String>], record: &TableCellAnnotation) -> Option<&'a String> {
            grid.get(record.row as usize)?.get(record.col as usize)
        }
        let cells = &self.cells;
        self.cell_annotations
            .retain(|record| cell(cells, record) == cell(before, record));
    }

    /// Whether the first row of `cells` is a declared header row: `has_header` does not rule
    /// one out and `columns` names exactly that row.
    pub(crate) fn has_header_row(&self) -> bool {
        let (Some(columns), Some(first_row)) = (self.columns.as_ref(), self.cells.first()) else {
            return false;
        };
        self.has_header
            && !columns.is_empty()
            && first_row.len() == columns.len()
            && columns.iter().any(|column| !column.trim().is_empty())
            && first_row
                .iter()
                .zip(columns)
                .all(|(cell, column)| cell.trim() == column.trim())
    }
}

/// The paragraph style a single table cell's text carries, located by grid position.
///
/// Flat rather than a nested `Vec<Vec<Option<..>>>`: the nested shape marshals badly across the
/// FFI bindings, and the data is sparse anyway. See [`Table::cell_styles`]. ~keep
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct TableCellStyle {
    /// Zero-indexed row of the cell this style belongs to.
    pub row: u32,
    /// Zero-indexed column of the cell this style belongs to.
    pub col: u32,
    /// Outline level 1-6 when the style resolves to a heading, otherwise `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading_level: Option<u8>,
    /// Human-readable style name, e.g. `heading 2`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style_name: Option<String>,
}

/// Check that retained geometry still describes the dense table after table repair.
pub(crate) fn native_grid_matches_table(table: &Table, grid: &TableGrid) -> bool {
    validated_table_grid_occupancy(table, grid).is_some()
}

pub(crate) fn validated_table_grid_occupancy(table: &Table, grid: &TableGrid) -> Option<Vec<Vec<bool>>> {
    if grid.rows == 0
        || grid.cols == 0
        || grid.rows as usize != table.cells.len()
        || table.cells.iter().any(|row| row.len() != grid.cols as usize)
    {
        return None;
    }

    let mut occupied = vec![vec![false; grid.cols as usize]; grid.rows as usize];
    let mut nonempty_anchors = 0;
    for cell in &grid.cells {
        let row_end = cell.row.checked_add(cell.row_span)?;
        let col_end = cell.col.checked_add(cell.col_span)?;
        if cell.row_span == 0 || cell.col_span == 0 || row_end > grid.rows || col_end > grid.cols {
            return None;
        }
        if table.cells[cell.row as usize][cell.col as usize] != cell.content {
            return None;
        }
        nonempty_anchors += usize::from(!cell.content.is_empty());
        for row in cell.row..row_end {
            for col in cell.col..col_end {
                let slot = &mut occupied[row as usize][col as usize];
                let covered_text =
                    (row != cell.row || col != cell.col) && !table.cells[row as usize][col as usize].is_empty();
                if *slot || covered_text {
                    return None;
                }
                *slot = true;
            }
        }
    }
    (nonempty_anchors == table.cells.iter().flatten().filter(|text| !text.is_empty()).count()).then_some(occupied)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_with_its_read_equals_the_same_table_without_it_and_serializes_the_same() {
        let plain = Table {
            cells: vec![vec!["Ada".to_owned(), "38".to_owned()]],
            ..Default::default()
        };
        let mut with_read = plain.clone();
        with_read.ocr_read = TableOcrRead(Some(Arc::new(OcrTableRead {
            inside: vec!["Ada 38".to_owned()],
            ..Default::default()
        })));
        assert_eq!(with_read, plain);
        assert_eq!(
            serde_json::to_string(&with_read).unwrap(),
            serde_json::to_string(&plain).unwrap()
        );
    }

    fn grid(rows: &[&[&str]]) -> Vec<Vec<String>> {
        rows.iter()
            .map(|row| row.iter().map(|cell| (*cell).to_owned()).collect())
            .collect()
    }

    #[test]
    fn table_to_markdown_renders_a_headed_table() {
        let cells = grid(&[&["Name", "Note"], &["a|b", "line\nbreak"], &["short"]]);
        let table = Table {
            cells,
            ..Default::default()
        };
        assert_eq!(
            table_to_markdown(&table),
            "| Name | Note |\n| --- | --- |\n| a\\|b | line<br>break |\n| short |  |\n"
        );
    }

    #[test]
    fn headerless_table_renders_an_empty_header_row() {
        let table = Table {
            cells: grid(&[&["1", "2"], &["3", "4"]]),
            has_header: false,
            ..Default::default()
        };
        assert_eq!(
            table_to_markdown(&table),
            "|  |  |\n| --- | --- |\n| 1 | 2 |\n| 3 | 4 |\n"
        );
        assert_eq!(
            table_to_markdown(&Table {
                has_header: false,
                ..Default::default()
            }),
            ""
        );
    }

    #[test]
    fn table_without_has_header_key_reads_as_headed() {
        let table: Table = serde_json::from_str(r#"{"cells":[["A"],["B"]],"markdown":"","page_number":1}"#).unwrap();
        assert!(table.has_header);
        assert_eq!(table_to_markdown(&table), "| A |\n| --- |\n| B |\n");
        let headed = serde_json::to_value(&table).unwrap();
        assert!(headed.get("has_header").is_none(), "{headed}");
        let headerless = serde_json::to_value(Table {
            has_header: false,
            ..table
        })
        .unwrap();
        assert_eq!(headerless["has_header"], false);
    }

    #[test]
    fn has_header_false_overrides_columns_that_name_the_first_row() {
        let table = Table {
            cells: grid(&[&["A", "B"], &["1", "2"]]),
            columns: Some(vec!["A".to_owned(), "B".to_owned()]),
            has_header: false,
            ..Default::default()
        };
        assert!(!table.has_header_row());
    }

    #[test]
    fn table_to_markdown_applies_cell_annotations_to_plain_cells() {
        let annotated = |has_header| Table {
            cells: grid(&[&["x2", "H2O"], &["a|b", "plain"]]),
            has_header,
            cell_annotations: vec![
                TableCellAnnotation {
                    row: 0,
                    col: 0,
                    annotation: crate::types::builder::superscript(1, 2),
                },
                TableCellAnnotation {
                    row: 0,
                    col: 1,
                    annotation: crate::types::builder::subscript(1, 2),
                },
            ],
            ..Default::default()
        };
        assert_eq!(
            table_to_markdown(&annotated(true)),
            "| x<sup>2</sup> | H<sub>2</sub>O |\n| --- | --- |\n| a\\|b | plain |\n"
        );
        assert_eq!(
            table_to_markdown(&annotated(false)),
            "|  |  |\n| --- | --- |\n| x<sup>2</sup> | H<sub>2</sub>O |\n| a\\|b | plain |\n"
        );
        let restored: Table = serde_json::from_str(&serde_json::to_string(&annotated(true)).unwrap()).unwrap();
        assert_eq!(table_to_markdown(&restored), table_to_markdown(&annotated(true)));
    }

    #[test]
    fn table_to_markdown_applies_link_and_code_cell_annotations() {
        let table = Table {
            cells: grid(&[&["Name", "Where"], &["guide", "See the guide"], &["call", "Use run()"]]),
            cell_annotations: vec![
                TableCellAnnotation {
                    row: 1,
                    col: 1,
                    annotation: crate::types::builder::link(4, 13, "https://example.com/guide", None),
                },
                TableCellAnnotation {
                    row: 2,
                    col: 1,
                    annotation: crate::types::builder::code(4, 9),
                },
            ],
            ..Default::default()
        };
        assert_eq!(
            table_to_markdown(&table),
            "| Name | Where |\n| --- | --- |\n| guide | See [the guide](https://example.com/guide) |\n| call | Use `run()` |\n"
        );
    }

    #[test]
    fn table_to_markdown_is_stable_across_a_json_round_trip() {
        for has_header in [true, false] {
            let table = Table {
                cells: grid(&[&["A", "B|C"], &["d\ne", ""]]),
                has_header,
                ..Default::default()
            };
            let restored: Table = serde_json::from_str(&serde_json::to_string(&table).unwrap()).unwrap();
            assert_eq!(table_to_markdown(&restored), table_to_markdown(&table));
        }
    }

    #[test]
    fn physical_header_requires_matching_nonblank_declared_cells() {
        type HeaderCase<'a> = (&'a [&'a str], Option<&'a [&'a str]>, bool);
        let cases: &[HeaderCase<'_>] = &[
            (&["A", "B"], None, false),
            (&[], Some(&[]), false),
            (&[" ", ""], Some(&["", " "]), false),
            (&["A", "B"], Some(&["Known A", "Known B"]), false),
            (&["A", "B"], Some(&["A"]), false),
            (&["A"], Some(&["A", "B"]), false),
            (&["A", "B"], Some(&["A", "B"]), true),
            (&[" A ", " B"], Some(&["A", "B "]), true),
            (&["", "B"], Some(&["", "B"]), true),
        ];
        for (first_row, columns, expected) in cases {
            let table = Table {
                cells: vec![first_row.iter().map(|cell| (*cell).to_owned()).collect()],
                columns: columns.map(|columns| columns.iter().map(|column| (*column).to_owned()).collect()),
                ..Default::default()
            };
            assert_eq!(table.has_header_row(), *expected, "{table:?}");
        }
        assert!(
            !Table {
                columns: Some(vec!["A".to_owned()]),
                ..Default::default()
            }
            .has_header_row()
        );
    }

    #[test]
    fn test_table_with_bounding_box_serialization() {
        let table = Table {
            cells: vec![
                vec!["A".to_string(), "B".to_string()],
                vec!["C".to_string(), "D".to_string()],
            ],
            page_number: 1,
            bounding_box: Some(BoundingBox {
                x0: 50.0,
                y0: 100.0,
                x1: 500.0,
                y1: 700.0,
            }),
            ..Default::default()
        };

        let json = serde_json::to_string(&table).unwrap();
        assert!(!json.contains("\"markdown\""));
        assert!(json.contains("\"bounding_box\""));
        assert!(json.contains("\"x0\":50.0"));
        assert!(json.contains("\"y1\":700.0"));

        let deserialized: Table = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.page_number, 1);
        assert!(deserialized.bounding_box.is_some());
        let bbox = deserialized.bounding_box.unwrap();
        assert_eq!(bbox.x0, 50.0);
        assert_eq!(bbox.y0, 100.0);
        assert_eq!(bbox.x1, 500.0);
        assert_eq!(bbox.y1, 700.0);
    }

    #[test]
    fn test_table_without_bounding_box_serialization() {
        let table = Table {
            cells: vec![vec!["X".to_string()]],
            page_number: 2,
            bounding_box: None,
            ..Default::default()
        };

        let json = serde_json::to_string(&table).unwrap();
        assert!(!json.contains("bounding_box"));

        let deserialized: Table = serde_json::from_str(&json).unwrap();
        assert!(deserialized.bounding_box.is_none());
    }

    #[test]
    fn test_table_deserialization_without_bounding_box_field() {
        let json = r#"{"cells":[["A","B"]],"markdown":"| A | B |","page_number":1}"#;
        let table: Table = serde_json::from_str(json).unwrap();
        assert!(table.bounding_box.is_none());
        assert_eq!(table.page_number, 1);
    }

    #[test]
    fn test_table_bounding_box_clone_and_debug() {
        let table = Table {
            cells: vec![],
            page_number: 1,
            bounding_box: Some(BoundingBox {
                x0: 10.0,
                y0: 20.0,
                x1: 30.0,
                y1: 40.0,
            }),
            ..Default::default()
        };

        let cloned = table.clone();
        assert_eq!(cloned.bounding_box, table.bounding_box);

        let debug = format!("{:?}", table);
        assert!(debug.contains("bounding_box"));
    }

    #[test]
    fn test_table_bounding_box_values_preserved() {
        let original = Table {
            cells: vec![
                vec!["Header1".to_string(), "Header2".to_string()],
                vec!["Val1".to_string(), "Val2".to_string()],
            ],
            page_number: 3,
            bounding_box: Some(BoundingBox {
                x0: 72.0,
                y0: 200.5,
                x1: 540.0,
                y1: 600.75,
            }),
            ..Default::default()
        };

        let json_value = serde_json::to_value(&original).unwrap();
        let deserialized: Table = serde_json::from_value(json_value).unwrap();

        assert_eq!(deserialized.cells, original.cells);
        assert_eq!(deserialized.page_number, original.page_number);
        assert_eq!(deserialized.bounding_box, original.bounding_box);
    }

    #[test]
    fn test_table_id_and_columns_serialize_when_present() {
        let table = Table {
            cells: vec![
                vec!["Name".to_string(), "Age".to_string()],
                vec!["Alice".to_string(), "30".to_string()],
            ],
            page_number: 1,
            table_id: Some("table-1".to_string()),
            columns: Some(vec!["Name".to_string(), "Age".to_string()]),
            ..Default::default()
        };

        let json = serde_json::to_string(&table).unwrap();
        assert!(json.contains("\"table_id\":\"table-1\""));
        assert!(json.contains("\"columns\":[\"Name\",\"Age\"]"));

        let deserialized: Table = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.table_id.as_deref(), Some("table-1"));
        assert_eq!(deserialized.columns, Some(vec!["Name".to_string(), "Age".to_string()]));
    }

    #[test]
    fn test_table_id_and_columns_omitted_when_absent() {
        let table = Table {
            cells: vec![vec!["X".to_string()]],
            page_number: 1,
            ..Default::default()
        };

        let json = serde_json::to_string(&table).unwrap();
        assert!(!json.contains("table_id"));
        assert!(!json.contains("columns"));

        let deserialized: Table = serde_json::from_str(&json).unwrap();
        assert!(deserialized.table_id.is_none());
        assert!(deserialized.columns.is_none());
    }

    #[test]
    fn test_table_deserialization_without_table_id_or_columns_fields() {
        let json = r#"{"cells":[["A","B"]],"markdown":"| A | B |","page_number":1}"#;
        let table: Table = serde_json::from_str(json).unwrap();
        assert!(table.table_id.is_none());
        assert!(table.columns.is_none());
    }
}
