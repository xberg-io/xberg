//! GeoTIFF georeferencing read from the first image file directory (IFD) of a TIFF.
//!
//! Tags and GeoKeys follow OGC GeoTIFF 1.1 (OGC 19-008r4). Every read is checked against the
//! bytes present rather than the counts and offsets the file declares, and a tag that is
//! malformed, oversized or of the wrong type is skipped: a damaged GeoTIFF yields less or no
//! georeferencing, never an error.

use serde_json::{Map, Value, json};

const TAG_IMAGE_WIDTH: u16 = 256;
const TAG_IMAGE_LENGTH: u16 = 257;
const TAG_MODEL_PIXEL_SCALE: u16 = 33550;
const TAG_MODEL_TIEPOINT: u16 = 33922;
const TAG_MODEL_TRANSFORMATION: u16 = 34264;
const TAG_GEO_KEY_DIRECTORY: u16 = 34735;
const TAG_GEO_ASCII_PARAMS: u16 = 34737;

const TYPE_ASCII: u16 = 2;
const TYPE_SHORT: u16 = 3;
const TYPE_LONG: u16 = 4;
const TYPE_DOUBLE: u16 = 12;
const TYPE_LONG8: u16 = 16;

const KEY_MODEL_TYPE: u16 = 1024;
const KEY_RASTER_TYPE: u16 = 1025;
const KEY_CITATION: u16 = 1026;
const KEY_GEOGRAPHIC_CRS: u16 = 2048;
const KEY_PROJECTED_CRS: u16 = 3072;
const KEY_VERTICAL_CRS: u16 = 4096;

const RASTER_PIXEL_IS_POINT: u16 = 2;
/// GeoKey values 1..=32766 are EPSG codes; 0 is undefined and 32767 user-defined.
const MAX_EPSG_CODE: u16 = 32766;

/// Directory entries scanned in the first IFD; real files carry a few dozen.
const MAX_IFD_ENTRIES: u64 = 4096;
/// GeoKeys read from the key directory; GeoTIFF 1.1 defines fewer than 60.
const MAX_GEO_KEYS: usize = 512;
const MAX_ASCII_PARAMS_BYTES: usize = 64 * 1024;
const MAX_CITATION_CHARS: usize = 512;
/// Tiepoints listed in the summary; `tiepoint_count` still reports every one present.
const MAX_LISTED_TIEPOINTS: usize = 16;
const DOUBLES_PER_TIEPOINT: usize = 6;
const PIXEL_SCALE_LEN: usize = 3;
const TRANSFORMATION_LEN: usize = 16;

#[derive(Clone, Copy)]
struct Layout {
    big_endian: bool,
    bigtiff: bool,
}

impl Layout {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let big_endian = match bytes.get(..2)? {
            b"II" => false,
            b"MM" => true,
            _ => return None,
        };
        let mut layout = Self {
            big_endian,
            bigtiff: false,
        };
        layout.bigtiff = match layout.read(bytes, 2, 2)? {
            42 => false,
            43 => true,
            _ => return None,
        };
        Some(layout)
    }

    fn read(self, bytes: &[u8], at: usize, len: usize) -> Option<u64> {
        let raw = bytes.get(at..at.checked_add(len)?)?;
        Some(raw.iter().enumerate().fold(0u64, |value, (index, byte)| {
            let shift = if self.big_endian { len - 1 - index } else { index } * 8;
            value | (u64::from(*byte) << shift)
        }))
    }

    fn pointer_width(self) -> usize {
        if self.bigtiff { 8 } else { 4 }
    }

    fn count_width(self) -> usize {
        if self.bigtiff { 8 } else { 2 }
    }

    fn entry_size(self) -> usize {
        if self.bigtiff { 20 } else { 12 }
    }
}

/// One directory entry whose value bytes lie wholly inside the file.
#[derive(Clone, Copy)]
struct Entry {
    field_type: u16,
    count: usize,
    /// Start of the value bytes: inline in the entry or at the declared offset.
    data: usize,
}

fn type_size(field_type: u16) -> Option<usize> {
    match field_type {
        TYPE_ASCII => Some(1),
        TYPE_SHORT => Some(2),
        TYPE_LONG => Some(4),
        TYPE_DOUBLE | TYPE_LONG8 => Some(8),
        _ => None,
    }
}

struct Ifd<'a> {
    bytes: &'a [u8],
    layout: Layout,
    entries: Vec<(u16, Entry)>,
}

impl<'a> Ifd<'a> {
    /// The entries of the first IFD that this module reads, first occurrence of each tag kept.
    fn first(bytes: &'a [u8]) -> Option<Self> {
        let layout = Layout::parse(bytes)?;
        let header_pointer = if layout.bigtiff { 8 } else { 4 };
        let start = usize::try_from(layout.read(bytes, header_pointer, layout.pointer_width())?).ok()?;
        let declared = layout.read(bytes, start, layout.count_width())?;
        if declared == 0 || declared > MAX_IFD_ENTRIES {
            return None;
        }
        let declared = usize::try_from(declared).ok()?;
        let first_entry = start.checked_add(layout.count_width())?;
        let mut entries: Vec<(u16, Entry)> = Vec::new();
        for index in 0..declared {
            let at = index
                .checked_mul(layout.entry_size())
                .and_then(|offset| offset.checked_add(first_entry))?;
            if at.checked_add(layout.entry_size())? > bytes.len() {
                break;
            }
            let Some(tag) = layout.read(bytes, at, 2).and_then(|tag| u16::try_from(tag).ok()) else {
                continue;
            };
            if !is_read_tag(tag) || entries.iter().any(|(seen, _)| *seen == tag) {
                continue;
            }
            if let Some(entry) = read_entry(bytes, layout, at) {
                entries.push((tag, entry));
            }
        }
        Some(Self { bytes, layout, entries })
    }

    fn entry(&self, tag: u16) -> Option<Entry> {
        self.entries
            .iter()
            .find(|(seen, _)| *seen == tag)
            .map(|(_, entry)| *entry)
    }

    fn unsigned(&self, entry: Entry, index: usize) -> Option<u64> {
        let size = type_size(entry.field_type)?;
        let at = index.checked_mul(size)?.checked_add(entry.data)?;
        self.layout.read(self.bytes, at, size)
    }

    fn double(&self, entry: Entry, index: usize) -> Option<f64> {
        if entry.field_type != TYPE_DOUBLE {
            return None;
        }
        self.unsigned(entry, index).map(f64::from_bits)
    }

    /// The tag's value as one unsigned integer, for SHORT, LONG or LONG8 tags of count 1.
    fn scalar(&self, tag: u16) -> Option<u64> {
        let entry = self.entry(tag)?;
        if entry.count != 1 || !matches!(entry.field_type, TYPE_SHORT | TYPE_LONG | TYPE_LONG8) {
            return None;
        }
        self.unsigned(entry, 0)
    }

    /// The tag's first `len` doubles, when it is a DOUBLE tag of exactly `len` values.
    fn doubles_exact(&self, tag: u16, len: usize) -> Option<Vec<f64>> {
        let entry = self.entry(tag).filter(|entry| entry.count == len)?;
        (0..len).map(|index| self.double(entry, index)).collect()
    }
}

fn is_read_tag(tag: u16) -> bool {
    matches!(
        tag,
        TAG_IMAGE_WIDTH
            | TAG_IMAGE_LENGTH
            | TAG_MODEL_PIXEL_SCALE
            | TAG_MODEL_TIEPOINT
            | TAG_MODEL_TRANSFORMATION
            | TAG_GEO_KEY_DIRECTORY
            | TAG_GEO_ASCII_PARAMS
    )
}

/// The entry at `at`, if its type is one this module reads and its values fit in the file.
fn read_entry(bytes: &[u8], layout: Layout, at: usize) -> Option<Entry> {
    let field_type = u16::try_from(layout.read(bytes, at.checked_add(2)?, 2)?).ok()?;
    let size = type_size(field_type)?;
    let count = usize::try_from(layout.read(bytes, at.checked_add(4)?, layout.pointer_width())?).ok()?;
    let total = count.checked_mul(size)?;
    let value_field = at.checked_add(4)?.checked_add(layout.pointer_width())?;
    let data = if total <= layout.pointer_width() {
        value_field
    } else {
        usize::try_from(layout.read(bytes, value_field, layout.pointer_width())?).ok()?
    };
    if count == 0 || data.checked_add(total)? > bytes.len() {
        return None;
    }
    Some(Entry {
        field_type,
        count,
        data,
    })
}

/// GeoKeys this module reports, read from the key directory.
#[derive(Default)]
struct GeoKeys {
    model_type: Option<u16>,
    raster_type: Option<u16>,
    geographic_crs: Option<u16>,
    projected_crs: Option<u16>,
    vertical_crs: Option<u16>,
    citation: Option<String>,
}

fn read_geo_keys(ifd: &Ifd<'_>) -> Option<GeoKeys> {
    let directory = ifd.entry(TAG_GEO_KEY_DIRECTORY)?;
    if directory.field_type != TYPE_SHORT || directory.count < 4 {
        return None;
    }
    let short = |index: usize| {
        ifd.unsigned(directory, index)
            .and_then(|value| u16::try_from(value).ok())
    };
    if short(0)? != 1 {
        return None;
    }
    let key_count = usize::from(short(3)?);
    if key_count > MAX_GEO_KEYS || key_count.checked_mul(4)?.checked_add(4)? > directory.count {
        return None;
    }
    let mut keys = GeoKeys::default();
    for key in 0..key_count {
        let base = 4 + key * 4;
        let (id, location, count, value) = (short(base)?, short(base + 1)?, short(base + 2)?, short(base + 3)?);
        if location == 0 {
            let slot = match id {
                KEY_MODEL_TYPE => &mut keys.model_type,
                KEY_RASTER_TYPE => &mut keys.raster_type,
                KEY_GEOGRAPHIC_CRS => &mut keys.geographic_crs,
                KEY_PROJECTED_CRS => &mut keys.projected_crs,
                KEY_VERTICAL_CRS => &mut keys.vertical_crs,
                _ => continue,
            };
            if slot.is_none() {
                *slot = Some(value);
            }
        } else if location == TAG_GEO_ASCII_PARAMS && id == KEY_CITATION && keys.citation.is_none() {
            keys.citation = ascii_param(ifd, usize::from(value), usize::from(count));
        }
    }
    Some(keys)
}

/// The GeoAsciiParams substring at `offset` of `count` bytes, its `|` terminator removed.
fn ascii_param(ifd: &Ifd<'_>, offset: usize, count: usize) -> Option<String> {
    let params = ifd.entry(TAG_GEO_ASCII_PARAMS)?;
    if params.field_type != TYPE_ASCII || params.count > MAX_ASCII_PARAMS_BYTES {
        return None;
    }
    let end = offset.checked_add(count)?;
    if end > params.count {
        return None;
    }
    let raw = ifd
        .bytes
        .get(params.data.checked_add(offset)?..params.data.checked_add(end)?)?;
    let text = String::from_utf8_lossy(raw);
    let text = text.trim_end_matches(['|', '\0']).trim();
    (!text.is_empty()).then(|| text.chars().take(MAX_CITATION_CHARS).collect())
}

fn epsg(code: Option<u16>) -> Option<u16> {
    code.filter(|code| (1..=MAX_EPSG_CODE).contains(code))
}

fn model_type_name(value: u16) -> Option<&'static str> {
    match value {
        1 => Some("projected"),
        2 => Some("geographic"),
        3 => Some("geocentric"),
        _ => None,
    }
}

fn raster_type_name(value: u16) -> Option<&'static str> {
    match value {
        1 => Some("pixel_is_area"),
        RASTER_PIXEL_IS_POINT => Some("pixel_is_point"),
        _ => None,
    }
}

/// Model-space extent of the raster's outer pixel edges under the affine `to_model` map.
fn bounds(width: u64, height: u64, pixel_is_point: bool, to_model: impl Fn(f64, f64) -> (f64, f64)) -> Option<Value> {
    if width == 0 || height == 0 {
        return None;
    }
    // Under PixelIsPoint raster coordinate (0, 0) is the first pixel's centre, so its outer
    // edge lies half a pixel before it (GeoTIFF 1.1, raster space). ~keep
    let edge = if pixel_is_point { -0.5 } else { 0.0 };
    let (far_i, far_j) = (width as f64 + edge, height as f64 + edge);
    let corners = [(edge, edge), (far_i, edge), (edge, far_j), (far_i, far_j)].map(|(i, j)| to_model(i, j));
    let xs = corners.map(|(x, _)| x);
    let ys = corners.map(|(_, y)| y);
    if xs.iter().chain(&ys).any(|value| !value.is_finite()) {
        return None;
    }
    let min = |values: [f64; 4]| values.into_iter().fold(f64::INFINITY, f64::min);
    let max = |values: [f64; 4]| values.into_iter().fold(f64::NEG_INFINITY, f64::max);
    Some(json!({
        "min_x": min(xs),
        "min_y": min(ys),
        "max_x": max(xs),
        "max_y": max(ys),
    }))
}

/// The declared tiepoint count and the first [`MAX_LISTED_TIEPOINTS`] tiepoints.
fn read_tiepoints(ifd: &Ifd<'_>, entry: Entry) -> Option<(usize, Vec<Vec<f64>>)> {
    let count = entry.count / DOUBLES_PER_TIEPOINT;
    let listed = (0..count.min(MAX_LISTED_TIEPOINTS))
        .map(|point| {
            (0..DOUBLES_PER_TIEPOINT)
                .map(|value| ifd.double(entry, point * DOUBLES_PER_TIEPOINT + value))
                .collect()
        })
        .collect::<Option<Vec<Vec<f64>>>>()?;
    Some((count, listed))
}

/// Bounds from a pixel scale with its single tiepoint, else from the transformation matrix.
fn model_extent(
    (width, height): (u64, u64),
    pixel_is_point: bool,
    scale_and_tiepoint: Option<(&[f64], &[f64])>,
    transformation: Option<&[f64]>,
) -> Option<Value> {
    if let Some((scale, tiepoint)) = scale_and_tiepoint {
        let (sx, sy) = (scale[0], scale[1]);
        let (i0, j0, x0, y0) = (tiepoint[0], tiepoint[1], tiepoint[3], tiepoint[4]);
        return bounds(width, height, pixel_is_point, |i, j| {
            (x0 + (i - i0) * sx, y0 - (j - j0) * sy)
        });
    }
    let m = transformation?;
    bounds(width, height, pixel_is_point, |i, j| {
        (m[0] * i + m[1] * j + m[3], m[4] * i + m[5] * j + m[7])
    })
}

/// GeoTIFF georeferencing of a TIFF's first image, or `None` for a file that is not a TIFF or
/// carries no readable GeoTIFF tag.
pub(crate) fn georeferencing(bytes: &[u8]) -> Option<Value> {
    let ifd = Ifd::first(bytes)?;
    let keys = read_geo_keys(&ifd);
    let pixel_scale = ifd.doubles_exact(TAG_MODEL_PIXEL_SCALE, PIXEL_SCALE_LEN);
    let transformation = ifd.doubles_exact(TAG_MODEL_TRANSFORMATION, TRANSFORMATION_LEN);
    let tiepoints = ifd
        .entry(TAG_MODEL_TIEPOINT)
        .filter(|entry| entry.field_type == TYPE_DOUBLE && entry.count % DOUBLES_PER_TIEPOINT == 0);
    if keys.is_none() && pixel_scale.is_none() && transformation.is_none() && tiepoints.is_none() {
        return None;
    }

    let mut summary = Map::new();
    let keys = keys.unwrap_or_default();
    if let Some(name) = keys.model_type.and_then(model_type_name) {
        summary.insert("model_type".into(), name.into());
    }
    if let Some(name) = keys.raster_type.and_then(raster_type_name) {
        summary.insert("raster_type".into(), name.into());
    }
    let projected = epsg(keys.projected_crs);
    let geographic = epsg(keys.geographic_crs);
    if let Some(code) = projected.or(geographic) {
        summary.insert("crs_epsg".into(), code.into());
    }
    for (name, code) in [
        ("projected_crs_epsg", projected),
        ("geographic_crs_epsg", geographic),
        ("vertical_crs_epsg", epsg(keys.vertical_crs)),
    ] {
        if let Some(code) = code {
            summary.insert(name.into(), code.into());
        }
    }
    if let Some(citation) = keys.citation {
        summary.insert("citation".into(), citation.into());
    }
    if let Some(scale) = &pixel_scale {
        summary.insert("pixel_scale".into(), json!(scale));
    }

    let mut first_tiepoint = None;
    if let Some((count, listed)) = tiepoints.and_then(|entry| read_tiepoints(&ifd, entry)) {
        summary.insert("tiepoint_count".into(), count.into());
        if count == 1 {
            first_tiepoint = listed.first().cloned();
        }
        summary.insert("tiepoints".into(), json!(listed));
    }
    if let Some(matrix) = &transformation {
        summary.insert("transformation".into(), json!(matrix));
    }

    let size = ifd.scalar(TAG_IMAGE_WIDTH).zip(ifd.scalar(TAG_IMAGE_LENGTH));
    let pixel_is_point = keys.raster_type == Some(RASTER_PIXEL_IS_POINT);
    let extent = size.and_then(|(width, height)| {
        model_extent(
            (width, height),
            pixel_is_point,
            pixel_scale.as_deref().zip(first_tiepoint.as_deref()),
            transformation.as_deref(),
        )
    });
    if let Some(extent) = extent {
        summary.insert("bounds".into(), extent);
    }

    (!summary.is_empty()).then_some(Value::Object(summary))
}

#[cfg(test)]
#[path = "geotiff_tests.rs"]
mod tests;
