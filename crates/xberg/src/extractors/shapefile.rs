//! ESRI Shapefile extractors.
//!
//! `.shp` (the geometry file) is summarised from the documented main-file layout: shape
//! type, feature count, bounding box and a bounded sample of features. A zipped bundle
//! (`.shz`, or any ZIP with a root-level `.shp` and a same-named `.dbf`) additionally
//! reports the dBASE attribute table: field names, types and a bounded sample of rows.
//!
//! Both formats are parsed directly with explicit bounds checks. Sizes declared inside
//! the files (file length, record content length, record count, header length) are never
//! trusted as read bounds: every read is checked against the bytes actually present.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::mime::{SHAPEFILE_ZIP_MIME_TYPE, SHP_MIME_TYPE};
use crate::extractors::security::{SecurityLimits, ZipBombValidator};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::ProcessingWarning;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata::Metadata;
use async_trait::async_trait;
use std::borrow::Cow;
use std::io::{Cursor, Read};

const WARNING_SOURCE: &str = "shapefile";
const MAX_SAMPLE_FEATURES: usize = 20;
const MAX_SAMPLE_ROWS: usize = 20;
const MAX_DBF_FIELDS: usize = 2046;
const MAX_CELL_BYTES: usize = 256;

const SHP_HEADER_LEN: usize = 100;
const SHP_FILE_CODE: u32 = 9994;
const SHP_VERSION: u32 = 1000;
const SHP_RECORD_HEADER_LEN: usize = 8;
const SHP_NO_DATA_THRESHOLD: f64 = -1e38;
const MULTIPATCH_TYPE: i32 = 31;
const DBF_HEADER_LEN: usize = 32;
const DBF_FIELD_DESCRIPTOR_LEN: usize = 32;
const DBF_FIELD_TERMINATOR: u8 = 0x0D;
const DBF_DELETED_FLAG: u8 = 0x2A;

fn parse_error(message: impl Into<String>) -> crate::error::XbergError {
    crate::error::XbergError::parsing(message.into())
}

fn warn(message: String) -> ProcessingWarning {
    ProcessingWarning {
        source: Cow::Borrowed(WARNING_SOURCE),
        message: Cow::Owned(message),
    }
}

fn be_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn le_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn le_i32(bytes: &[u8], offset: usize) -> Option<i32> {
    Some(i32::from_le_bytes(
        bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn le_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(offset..offset.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn le_f64(bytes: &[u8], offset: usize) -> Option<f64> {
    Some(f64::from_le_bytes(
        bytes.get(offset..offset.checked_add(8)?)?.try_into().ok()?,
    ))
}

fn clip(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.len() <= MAX_CELL_BYTES {
        return trimmed.to_string();
    }
    let mut end = MAX_CELL_BYTES;
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].to_string()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layout {
    Null,
    Point,
    MultiPoint,
    Parts,
}

/// Name, record layout, whether the type carries Z and whether it carries M.
fn shape_type_info(shape_type: i32) -> Option<(&'static str, Layout, bool, bool)> {
    Some(match shape_type {
        0 => ("Null", Layout::Null, false, false),
        1 => ("Point", Layout::Point, false, false),
        3 => ("PolyLine", Layout::Parts, false, false),
        5 => ("Polygon", Layout::Parts, false, false),
        8 => ("MultiPoint", Layout::MultiPoint, false, false),
        11 => ("PointZ", Layout::Point, true, true),
        13 => ("PolyLineZ", Layout::Parts, true, true),
        15 => ("PolygonZ", Layout::Parts, true, true),
        18 => ("MultiPointZ", Layout::MultiPoint, true, true),
        21 => ("PointM", Layout::Point, false, true),
        23 => ("PolyLineM", Layout::Parts, false, true),
        25 => ("PolygonM", Layout::Parts, false, true),
        28 => ("MultiPointM", Layout::MultiPoint, false, true),
        31 => ("MultiPatch", Layout::Parts, true, true),
        _ => return None,
    })
}

struct SampleFeature {
    record_number: u32,
    type_name: &'static str,
    parts: Option<i32>,
    points: Option<i32>,
    bounds: Option<[f64; 4]>,
}

struct ShpSummary {
    type_name: &'static str,
    has_z: bool,
    has_m: bool,
    bounds: [f64; 8],
    record_count: usize,
    null_count: usize,
    total_points: u64,
    sample: Vec<SampleFeature>,
    walk_warning: Option<String>,
}

fn parse_shp(content: &[u8]) -> Result<ShpSummary> {
    if content.len() < SHP_HEADER_LEN {
        return Err(parse_error(format!(
            "Shapefile is {} bytes, shorter than its {SHP_HEADER_LEN}-byte header",
            content.len()
        )));
    }
    if be_u32(content, 0) != Some(SHP_FILE_CODE) {
        return Err(parse_error("Not a shapefile: file code is not 9994"));
    }
    if le_u32(content, 28) != Some(SHP_VERSION) {
        return Err(parse_error("Unsupported shapefile version (expected 1000)"));
    }
    let shape_type = le_i32(content, 32).ok_or_else(|| parse_error("Truncated shapefile header"))?;
    let (type_name, _, has_z, has_m) =
        shape_type_info(shape_type).ok_or_else(|| parse_error(format!("Unknown shapefile shape type {shape_type}")))?;
    let mut bounds = [0.0_f64; 8];
    for (index, slot) in bounds.iter_mut().enumerate() {
        *slot = le_f64(content, 36 + index * 8).ok_or_else(|| parse_error("Truncated shapefile header"))?;
    }

    let declared_len = (be_u32(content, 24).unwrap_or(0) as usize).saturating_mul(2);
    let mut walk_warning = None;
    let limit = if declared_len >= SHP_HEADER_LEN && declared_len <= content.len() {
        declared_len
    } else {
        if declared_len > content.len() {
            walk_warning = Some(format!(
                "Header declares {declared_len} bytes but the file holds {}; reading the bytes present",
                content.len()
            ));
        }
        content.len()
    };

    let mut summary = ShpSummary {
        type_name,
        has_z,
        has_m,
        bounds,
        record_count: 0,
        null_count: 0,
        total_points: 0,
        sample: Vec::new(),
        walk_warning,
    };

    let mut offset = SHP_HEADER_LEN;
    while offset + SHP_RECORD_HEADER_LEN <= limit {
        let record_number = be_u32(content, offset).unwrap_or(0);
        let content_words = be_u32(content, offset + 4).unwrap_or(0) as usize;
        let start = offset + SHP_RECORD_HEADER_LEN;
        let end = content_words.saturating_mul(2).saturating_add(start);
        let Some(record) = (end <= limit)
            .then(|| &content[start..end])
            .filter(|record| record.len() >= 4)
        else {
            return stop_walk(summary, offset, "record extends past the end of the file");
        };
        match read_record(record, shape_type) {
            Some(parsed) => {
                summary.record_count += 1;
                if parsed.type_name == "Null" {
                    summary.null_count += 1;
                }
                summary.total_points += parsed.points.map_or(0, |points| points as u64);
                if summary.sample.len() < MAX_SAMPLE_FEATURES {
                    summary.sample.push(SampleFeature {
                        record_number,
                        ..parsed
                    });
                }
            }
            None => return stop_walk(summary, offset, "record content is malformed"),
        }
        offset = end;
    }
    Ok(summary)
}

/// Keep what was read when later records are malformed; fail when nothing was readable.
fn stop_walk(mut summary: ShpSummary, offset: usize, reason: &str) -> Result<ShpSummary> {
    if summary.record_count == 0 {
        return Err(parse_error(format!(
            "Invalid shapefile: first record at byte {offset}: {reason}"
        )));
    }
    summary.walk_warning = Some(format!(
        "Stopped after {} records: the record at byte {offset}: {reason}",
        summary.record_count
    ));
    Ok(summary)
}

/// Parse one record's content, checking every read against the bytes present.
fn read_record(record: &[u8], file_shape_type: i32) -> Option<SampleFeature> {
    let shape_type = le_i32(record, 0)?;
    if shape_type == 0 {
        return Some(SampleFeature {
            record_number: 0,
            type_name: "Null",
            parts: None,
            points: None,
            bounds: None,
        });
    }
    if shape_type != file_shape_type {
        return None;
    }
    let (type_name, layout, has_z, _) = shape_type_info(shape_type)?;
    match layout {
        Layout::Null => None,
        Layout::Point => {
            let x = le_f64(record, 4)?;
            let y = le_f64(record, 12)?;
            Some(SampleFeature {
                record_number: 0,
                type_name,
                parts: None,
                points: Some(1),
                bounds: Some([x, y, x, y]),
            })
        }
        Layout::MultiPoint | Layout::Parts => {
            let bounds = [
                le_f64(record, 4)?,
                le_f64(record, 12)?,
                le_f64(record, 20)?,
                le_f64(record, 28)?,
            ];
            let (parts, points_at) = if layout == Layout::Parts {
                (Some(le_i32(record, 36)?), 40)
            } else {
                (None, 36)
            };
            let points = le_i32(record, points_at)?;
            let parts_count = parts.unwrap_or(0);
            if points < 0 || parts_count < 0 {
                return None;
            }
            // Fixed prefix, part indexes, optional MultiPatch part types, XY points and the mandatory
            // Z block; the trailing M block may be omitted.
            let part_types = if shape_type == MULTIPATCH_TYPE {
                parts_count as u64
            } else {
                0
            };
            let z_block = if has_z {
                (points as u64).checked_mul(8)?.checked_add(16)?
            } else {
                0
            };
            let required = (points_at as u64 + 4)
                .checked_add((parts_count as u64 + part_types).checked_mul(4)?)?
                .checked_add((points as u64).checked_mul(16)?)?
                .checked_add(z_block)?;
            if required > record.len() as u64 {
                return None;
            }
            Some(SampleFeature {
                record_number: 0,
                type_name,
                parts,
                points: Some(points),
                bounds: Some(bounds),
            })
        }
    }
}

fn format_range(min: f64, max: f64) -> String {
    format!("{min} to {max}")
}

fn describe_bounds(summary: &ShpSummary) -> String {
    let b = &summary.bounds;
    let mut parts = vec![
        format!("X {}", format_range(b[0], b[2])),
        format!("Y {}", format_range(b[1], b[3])),
    ];
    if summary.has_z {
        parts.push(format!("Z {}", format_range(b[4], b[5])));
    }
    if summary.has_m && b[6] > SHP_NO_DATA_THRESHOLD && b[7] > SHP_NO_DATA_THRESHOLD {
        parts.push(format!("M {}", format_range(b[6], b[7])));
    }
    parts.join(", ")
}

fn optional<T: ToString>(value: Option<T>) -> String {
    value.map(|value| value.to_string()).unwrap_or_default()
}

fn push_shp_section(
    builder: &mut InternalDocumentBuilder,
    summary: &ShpSummary,
    warnings: &mut Vec<ProcessingWarning>,
) {
    builder.push_heading(2, "Geometry", None, None);
    let entries = vec![
        ("Geometry type".to_string(), summary.type_name.to_string()),
        ("Features".to_string(), summary.record_count.to_string()),
        ("Bounding box".to_string(), describe_bounds(summary)),
    ];
    builder.push_metadata_block(&entries, None);
    if !summary.sample.is_empty() {
        let mut rows = vec![
            ["Record", "Type", "Parts", "Points", "X min", "Y min", "X max", "Y max"]
                .map(String::from)
                .to_vec(),
        ];
        for feature in &summary.sample {
            let [x_min, y_min, x_max, y_max] = feature.bounds.map_or([None; 4], |b| b.map(Some));
            rows.push(vec![
                feature.record_number.to_string(),
                feature.type_name.to_string(),
                optional(feature.parts),
                optional(feature.points),
                optional(x_min),
                optional(y_min),
                optional(x_max),
                optional(y_max),
            ]);
        }
        builder.push_heading(
            3,
            &format!("Sample features ({} of {})", summary.sample.len(), summary.record_count),
            None,
            None,
        );
        builder.push_table_from_cells(&rows, None, None);
    }
    warnings.extend(summary.walk_warning.clone().map(warn));
}

fn shp_metadata(summary: &ShpSummary) -> serde_json::Value {
    serde_json::json!({
        "geometry_type": summary.type_name,
        "feature_count": summary.record_count,
        "null_feature_count": summary.null_count,
        "point_count": summary.total_points,
        "bounds": {
            "x": [summary.bounds[0], summary.bounds[2]],
            "y": [summary.bounds[1], summary.bounds[3]],
            "z": summary.has_z.then(|| [summary.bounds[4], summary.bounds[5]]),
            "m": (summary.has_m && summary.bounds[6] > SHP_NO_DATA_THRESHOLD && summary.bounds[7] > SHP_NO_DATA_THRESHOLD)
                .then(|| [summary.bounds[6], summary.bounds[7]]),
        },
    })
}

struct DbfField {
    name: String,
    type_code: u8,
    length: usize,
    decimals: u8,
}

struct DbfSummary {
    fields: Vec<DbfField>,
    declared_records: usize,
    available_records: usize,
    deleted_records: usize,
    rows: Vec<Vec<String>>,
    lossy_text: bool,
}

fn dbf_type_name(code: u8) -> String {
    match code {
        b'C' => "Character",
        b'N' => "Numeric",
        b'F' => "Float",
        b'D' => "Date",
        b'L' => "Logical",
        b'M' => "Memo",
        b'G' => "General",
        b'B' => "Binary",
        b'I' => "Integer",
        b'Y' => "Currency",
        b'T' => "DateTime",
        b'O' => "Double",
        b'+' => "Autoincrement",
        other => return format!("Unknown ({})", other as char),
    }
    .to_string()
}

/// Decode field text as UTF-8, falling back to ISO-8859-1 (every byte maps to a code point)
/// because the file's code page is not recorded reliably.
fn decode_text(bytes: &[u8], lossy: &mut bool) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => clip(text),
        Err(_) => {
            *lossy = true;
            clip(&bytes.iter().map(|&byte| byte as char).collect::<String>())
        }
    }
}

fn parse_dbf(content: &[u8]) -> Result<DbfSummary> {
    let declared_records =
        le_u32(content, 4).ok_or_else(|| parse_error("dBASE file is shorter than its header"))? as usize;
    let header_len = le_u16(content, 8).ok_or_else(|| parse_error("dBASE file is shorter than its header"))? as usize;
    let record_len = le_u16(content, 10).ok_or_else(|| parse_error("dBASE file is shorter than its header"))? as usize;
    if header_len < DBF_HEADER_LEN + 1 || header_len > content.len() {
        return Err(parse_error("dBASE header length is outside the file"));
    }
    if record_len == 0 {
        return Err(parse_error("dBASE record length is zero"));
    }

    let mut fields = Vec::new();
    let mut offset = DBF_HEADER_LEN;
    loop {
        if offset >= header_len {
            return Err(parse_error("dBASE field descriptors are not terminated"));
        }
        if content[offset] == DBF_FIELD_TERMINATOR {
            break;
        }
        let descriptor = content
            .get(offset..offset + DBF_FIELD_DESCRIPTOR_LEN)
            .filter(|_| offset + DBF_FIELD_DESCRIPTOR_LEN <= header_len)
            .ok_or_else(|| parse_error("dBASE field descriptor extends past the header"))?;
        if fields.len() >= MAX_DBF_FIELDS {
            return Err(parse_error(format!(
                "dBASE file declares more than {MAX_DBF_FIELDS} fields"
            )));
        }
        let name_bytes = &descriptor[..11];
        let name_end = name_bytes
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(name_bytes.len());
        let mut ignored = false;
        fields.push(DbfField {
            name: decode_text(&name_bytes[..name_end], &mut ignored),
            type_code: descriptor[11],
            length: descriptor[16] as usize,
            decimals: descriptor[17],
        });
        offset += DBF_FIELD_DESCRIPTOR_LEN;
    }
    let fields_total: usize = fields.iter().map(|field| field.length).sum();
    if fields_total + 1 > record_len {
        return Err(parse_error("dBASE field lengths exceed the record length"));
    }

    let body = &content[header_len..];
    let available_records = declared_records.min(body.len() / record_len);
    let mut deleted_records = 0;
    let mut rows = Vec::new();
    let mut lossy_text = false;
    for index in 0..available_records {
        let record = &body[index * record_len..(index + 1) * record_len];
        if record[0] == DBF_DELETED_FLAG {
            deleted_records += 1;
            continue;
        }
        if rows.len() < MAX_SAMPLE_ROWS {
            let mut position = 1;
            let mut row = Vec::with_capacity(fields.len());
            for field in &fields {
                row.push(decode_text(&record[position..position + field.length], &mut lossy_text));
                position += field.length;
            }
            rows.push(row);
        }
    }
    Ok(DbfSummary {
        fields,
        declared_records,
        available_records,
        deleted_records,
        rows,
        lossy_text,
    })
}

fn push_dbf_section(
    builder: &mut InternalDocumentBuilder,
    summary: &DbfSummary,
    warnings: &mut Vec<ProcessingWarning>,
) {
    builder.push_heading(2, "Attributes", None, None);
    let live = summary.available_records - summary.deleted_records;
    let entries = vec![
        ("Records".to_string(), live.to_string()),
        ("Fields".to_string(), summary.fields.len().to_string()),
    ];
    builder.push_metadata_block(&entries, None);
    if !summary.fields.is_empty() {
        let mut rows = vec![["Field", "Type", "Length", "Decimals"].map(String::from).to_vec()];
        for field in &summary.fields {
            rows.push(vec![
                field.name.clone(),
                dbf_type_name(field.type_code),
                field.length.to_string(),
                field.decimals.to_string(),
            ]);
        }
        builder.push_heading(3, "Fields", None, None);
        builder.push_table_from_cells(&rows, None, None);
    }
    if !summary.rows.is_empty() {
        let mut rows = vec![
            summary
                .fields
                .iter()
                .map(|field| field.name.clone())
                .collect::<Vec<_>>(),
        ];
        rows.extend(summary.rows.iter().cloned());
        builder.push_heading(
            3,
            &format!("Sample rows ({} of {live})", summary.rows.len()),
            None,
            None,
        );
        builder.push_table_from_cells(&rows, None, None);
    }
    if summary.available_records < summary.declared_records {
        warnings.push(warn(format!(
            "dBASE header declares {} records but only {} are present",
            summary.declared_records, summary.available_records
        )));
    }
    if summary.lossy_text {
        warnings.push(warn("Non-UTF-8 attribute text was decoded as ISO-8859-1".to_string()));
    }
}

fn dbf_metadata(summary: &DbfSummary) -> serde_json::Value {
    serde_json::json!({
        "record_count": summary.available_records - summary.deleted_records,
        "deleted_record_count": summary.deleted_records,
        "fields": summary.fields.iter().map(|field| serde_json::json!({
            "name": field.name,
            "type": dbf_type_name(field.type_code),
            "length": field.length,
            "decimals": field.decimals,
        })).collect::<Vec<_>>(),
    })
}

fn build_document(
    shp: &ShpSummary,
    dbf: Option<&DbfSummary>,
    members: Option<(&str, Option<&str>)>,
) -> InternalDocument {
    let mut builder = InternalDocumentBuilder::new("shapefile");
    let mut warnings = Vec::new();
    builder.push_title("Shapefile", None, None);
    push_shp_section(&mut builder, shp, &mut warnings);
    if let Some(dbf) = dbf {
        push_dbf_section(&mut builder, dbf, &mut warnings);
    }

    let mut summary = serde_json::json!({ "geometry": shp_metadata(shp) });
    if let Some(dbf) = dbf {
        summary["attributes"] = dbf_metadata(dbf);
    }
    if let Some((shp_name, dbf_name)) = members {
        summary["members"] = serde_json::json!({ "shp": shp_name, "dbf": dbf_name });
    }
    let mut metadata = Metadata::default();
    metadata.additional.insert(Cow::Borrowed("shapefile_summary"), summary);
    builder.set_metadata(metadata);
    for warning in warnings {
        builder.add_warning(warning);
    }
    builder.build()
}

/// Shapefile (`.shp`) extractor.
#[cfg_attr(alef, alef(skip))]
pub struct ShpExtractor;

impl ShpExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for ShpExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for ShpExtractor {
    fn name(&self) -> &str {
        "shp-extractor"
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

    fn description(&self) -> &str {
        "Summarises ESRI Shapefile geometry: type, feature count, bounding box"
    }

    fn author(&self) -> &str {
        "Xberg Team"
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for ShpExtractor {
    #[cfg_attr(alef, alef(skip))]
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        _config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let shp = parse_shp(content)?;
        let mut doc = build_document(&shp, None, None);
        doc.mime_type = mime_type.to_string();
        Ok(doc)
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[SHP_MIME_TYPE]
    }

    fn priority(&self) -> i32 {
        50
    }
}

/// Zipped shapefile bundle extractor.
#[cfg_attr(alef, alef(skip))]
pub struct ShapefileBundleExtractor;

impl ShapefileBundleExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for ShapefileBundleExtractor {
    fn default() -> Self {
        Self::new()
    }
}

fn is_root_member(name: &str, extension: &str) -> bool {
    !name.contains('/')
        && !name.contains('\\')
        && name
            .rsplit_once('.')
            .is_some_and(|(_, found)| found.eq_ignore_ascii_case(extension))
}

fn stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

fn read_member(
    archive: &mut zip::ZipArchive<Cursor<&[u8]>>,
    index: usize,
    name: &str,
    max_bytes: u64,
) -> Result<Vec<u8>> {
    let entry = archive
        .by_index(index)
        .map_err(|error| parse_error(format!("Failed to read `{name}` from shapefile archive: {error}")))?;
    let mut bytes = Vec::new();
    entry
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| parse_error(format!("Failed to read `{name}` from shapefile archive: {error}")))?;
    if bytes.len() as u64 > max_bytes {
        return Err(crate::error::XbergError::security(format!(
            "Shapefile member `{name}` exceeds the {max_bytes} byte content limit"
        )));
    }
    Ok(bytes)
}

fn extract_bundle(
    content: &[u8],
    limits: &SecurityLimits,
) -> Result<(ShpSummary, Option<DbfSummary>, String, Option<String>)> {
    let mut archive = zip::ZipArchive::new(Cursor::new(content))
        .map_err(|error| parse_error(format!("Failed to open shapefile archive: {error}")))?;
    ZipBombValidator::new(limits.clone()).validate(&mut archive)?;

    let mut shp_member: Option<(usize, String)> = None;
    let mut others: Vec<(usize, String)> = Vec::new();
    for index in 0..archive.len() {
        let Ok(entry) = archive.by_index_raw(index) else {
            continue;
        };
        if entry.is_dir() {
            continue;
        }
        let Ok(name) = entry.name() else {
            continue;
        };
        let name = name.to_string();
        if shp_member.is_none() && is_root_member(&name, "shp") {
            shp_member = Some((index, name));
        } else {
            others.push((index, name));
        }
    }
    let (shp_index, shp_name) =
        shp_member.ok_or_else(|| parse_error("Shapefile archive contains no root-level `.shp` file"))?;
    let dbf_member = others
        .into_iter()
        .find(|(_, name)| is_root_member(name, "dbf") && stem(name).eq_ignore_ascii_case(stem(&shp_name)));

    let max_bytes = limits.max_content_size as u64;
    let shp = parse_shp(&read_member(&mut archive, shp_index, &shp_name, max_bytes)?)?;
    let (dbf, dbf_name) = match dbf_member {
        Some((index, name)) => {
            let dbf = parse_dbf(&read_member(&mut archive, index, &name, max_bytes)?)?;
            (Some(dbf), Some(name))
        }
        None => (None, None),
    };
    Ok((shp, dbf, shp_name, dbf_name))
}

impl Plugin for ShapefileBundleExtractor {
    fn name(&self) -> &str {
        "shapefile-bundle-extractor"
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

    fn description(&self) -> &str {
        "Summarises zipped ESRI Shapefiles: geometry and dBASE attribute table"
    }

    fn author(&self) -> &str {
        "Xberg Team"
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for ShapefileBundleExtractor {
    #[cfg_attr(alef, alef(skip))]
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let limits = config.security_limits.clone().unwrap_or_default();
        let (shp, dbf, shp_name, dbf_name) = extract_bundle(content, &limits)?;
        let mut doc = build_document(&shp, dbf.as_ref(), Some((&shp_name, dbf_name.as_deref())));
        doc.mime_type = mime_type.to_string();
        Ok(doc)
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[SHAPEFILE_ZIP_MIME_TYPE]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
#[path = "shapefile_tests.rs"]
mod tests;
