//! ESRI Shapefile extractors.
//!
//! `.shp` (the geometry file) is summarised from the documented main-file layout: shape
//! type, feature count, bounding box and a table of every feature. A zipped bundle
//! (`.shz`, or any ZIP with a root-level `.shp` and a same-named `.dbf`) reports every
//! root-level `.shp` as a layer with its dBASE attribute table (field names, types and
//! every live row) and the CRS its `.prj` names, and extracts its other members as the ZIP
//! archive extractor does.
//! Feature and attribute rows are listed until `security_limits.max_table_cells` is reached;
//! the counts and metadata always cover every record.
//!
//! Both formats are parsed directly with explicit bounds checks. Sizes declared inside
//! the files (file length, record content length, record count, header length) are never
//! trusted as read bounds: every read is checked against the bytes actually present.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::mime::SHP_MIME_TYPE;
use crate::extractors::security::SecurityBudget;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::ProcessingWarning;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata::{
    FormatMetadata, Metadata, ShapefileAttributes, ShapefileBounds, ShapefileField, ShapefileGeometry,
    ShapefileMetadata, finite_numbers,
};
use async_trait::async_trait;
use std::borrow::Cow;

const WARNING_SOURCE: &str = "shapefile";
const MAX_DBF_FIELDS: usize = 2046;
const FEATURE_COLUMNS: usize = 8;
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

struct Feature {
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
    features: Vec<Feature>,
    walk_warning: Option<String>,
    /// The feature table stopped at `security_limits.max_table_cells`; records are still counted.
    features_truncated: bool,
}

/// The end of the record walk: the declared file length when the bytes are present, else
/// the bytes present, with a warning when the header declares more.
fn walk_limit(content: &[u8]) -> (usize, Option<String>) {
    let declared_len = (be_u32(content, 24).unwrap_or(0) as usize).saturating_mul(2);
    if declared_len >= SHP_HEADER_LEN && declared_len <= content.len() {
        return (declared_len, None);
    }
    let warning = (declared_len > content.len()).then(|| {
        format!(
            "Header declares {declared_len} bytes but the file holds {}; reading the bytes present",
            content.len()
        )
    });
    (content.len(), warning)
}

/// Every listed feature is charged against `budget`'s table cells before it is kept; past the
/// limit the walk keeps counting records but lists no more features.
fn parse_shp(content: &[u8], budget: &mut SecurityBudget) -> Result<ShpSummary> {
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

    let (limit, walk_warning) = walk_limit(content);
    let mut summary = ShpSummary {
        type_name,
        has_z,
        has_m,
        bounds,
        record_count: 0,
        null_count: 0,
        total_points: 0,
        features: Vec::new(),
        walk_warning,
        features_truncated: false,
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
                let header = if summary.features.is_empty() {
                    FEATURE_COLUMNS
                } else {
                    0
                };
                if summary.features_truncated || budget.add_cells(header + FEATURE_COLUMNS).is_err() {
                    summary.features_truncated = true;
                } else {
                    summary.features.push(Feature {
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
fn read_record(record: &[u8], file_shape_type: i32) -> Option<Feature> {
    let shape_type = le_i32(record, 0)?;
    if shape_type == 0 {
        return Some(Feature {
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
            Some(Feature {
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
            Some(Feature {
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
    crs: Option<&crs::Crs>,
    level: u8,
    warnings: &mut Vec<ProcessingWarning>,
) {
    builder.push_heading(level, "Geometry", None, None);
    let mut entries = vec![
        ("Geometry type".to_string(), summary.type_name.to_string()),
        ("Features".to_string(), summary.record_count.to_string()),
        ("Bounding box".to_string(), describe_bounds(summary)),
    ];
    if let Some(crs) = crs {
        entries.push(("CRS".to_string(), crs.label()));
    }
    builder.push_metadata_block(&entries, None);
    if !summary.features.is_empty() {
        let mut rows = vec![
            ["Record", "Type", "Parts", "Points", "X min", "Y min", "X max", "Y max"]
                .map(String::from)
                .to_vec(),
        ];
        for feature in &summary.features {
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
        builder.push_heading(level + 1, "Feature records", None, None);
        builder.push_table_from_cells(&rows, None, None);
    }
    if summary.features_truncated {
        warnings.push(warn(format!(
            "Listed {} of {} features; security_limits.max_table_cells reached",
            summary.features.len(),
            summary.record_count
        )));
    }
    warnings.extend(summary.walk_warning.clone().map(warn));
}

fn shp_metadata(summary: &ShpSummary) -> ShapefileGeometry {
    let [x_min, y_min, x_max, y_max, z_min, z_max, m_min, m_max] = summary.bounds;
    let has_measures = summary.has_m && m_min > SHP_NO_DATA_THRESHOLD && m_max > SHP_NO_DATA_THRESHOLD;
    ShapefileGeometry {
        geometry_type: summary.type_name.to_string(),
        feature_count: summary.record_count as u64,
        null_feature_count: summary.null_count as u64,
        point_count: summary.total_points,
        bounds: ShapefileBounds {
            x: finite_numbers([x_min, x_max]),
            y: finite_numbers([y_min, y_max]),
            z: summary.has_z.then_some([z_min, z_max]).and_then(finite_numbers),
            m: has_measures.then_some([m_min, m_max]).and_then(finite_numbers),
        },
    }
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
    /// The row table stopped at `security_limits.max_table_cells`; records are still counted.
    rows_truncated: bool,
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

/// The field descriptors between the fixed header and the terminator.
fn parse_dbf_fields(content: &[u8], header_len: usize) -> Result<Vec<DbfField>> {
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
    Ok(fields)
}

/// Every row is charged against `budget`'s table cells before it is kept, so a file of
/// zero-width fields cannot build rows past the limit; past it, records are still counted.
fn parse_dbf(content: &[u8], budget: &mut SecurityBudget) -> Result<DbfSummary> {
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

    let fields = parse_dbf_fields(content, header_len)?;
    let fields_total: usize = fields.iter().map(|field| field.length).sum();
    if fields_total + 1 > record_len {
        return Err(parse_error("dBASE field lengths exceed the record length"));
    }

    let body = &content[header_len..];
    let available_records = declared_records.min(body.len() / record_len);
    let mut deleted_records = 0;
    let mut rows = Vec::new();
    let mut lossy_text = false;
    let mut rows_truncated = false;
    for index in 0..available_records {
        let record = &body[index * record_len..(index + 1) * record_len];
        if record[0] == DBF_DELETED_FLAG {
            deleted_records += 1;
            continue;
        }
        if fields.is_empty() || rows_truncated {
            continue;
        }
        let header = if rows.is_empty() { fields.len() } else { 0 };
        if budget.add_cells(header + fields.len()).is_err() {
            rows_truncated = true;
            continue;
        }
        let mut position = 1;
        let mut row = Vec::with_capacity(fields.len());
        for field in &fields {
            row.push(decode_text(&record[position..position + field.length], &mut lossy_text));
            position += field.length;
        }
        rows.push(row);
    }
    Ok(DbfSummary {
        fields,
        declared_records,
        available_records,
        deleted_records,
        rows,
        lossy_text,
        rows_truncated,
    })
}

fn push_dbf_section(
    builder: &mut InternalDocumentBuilder,
    summary: &DbfSummary,
    level: u8,
    warnings: &mut Vec<ProcessingWarning>,
) {
    builder.push_heading(level, "Attributes", None, None);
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
        builder.push_heading(level + 1, "Fields", None, None);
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
        builder.push_heading(level + 1, "Rows", None, None);
        builder.push_table_from_cells(&rows, None, None);
    }
    if summary.available_records < summary.declared_records {
        warnings.push(warn(format!(
            "dBASE header declares {} records but only {} are present",
            summary.declared_records, summary.available_records
        )));
    }
    if summary.rows_truncated {
        warnings.push(warn(format!(
            "Listed {} of {live} attribute rows; security_limits.max_table_cells reached",
            summary.rows.len()
        )));
    }
    if summary.lossy_text {
        warnings.push(warn("Non-UTF-8 attribute text was decoded as ISO-8859-1".to_string()));
    }
}

fn dbf_metadata(summary: &DbfSummary) -> ShapefileAttributes {
    ShapefileAttributes {
        record_count: (summary.available_records - summary.deleted_records) as u64,
        deleted_record_count: summary.deleted_records as u64,
        fields: summary
            .fields
            .iter()
            .map(|field| ShapefileField {
                name: field.name.clone(),
                field_type: dbf_type_name(field.type_code),
                length: field.length as u64,
                decimals: u32::from(field.decimals),
            })
            .collect(),
    }
}

fn finish_document(
    mut builder: InternalDocumentBuilder,
    summary: ShapefileMetadata,
    warnings: Vec<ProcessingWarning>,
) -> InternalDocument {
    builder.set_metadata(Metadata {
        format: Some(FormatMetadata::Shapefile(summary)),
        ..Default::default()
    });
    for warning in warnings {
        builder.add_warning(warning);
    }
    builder.build()
}

fn build_shp_document(shp: &ShpSummary) -> InternalDocument {
    let mut builder = InternalDocumentBuilder::new("shapefile");
    let mut warnings = Vec::new();
    builder.push_title("Shapefile", None, None);
    push_shp_section(&mut builder, shp, None, 2, &mut warnings);
    let summary = ShapefileMetadata {
        geometry: Some(shp_metadata(shp)),
        layers: Vec::new(),
    };
    finish_document(builder, summary, warnings)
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
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for ShpExtractor {
    #[cfg_attr(alef, alef(skip))]
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let shp = parse_shp(content, &mut SecurityBudget::from_config(config))?;
        let mut doc = build_shp_document(&shp);
        doc.mime_type = mime_type.to_string();
        Ok(doc)
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[SHP_MIME_TYPE]
    }

    fn priority(&self) -> i32 {
        50
    }
}

mod bundle;
mod crs;
pub use bundle::ShapefileBundleExtractor;

#[cfg(test)]
#[path = "shapefile_tests.rs"]
mod tests;
