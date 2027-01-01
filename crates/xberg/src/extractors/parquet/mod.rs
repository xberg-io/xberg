//! Apache Parquet scalar-row extraction.
//!
//! The reader is written for untrusted input. Every length, count and offset in the file is checked
//! against the bytes that are really there and against [`SecurityLimits`] before it sizes an
//! allocation, one page at a time is held decompressed, and the output cells are charged before the
//! first row is decoded.

mod encoding;
mod metadata;
mod page;
mod thrift;
mod value;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use async_trait::async_trait;

use self::metadata::{Column, FileMetadata, RowGroup, quoted};
use self::page::ColumnReader;
use self::value::CellText;
use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::diagnostics;
use crate::core::mime::PARQUET_MIME_TYPE;
use crate::error::XbergError;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::security::{ArchiveBudget, SecurityBudget, SecurityError, SecurityLimits};
use crate::types::Table;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;

const WARNING_SOURCE: &str = "parquet";
const MAGIC: &[u8; 4] = b"PAR1";
/// Trailing magic of a file whose footer is encrypted.
const ENCRYPTED_FOOTER_MAGIC: &[u8; 4] = b"PARE";
/// The footer length and the trailing magic.
const TRAILER_LEN: usize = size_of::<u32>() + MAGIC.len();
/// Decompressed bytes below which the compression ratio is not checked: columns of repeated values
/// compress far beyond 100:1, and output this small is bounded by its size.
const RATIO_FLOOR: usize = 32 * 1024 * 1024;

/// Extracts the top-level scalar columns of Parquet files.
#[cfg_attr(alef, alef(skip))]
pub struct ParquetExtractor;

impl ParquetExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for ParquetExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for ParquetExtractor {
    fn name(&self) -> &str {
        "parquet-extractor"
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
impl InternalDocumentExtractor for ParquetExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        _mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_document(content, config)
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[PARQUET_MIME_TYPE]
    }

    fn priority(&self) -> i32 {
        50
    }
}

/// The limits of one extraction and what it has used of them.
struct Budget {
    security: SecurityBudget,
    max_page_bytes: usize,
    max_ratio: usize,
    max_decompressed: usize,
    compressed: usize,
    decompressed: usize,
    /// Bytes before the footer that no page has used yet.
    unread_pages: usize,
    /// Shared with the archive or message this file was found in.
    container: Option<Arc<ArchiveBudget>>,
}

impl Budget {
    fn new(limits: &SecurityLimits, config: &ExtractionConfig, page_bytes: usize) -> Self {
        Self {
            security: SecurityBudget::from_limits(limits).with_cancel(config.runtime.cancel_token.as_ref()),
            max_page_bytes: limits.max_content_size,
            max_ratio: limits.max_compression_ratio,
            max_decompressed: limits.max_archive_size,
            compressed: 0,
            decompressed: 0,
            unread_pages: page_bytes,
            container: config.runtime.archive_budget.clone(),
        }
    }

    /// Charge a page and its header. Call before decoding the page.
    ///
    /// The pages of a valid file do not overlap. Without this, many small chunks could point at one
    /// large page and have it decoded again for each of them.
    fn charge_page(&mut self, len: usize) -> Result<()> {
        self.unread_pages = self
            .unread_pages
            .checked_sub(len)
            .ok_or_else(|| malformed("its column chunks overlap"))?;
        Ok(())
    }

    /// Charge one compressed block. Call before allocating its output.
    fn charge_decompression(&mut self, compressed: usize, decompressed: usize) -> Result<()> {
        if decompressed > self.max_page_bytes {
            return Err(SecurityError::ContentTooLarge {
                size: decompressed,
                max: self.max_page_bytes,
            }
            .into());
        }
        self.compressed = self.compressed.saturating_add(compressed);
        self.decompressed = self.decompressed.saturating_add(decompressed);
        if self.decompressed > self.max_decompressed {
            return Err(SecurityError::ArchiveTooLarge {
                size: self.decompressed as u64,
                max: self.max_decompressed,
            }
            .into());
        }
        if self.decompressed > RATIO_FLOOR && self.decompressed / self.compressed.max(1) > self.max_ratio {
            return Err(SecurityError::ZipBombDetected {
                compressed_size: self.compressed as u64,
                uncompressed_size: self.decompressed as u64,
                ratio: self.decompressed as f64 / self.compressed.max(1) as f64,
            }
            .into());
        }
        if let Some(container) = &self.container {
            container.charge_decompressed(decompressed)?;
        }
        Ok(())
    }
}

fn malformed(detail: impl std::fmt::Display) -> XbergError {
    XbergError::parsing(format!("Malformed Parquet file: {detail}"))
}

fn unsupported(detail: impl std::fmt::Display) -> XbergError {
    XbergError::parsing(format!("Unsupported Parquet file: {detail}"))
}

/// The bytes before the footer, and the footer.
fn split_footer(content: &[u8]) -> Result<(&[u8], &[u8])> {
    if content.starts_with(ENCRYPTED_FOOTER_MAGIC) {
        return Err(unsupported("the footer is encrypted"));
    }
    if !content.starts_with(MAGIC) {
        return Err(malformed("the PAR1 header is missing"));
    }
    let trailer_start = content
        .len()
        .checked_sub(TRAILER_LEN)
        .filter(|start| *start >= MAGIC.len())
        .ok_or_else(|| malformed("the footer is missing"))?;
    let (body, trailer) = content.split_at(trailer_start);
    let (length, magic) = trailer.split_at(size_of::<u32>());
    if magic != MAGIC {
        return Err(malformed("the PAR1 trailer is missing, so the file is truncated"));
    }
    let length = length
        .iter()
        .rev()
        .fold(0_usize, |value, byte| (value << 8) | usize::from(*byte));
    let footer_start = body
        .len()
        .checked_sub(length)
        .filter(|start| *start >= MAGIC.len())
        .ok_or_else(|| malformed("the footer length exceeds the file"))?;
    Ok(body.split_at(footer_start))
}

fn extract_document(content: &[u8], config: &ExtractionConfig) -> Result<InternalDocument> {
    let limits = config.security_limits.clone().unwrap_or_default();
    if content.len() > limits.max_content_size {
        return Err(SecurityError::ContentTooLarge {
            size: content.len(),
            max: limits.max_content_size,
        }
        .into());
    }
    let (data, footer) = split_footer(content)?;
    let mut budget = Budget::new(&limits, config, data.len());
    let metadata = FileMetadata::parse(footer, &mut budget.security)?;

    let mut builder = InternalDocumentBuilder::new("parquet");
    builder.set_mime_type(PARQUET_MIME_TYPE);
    if metadata.omitted_columns.count > 0 {
        if metadata.columns.is_empty() {
            return Err(unsupported("it has only nested columns, which are not extracted"));
        }
        builder.add_warning(diagnostics::warning(
            WARNING_SOURCE,
            format!(
                "Nested columns are not extracted and were left out: {}",
                metadata.omitted_columns.describe()
            ),
        ));
    }
    if metadata.columns.is_empty() {
        return Ok(builder.build());
    }

    let (cells, replaced_columns) = read_cells(data, &metadata, &mut budget)?;
    if !replaced_columns.is_empty() {
        builder.add_warning(diagnostics::warning(
            WARNING_SOURCE,
            format!(
                "Text columns with invalid UTF-8, where the undecodable bytes were replaced: {}",
                diagnostics::format_entry_list(&replaced_columns)
            ),
        ));
    }
    budget
        .security
        .account_text(crate::rendering::common::table_markdown_len(&cells))?;
    let columns = Some(cells[0].clone());
    builder.push_table(
        Table {
            cells,
            columns,
            ..Default::default()
        },
        None,
        None,
    );
    Ok(builder.build())
}

/// The header row and every data row, and the names of the columns with undecodable text.
fn read_cells(
    data: &[u8],
    metadata: &FileMetadata<'_>,
    budget: &mut Budget,
) -> Result<(Vec<Vec<String>>, Vec<String>)> {
    let width = metadata.columns.len();
    // The whole table is charged before a row is allocated.
    let cell_count = metadata
        .row_count
        .checked_add(1)
        .and_then(|rows| rows.checked_mul(width))
        .unwrap_or(usize::MAX);
    budget.security.add_cells(cell_count)?;

    let mut header = Vec::with_capacity(width);
    for column in &metadata.columns {
        budget.security.check_entity(column.name)?;
        budget.security.account_text(column.name.len())?;
        header.push(column.name.to_string());
    }
    let mut cells = vec![header];
    let mut texts: Vec<CellText> = metadata.columns.iter().map(CellText::new).collect();

    let mut row_groups = metadata.row_groups()?;
    while let Some(group) = row_groups.next_group(&metadata.columns, &mut budget.security)? {
        read_row_group(data, &metadata.columns, &group, &mut cells, &mut texts, budget)?;
    }
    if cells.len() - 1 != metadata.row_count {
        return Err(malformed(format!(
            "the footer declares {} rows but its row groups hold {}",
            metadata.row_count,
            cells.len() - 1
        )));
    }

    let mut replaced_columns = Vec::new();
    for (index, text) in texts.iter().enumerate() {
        text.finish(&mut cells[1..], index);
        if text.replaced_bytes() {
            replaced_columns.push(quoted(metadata.columns[index].name));
        }
    }
    Ok((cells, replaced_columns))
}

fn read_row_group(
    data: &[u8],
    columns: &[Column<'_>],
    group: &RowGroup,
    cells: &mut Vec<Vec<String>>,
    texts: &mut [CellText],
    budget: &mut Budget,
) -> Result<()> {
    let first_row = cells.len();
    // `next_group` keeps the running total within the row count that was charged.
    cells.resize_with(first_row + group.row_count, || vec![String::new(); columns.len()]);
    if group.row_count == 0 {
        return Ok(());
    }
    for (index, (column, chunk)) in columns.iter().zip(&group.chunks).enumerate() {
        let text = &mut texts[index];
        let rows = &mut cells[first_row..];
        ColumnReader::new(data, column, chunk, group.row_count)?.read(budget, |row, value, security| {
            rows[row][index] = text.render(value, first_row - 1 + row, security)?;
            Ok(())
        })?;
    }
    Ok(())
}
