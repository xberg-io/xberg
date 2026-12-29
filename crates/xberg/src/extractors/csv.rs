//! CSV and TSV extractor.
//!
//! Parses CSV/TSV files into structured table data and clean text output.
//! Handles RFC 4180 quoted fields with embedded commas and newlines.

use std::borrow::Cow;
use std::sync::LazyLock;

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::extractors::security::SecurityBudget;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::text::utf8_validation;
use crate::types::Table;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata::{CsvMetadata, FormatMetadata, Metadata};
use async_trait::async_trait;

static DATE_RE_ISO: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^\d{4}-\d{2}-\d{2}").unwrap());
static DATE_RE_US: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^\d{1,2}/\d{1,2}/\d{2,4}").unwrap());
static DATE_RE_EU: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^\d{1,2}\.\d{1,2}\.\d{2,4}").unwrap());

#[cfg_attr(alef, alef(skip))]
/// CSV/TSV extractor with proper field parsing.
///
/// Replaces raw text passthrough with structured CSV parsing,
/// producing space-separated text output and populated `tables` field.
pub struct CsvExtractor;

impl CsvExtractor {
    pub(crate) fn new() -> Self {
        Self
    }

    /// Shared body of `extract_content` and `extract_shared`: `owned` is the caller's buffer when it
    /// already has one, which the blocking task takes by handle instead of a copy.
    #[cfg_attr(not(async_native), allow(unused_variables))]
    async fn extract_with_owner(
        &self,
        content: &[u8],
        owned: Option<bytes::Bytes>,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        #[cfg(async_native)]
        if offloads_borrowed(content.len())
            && let Some(runtime) = crate::core::runtime::current_global_runtime()
        {
            let content = crate::core::io::owned_or_copy(owned, content);
            let mime_type = mime_type.to_string();
            let config = config.clone();
            return crate::core::runtime::run_blocking(
                &runtime,
                config.runtime.cancel_token.clone().as_ref(),
                move |_| extract_csv_document(&content, &mime_type, &config),
            )
            .await;
        }

        extract_csv_document(content, mime_type, config)
    }
}

impl Default for CsvExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for CsvExtractor {
    fn name(&self) -> &str {
        "csv-extractor"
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

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for CsvExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        self.extract_with_owner(content, None, mime_type, config).await
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        self.extract_with_owner(&content, Some(content.clone()), mime_type, config)
            .await
    }

    /// Reads and parses the file inside one blocking task: a large file is memory-mapped, never
    /// copied for the hop, and an async worker waits on neither the read nor the parse.
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    async fn extract_path(
        &self,
        path: &std::path::Path,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        crate::core::io::extract_path_blocking(path, mime_type, config, extract_csv_document).await
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["text/csv", "text/tab-separated-values"]
    }

    fn priority(&self) -> i32 {
        60
    }
}

/// Inputs at or above this size are parsed on the blocking pool so a large table does not hold an
/// async worker; smaller ones are cheaper inline than a copy plus a thread hop.
#[cfg(async_native)]
const INLINE_PARSE_LIMIT: usize = 256 * 1024;

#[cfg(async_native)]
pub(crate) fn offloads_borrowed(content_len: usize) -> bool {
    content_len >= INLINE_PARSE_LIMIT
}

fn extract_csv_document(content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
    tracing::debug!(format = "csv", size_bytes = content.len(), "extraction starting");
    let mut budget = SecurityBudget::from_config(config);
    let (rows, delimiter) = parse_budgeted_csv(content, mime_type, config, &mut budget)?;
    let (table, csv_metadata, content_text) = build_csv_table_and_metadata(rows, delimiter);

    let mut builder = InternalDocumentBuilder::new("csv");

    // Unlike the plain `from_utf8_lossy` used by html/rtf/text, `decode_csv_bytes`
    // cannot leave a detectable "genuinely undecodable" signal in either build (#171):
    // without `quality`, `decode_csv_bytes_fallback`'s encoding list ends in
    // windows-1252/iso-8859-1, which the WHATWG Encoding Standard defines a mapping
    // for every byte 0x00-0xFF, so it always succeeds -- the bytes are reinterpreted
    // under a (possibly wrong) encoding, never dropped, and the trailing
    // `String::from_utf8_lossy` fallback is unreachable dead code. With `quality`,
    // `crate::utils::safe_decode` returns a string that has already had every
    // replacement character stripped by its internal mojibake cleanup, so no
    // marker of the loss survives to check for here either. Neither build can be
    // told apart from a clean decode without changing that shared helper (out of
    // this extractor's scope), so no lossy-decode warning is emitted for CSV. ~keep

    let table_element = builder.push_table(table, None, None);
    builder.set_owned_text(table_element, content_text);

    let mut doc = builder.build();
    doc.mime_type = mime_type.to_string();

    doc.metadata = Metadata {
        format: Some(FormatMetadata::Csv(csv_metadata)),
        ..Default::default()
    };

    tracing::debug!(
        element_count = doc.elements.len(),
        format = "csv",
        "extraction complete"
    );
    Ok(doc)
}

/// Decodes, strips comment lines, resolves the delimiter, parses the CSV rows, and
/// accounts every row/cell against `budget`. Split out of
/// [`CsvExtractor::extract_content`] purely to shorten that method.
fn parse_budgeted_csv(
    content: &[u8],
    mime_type: &str,
    config: &ExtractionConfig,
    budget: &mut SecurityBudget,
) -> Result<(FlatRows, char)> {
    let text = decode_csv_bytes(content);
    let csv_config = config.csv.as_ref();
    let comment_prefixes: &[String] = csv_config.map(|c| c.comment_prefixes.as_slice()).unwrap_or(&[]);
    let configured_delimiter = csv_config
        .and_then(|c| c.delimiter.as_deref())
        .and_then(|d| d.chars().next());

    let filtered_text = strip_comment_lines(&text, comment_prefixes);

    let delimiter = if mime_type == "text/tab-separated-values" {
        '\t'
    } else if let Some(delimiter) = configured_delimiter {
        delimiter
    } else {
        detect_delimiter(&filtered_text)
    };

    let mut widest_row = 0usize;
    let mut charged_cells = 0usize;
    let rows = parse_csv_rows(&filtered_text, delimiter, |rows, _| {
        budget.step()?;
        let row_count = rows.row_count();
        let row = rows.last_row_cells();
        widest_row = widest_row.max(rows.row_len(row_count - 1));
        let rectangular_cells = row_count.checked_mul(widest_row).ok_or_else(|| {
            crate::XbergError::validation("CSV table dimensions overflow the supported size".to_string())
        })?;
        // ~keep Markdown pads every prior row when a wider row appears; charge that growth before retaining it (#2296).
        budget.add_cells(rectangular_cells - charged_cells)?;
        charged_cells = rectangular_cells;
        for cell in row {
            budget.check_entity(cell)?;
            budget.account_text(cell.len())?;
        }
        Ok(())
    })?;

    Ok((rows, delimiter))
}

/// Builds the rendered [`Table`] and [`CsvMetadata`] from parsed rows. Split out of
/// [`CsvExtractor::extract_content`] purely to shorten that method.
fn build_csv_table_and_metadata(rows: FlatRows, delimiter: char) -> (Table, CsvMetadata, String) {
    let row_count = rows.row_count();
    let col_count = rows.max_row_len();
    let has_header = detect_header(&rows);
    let column_types = infer_column_types(&rows, has_header);

    let content_text = render_plain_text(&rows);
    let cells = rows.into_rows();
    let columns = has_header.then(|| cells.first().cloned()).flatten();

    let table = Table {
        cells,
        page_number: 1,
        bounding_box: None,
        columns,
        has_header,
        ..Default::default()
    };

    let csv_metadata = CsvMetadata {
        row_count: row_count as u32,
        column_count: col_count as u32,
        delimiter: if delimiter != ',' {
            Some(delimiter.to_string())
        } else {
            None
        },
        has_header,
        column_types: if column_types.is_empty() {
            None
        } else {
            Some(column_types)
        },
    };

    (table, csv_metadata, content_text)
}

/// Maximum number of non-blank lines sampled by [`detect_delimiter`].
///
/// Widened from the original 10-line sample (xberg-io/xberg#164): a short
/// sample is easily dominated by a handful of narrow leading rows (e.g. a
/// title block) and picks the wrong delimiter for the rest of the file.
const DELIMITER_SAMPLE_LINES: usize = 50;

/// Auto-detect CSV delimiter using consistency-based approach.
/// Tests each candidate delimiter and picks the one producing the most
/// consistent column count across sample lines.
///
/// Blank lines and `#`-prefixed comment lines are skipped when building the
/// sample so spacer rows and leading comments don't dilute the consistency
/// score used to pick the delimiter.
///
/// When no candidate splits the first row, it is taken for a title, and each
/// candidate is scored from the first row it splits. The next row must agree
/// with the first width or start a run of shorter records with omitted trailing
/// fields. The earliest start wins. At that start, separators between quoted
/// fields are stronger evidence than a wider split. Separators that are always
/// followed by a space in data rows, as in `Lee K; Wu P`, are taken for prose.
fn detect_delimiter(text: &str) -> char {
    const CANDIDATES: &[char] = &[',', '\t', '|', ';'];
    let mut best_delimiter = ',';
    let mut best_score = (std::cmp::Reverse(usize::MAX), 0, 0);

    let sample: String = text
        .lines()
        .filter(|line| {
            let trimmed = line.trim();
            !trimmed.is_empty() && !trimmed.starts_with('#')
        })
        .take(DELIMITER_SAMPLE_LINES)
        .collect::<Vec<_>>()
        .join("\n");

    let samples: Vec<Vec<(usize, DelimiterEvidence)>> = CANDIDATES
        .iter()
        .map(|&candidate| {
            let mut rows = Vec::new();
            parse_csv_rows(&sample, candidate, |parsed, evidence| {
                rows.push((parsed.row_len(parsed.row_count() - 1), evidence));
                Ok(())
            })
            .expect("unbudgeted CSV parsing cannot fail");
            rows
        })
        .collect();
    let first_row_splits = samples
        .iter()
        .any(|rows| rows.first().is_some_and(|(width, _)| *width > 1));

    for (&candidate, rows) in CANDIDATES.iter().zip(&samples) {
        let title_rows = if first_row_splits {
            0
        } else {
            rows.iter().take_while(|(width, _)| *width <= 1).count()
        };
        let rows = &rows[title_rows..];
        let [(first_count, _), (next_count, _), tail @ ..] = rows else {
            continue;
        };
        if *first_count <= 1 {
            continue;
        }
        let mut consistent_rows = rows.iter().filter(|(width, _)| width == first_count).count();
        let mut quoted_rows = 0;
        if title_rows > 0 {
            if next_count != first_count {
                let ragged_rows = tail.iter().filter(|(width, _)| width == next_count).count();
                if *next_count <= 1 || next_count > first_count || ragged_rows == 0 {
                    continue;
                }
                consistent_rows += 1 + ragged_rows;
            }
            if !rows.iter().any(|(_, evidence)| evidence.unspaced_separator) || consistent_rows * 2 < rows.len() {
                continue;
            }
            quoted_rows = rows
                .iter()
                .filter(|(_, evidence)| evidence.separator_after_quote)
                .count();
        }
        let score = (
            std::cmp::Reverse(title_rows),
            quoted_rows,
            consistent_rows * first_count,
        );
        if score > best_score {
            best_score = score;
            best_delimiter = candidate;
        }
    }
    best_delimiter
}

/// Remove lines whose trimmed start matches one of `prefixes` from `text`.
///
/// Comment lines are dropped entirely (not just their content), so row
/// indices in the remaining data are unaffected by their removal. Preserves
/// each surviving line's original terminator (`\n` or `\r\n`) so downstream
/// CRLF handling in [`parse_csv`] is unaffected.
///
/// Returns the input unchanged (borrowed, no allocation) when `prefixes` is
/// empty — the default when [`crate::core::config::CsvConfig`] is unset —
/// so existing behavior is preserved byte-for-byte.
fn strip_comment_lines<'a>(text: &'a str, prefixes: &[String]) -> Cow<'a, str> {
    if prefixes.is_empty() {
        return Cow::Borrowed(text);
    }

    let mut result = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let trimmed_start = line.trim_start();
        let is_comment = prefixes.iter().any(|prefix| trimmed_start.starts_with(prefix.as_str()));
        if !is_comment {
            result.push_str(line);
        }
    }
    Cow::Owned(result)
}

/// Parsed CSV cells held in one text buffer: `ends[i]` is the end offset of field `i` in `data`
/// (a field starts where the previous one ends) and `row_ends[r]` is the field count up to and
/// including row `r`. Parsing allocates nothing per cell; owned cells are built once by
/// [`FlatRows::into_rows`].
#[derive(Debug, Default)]
struct FlatRows {
    data: String,
    ends: Vec<usize>,
    row_ends: Vec<usize>,
}

impl FlatRows {
    fn row_count(&self) -> usize {
        self.row_ends.len()
    }

    fn row_field_range(&self, row: usize) -> std::ops::Range<usize> {
        let start = if row == 0 { 0 } else { self.row_ends[row - 1] };
        start..self.row_ends[row]
    }

    fn row_len(&self, row: usize) -> usize {
        let range = self.row_field_range(row);
        range.end - range.start
    }

    fn max_row_len(&self) -> usize {
        (0..self.row_count()).map(|row| self.row_len(row)).max().unwrap_or(0)
    }

    fn field(&self, index: usize) -> &str {
        let start = if index == 0 { 0 } else { self.ends[index - 1] };
        &self.data[start..self.ends[index]]
    }

    fn cell(&self, row: usize, col: usize) -> Option<&str> {
        let range = self.row_field_range(row);
        (col < range.end - range.start).then(|| self.field(range.start + col))
    }

    fn row_cells(&self, row: usize) -> impl Iterator<Item = &str> {
        self.row_field_range(row).map(|index| self.field(index))
    }

    fn last_row_cells(&self) -> impl Iterator<Item = &str> {
        self.row_cells(self.row_count() - 1)
    }

    /// Builds the owned rows from the last row to the first, cutting each row off the text buffer
    /// once it is copied and returning the buffer's spare capacity as it empties, so the flat text
    /// and the owned cells are not both held in full.
    fn into_rows(mut self) -> Vec<Vec<String>> {
        let row_count = self.row_count();
        let mut rows = Vec::with_capacity(row_count);
        for row in (0..row_count).rev() {
            let range = self.row_field_range(row);
            let row_start = if range.start == 0 {
                0
            } else {
                self.ends[range.start - 1]
            };
            let cells: Vec<String> = range.map(|index| self.field(index).to_owned()).collect();
            self.data.truncate(row_start);
            if self.data.capacity() > SHRINK_FLOOR && self.data.capacity() >= 2 * self.data.len() {
                self.data.shrink_to_fit();
            }
            rows.push(cells);
        }
        rows.reverse();
        rows
    }
}

/// Spare text capacity below this is not worth a reallocation while the flat buffer drains.
const SHRINK_FLOOR: usize = 64 * 1024;

/// Row access shared by the flat parse buffer and owned rows.
trait CsvRows {
    fn row_count(&self) -> usize;
    fn row_len(&self, row: usize) -> usize;
    fn cell(&self, row: usize, col: usize) -> Option<&str>;

    fn max_row_len(&self) -> usize {
        (0..self.row_count()).map(|row| self.row_len(row)).max().unwrap_or(0)
    }

    fn row_cells(&self, row: usize) -> impl Iterator<Item = &str> {
        (0..self.row_len(row)).filter_map(move |col| self.cell(row, col))
    }
}

impl CsvRows for FlatRows {
    fn row_count(&self) -> usize {
        FlatRows::row_count(self)
    }

    fn row_len(&self, row: usize) -> usize {
        FlatRows::row_len(self, row)
    }

    fn cell(&self, row: usize, col: usize) -> Option<&str> {
        FlatRows::cell(self, row, col)
    }
}

impl CsvRows for Vec<Vec<String>> {
    fn row_count(&self) -> usize {
        self.len()
    }

    fn row_len(&self, row: usize) -> usize {
        self[row].len()
    }

    fn cell(&self, row: usize, col: usize) -> Option<&str> {
        self[row].get(col).map(String::as_str)
    }
}

/// Parse CSV text into rows of fields, handling RFC 4180 quoted fields.
#[cfg(test)]
fn parse_csv(text: &str, delimiter: char) -> Vec<Vec<String>> {
    parse_csv_flat(text, delimiter).into_rows()
}

#[cfg(test)]
fn parse_csv_flat(text: &str, delimiter: char) -> FlatRows {
    parse_csv_rows(text, delimiter, |_, _| Ok(())).expect("unbudgeted CSV parsing cannot fail")
}

#[derive(Clone, Copy, Default)]
struct DelimiterEvidence {
    unspaced_separator: bool,
    separator_after_quote: bool,
}

/// Parses `text` into a [`FlatRows`], calling `account_row` after each row is complete (the row
/// is then the last one in the buffer).
fn parse_csv_rows(
    text: &str,
    delimiter: char,
    mut account_row: impl FnMut(&FlatRows, DelimiterEvidence) -> Result<()>,
) -> Result<FlatRows> {
    let mut rows = FlatRows {
        data: String::with_capacity(text.len()),
        ..Default::default()
    };
    let mut field_start = 0usize;
    let mut row_start_fields = 0usize;
    let mut in_quotes = false;
    let mut after_quote = false;
    let mut evidence = DelimiterEvidence::default();
    let mut chars = text.chars().peekable();

    macro_rules! end_field {
        () => {{
            rows.ends.push(rows.data.len());
            field_start = rows.data.len();
        }};
    }
    macro_rules! end_row {
        () => {{
            end_field!();
            rows.row_ends.push(rows.ends.len());
            row_start_fields = rows.ends.len();
            account_row(&rows, std::mem::take(&mut evidence))?;
        }};
    }

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    rows.data.push('"');
                    chars.next();
                } else {
                    in_quotes = false;
                    after_quote = true;
                }
            } else {
                rows.data.push(c);
            }
        } else {
            let separator_follows_quote = std::mem::take(&mut after_quote);
            match c {
                '"' if rows.data.len() == field_start => {
                    in_quotes = true;
                }
                c if c == delimiter => {
                    evidence.unspaced_separator |= chars.peek() != Some(&' ');
                    evidence.separator_after_quote |= separator_follows_quote;
                    end_field!();
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    // A genuinely blank line (e.g. a spacer row mid-file) must be kept as its
                    // own row so subsequent row indices don't shift (xberg-io/xberg#164).
                    end_row!();
                }
                '\n' => end_row!(),
                _ => {
                    rows.data.push(c);
                }
            }
        }
    }

    if rows.data.len() > field_start || rows.ends.len() > row_start_fields {
        rows.ends.push(rows.data.len());
        rows.row_ends.push(rows.ends.len());
        account_row(&rows, evidence)?;
    }

    Ok(rows)
}

/// Decode raw CSV bytes with encoding detection.
///
/// Tries UTF-8 first (zero-copy fast path). When the bytes are not valid UTF-8,
/// attempts to detect and decode using common encodings (Shift-JIS, cp932,
/// windows-1252, etc.) using encoding_rs.
///
/// When the `quality` feature is enabled, uses chardetng for more sophisticated
/// encoding detection. Without it, tries common encodings in order.
fn decode_csv_bytes(content: &[u8]) -> Cow<'_, str> {
    if let Ok(s) = utf8_validation::from_utf8(content) {
        return Cow::Borrowed(crate::utils::strip_bom(s));
    }

    #[cfg(feature = "quality")]
    {
        let mut decoded = crate::utils::safe_decode(content, None);
        if decoded.starts_with('\u{FEFF}') {
            decoded.drain(..'\u{FEFF}'.len_utf8());
        }
        Cow::Owned(decoded)
    }

    #[cfg(not(feature = "quality"))]
    {
        Cow::Owned(decode_csv_bytes_fallback(content))
    }
}

/// Fallback encoding detection for CSV files without the `quality` feature.
///
/// Tries common CSV encodings (Shift-JIS, cp932, windows-1252, etc.) in order,
/// selecting the first one that decodes without errors.
#[cfg(not(feature = "quality"))]
fn decode_csv_bytes_fallback(content: &[u8]) -> String {
    let encoding_labels = [
        "shift_jis",
        "windows-31j",
        "gb18030",
        "big5",
        "windows-1252",
        "iso-8859-1",
    ];

    for label in &encoding_labels {
        if let Some(encoding) = encoding_rs::Encoding::for_label(label.as_bytes()) {
            let (decoded, _, had_errors) = encoding.decode(content);
            if !had_errors {
                return decoded.into_owned();
            }
        }
    }

    if let Some(shift_jis) = encoding_rs::Encoding::for_label(b"shift_jis") {
        let (decoded, _, _) = shift_jis.decode(content);
        return decoded.into_owned();
    }

    String::from_utf8_lossy(content).into_owned()
}

/// Whether a CSV cell is a real number. `str::parse::<f64>` also accepts the
/// tokens "NaN", "inf", "infinity" (case-insensitive), so a header cell or a
/// column of those words would be misclassified as numeric — flipping header
/// and column-type detection (xberg-io/xberg#1223). Reject those spellings.
fn is_csv_number(cell: &str) -> bool {
    let trimmed = cell.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let lower = lower.strip_prefix(['+', '-']).unwrap_or(&lower);
    if matches!(lower, "nan" | "inf" | "infinity") {
        return false;
    }
    trimmed.parse::<f64>().is_ok()
}

/// Detect whether the first row is a header row.
///
/// Heuristic: the first row is considered a header if:
/// - There are at least 2 rows and the first row has at least 2 columns
/// - No cell in the first row looks numeric (all text/labels)
///
/// A numeric-looking first row is treated as data (headerless). An all-text
/// first row is treated as a header even when the data rows are also all text:
/// that is the dominant CSV convention, and the previous heuristic — which also
/// required at least one numeric data cell — misclassified all-text tables such
/// as `Name,City / Alice,NYC` as headerless, rendering a broken blank header row
/// (xberg-io/xberg#1369).
fn detect_header(rows: &impl CsvRows) -> bool {
    if rows.row_count() < 2 || rows.row_len(0) < 2 {
        return false;
    }

    !rows.row_cells(0).any(is_csv_number)
}

/// Infer column types by scanning the first N data rows.
///
/// Returns a vector of type strings: "numeric", "text", or "date" per column.
fn infer_column_types(rows: &impl CsvRows, has_header: bool) -> Vec<String> {
    let row_count = rows.row_count();
    if row_count == 0 {
        return Vec::new();
    }

    let col_count = rows.max_row_len();
    if col_count == 0 {
        return Vec::new();
    }

    let data_start = if has_header { 1 } else { 0 };
    let scan_end = row_count.min(data_start + 20);
    if data_start >= scan_end {
        return vec!["text".to_string(); col_count];
    }

    let date_patterns: &[&regex::Regex] = &[&DATE_RE_ISO, &DATE_RE_US, &DATE_RE_EU];

    (0..col_count)
        .map(|col_idx| {
            let mut numeric_count = 0usize;
            let mut date_count = 0usize;
            let mut non_empty_count = 0usize;

            for row in data_start..scan_end {
                let cell = rows.cell(row, col_idx).map(str::trim).unwrap_or("");
                if cell.is_empty() {
                    continue;
                }
                non_empty_count += 1;

                if is_csv_number(cell) {
                    numeric_count += 1;
                } else {
                    for re in date_patterns {
                        if re.is_match(cell) {
                            date_count += 1;
                            break;
                        }
                    }
                }
            }

            if non_empty_count == 0 {
                "text".to_string()
            } else if numeric_count * 2 >= non_empty_count {
                "numeric".to_string()
            } else if date_count * 2 >= non_empty_count {
                "date".to_string()
            } else {
                "text".to_string()
            }
        })
        .collect()
}

/// Render rows as canonical space-separated plain text for `result.content`.
///
/// Matches `rendering::common::render_table_plain` except that rows where every
/// cell is empty after trimming are omitted entirely, rather than surviving as a
/// blank-looking line of bare separators. The Markdown table and `result.tables`
/// keep such rows, since they still convey real structure there.
fn render_plain_text(rows: &impl CsvRows) -> String {
    let mut out = String::new();
    for row in 0..rows.row_count() {
        if rows.row_cells(row).all(|cell| cell.trim().is_empty()) {
            continue;
        }
        for (col, cell) in rows.row_cells(row).enumerate() {
            if col > 0 {
                out.push(' ');
            }
            out.push_str(cell);
        }
        out.push('\n');
    }
    out
}

/// Build a Markdown table from parsed rows.
#[cfg(test)]
fn build_markdown_table(rows: &impl CsvRows, has_header: bool) -> String {
    if rows.row_count() == 0 {
        return String::new();
    }

    let col_count = rows.max_row_len();
    if col_count == 0 {
        return String::new();
    }

    let mut markdown = String::new();
    if !has_header {
        markdown.push('|');
        for _ in 0..col_count {
            markdown.push_str("  |");
        }
        markdown.push('\n');
        markdown.push('|');
        for _ in 0..col_count {
            markdown.push_str(" --- |");
        }
        markdown.push('\n');
    }

    for i in 0..rows.row_count() {
        markdown.push('|');
        for j in 0..col_count {
            let cell = rows.cell(i, j).map(str::trim).unwrap_or("");
            markdown.push(' ');
            crate::rendering::common::push_escaped_cell(&mut markdown, cell);
            markdown.push_str(" |");
        }
        markdown.push('\n');

        if has_header && i == 0 {
            markdown.push('|');
            for _ in 0..col_count {
                markdown.push_str(" --- |");
            }
            markdown.push('\n');
        }
    }

    markdown
}

#[cfg(test)]
mod tests;
