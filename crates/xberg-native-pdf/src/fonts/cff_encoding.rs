//! CFF (Compact Font Format) encoding parser.
//!
//! Parses the built-in encoding table from CFF font programs and resolves
//! PDF content-stream bytes to glyph IDs.
//!
//! # Two byte → GID resolution paths
//!
//! Simple CFF fonts have two potential sources of byte → glyph mapping
//! information, and PDFs decide between them according to ISO 32000-1
//! §9.6.6:
//!
//! 1. **The PDF font dictionary's `/Encoding`** is authoritative for
//!    simple fonts (Type 1 / TrueType / CFF). It supplies byte → glyph
//!    *name*; the CFF Charset then resolves the name → SID → GID.
//!    [`parse_cff_gid_mapping_with_pdf_encoding`] implements this path.
//!
//! 2. **The CFF font program's own Encoding table** (CFF Tech Note #5176
//!    §12) supplies byte → GID directly. This is the *fallback* when no
//!    PDF-level encoding is supplied (e.g. an `Encoding::Identity` caller).
//!    [`parse_cff_gid_mapping`] implements this path.
//!
//! Subsetter-emitted CFF Encoding tables are frequently sparse —
//! some prepress subsetters commonly emit only `0x20 → space` and
//! `0x41 → A` while the Charset enumerates the full subset — so callers
//! that have the PDF `/Encoding` in hand should always go through the
//! `_with_pdf_encoding` entrypoint. The CFF Encoding path is preserved
//! for backwards compatibility and as a final fallback when the PDF side
//! cannot supply a byte → name resolver.
//!
//! Per PDF spec §9.6.6.2, when no `/BaseEncoding` is specified in an
//! encoding dictionary, the implicit base encoding is the font program's
//! built-in encoding — this module also provides [`parse_cff_encoding`]
//! for that legacy lookup.

use std::collections::{HashMap, HashSet};

pub(crate) mod mac_encoding_tables;
use mac_encoding_tables::{mac_roman_byte_to_name, standard_encoding_byte_to_name};
mod sid_names;
use sid_names::sid_to_name;

/// Look up the SID for a standard glyph name by searching the predefined SID table.
fn glyph_name_to_sid(name: &str) -> Option<u16> {
    (0u16..391).find(|&sid| sid_to_name(sid) == Some(name))
}

/// Parse a CFF INDEX structure, returning byte slices for each entry.
fn parse_index(data: &[u8], offset: usize) -> Option<(Vec<&[u8]>, usize)> {
    if offset + 2 > data.len() {
        return None;
    }
    let count = u16::from_be_bytes([data[offset], data[offset + 1]]) as usize;
    if count == 0 {
        return Some((Vec::new(), offset + 2));
    }

    if offset + 3 > data.len() {
        return None;
    }
    let off_size = data[offset + 2] as usize;
    if off_size == 0 || off_size > 4 {
        return None;
    }

    let offset_array_start = offset + 3;
    let offset_array_len = (count + 1) * off_size;
    if offset_array_start + offset_array_len > data.len() {
        return None;
    }

    let mut offsets = Vec::with_capacity(count + 1);
    for i in 0..=count {
        let pos = offset_array_start + i * off_size;
        let mut val: u32 = 0;
        for j in 0..off_size {
            val = (val << 8) | data[pos + j] as u32;
        }
        offsets.push(val as usize);
    }

    let data_start = offset_array_start + offset_array_len;
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let start = data_start + offsets[i] - 1; // CFF offsets are 1-based ~keep
        let end = data_start + offsets[i + 1] - 1;
        if start > data.len() || end > data.len() || start > end {
            return None;
        }
        entries.push(&data[start..end]);
    }

    let next_offset = data_start + offsets[count] - 1;
    Some((entries, next_offset))
}

/// Parse a CFF DICT operand (integer or real).
/// Returns (value, bytes consumed).
fn parse_dict_operand(data: &[u8], pos: usize) -> Option<(i32, usize)> {
    if pos >= data.len() {
        return None;
    }
    let b0 = data[pos] as i32;
    match b0 {
        // Integer: 1 byte ~keep
        32..=246 => Some((b0 - 139, 1)),
        // Integer: 2 bytes ~keep
        247..=250 => {
            if pos + 1 >= data.len() {
                return None;
            }
            let b1 = data[pos + 1] as i32;
            Some(((b0 - 247) * 256 + b1 + 108, 2))
        }
        251..=254 => {
            if pos + 1 >= data.len() {
                return None;
            }
            let b1 = data[pos + 1] as i32;
            Some((-(b0 - 251) * 256 - b1 - 108, 2))
        }
        // Integer: 3 bytes (16-bit) ~keep
        28 => {
            if pos + 2 >= data.len() {
                return None;
            }
            let val = i16::from_be_bytes([data[pos + 1], data[pos + 2]]) as i32;
            Some((val, 3))
        }
        // Integer: 5 bytes (32-bit) ~keep
        29 => {
            if pos + 4 >= data.len() {
                return None;
            }
            let val = i32::from_be_bytes([data[pos + 1], data[pos + 2], data[pos + 3], data[pos + 4]]);
            Some((val, 5))
        }
        // Real number (skip, we only need integers for encoding/charset offsets) ~keep
        30 => {
            let mut i = pos + 1;
            while i < data.len() {
                let nibble1 = (data[i] >> 4) & 0x0F;
                let nibble2 = data[i] & 0x0F;
                if nibble1 == 0x0F || nibble2 == 0x0F {
                    return Some((0, i - pos + 1));
                }
                i += 1;
            }
            None
        }
        _ => None,
    }
}

/// Decode a CFF DICT real number (`b0 == 30`) into an `f64`.
///
/// Adobe Technical Note #5176 §4 encodes a real as packed nibbles: `0`-`9` are
/// digits, `0xa` a decimal point, `0xb` `E`, `0xc` `E-`, `0xe` a minus sign and
/// `0xf` terminates. `parse_dict_operand` deliberately discards these — it only
/// needs the integer offsets — so this reads them properly where the value
/// matters.
///
/// Returns `(value, bytes consumed including the 30 marker)`.
fn parse_dict_real(data: &[u8], pos: usize) -> Option<(f64, usize)> {
    if pos >= data.len() || data[pos] != 30 {
        return None;
    }
    let mut text = String::new();
    let mut i = pos + 1;
    while i < data.len() {
        for nib in [(data[i] >> 4) & 0x0F, data[i] & 0x0F] {
            match nib {
                0..=9 => text.push((b'0' + nib) as char),
                0xa => text.push('.'),
                0xb => text.push('E'),
                0xc => text.push_str("E-"),
                0xe => text.push('-'),
                0xf => return text.parse::<f64>().ok().map(|v| (v, i - pos + 1)),
                _ => {}
            }
        }
        i += 1;
    }
    None
}

/// The uniform glyph-space scale declared by a bare CFF's Top DICT
/// `/FontMatrix` (Adobe TN #5176, operator `12 7`), if it has one and it is a
/// plain uniform scale.
///
/// ISO 32000-1:2008 §9.2.2 fixes glyph space:
/// "The transformation from glyph space to text space shall be defined by the
/// font matrix. For most types of fonts, this matrix shall be predefined to map
/// 1000 units of glyph space to 1 unit of text space." A CFF is free to declare
/// otherwise, and subsetters targeting a 2048-unit em routinely do. The
/// charstring coordinates are then in those units, so assuming 1000 paints
/// every outline at `2048/1000` of its intended size.
///
/// Returns `None` for a skewed, rotated, non-uniform or absent matrix — the
/// caller keeps its 1000-unit default, which is also the CFF default.
pub(crate) fn parse_cff_font_matrix_scale(font_data: &[u8]) -> Option<f64> {
    let cff_data = extract_cff_from_opentype(font_data).unwrap_or(font_data);
    if cff_data.len() < 4 || cff_data[0] != 1 {
        return None;
    }
    let hdr_size = cff_data[2] as usize;
    let (_, after_name) = parse_index(cff_data, hdr_size)?;
    let (top_dicts, _) = parse_index(cff_data, after_name)?;
    let dict = top_dicts.first()?;

    let mut operands: Vec<f64> = Vec::new();
    let mut pos = 0usize;
    while pos < dict.len() {
        let b0 = dict[pos];
        if b0 <= 21 {
            let op = if b0 == 12 {
                pos += 1;
                if pos >= dict.len() {
                    break;
                }
                (12u16 << 8) | dict[pos] as u16
            } else {
                b0 as u16
            };
            // 12 7 = FontMatrix, six operands [a b c d e f].
            if op == 0x0C07 && operands.len() >= 6 {
                let m = &operands[operands.len() - 6..];
                let (a, b, c, d) = (m[0], m[1], m[2], m[3]);
                // Only a plain uniform scale is safe to fold into unitsPerEm.
                if b.abs() < 1e-12 && c.abs() < 1e-12 && a > 0.0 && (a - d).abs() < 1e-12 {
                    return Some(a);
                }
                return None;
            }
            operands.clear();
            pos += 1;
        } else if b0 == 30 {
            let (v, used) = parse_dict_real(dict, pos)?;
            operands.push(v);
            pos += used;
        } else {
            let (v, used) = parse_dict_operand(dict, pos)?;
            operands.push(v as f64);
            pos += used;
        }
    }
    None
}

/// Map CIDs to glyph indices through a CID-keyed CFF's charset.
///
/// ISO 32000-1:2008 §9.7.4.2 splits on whether
/// the embedded program is CID-keyed:
///
/// > The "CFF" font program has a Top DICT that uses CIDFont operators: The
/// > CIDs shall be used to determine the GID value for the glyph procedure
/// > using the charset table in the CFF program.
///
/// and the NOTE in that clause is explicit that "Although in many fonts the CID
/// value and GID value are the same, the CID and GID values may differ."
/// Only when the Top DICT does **not** use CIDFont operators
/// may "the CIDs … be used directly as GID values".
///
/// In a CID-keyed CFF the charset stores a CID per glyph rather than a SID, so
/// inverting it gives the mapping the clause asks for.
///
/// Returns `None` when the font is not CID-keyed — the caller then uses the CID
/// as the GID, which is what the second branch of the clause requires.
pub(crate) fn parse_cff_cid_to_gid(font_data: &[u8]) -> Option<HashMap<u16, u16>> {
    let cff_data = extract_cff_from_opentype(font_data).unwrap_or(font_data);
    if cff_data.len() < 4 || cff_data[0] != 1 {
        return None;
    }
    let hdr_size = cff_data[2] as usize;
    let (_, after_name) = parse_index(cff_data, hdr_size)?;
    let (top_dicts, _) = parse_index(cff_data, after_name)?;
    let dict = top_dicts.first()?;

    // ROS (operator 12 30) is what makes a CFF CID-keyed.
    if !top_dict_has_ros(dict) {
        return None;
    }

    // Returns (charstrings, encoding, charset) — in that order.
    let (charstrings_offset, _encoding_offset, charset_offset) = parse_top_dict_with_charstrings(dict);
    if charstrings_offset <= 0 {
        return None;
    }
    let num_glyphs = read_index_count(cff_data, charstrings_offset as usize)? as usize;

    // Charset offsets 0/1/2 name the predefined charsets, none of which is
    // CID-keyed, so a CID-keyed font always carries its own table.
    if charset_offset <= 2 {
        return None;
    }
    let cids = parse_charset(cff_data, charset_offset as usize, num_glyphs)?;

    let mut map = HashMap::with_capacity(cids.len());
    for (gid, &cid) in cids.iter().enumerate() {
        // First writer wins: a well-formed charset lists each CID once, and
        // keeping the lowest GID on a malformed one is stable.
        map.entry(cid).or_insert(gid as u16);
    }
    Some(map)
}

pub(crate) fn width_only_cid_glyph_advance(font_data: &[u8], cid: u16, gid: u16) -> Option<f32> {
    use skrifa::raw::TableProvider;
    use skrifa::raw::ps::cff::CffFontRef;
    use skrifa::raw::ps::charstring::ControlBoundsSink;
    use skrifa::{FontRef, GlyphId};

    let font = FontRef::new(font_data).ok()?;
    let units_per_em = font.head().ok()?.units_per_em();
    let table = font.cff().ok()?;
    let outline = CffFontRef::new_cff(table.offset_data().as_bytes(), 0, Some(i32::from(units_per_em))).ok()?;
    let glyph = GlyphId::from(gid);
    if !outline.is_cid() || outline.charset()?.string_id(glyph)?.to_u16() != cid {
        return None;
    }

    // The tolerant interpreter can accept a missing endchar or ignore reserved
    // operators. Require an authored endchar, optionally preceded by its width. ~keep
    let program = outline.charstrings().get(usize::from(gid))?;
    if !matches!(
        program,
        [14] | [32..=246, 14] | [247..=254, _, 14] | [28, _, _, 14] | [255, _, _, _, _, 14]
    ) {
        return None;
    }
    let subfont = outline.subfont(outline.subfont_index(glyph)?, &[]).ok()?;
    let mut bounds = ControlBoundsSink::new();
    let width = outline.evaluate_charstring(&subfont, glyph, &[], &mut bounds).ok()??;
    let advance = outline.transform(&subfont, None).transform_h_metric(width).to_f32();
    bounds.bounding_box().is_none().then_some(advance)
}

/// Whether a Top DICT carries the ROS operator (12 30), which marks the font
/// CID-keyed per Adobe Technical Note #5176.
fn top_dict_has_ros(dict: &[u8]) -> bool {
    let mut pos = 0usize;
    while pos < dict.len() {
        let b0 = dict[pos];
        if b0 <= 21 {
            if b0 == 12 {
                pos += 1;
                if pos >= dict.len() {
                    return false;
                }
                if dict[pos] == 30 {
                    return true;
                }
            }
            pos += 1;
        } else if b0 == 30 {
            match parse_dict_real(dict, pos) {
                Some((_, used)) => pos += used,
                None => return false,
            }
        } else {
            match parse_dict_operand(dict, pos) {
                Some((_, used)) => pos += used,
                None => return false,
            }
        }
    }
    false
}

/// Parse a CFF Top DICT to extract encoding and charset offsets.
fn parse_top_dict(dict_data: &[u8]) -> (i32, i32) {
    let mut encoding_offset: i32 = 0; // Default: StandardEncoding ~keep
    let mut charset_offset: i32 = 0; // Default: ISOAdobe charset ~keep

    let mut pos = 0;
    let mut operand_stack: Vec<i32> = Vec::new();

    while pos < dict_data.len() {
        let b0 = dict_data[pos];
        if b0 <= 21 {
            let op = if b0 == 12 {
                pos += 1;
                if pos >= dict_data.len() {
                    break;
                }
                (12u16 << 8) | dict_data[pos] as u16
            } else {
                b0 as u16
            };

            match op {
                16 => {
                    if let Some(&val) = operand_stack.last() {
                        encoding_offset = val;
                    }
                }
                15 => {
                    if let Some(&val) = operand_stack.last() {
                        charset_offset = val;
                    }
                }
                _ => {}
            }

            operand_stack.clear();
            pos += 1;
        } else if let Some((val, consumed)) = parse_dict_operand(dict_data, pos) {
            operand_stack.push(val);
            pos += consumed;
        } else {
            pos += 1;
        }
    }

    (encoding_offset, charset_offset)
}

/// Parse the CFF Top DICT and surface (CharStrings, Encoding, charset)
/// offsets. CharStrings (op 17) points at the CharStrings INDEX whose count
/// field is the real `nGlyphs` for the font — needed to parse the full
/// Charset for subsets enumerating >256 glyphs.
///
/// Returns `(charstrings_offset, encoding_offset, charset_offset)`.
fn parse_top_dict_with_charstrings(dict_data: &[u8]) -> (i32, i32, i32) {
    let mut charstrings_offset: i32 = 0;
    let mut encoding_offset: i32 = 0;
    let mut charset_offset: i32 = 0;

    let mut pos = 0;
    let mut operand_stack: Vec<i32> = Vec::new();

    while pos < dict_data.len() {
        let b0 = dict_data[pos];
        if b0 <= 21 {
            let op = if b0 == 12 {
                pos += 1;
                if pos >= dict_data.len() {
                    break;
                }
                (12u16 << 8) | dict_data[pos] as u16
            } else {
                b0 as u16
            };

            match op {
                15 => {
                    if let Some(&val) = operand_stack.last() {
                        charset_offset = val;
                    }
                }
                16 => {
                    if let Some(&val) = operand_stack.last() {
                        encoding_offset = val;
                    }
                }
                17 => {
                    if let Some(&val) = operand_stack.last() {
                        charstrings_offset = val;
                    }
                }
                _ => {}
            }

            operand_stack.clear();
            pos += 1;
        } else if let Some((val, consumed)) = parse_dict_operand(dict_data, pos) {
            operand_stack.push(val);
            pos += consumed;
        } else {
            pos += 1;
        }
    }

    (charstrings_offset, encoding_offset, charset_offset)
}

/// Read the 2-byte big-endian `count` field at the start of a CFF INDEX
/// header (CFF spec §5). For the CharStrings INDEX, this count is `nGlyphs`.
///
/// Returns `None` if the header is truncated.
fn read_index_count(data: &[u8], offset: usize) -> Option<u32> {
    if offset + 2 > data.len() {
        return None;
    }
    Some(u16::from_be_bytes([data[offset], data[offset + 1]]) as u32)
}

/// Parse the CFF charset table.
/// Returns GID → SID mapping (GID 0 is always .notdef).
fn parse_charset(data: &[u8], offset: usize, num_glyphs: usize) -> Option<Vec<u16>> {
    if offset >= data.len() {
        return None;
    }

    let mut sids = Vec::with_capacity(num_glyphs);
    sids.push(0); // GID 0 = .notdef (SID 0) ~keep

    let format = data[offset];
    let mut pos = offset + 1;

    match format {
        0 => {
            // Format 0: array of SIDs ~keep
            for _ in 1..num_glyphs {
                if pos + 1 >= data.len() {
                    break;
                }
                let sid = u16::from_be_bytes([data[pos], data[pos + 1]]);
                sids.push(sid);
                pos += 2;
            }
        }
        1 => {
            // Format 1: ranges with 1-byte count ~keep
            while sids.len() < num_glyphs && pos + 2 < data.len() {
                let first_sid = u16::from_be_bytes([data[pos], data[pos + 1]]);
                let n_left = data[pos + 2] as u16;
                pos += 3;
                for i in 0..=n_left {
                    if sids.len() >= num_glyphs {
                        break;
                    }
                    sids.push(first_sid.saturating_add(i));
                }
            }
        }
        2 => {
            // Format 2: ranges with 2-byte count ~keep
            while sids.len() < num_glyphs && pos + 3 < data.len() {
                let first_sid = u16::from_be_bytes([data[pos], data[pos + 1]]);
                let n_left = u16::from_be_bytes([data[pos + 2], data[pos + 3]]);
                pos += 4;
                for i in 0..=n_left {
                    if sids.len() >= num_glyphs {
                        break;
                    }
                    sids.push(first_sid.saturating_add(i));
                }
            }
        }
        _ => return None,
    }

    Some(sids)
}

/// Parse the CFF encoding table.
/// Returns character code → GID mapping.
fn parse_encoding_table(data: &[u8], offset: usize) -> Option<HashMap<u8, u16>> {
    let (mut code_to_gid, supplement) = parse_encoding_and_supplement(data, offset)?;
    // For supplements, we use SID directly as a pseudo-GID
    // The caller will need to handle this via the charset ~keep
    code_to_gid.extend(supplement);
    Some(code_to_gid)
}

/// The two parts of a CFF encoding table: code → GID, and code → SID for the further codes of a
/// glyph that the supplement lists.
fn parse_encoding_and_supplement(data: &[u8], offset: usize) -> Option<(HashMap<u8, u16>, HashMap<u8, u16>)> {
    if offset >= data.len() {
        return None;
    }

    let mut code_to_gid = HashMap::new();
    let mut supplement = HashMap::new();
    let format = data[offset] & 0x7F; // Bit 7 is supplement flag ~keep
    let has_supplement = (data[offset] & 0x80) != 0;
    let mut pos = offset + 1;

    match format {
        0 => {
            // Format 0: array of codes ~keep
            if pos >= data.len() {
                return None;
            }
            let n_codes = data[pos] as usize;
            pos += 1;
            for gid in 1..=n_codes {
                if pos >= data.len() {
                    break;
                }
                let code = data[pos];
                code_to_gid.insert(code, gid as u16);
                pos += 1;
            }
        }
        1 => {
            // Format 1: ranges ~keep
            if pos >= data.len() {
                return None;
            }
            let n_ranges = data[pos] as usize;
            pos += 1;
            let mut gid: u16 = 1;
            for _ in 0..n_ranges {
                if pos + 1 >= data.len() {
                    break;
                }
                let first = data[pos];
                let n_left = data[pos + 1] as u16;
                pos += 2;
                for i in 0..=n_left {
                    let code = first.wrapping_add(i as u8);
                    code_to_gid.insert(code, gid);
                    gid += 1;
                }
            }
        }
        _ => return None,
    }

    if has_supplement && pos < data.len() {
        let n_sups = data[pos] as usize;
        pos += 1;
        for _ in 0..n_sups {
            if pos + 2 >= data.len() {
                break;
            }
            let code = data[pos];
            let sid = u16::from_be_bytes([data[pos + 1], data[pos + 2]]);
            pos += 3;
            supplement.insert(code, sid);
        }
    }

    Some((code_to_gid, supplement))
}

/// Resolve a glyph name from a SID, using predefined strings and the
/// String INDEX from the CFF font.
fn resolve_glyph_name<'a>(sid: u16, string_index: &'a [&'a [u8]]) -> Option<String> {
    if sid <= 390 {
        sid_to_name(sid).map(|s| s.to_string())
    } else {
        let idx = (sid - 391) as usize;
        if idx < string_index.len() {
            std::str::from_utf8(string_index[idx]).ok().map(|s| s.to_string())
        } else {
            None
        }
    }
}

/// Extract the CFF table from an OpenType (sfnt) wrapper.
/// Returns the CFF data slice if found, or None if the data isn't an sfnt container.
fn extract_cff_from_opentype(data: &[u8]) -> Option<&[u8]> {
    if data.len() < 12 {
        return None;
    }
    let magic = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
    // Check for OpenType "OTTO" or TrueType 0x00010000 ~keep
    if magic != 0x4F54544F && magic != 0x00010000 {
        return None;
    }
    let num_tables = u16::from_be_bytes([data[4], data[5]]) as usize;
    // Table directory starts at offset 12 ~keep
    let mut pos = 12;
    for _ in 0..num_tables {
        if pos + 16 > data.len() {
            return None;
        }
        let tag = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
        let offset = u32::from_be_bytes([data[pos + 8], data[pos + 9], data[pos + 10], data[pos + 11]]) as usize;
        let length = u32::from_be_bytes([data[pos + 12], data[pos + 13], data[pos + 14], data[pos + 15]]) as usize;
        // CFF tag = 0x43464620 ("CFF ") ~keep
        if tag == 0x43464620 && offset + length <= data.len() {
            return Some(&data[offset..offset + length]);
        }
        pos += 16;
    }
    None
}

/// Resolve the raw CFF byte range from `font_data`, unwrapping an OpenType
/// container if the input isn't already a bare CFF table (`font_data[0] ==
/// 1`). Split out of `parse_cff_encoding` purely to keep that function
/// within the repository's line-length guideline; behavior is unchanged. ~keep
fn resolve_cff_data(font_data: &[u8]) -> Option<&[u8]> {
    if font_data[0] == 1 {
        return Some(font_data);
    }
    if let Some(cff) = extract_cff_from_opentype(font_data) {
        tracing::debug!(
            "Extracted CFF table ({} bytes) from OpenType wrapper ({} bytes)",
            cff.len(),
            font_data.len()
        );
        Some(cff)
    } else {
        crate::diagnostics::recovery_tally::record(|counts| {
            counts.charge(&crate::diagnostics::recovery_tally::RecoverySnapshot {
                unsupported_cff_versions: 1,
                ..Default::default()
            });
        });
        tracing::trace!("CFF version {} not supported (expected 1)", font_data[0]);
        None
    }
}

/// Build a GID-indexed fallback encoding map for a CFF using
/// StandardEncoding with a custom charset (subset fonts where character
/// codes equal GIDs rather than standard encoding positions). Returns
/// `None` when no charset SID resolves to a mapped Unicode character. Split
/// out of `parse_cff_encoding` purely to keep that function within the
/// repository's line-length guideline; behavior is unchanged. ~keep
fn cff_standard_encoding_charset_fallback(
    cff_data: &[u8],
    charset_offset: i32,
    string_index: &[&[u8]],
) -> Option<HashMap<u8, char>> {
    let num_glyphs = 256usize;
    let charset_sids = parse_charset(cff_data, charset_offset as usize, num_glyphs)?;

    let mut encoding_map = HashMap::new();
    for (gid, &sid) in charset_sids.iter().enumerate() {
        if gid == 0 || gid > 255 {
            continue;
        }
        if let Some(glyph_name) = resolve_glyph_name(sid, string_index)
            && let Some(unicode_char) = super::font_dict::glyph_name_to_unicode(&glyph_name)
        {
            encoding_map.insert(gid as u8, unicode_char);
        }
    }
    if encoding_map.is_empty() {
        None
    } else {
        Some(encoding_map)
    }
}

/// Build the byte→Unicode encoding map from a CFF's own Encoding + Charset
/// tables (the non-predefined-encoding path). Split out of
/// `parse_cff_encoding` purely to keep that function within the
/// repository's line-length guideline; behavior is unchanged. ~keep
fn build_cff_encoding_map(
    cff_data: &[u8],
    encoding_offset: i32,
    charset_offset: i32,
    string_index: &[&[u8]],
) -> Option<HashMap<u8, char>> {
    let code_to_gid = parse_encoding_table(cff_data, encoding_offset as usize)?;

    let max_gid = code_to_gid.values().max().copied().unwrap_or(0) as usize;
    let num_glyphs = max_gid + 10;

    let charset_sids = if charset_offset == 0 {
        (0..num_glyphs as u16).collect()
    } else if charset_offset == 1 || charset_offset == 2 {
        tracing::debug!("CFF uses predefined charset {}", charset_offset);
        return None;
    } else {
        parse_charset(cff_data, charset_offset as usize, num_glyphs)?
    };

    let mut encoding_map = HashMap::new();

    for (&code, &gid) in &code_to_gid {
        let sid = if (gid as usize) < charset_sids.len() {
            charset_sids[gid as usize]
        } else {
            continue;
        };

        if let Some(glyph_name) = resolve_glyph_name(sid, string_index)
            && let Some(unicode_char) = super::font_dict::glyph_name_to_unicode(&glyph_name)
        {
            encoding_map.insert(code, unicode_char);
        }
    }

    if encoding_map.is_empty() {
        None
    } else {
        tracing::debug!(
            "CFF built-in encoding parsed: {} character mappings",
            encoding_map.len()
        );
        Some(encoding_map)
    }
}

/// Extract the built-in encoding from a CFF font program.
///
/// Returns a HashMap mapping character codes (u8) to Unicode characters.
/// This implements the CFF encoding → charset → glyph name → Unicode pipeline.
/// Also handles OpenType-wrapped CFF data (FontFile3 with sfnt container).
pub fn parse_cff_encoding(font_data: &[u8]) -> Option<HashMap<u8, char>> {
    if font_data.len() < 4 {
        return None;
    }

    let cff_data = resolve_cff_data(font_data)?;

    if cff_data.len() < 4 || cff_data[0] != 1 {
        return None;
    }
    let hdr_size = cff_data[2] as usize;

    let (_, after_name) = parse_index(cff_data, hdr_size)?;

    let (top_dicts, after_top_dict) = parse_index(cff_data, after_name)?;
    if top_dicts.is_empty() {
        return None;
    }

    let (string_index, _after_string) = parse_index(cff_data, after_top_dict)?;

    let (encoding_offset, charset_offset) = parse_top_dict(top_dicts[0]);

    if encoding_offset == 1 {
        // ExpertEncoding — rarely used for text ~keep
        tracing::debug!("CFF uses ExpertEncoding (predefined)");
        return None;
    }

    if encoding_offset == 0 {
        // StandardEncoding — for fonts with custom charsets, build a GID-based
        // fallback map. This handles subset fonts where character codes equal
        // GIDs rather than standard encoding positions. ~keep
        if charset_offset > 2 {
            tracing::debug!("CFF StandardEncoding + custom charset; building charset-based map");
            if let Some(encoding_map) = cff_standard_encoding_charset_fallback(cff_data, charset_offset, &string_index)
            {
                tracing::debug!("CFF charset-based fallback: {} character mappings", encoding_map.len());
                return Some(encoding_map);
            }
        }
        tracing::debug!("CFF uses StandardEncoding (predefined)");
        return None;
    }

    build_cff_encoding_map(cff_data, encoding_offset, charset_offset, &string_index)
}

/// The names of the glyphs that the encoding of a CFF font program gives the codes. A code without a
/// glyph is left out. An assigned glyph with an unresolved name is represented by `.notdef`.
/// `None` when the program has no such names, like a CID-keyed one.
///
/// A program with the predefined StandardEncoding gives a code the glyph of that name, if its charset
/// has it. [`parse_cff_encoding`] takes the codes of such a program for glyph IDs.
pub(crate) fn parse_cff_encoding_names(font_data: &[u8]) -> Option<HashMap<u8, String>> {
    let cff_data = extract_cff_from_opentype(font_data).unwrap_or(font_data);
    if cff_data.len() < 4 || cff_data[0] != 1 {
        return None;
    }
    let (_, after_name) = parse_index(cff_data, cff_data[2] as usize)?;
    let (top_dicts, after_top_dict) = parse_index(cff_data, after_name)?;
    let (string_index, _) = parse_index(cff_data, after_top_dict)?;
    let dict = top_dicts.first()?;
    let (charstrings_offset, encoding_offset, charset_offset) = parse_top_dict_with_charstrings(dict);
    if top_dict_has_ros(dict) || charstrings_offset <= 0 {
        return None;
    }

    // The offsets 0 to 2 name predefined charsets. In the first one a glyph ID is the string ID. ~keep
    let num_glyphs = read_index_count(cff_data, charstrings_offset as usize)? as u16;
    let sids: Vec<u16> = match charset_offset {
        0 => (0..num_glyphs).collect(),
        1 | 2 => return None,
        offset => parse_charset(cff_data, offset as usize, usize::from(num_glyphs))?,
    };
    let glyph_name = |sid: u16| resolve_glyph_name(sid, &string_index);

    match encoding_offset {
        0 => {
            let names: HashSet<String> = sids.iter().skip(1).filter_map(|&sid| glyph_name(sid)).collect();
            Some(
                (0..=255)
                    .filter_map(|code| Some((code, names.get(standard_encoding_byte_to_name(code)?)?.clone())))
                    .collect(),
            )
        }
        // ExpertEncoding, which `parse_cff_encoding` leaves out as well. ~keep
        1 => None,
        offset => {
            let (code_to_gid, supplement) = parse_encoding_and_supplement(cff_data, offset as usize)?;
            let encoded = code_to_gid
                .into_iter()
                .filter_map(|(code, gid)| Some((code, *sids.get(usize::from(gid))?)));
            Some(
                encoded
                    .chain(supplement)
                    .map(|(code, sid)| (code, glyph_name(sid).unwrap_or_else(|| ".notdef".to_string())))
                    .collect(),
            )
        }
    }
}

/// Parse a CFF font program and return a byte_code → glyph_id mapping.
/// This allows rendering CFF subset fonts by mapping PDF character codes
/// directly to glyph indices without needing a Unicode cmap.
pub fn parse_cff_gid_mapping(font_data: &[u8]) -> Option<HashMap<u8, u16>> {
    if font_data.len() < 4 {
        return None;
    }

    let cff_data = if font_data[0] != 1 {
        extract_cff_from_opentype(font_data)?
    } else {
        font_data
    };

    if cff_data.len() < 4 || cff_data[0] != 1 {
        return None;
    }
    let hdr_size = cff_data[2] as usize;

    let (_, after_name) = parse_index(cff_data, hdr_size)?;
    let (top_dicts, after_top_dict) = parse_index(cff_data, after_name)?;
    if top_dicts.is_empty() {
        return None;
    }

    let (_string_index, _after_string) = parse_index(cff_data, after_top_dict)?;
    let (encoding_offset, charset_offset) = parse_top_dict(top_dicts[0]);

    if encoding_offset == 0 && charset_offset > 2 {
        // StandardEncoding + custom charset:
        // byte_code → SID (via CFF Standard Encoding) → GID (via charset) ~keep
        let num_glyphs = 256usize;
        if let Some(charset_sids) = parse_charset(cff_data, charset_offset as usize, num_glyphs) {
            let mut sid_to_gid: HashMap<u16, u16> = HashMap::new();
            for (gid, &sid) in charset_sids.iter().enumerate() {
                if gid > 0 {
                    sid_to_gid.entry(sid).or_insert(gid as u16);
                }
            }
            let mut map = HashMap::new();
            for byte_code in 0u16..256 {
                let glyph_name = super::font_dict::FontInfo::gid_to_standard_glyph_name(byte_code);
                if let Some(name) = glyph_name
                    && let Some(sid) = glyph_name_to_sid(name)
                    && let Some(&gid) = sid_to_gid.get(&sid)
                {
                    map.insert(byte_code as u8, gid);
                }
            }
            if !map.is_empty() {
                tracing::debug!("CFF StandardEncoding→charset GID mapping: {} entries", map.len());
                return Some(map);
            }
        }
        return None;
    }

    if encoding_offset <= 1 {
        return None;
    }

    parse_encoding_table(cff_data, encoding_offset as usize)
}

/// Build the byte → GID map for a simple CFF font using the PDF font
/// dictionary's `/Encoding` as the byte → glyph-name source and the CFF
/// Charset as the glyph-name → GID resolver, per ISO 32000-1 §9.6.6.
///
/// This is the correct resolution model for simple Type 1 / TrueType / CFF
/// fonts. The CFF font program's *own* Encoding table is only authoritative
/// when there is no PDF-level encoding to consult (an Identity case).
///
/// In practice the bug this fixes is prepress-tool-authored subset CFFs
/// whose internal Encoding lists only `0x20 → space` and `0x41 → A` while
/// the Charset enumerates the full subset (e.g. `A B C D E F G I K M N O R
/// S U V X g`). The previous resolution consulted the CFF Encoding directly
/// and silently dropped every non-A content byte to `.notdef`, producing
/// bare-A glyphs on every separation plate.
///
/// Returns `None` when the result is empty so callers can fall through to
/// the legacy [`parse_cff_gid_mapping`] for fonts where the PDF-level
/// encoding genuinely cannot resolve any byte (e.g. `Encoding::Identity`
/// on a CIDFont — though those normally short-circuit before reaching
/// this path).
pub fn parse_cff_gid_mapping_with_pdf_encoding(
    font_data: &[u8],
    pdf_encoding: &crate::fonts::font_dict::Encoding,
    differences: &HashMap<u8, String>,
) -> Option<HashMap<u8, u16>> {
    use crate::fonts::font_dict::Encoding;

    if matches!(pdf_encoding, Encoding::Identity) {
        // Caller has no byte→name mapping to supply — fall through to the
        // CFF Encoding-driven legacy path. ~keep
        return parse_cff_gid_mapping(font_data);
    }

    if font_data.len() < 4 {
        return None;
    }
    let cff_data = if font_data[0] != 1 {
        extract_cff_from_opentype(font_data)?
    } else {
        font_data
    };
    if cff_data.len() < 4 || cff_data[0] != 1 {
        return None;
    }
    let hdr_size = cff_data[2] as usize;

    let (_, after_name) = parse_index(cff_data, hdr_size)?;
    let (top_dicts, after_top_dict) = parse_index(cff_data, after_name)?;
    if top_dicts.is_empty() {
        return None;
    }
    let (string_index, _after_string) = parse_index(cff_data, after_top_dict)?;
    let (charstrings_offset, _encoding_offset, charset_offset) = parse_top_dict_with_charstrings(top_dicts[0]);

    // §9.6.6 path: build name→GID from the Charset (which always enumerates
    // every subset glyph), then key bytes through the PDF /Encoding +
    // /Differences.
    //
    // nGlyphs comes from the CharStrings INDEX header (CFF spec §9). Simple
    // fonts only address ≤256 codes via /Encoding, but a subset's GID space
    // can exceed 256 — a /Differences entry pointing at a glyph whose CFF
    // Charset GID is >256 must still resolve. Falls back to 256 if the
    // CharStrings offset is missing or the INDEX header is truncated. ~keep
    let num_glyphs = if charstrings_offset > 0 {
        read_index_count(cff_data, charstrings_offset as usize)
            .map(|n| n as usize)
            .unwrap_or(256)
    } else {
        256
    };

    let charset_sids = if charset_offset > 2 {
        parse_charset(cff_data, charset_offset as usize, num_glyphs)?
    } else {
        // charset_offset 0 or 1 = ISOAdobe / Expert / ExpertSubset
        // predefined charsets. The CFF Standard Encoding + charset path in
        // `parse_cff_gid_mapping` handles these; defer. ~keep
        return parse_cff_gid_mapping(font_data);
    };

    let resolved = resolve_bytes_via_pdf_encoding(&charset_sids, &string_index, pdf_encoding, differences);

    if resolved.is_empty() {
        // PDF /Encoding yielded zero hits against the Charset. Fall back to
        // the CFF Encoding-driven path so we never make a working font worse. ~keep
        parse_cff_gid_mapping(font_data)
    } else {
        Some(resolved)
    }
}

/// Pure-input helper: given a parsed CFF Charset + String INDEX, build the
/// byte → GID map driven by the PDF font dictionary's `/Encoding` and
/// `/Differences`. Split out of [`parse_cff_gid_mapping_with_pdf_encoding`]
/// so the name-resolution logic can be tested without constructing a
/// custom CFF binary.
fn resolve_bytes_via_pdf_encoding(
    charset_sids: &[u16],
    string_index: &[&[u8]],
    pdf_encoding: &crate::fonts::font_dict::Encoding,
    differences: &HashMap<u8, String>,
) -> HashMap<u8, u16> {
    // Glyph name → GID (lowest GID wins on duplicate names — first occurrence
    // in the Charset reflects the subsetter's primary mapping). ~keep
    let mut name_to_gid: HashMap<String, u16> = HashMap::new();
    for (gid, &sid) in charset_sids.iter().enumerate() {
        if gid == 0 {
            continue; // .notdef is implicit and not addressable by name ~keep
        }
        if let Some(name) = resolve_glyph_name(sid, string_index) {
            name_to_gid.entry(name).or_insert(gid as u16);
        }
    }

    let mut out: HashMap<u8, u16> = HashMap::new();
    for byte_code in 0u16..256 {
        let byte = byte_code as u8;

        // §9.6.6: /Differences entries override the base predefined encoding. ~keep
        if let Some(diff_name) = differences.get(&byte)
            && let Some(&gid) = name_to_gid.get(diff_name)
        {
            out.insert(byte, gid);
            continue;
        }

        if let Some(name) = base_encoding_glyph_name(pdf_encoding, byte)
            && let Some(&gid) = name_to_gid.get(name)
        {
            out.insert(byte, gid);
        }
    }
    out
}

/// WinAnsiEncoding's glyph name for `byte`. The table behind `gid_to_standard_glyph_name` follows
/// StandardEncoding's quotes (`quoteright`, `quoteleft`) where WinAnsi has `quotesingle` and `grave`.
fn win_ansi_byte_to_name(byte: u8) -> Option<&'static str> {
    match byte {
        0x27 => Some("quotesingle"),
        0x60 => Some("grave"),
        _ => crate::fonts::font_dict::FontInfo::gid_to_standard_glyph_name(u16::from(byte)),
    }
}

/// The glyph name that the base encoding of a simple font's PDF `/Encoding`
/// gives `byte`, before any `/Differences` (ISO 32000-1 9.6.6).
pub(crate) fn base_encoding_glyph_name(
    pdf_encoding: &crate::fonts::font_dict::Encoding,
    byte: u8,
) -> Option<&'static str> {
    use crate::fonts::font_dict::{Encoding, FontInfo};

    match pdf_encoding {
        Encoding::Standard(name) => match name.as_str() {
            "MacRomanEncoding" => mac_roman_byte_to_name(byte),
            "StandardEncoding" => standard_encoding_byte_to_name(byte),
            // WinAnsiEncoding, MacExpertEncoding, PDFDocEncoding, and any
            // unrecognised string fall through to WinAnsi. Mac Expert is
            // a non-text variant; PDF Doc Encoding overlaps WinAnsi. ~keep
            _ => win_ansi_byte_to_name(byte),
        },
        Encoding::Custom(_) => FontInfo::gid_to_standard_glyph_name(byte as u16),
        Encoding::Identity => None, // no byte -> name source; callers handle it first ~keep
    }
}

#[cfg(test)]
mod tests;
