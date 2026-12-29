//! Bounded extraction of uncompressed, dictionary-free Arrow IPC File scalar tables.

use std::{collections::HashMap, sync::Arc};

use arrow_array::{Array, RecordBatch};
use arrow_buffer::{Buffer, MutableBuffer};
use arrow_ipc::{Endianness, MetadataVersion, Precision, Type, root_as_footer_with_opts, root_as_message_with_opts};
use arrow_schema::DataType;
use async_trait::async_trait;
use flatbuffers::VerifierOptions;

use crate::core::config::ExtractionConfig;
use crate::extractors::security::{SecurityBudget, SecurityError, SecurityLimits};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::{Result, XbergError};

const MIME: &str = "application/vnd.apache.arrow.file";
const MAGIC: &[u8] = b"ARROW1";
const MAX_METADATA_BYTES: usize = 1024 * 1024;
const MAX_COLUMNS: usize = 4096;

pub(crate) struct ArrowIpcExtractor;

impl Plugin for ArrowIpcExtractor {
    fn name(&self) -> &str {
        "arrow-ipc-extractor"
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
impl InternalDocumentExtractor for ArrowIpcExtractor {
    async fn extract_content(&self, content: &[u8], _: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
        validate_input_size(content, config)?;
        crate::core::runtime::offload_cpu(
            content.len(),
            || {
                let content = content.to_vec();
                let config = config.clone();
                move || extract(&content, &config)
            },
            || extract(content, config),
        )
        .await
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        _: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        validate_input_size(&content, config)?;
        crate::core::runtime::offload_cpu(
            content.len(),
            || {
                let content = content.clone();
                let config = config.clone();
                move || extract(&content, &config)
            },
            || extract(&content, config),
        )
        .await
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[MIME]
    }
}

fn invalid(message: impl std::fmt::Display) -> XbergError {
    XbergError::parsing(format!("Invalid or unsupported Arrow IPC File: {message}"))
}

fn validate_input_size(content: &[u8], config: &ExtractionConfig) -> Result<()> {
    let max = config.security_limits.as_ref().map_or_else(
        || SecurityLimits::default().max_archive_size,
        |limits| limits.max_archive_size,
    );
    if content.len() > max {
        return Err(SecurityError::ArchiveTooLarge {
            size: content.len() as u64,
            max,
        }
        .into());
    }
    Ok(())
}

fn size(value: impl TryInto<usize>) -> Result<usize> {
    value
        .try_into()
        .map_err(|_| invalid("negative or unrepresentable size"))
}

fn bounded_size(actual: usize, max: usize) -> Result<()> {
    if actual > max {
        return Err(SecurityError::ContentTooLarge { size: actual, max }.into());
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Layout {
    Bits,
    Fixed(usize),
    Utf8,
}

fn field_layout(field: arrow_ipc::Field<'_>) -> Result<Layout> {
    if field.dictionary().is_some() || field.children().is_some_and(|children| !children.is_empty()) {
        return Err(invalid("dictionary and nested fields are unsupported"));
    }
    match field.type_type() {
        Type::Bool if field.type_as_bool().is_some() => Ok(Layout::Bits),
        Type::Int => {
            let int = field.type_as_int().ok_or_else(|| invalid("missing integer type"))?;
            match int.bitWidth() {
                width @ (8 | 16 | 32 | 64) => Ok(Layout::Fixed((width / 8) as usize)),
                _ => Err(invalid("unsupported integer width")),
            }
        }
        Type::FloatingPoint => match field.type_as_floating_point().map(|value| value.precision()) {
            Some(Precision::SINGLE) => Ok(Layout::Fixed(4)),
            Some(Precision::DOUBLE) => Ok(Layout::Fixed(8)),
            _ => Err(invalid("unsupported floating-point precision")),
        },
        Type::Utf8 if field.type_as_utf_8().is_some() => Ok(Layout::Utf8),
        _ => Err(invalid("unsupported scalar type")),
    }
}

fn batch_metadata(bytes: &[u8]) -> Result<&[u8]> {
    let bytes = bytes.strip_prefix(&[0xff; 4]).unwrap_or(bytes);
    let (length, rest) = bytes
        .split_first_chunk::<4>()
        .ok_or_else(|| invalid("missing message length"))?;
    let length = size(i32::from_le_bytes(*length))?;
    if length != rest.len() {
        return Err(invalid("message length disagrees with footer"));
    }
    Ok(rest)
}

fn validate_batch(
    batch: arrow_ipc::RecordBatch<'_>,
    layouts: &[Layout],
    body: &[u8],
    budget: &mut SecurityBudget,
) -> Result<usize> {
    if batch.compression().is_some() || batch.variadicBufferCounts().is_some_and(|counts| !counts.is_empty()) {
        return Err(invalid("compression and variadic buffers are unsupported"));
    }
    let rows = size(batch.length())?;
    let cells = rows
        .checked_mul(layouts.len())
        .ok_or_else(|| invalid("cell count overflow"))?;
    budget.add_cells(cells)?;
    let nodes = batch.nodes().ok_or_else(|| invalid("missing field nodes"))?;
    let mut buffers = batch.buffers().ok_or_else(|| invalid("missing data buffers"))?.iter();
    if nodes.len() != layouts.len() {
        return Err(invalid("node count disagrees with schema"));
    }
    let mut buffer_end = 0;
    let mut take_buffer = || {
        let buffer = buffers.next().ok_or_else(|| invalid("missing column buffer"))?;
        let offset = size(buffer.offset())?;
        let length = size(buffer.length())?;
        let end = offset
            .checked_add(length)
            .ok_or_else(|| invalid("buffer range overflow"))?;
        if end > body.len() || (length != 0 && offset < buffer_end) {
            return Err(invalid("overlapping or out-of-range column buffer"));
        }
        if length != 0 {
            buffer_end = end;
        }
        Ok(&body[offset..end])
    };
    for (node, layout) in nodes.iter().zip(layouts) {
        budget.step()?;
        let null_count = size(node.null_count())?;
        let bitmap_len = rows.div_ceil(8);
        let validity = take_buffer()?;
        if size(node.length())? != rows
            || null_count > rows
            || (validity.len() != bitmap_len && (!validity.is_empty() || null_count != 0))
        {
            return Err(invalid("invalid field length or validity buffer"));
        }
        // Arrow's decoder discards the bitmap when the declared count is zero.
        // Check the actual bits first, including that case, and ignore padding bits.
        if !validity.is_empty() {
            let full_bytes = rows / 8;
            let mut valid = 0usize;
            for chunk in validity[..full_bytes].chunks(8192) {
                budget.step()?;
                valid += chunk.iter().map(|byte| byte.count_ones() as usize).sum::<usize>();
            }
            if rows % 8 != 0 {
                valid += (validity[full_bytes] & ((1u8 << (rows % 8)) - 1)).count_ones() as usize;
            }
            if rows - valid != null_count {
                return Err(invalid("validity bitmap disagrees with null count"));
            }
        }
        let data_len = take_buffer()?;
        let expected = match layout {
            Layout::Bits => Some(bitmap_len),
            Layout::Fixed(width) => rows.checked_mul(*width),
            Layout::Utf8 => {
                take_buffer()?;
                rows.checked_add(1).and_then(|offsets| offsets.checked_mul(4))
            }
        };
        if expected != Some(data_len.len()) {
            return Err(invalid("invalid column buffer length"));
        }
    }
    if buffers.next().is_some() {
        return Err(invalid("unexpected extra column buffers"));
    }
    Ok(cells)
}

fn append_rows(output: &mut Vec<Vec<String>>, batch: &RecordBatch, budget: &mut SecurityBudget) -> Result<()> {
    use arrow_array::{
        BooleanArray, Float32Array, Float64Array, Int8Array, Int16Array, Int32Array, Int64Array, StringArray,
        UInt8Array, UInt16Array, UInt32Array, UInt64Array,
    };

    macro_rules! scalar {
        ($column:expr, $row:expr, $array:ty) => {
            $column
                .as_any()
                .downcast_ref::<$array>()
                .ok_or_else(|| invalid("unexpected decoded column type"))?
                .value($row)
        };
    }

    for index in 0..batch.num_rows() {
        budget.step()?;
        let mut row = Vec::with_capacity(batch.num_columns());
        for column in batch.columns() {
            if column.is_null(index) {
                row.push(String::new());
                continue;
            }
            if column.data_type() == &DataType::Utf8 {
                let text = scalar!(column, index, StringArray);
                budget.check_entity(text)?;
                budget.account_text(text.len())?;
                row.push(text.to_owned());
                continue;
            }
            let text = match column.data_type() {
                DataType::Boolean => scalar!(column, index, BooleanArray).to_string(),
                DataType::Int8 => scalar!(column, index, Int8Array).to_string(),
                DataType::Int16 => scalar!(column, index, Int16Array).to_string(),
                DataType::Int32 => scalar!(column, index, Int32Array).to_string(),
                DataType::Int64 => scalar!(column, index, Int64Array).to_string(),
                DataType::UInt8 => scalar!(column, index, UInt8Array).to_string(),
                DataType::UInt16 => scalar!(column, index, UInt16Array).to_string(),
                DataType::UInt32 => scalar!(column, index, UInt32Array).to_string(),
                DataType::UInt64 => scalar!(column, index, UInt64Array).to_string(),
                DataType::Float32 => scalar!(column, index, Float32Array).to_string(),
                DataType::Float64 => scalar!(column, index, Float64Array).to_string(),
                _ => return Err(invalid("unsupported decoded column type")),
            };
            budget.check_entity(&text)?;
            budget.account_text(text.len())?;
            row.push(text);
        }
        output.push(row);
    }
    Ok(())
}

fn extract(content: &[u8], config: &ExtractionConfig) -> Result<InternalDocument> {
    validate_input_size(content, config)?;
    let limits = config.security_limits.clone().unwrap_or_default();
    let mut budget = SecurityBudget::from_config(config);
    budget.step()?;
    let trailer = content
        .strip_suffix(MAGIC)
        .ok_or_else(|| invalid("missing trailing file magic"))?;
    let (file, length) = trailer
        .split_last_chunk::<4>()
        .ok_or_else(|| invalid("missing footer length"))?;
    if !file.starts_with(MAGIC) || file.len() < 8 {
        return Err(invalid("missing leading file magic"));
    }
    let footer_len = size(i32::from_le_bytes(*length))?;
    let max_metadata = MAX_METADATA_BYTES.min(limits.max_content_size);
    bounded_size(footer_len, max_metadata)?;
    let footer_start = file
        .len()
        .checked_sub(footer_len)
        .filter(|start| *start >= 8)
        .ok_or_else(|| invalid("footer outside file"))?;
    let verifier = VerifierOptions {
        max_depth: limits.max_nesting_depth.min(12),
        max_tables: limits.max_iterations.min(MAX_COLUMNS * 16),
        max_apparent_size: max_metadata.saturating_mul(4),
        ..Default::default()
    };
    let footer = root_as_footer_with_opts(&verifier, &file[footer_start..]).map_err(invalid)?;
    if !matches!(footer.version(), MetadataVersion::V4 | MetadataVersion::V5) {
        return Err(invalid("unsupported metadata version"));
    }
    let schema = footer.schema().ok_or_else(|| invalid("missing schema"))?;
    if schema.endianness() != Endianness::Little || footer.dictionaries().is_some_and(|blocks| !blocks.is_empty()) {
        return Err(invalid("big-endian files and dictionaries are unsupported"));
    }
    let fields = schema.fields().ok_or_else(|| invalid("missing schema fields"))?;
    if fields.is_empty() || fields.len() > MAX_COLUMNS {
        return Err(invalid("unsupported number of columns"));
    }
    budget.add_cells(fields.len())?;
    let mut columns = Vec::with_capacity(fields.len());
    let mut layouts = Vec::with_capacity(fields.len());
    for field in fields {
        budget.step()?;
        layouts.push(field_layout(field)?);
        let name = field.name().ok_or_else(|| invalid("missing column name"))?;
        budget.check_entity(name)?;
        budget.account_text(name.len())?;
        budget.account_text(name.len())?;
        columns.push(name.to_owned());
    }
    let schema = Arc::new(arrow_ipc::convert::try_fb_to_schema(schema).map_err(invalid)?);
    let blocks = footer
        .recordBatches()
        .ok_or_else(|| invalid("missing record batches"))?;
    let dictionaries = HashMap::new();
    let mut rows = vec![columns.clone()];
    let mut previous_end = 8;
    let mut decoded_bytes = 0usize;
    for block in blocks {
        budget.step()?;
        let offset = size(block.offset())?;
        let metadata_len = size(block.metaDataLength())?;
        let body_len = size(block.bodyLength())?;
        bounded_size(metadata_len, max_metadata)?;
        let metadata_end = offset
            .checked_add(metadata_len)
            .ok_or_else(|| invalid("metadata range overflow"))?;
        let block_end = metadata_end
            .checked_add(body_len)
            .ok_or_else(|| invalid("body range overflow"))?;
        if offset < previous_end || block_end > footer_start {
            return Err(invalid("overlapping or out-of-range record batch"));
        }
        previous_end = block_end;
        decoded_bytes = decoded_bytes
            .checked_add(body_len)
            .ok_or_else(|| invalid("decoded size overflow"))?;
        bounded_size(decoded_bytes, limits.max_content_size)?;

        let message =
            root_as_message_with_opts(&verifier, batch_metadata(&file[offset..metadata_end])?).map_err(invalid)?;
        if message.version() != footer.version() || size(message.bodyLength())? != body_len {
            return Err(invalid("record batch version or body length disagrees with footer"));
        }
        let batch = message
            .header_as_record_batch()
            .ok_or_else(|| invalid("expected record batch"))?;
        let body_bytes = &file[metadata_end..block_end];
        let cells = validate_batch(batch, &layouts, body_bytes, &mut budget)?;
        // Charge the work before Arrow validates and builds the arrays.
        for _ in 0..cells {
            budget.step()?;
        }
        // A single aligned copy allows Arrow to take zero-copy slices of each column.
        let mut body = MutableBuffer::try_from_len_zeroed(body_len)
            .map_err(|error| invalid(format_args!("could not allocate batch buffer: {error}")))?;
        body.as_slice_mut().copy_from_slice(body_bytes);
        let body: Buffer = body.into();
        let version = message.version();
        let batch =
            arrow_ipc::reader::RecordBatchDecoder::try_new(&body, batch, Arc::clone(&schema), &dictionaries, &version)
                .map_err(invalid)?
                .with_require_alignment(true)
                .read_record_batch()
                .map_err(invalid)?;
        append_rows(&mut rows, &batch, &mut budget)?;
    }
    let mut builder = InternalDocumentBuilder::new("arrow-ipc");
    builder.push_table_from_owned_cells_with_columns(rows, Some(columns), None, None);
    let mut doc = builder.build();
    doc.mime_type = MIME.to_owned();
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow_array::{ArrayRef, BinaryArray, BooleanArray, Int64Array, StringArray};
    use arrow_ipc::writer::FileWriter;

    fn file(batches: &[RecordBatch]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut writer = FileWriter::try_new(&mut bytes, &batches[0].schema()).unwrap();
        for batch in batches {
            writer.write(batch).unwrap();
        }
        writer.finish().unwrap();
        drop(writer);
        bytes
    }

    fn scalars() -> Vec<u8> {
        let batch = |id, label: Option<&str>, enabled| {
            RecordBatch::try_from_iter([
                ("id", Arc::new(Int64Array::from(vec![id])) as ArrayRef),
                ("label", Arc::new(StringArray::from(vec![label])) as ArrayRef),
                ("enabled", Arc::new(BooleanArray::from(vec![enabled])) as ArrayRef),
            ])
            .unwrap()
        };
        // Build both batches with the same nullable schema even when the first row is populated.
        let second = batch(7, None, false);
        let first = RecordBatch::try_new(second.schema(), batch(-5, Some("café"), true).columns().to_vec()).unwrap();
        file(&[first, second])
    }

    #[test]
    fn projects_ordered_scalar_batches_and_nulls() {
        let bytes = scalars();
        assert_eq!(crate::core::mime::detect_mime_type_from_bytes(&bytes).unwrap(), MIME);
        let doc = extract(&bytes, &ExtractionConfig::default()).unwrap();
        assert_eq!(doc.mime_type, MIME);
        let table = &doc.tables[0];
        assert_eq!(table.columns.as_ref().unwrap(), &["id", "label", "enabled"]);
        assert_eq!(
            table.cells,
            [
                vec!["id", "label", "enabled"],
                vec!["-5", "café", "true"],
                vec!["7", "", "false"],
            ]
        );
    }

    #[test]
    fn checks_cells_and_text_before_projection() {
        let bytes = scalars();
        let mut config = ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_table_cells: 8,
                ..SecurityLimits::default()
            }),
            ..ExtractionConfig::default()
        };
        let error = extract(&bytes, &config).unwrap_err();
        assert!(error.to_string().contains("cell"), "{error}");

        config.security_limits = Some(SecurityLimits {
            max_entity_length: 6,
            ..SecurityLimits::default()
        });
        // The layout passes, but the UTF-8 byte limit is enforced before storing the value.
        let batch =
            RecordBatch::try_from_iter([("label", Arc::new(StringArray::from(vec!["éééé"])) as ArrayRef)]).unwrap();
        let error = extract(&file(&[batch]), &config).unwrap_err();
        assert!(error.to_string().contains("Entity too long: 8"), "{error}");
    }

    #[test]
    fn checks_validity_bits_against_declared_null_count() {
        fn validate(null_count: i64, validity: [u8; 2]) -> Result<usize> {
            let mut fbb = flatbuffers::FlatBufferBuilder::new();
            let nodes = fbb.create_vector(&[arrow_ipc::FieldNode::new(9, null_count)]);
            let buffers = fbb.create_vector(&[arrow_ipc::Buffer::new(0, 2), arrow_ipc::Buffer::new(8, 2)]);
            let batch = arrow_ipc::RecordBatch::create(
                &mut fbb,
                &arrow_ipc::RecordBatchArgs {
                    length: 9,
                    nodes: Some(nodes),
                    buffers: Some(buffers),
                    ..Default::default()
                },
            );
            fbb.finish(batch, None);
            let batch = flatbuffers::root::<arrow_ipc::RecordBatch<'_>>(fbb.finished_data()).unwrap();
            let mut body = [0u8; 10];
            body[..2].copy_from_slice(&validity);
            let mut budget = SecurityBudget::from_config(&ExtractionConfig::default());
            validate_batch(batch, &[Layout::Bits], &body, &mut budget)
        }

        // Only the low bit of the final byte belongs to the array.
        assert_eq!(validate(0, [0xff, 0x01]).unwrap(), 9);
        assert_eq!(validate(1, [0xff, 0xfe]).unwrap(), 9);
        assert!(
            validate(0, [0xff, 0xfe])
                .unwrap_err()
                .to_string()
                .contains("null count")
        );
        assert!(
            validate(1, [0xff, 0x01])
                .unwrap_err()
                .to_string()
                .contains("null count")
        );
    }

    #[test]
    fn rejects_unsupported_type_and_truncated_file() {
        let batch = RecordBatch::try_from_iter([(
            "binary",
            Arc::new(BinaryArray::from_vec(vec![b"bytes".as_slice()])) as ArrayRef,
        )])
        .unwrap();
        let error = extract(&file(&[batch]), &ExtractionConfig::default()).unwrap_err();
        assert!(error.to_string().contains("unsupported scalar type"), "{error}");
        let bytes = scalars();
        assert!(extract(&bytes[..bytes.len() - 1], &ExtractionConfig::default()).is_err());
    }
}
