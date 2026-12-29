//! Bounded extraction of flat scalar records from Avro object container files.
//!
//! Supports the null and raw-deflate codecs and nullable scalar unions. Other
//! schemas/codecs are reported as unsupported rather than partially decoded.

use async_trait::async_trait;
use flate2::{Decompress, FlushDecompress, Status};
use serde_json::Value;

use crate::core::config::ExtractionConfig;
use crate::extractors::security::{ArchiveBudget, SecurityBudget, SecurityError, SecurityLimits};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::{Result, XbergError};

const MAX_SCHEMA_BYTES: usize = 64 * 1024;
const MAX_FIELDS: usize = 4096;
const CHUNK: usize = 8192;

pub(super) struct AvroExtractor;

impl AvroExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for AvroExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for AvroExtractor {
    fn name(&self) -> &str {
        "avro-extractor"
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
impl InternalDocumentExtractor for AvroExtractor {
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
        &["application/avro", "application/x-avro", "application/vnd.apache.avro"]
    }
}

fn invalid(message: impl std::fmt::Display) -> XbergError {
    XbergError::parsing(format!("Invalid or unsupported Avro OCF: {message}"))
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

/// A slice cursor. Lengths and counts are never used to allocate before validation.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, size: usize) -> Result<&'a [u8]> {
        if size > self.0.len() {
            return Err(invalid("truncated data"));
        }
        let (value, rest) = self.0.split_at(size);
        self.0 = rest;
        Ok(value)
    }

    fn long(&mut self) -> Result<i64> {
        let mut value = 0u64;
        for shift in (0..=63).step_by(7) {
            let byte = self.take(1)?[0];
            if shift == 63 && byte > 1 {
                return Err(invalid("integer overflow"));
            }
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(((value >> 1) as i64) ^ -((value & 1) as i64));
            }
        }
        Err(invalid("unterminated integer"))
    }

    fn length(&mut self) -> Result<usize> {
        usize::try_from(self.long()?).map_err(|_| invalid("negative or oversized length"))
    }

    fn bytes(&mut self) -> Result<&'a [u8]> {
        let len = self.length()?;
        self.take(len)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scalar {
    Null,
    Boolean,
    Int,
    Long,
    Float,
    Double,
    Bytes,
    String,
}

struct Field {
    name: String,
    scalar: Scalar,
    // Union branch indices are encoded in schema order.
    nullable: Option<(i64, i64)>,
}

fn scalar(schema: &Value) -> Result<Scalar> {
    let name = match schema {
        Value::String(name) => name.as_str(),
        Value::Object(object) if !object.contains_key("logicalType") => object
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("invalid scalar type"))?,
        _ => return Err(invalid("only primitive scalar types are supported")),
    };
    match name {
        "null" => Ok(Scalar::Null),
        "boolean" => Ok(Scalar::Boolean),
        "int" => Ok(Scalar::Int),
        "long" => Ok(Scalar::Long),
        "float" => Ok(Scalar::Float),
        "double" => Ok(Scalar::Double),
        "bytes" => Ok(Scalar::Bytes),
        "string" => Ok(Scalar::String),
        _ => Err(invalid(format!("unsupported type '{name}'"))),
    }
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.bytes();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn parse_schema(bytes: &[u8], budget: &mut SecurityBudget) -> Result<Vec<Field>> {
    if bytes.len() > MAX_SCHEMA_BYTES {
        return Err(invalid("schema exceeds supported size"));
    }
    budget.check_entity(std::str::from_utf8(bytes).map_err(|_| invalid("schema is not UTF-8"))?)?;
    let schema: Value = serde_json::from_slice(bytes).map_err(|e| invalid(format!("schema JSON: {e}")))?;
    if schema.get("type").and_then(Value::as_str) != Some("record") || schema.get("logicalType").is_some() {
        return Err(invalid("root schema must be a record"));
    }
    if !schema
        .get("name")
        .and_then(Value::as_str)
        .is_some_and(|name| name.split('.').all(valid_name))
    {
        return Err(invalid("invalid record name"));
    }
    let fields = schema
        .get("fields")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("missing fields"))?;
    if fields.is_empty() || fields.len() > MAX_FIELDS {
        return Err(invalid("empty or oversized record schema"));
    }
    budget.add_cells(fields.len())?;
    let mut names = std::collections::HashSet::new();
    let mut result = Vec::new();
    for field in fields {
        budget.step()?;
        let name = field
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| valid_name(name))
            .ok_or_else(|| invalid("invalid field name"))?;
        budget.check_entity(name)?;
        budget.account_text(name.len())?;
        if !names.insert(name.to_owned()) {
            return Err(invalid("duplicate field name"));
        }
        let ty = field.get("type").ok_or_else(|| invalid("field lacks type"))?;
        let (scalar, nullable) = if let Some(branches) = ty.as_array() {
            if branches.len() != 2 {
                return Err(invalid("only nullable scalar unions are supported"));
            }
            let a = scalar(&branches[0])?;
            let b = scalar(&branches[1])?;
            match (a, b) {
                (Scalar::Null, other) if other != Scalar::Null => (other, Some((0, 1))),
                (other, Scalar::Null) if other != Scalar::Null => (other, Some((1, 0))),
                _ => return Err(invalid("union must contain null and one scalar")),
            }
        } else {
            (scalar(ty)?, None)
        };
        result.push(Field {
            name: name.to_owned(),
            scalar,
            nullable,
        });
    }
    Ok(result)
}

/// Read an Avro map of metadata bytes. Negative blocks include their byte length.
fn header<'a>(reader: &mut Reader<'a>, budget: &mut SecurityBudget) -> Result<(&'a [u8], bool, &'a [u8])> {
    if reader.take(4)? != b"Obj\x01" {
        return Err(invalid("missing OCF magic"));
    }
    let mut schema = None;
    let mut codec = None;
    loop {
        budget.step()?;
        let count = reader.long()?;
        if count == 0 {
            break;
        }
        let (count, block_size) = if count < 0 {
            (
                count.checked_abs().ok_or_else(|| invalid("metadata count overflow"))?,
                Some(reader.length()?),
            )
        } else {
            (count, None)
        };
        let before = reader.0.len();
        for _ in 0..count {
            budget.step()?;
            let key = std::str::from_utf8(reader.bytes()?).map_err(|_| invalid("metadata key is not UTF-8"))?;
            budget.check_entity(key)?;
            let value = reader.bytes()?;
            match key {
                "avro.schema" if schema.replace(value).is_some() => return Err(invalid("duplicate schema")),
                "avro.codec" if codec.replace(value).is_some() => return Err(invalid("duplicate codec")),
                _ => (),
            }
        }
        if block_size.is_some_and(|size| before - reader.0.len() != size) {
            return Err(invalid("metadata block size mismatch"));
        }
    }
    let schema = schema.ok_or_else(|| invalid("missing schema"))?;
    let compressed = match codec.unwrap_or(b"null") {
        b"null" => false,
        b"deflate" => true,
        _ => return Err(invalid("unsupported codec")),
    };
    let sync = reader.take(16)?;
    Ok((schema, compressed, sync))
}

fn checked_expansion(size: usize, total: usize, limits: &SecurityLimits) -> Result<()> {
    if size > limits.max_content_size {
        return Err(SecurityError::ContentTooLarge {
            size,
            max: limits.max_content_size,
        }
        .into());
    }
    if total > limits.max_archive_size {
        return Err(SecurityError::ArchiveTooLarge {
            size: total as u64,
            max: limits.max_archive_size,
        }
        .into());
    }
    Ok(())
}

fn inflate(
    data: &[u8],
    expanded_before: usize,
    limits: &SecurityLimits,
    budget: &mut SecurityBudget,
    shared: Option<&ArchiveBudget>,
) -> Result<Vec<u8>> {
    let mut decoder = Decompress::new(false);
    let mut output = Vec::new();
    let mut chunk = [0u8; CHUNK];
    loop {
        budget.step()?;
        let before_in = decoder.total_in() as usize;
        let before_out = decoder.total_out();
        let end = before_in.saturating_add(CHUNK).min(data.len());
        let input = data
            .get(before_in..end)
            .ok_or_else(|| invalid("invalid deflate input offset"))?;
        let status = decoder
            .decompress(input, &mut chunk, FlushDecompress::None)
            .map_err(|e| invalid(format!("deflate: {e}")))?;
        let written = (decoder.total_out() - before_out) as usize;
        let size = output
            .len()
            .checked_add(written)
            .ok_or_else(|| invalid("expanded size overflow"))?;
        let total = expanded_before
            .checked_add(size)
            .ok_or_else(|| invalid("aggregate size overflow"))?;
        checked_expansion(size, total, limits)?;
        if size > data.len().saturating_mul(limits.max_compression_ratio) {
            return Err(SecurityError::ZipBombDetected {
                compressed_size: data.len() as u64,
                uncompressed_size: size as u64,
                ratio: size as f64 / data.len().max(1) as f64,
            }
            .into());
        }
        // A nested container inherits this budget. Charge only newly expanded
        // bytes, before retaining them, across every block and nesting level.
        if let Some(shared) = shared {
            shared.charge_decompressed(written)?;
        }
        output
            .try_reserve(written)
            .map_err(|_| invalid("cannot allocate expanded block"))?;
        output.extend_from_slice(&chunk[..written]);
        if status == Status::StreamEnd {
            if decoder.total_in() as usize != data.len() {
                return Err(invalid("trailing deflate bytes"));
            }
            return Ok(output);
        }
        if decoder.total_in() as usize == before_in && written == 0 {
            return Err(invalid("truncated deflate block"));
        }
    }
}

fn read_scalar(
    reader: &mut Reader<'_>,
    field: &Field,
    budget: &mut SecurityBudget,
    limits: &SecurityLimits,
) -> Result<String> {
    if let Some((null, value)) = field.nullable {
        let branch = reader.long()?;
        if branch == null {
            return Ok(String::new());
        }
        if branch != value {
            return Err(invalid("invalid union branch"));
        }
    }
    let value = match field.scalar {
        Scalar::Null => String::new(),
        Scalar::Boolean => match reader.take(1)?[0] {
            0 => "false".to_owned(),
            1 => "true".to_owned(),
            _ => return Err(invalid("invalid boolean")),
        },
        Scalar::Int => i32::try_from(reader.long()?)
            .map_err(|_| invalid("int out of range"))?
            .to_string(),
        Scalar::Long => reader.long()?.to_string(),
        Scalar::Float => f32::from_le_bytes(reader.take(4)?.try_into().unwrap()).to_string(),
        Scalar::Double => f64::from_le_bytes(reader.take(8)?.try_into().unwrap()).to_string(),
        Scalar::String => {
            let bytes = reader.bytes()?;
            if bytes.len() > limits.max_entity_length {
                return Err(SecurityError::EntityTooLong {
                    length: bytes.len(),
                    max: limits.max_entity_length,
                }
                .into());
            }
            let text = std::str::from_utf8(bytes).map_err(|_| invalid("invalid UTF-8 string"))?;
            budget.check_entity(text)?;
            budget.account_text(text.len())?;
            return Ok(text.to_owned());
        }
        Scalar::Bytes => {
            let bytes = reader.bytes()?;
            let size = bytes.len().checked_mul(2).ok_or_else(|| invalid("hex size overflow"))?;
            if size > limits.max_entity_length {
                return Err(SecurityError::EntityTooLong {
                    length: size,
                    max: limits.max_entity_length,
                }
                .into());
            }
            budget.account_text(size)?;
            const HEX: &[u8; 16] = b"0123456789abcdef";
            let mut hex = String::new();
            hex.try_reserve(size)
                .map_err(|_| invalid("cannot allocate hex value"))?;
            for fragment in bytes.chunks(CHUNK) {
                budget.step()?;
                for &byte in fragment {
                    hex.push(HEX[(byte >> 4) as usize] as char);
                    hex.push(HEX[(byte & 15) as usize] as char);
                }
            }
            budget.check_entity(&hex)?;
            return Ok(hex);
        }
    };
    budget.check_entity(&value)?;
    budget.account_text(value.len())?;
    Ok(value)
}

fn extract(content: &[u8], config: &ExtractionConfig) -> Result<InternalDocument> {
    let limits = config.security_limits.clone().unwrap_or_default();
    validate_input_size(content, config)?;
    let mut budget = SecurityBudget::from_config(config);
    let mut reader = Reader(content);
    let (schema, compressed, sync) = header(&mut reader, &mut budget)?;
    let fields = parse_schema(schema, &mut budget)?;
    let columns = fields.iter().map(|field| field.name.clone()).collect::<Vec<_>>();
    for column in &columns {
        budget.account_text(column.len())?;
    }
    let mut rows = vec![columns.clone()];
    let mut expanded = 0usize;
    while !reader.0.is_empty() {
        budget.step()?;
        let count = usize::try_from(reader.long()?).map_err(|_| invalid("negative record count"))?;
        let size = reader.length()?;
        let data = reader.take(size)?;
        if reader.take(16)? != sync {
            return Err(invalid("sync marker mismatch"));
        }
        let cells = count
            .checked_mul(fields.len())
            .ok_or_else(|| invalid("cell count overflow"))?;
        budget.add_cells(cells)?;
        let inflated;
        let block = if compressed {
            inflated = inflate(
                data,
                expanded,
                &limits,
                &mut budget,
                config.runtime.archive_budget.as_deref(),
            )?;
            inflated.as_slice()
        } else {
            data
        };
        expanded = expanded
            .checked_add(block.len())
            .ok_or_else(|| invalid("aggregate size overflow"))?;
        checked_expansion(block.len(), expanded, &limits)?;
        let mut block = Reader(block);
        for _ in 0..count {
            budget.step()?;
            let mut row = Vec::with_capacity(fields.len());
            for field in &fields {
                budget.step()?;
                row.push(read_scalar(&mut block, field, &mut budget, &limits)?);
            }
            rows.push(row);
        }
        if !block.0.is_empty() {
            return Err(invalid("trailing record bytes in block"));
        }
    }
    let mut builder = InternalDocumentBuilder::new("avro");
    builder.push_table_from_owned_cells_with_columns(rows, Some(columns), None, None);
    let mut doc = builder.build();
    doc.mime_type = "application/avro".to_string();
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn long(value: i64, out: &mut Vec<u8>) {
        let mut n = ((value as u64) << 1) ^ ((value >> 63) as u64);
        while n >= 0x80 {
            out.push((n as u8 & 0x7f) | 0x80);
            n >>= 7;
        }
        out.push(n as u8);
    }

    fn bytes(value: &[u8], out: &mut Vec<u8>) {
        long(value.len() as i64, out);
        out.extend_from_slice(value);
    }

    fn fixture(schema: &str, codec: &str, blocks: &[(i64, Vec<u8>)]) -> Vec<u8> {
        let mut metadata = Vec::new();
        bytes(b"avro.schema", &mut metadata);
        bytes(schema.as_bytes(), &mut metadata);
        bytes(b"avro.codec", &mut metadata);
        bytes(codec.as_bytes(), &mut metadata);
        let mut file = b"Obj\x01".to_vec();
        // Exercise the negative-count metadata block form.
        long(-2, &mut file);
        long(metadata.len() as i64, &mut file);
        file.extend(metadata);
        long(0, &mut file);
        let sync = [0x5a; 16];
        file.extend(sync);
        for (count, data) in blocks {
            let data = if codec == "deflate" {
                let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                encoder.write_all(data).unwrap();
                encoder.finish().unwrap()
            } else {
                data.clone()
            };
            long(*count, &mut file);
            bytes(&data, &mut file);
            file.extend(sync);
        }
        file
    }

    const SCHEMA: &str = r#"{"type":"record","name":"Example","fields":[
        {"name":"id","type":"long"},{"name":"label","type":["null","string"]},
        {"name":"enabled","type":"boolean"},{"name":"raw","type":"bytes"}
    ]}"#;

    fn record(id: i64, label: Option<&str>) -> Vec<u8> {
        let mut out = Vec::new();
        long(id, &mut out);
        match label {
            None => long(0, &mut out),
            Some(label) => {
                long(1, &mut out);
                bytes(label.as_bytes(), &mut out);
            }
        }
        out.push(1);
        bytes(&[0x01, 0xab], &mut out);
        out
    }

    #[test]
    fn scalar_records_in_null_and_deflate_blocks() {
        for codec in ["null", "deflate"] {
            let file = fixture(SCHEMA, codec, &[(1, record(-5, Some("café"))), (1, record(7, None))]);
            let doc = extract(&file, &ExtractionConfig::default()).unwrap();
            let table = &doc.tables[0];
            assert_eq!(table.columns.as_ref().unwrap(), &["id", "label", "enabled", "raw"]);
            assert_eq!(
                table.cells,
                vec![
                    vec!["id", "label", "enabled", "raw"],
                    vec!["-5", "café", "true", "01ab"],
                    vec!["7", "", "true", "01ab"],
                ]
            );
        }
    }

    #[test]
    fn rejects_bad_blocks_and_unsupported_schema_or_codec() {
        let file = fixture(SCHEMA, "null", &[(1, record(1, None))]);
        let mut bad_sync = file.clone();
        *bad_sync.last_mut().unwrap() ^= 1;
        assert!(extract(&bad_sync, &ExtractionConfig::default()).is_err());
        assert!(extract(&file[..file.len() - 1], &ExtractionConfig::default()).is_err());
        let mut trailing = record(1, None);
        trailing.push(0);
        assert!(extract(&fixture(SCHEMA, "null", &[(1, trailing)]), &ExtractionConfig::default()).is_err());
        assert!(extract(&fixture(SCHEMA, "snappy", &[]), &ExtractionConfig::default()).is_err());
        let nested = r#"{"type":"record","name":"R","fields":[{"name":"x","type":{"type":"array","items":"long"}}]}"#;
        assert!(extract(&fixture(nested, "null", &[]), &ExtractionConfig::default()).is_err());
    }

    #[test]
    fn limits_zero_byte_records_expansion_and_cancellation() {
        let nulls = r#"{"type":"record","name":"R","fields":[{"name":"x","type":"null"}]}"#;
        let file = fixture(nulls, "null", &[(i64::MAX, Vec::new())]);
        let mut config = ExtractionConfig::default();
        let mut limits = SecurityLimits::default();
        limits.max_table_cells = 3;
        config.security_limits = Some(limits);
        assert!(extract(&file, &config).is_err());

        let file = fixture(SCHEMA, "deflate", &[(1, record(1, Some("longer value")))]);
        let mut limits = SecurityLimits::default();
        limits.max_content_size = 4;
        config.security_limits = Some(limits);
        assert!(extract(&file, &config).is_err());

        let token = crate::cancellation::CancellationToken::new();
        token.cancel();
        config.security_limits = None;
        config.runtime.set_cancel_token(token);
        assert!(matches!(extract(&file, &config), Err(XbergError::Cancelled)));
    }

    #[test]
    fn deflate_handles_input_across_multiple_bounded_chunks() {
        let plain = vec![b'x'; CHUNK * 3];
        let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::none());
        encoder.write_all(&plain).unwrap();
        let compressed = encoder.finish().unwrap();
        assert!(compressed.len() > CHUNK);
        let limits = SecurityLimits::default();
        let output = inflate(&compressed, 0, &limits, &mut SecurityBudget::from_limits(&limits), None).unwrap();
        assert_eq!(output, plain);
    }

    #[test]
    fn deflate_requires_complete_stream_without_trailing_bytes() {
        let mut encoded = Vec::new();
        let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(b"example").unwrap();
        encoded.extend(encoder.finish().unwrap());
        let limits = SecurityLimits::default();
        let mut budget = SecurityBudget::from_limits(&limits);
        assert!(inflate(&encoded[..encoded.len() - 1], 0, &limits, &mut budget, None).is_err());
        encoded.push(0);
        assert!(inflate(&encoded, 0, &limits, &mut budget, None).is_err());
    }
}
