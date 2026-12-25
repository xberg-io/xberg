//! Font dictionary parsing.
//!
//! This module handles parsing of PDF font dictionaries and encoding information.
//! Fonts in PDF can have various encodings, and the ToUnicode CMap provides the
//! most accurate character-to-Unicode mapping.

use super::adobe_glyph_list::ADOBE_GLYPH_LIST;
use crate::document::PdfDocument;
use crate::error::{Error, Result};
use crate::fonts::TrueTypeCMap;
use crate::fonts::cmap::LazyCMap;
use crate::layout::text_block::FontWeight;
use crate::object::Object;
use skrifa::instance::{LocationRef, Size};
use skrifa::metrics::{GlyphMetrics, Metrics};
use skrifa::{FontRef, GlyphId, MetadataProvider};
use std::collections::HashMap;
use std::sync::Arc;

/// The `base_font` of a font dictionary that has no `/BaseFont` entry.
pub(crate) const UNNAMED_BASE_FONT: &str = "Unknown";

/// Expanded `cfirst clast` entries a single font's /W or /W2 may spend. ~keep
const MAX_CID_RANGE_INSERTS: usize = 1_000_000;

/// The advance of every spacing accent in the Helvetica and Times standard-14 faces, in
/// thousandths of an em (Adobe Core-14 AFMs).
const SPACING_ACCENT_WIDTH: f32 = 333.0;

// Entries this thread expanded from /W and /W2 `cfirst clast` ranges, so a test can bound the expansion without
// timing it. ~keep
#[cfg(test)]
thread_local! {
    static CID_RANGE_INSERTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn record_missing_tounicode_warning(doc: &PdfDocument, base_font: &str) {
    use crate::diagnostics::warnings::{Warning, WarningCategory};

    doc.push_structured_warning(Warning {
        category: WarningCategory::ToUnicodeMissing,
        page: None,
        message: format!("Type0 font '{base_font}' has no ToUnicode entry!"),
        spec_section: Some("9.10.2"),
    });
}

#[path = "unmapped_minus.rs"]
mod unmapped_minus;
#[cfg(test)]
#[path = "unmapped_minus_tests.rs"]
mod unmapped_minus_tests;

/// Name-derived Standard-14 classification of a font, resolved once and
/// memoized (see [`FontInfo::std14_memo`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Std14Flags {
    /// Font is one of the Times family.
    pub is_times: bool,
    /// Font is one of the Courier (monospace) family.
    pub is_courier: bool,
    /// Font name carries a Bold marker.
    pub is_bold: bool,
    /// Font name carries a BoldItalic marker.
    pub is_bold_italic: bool,
    /// Font is one of the Helvetica family.
    pub is_helvetica: bool,
    /// Font name carries an Italic marker.
    pub is_italic: bool,
}

/// Font information extracted from a PDF font dictionary.
#[derive(Debug, Clone)]
pub struct FontInfo {
    /// Base font name (e.g., "Times-Roman", "Helvetica-Bold")
    pub base_font: String,
    /// Font subtype (e.g., "Type1", "TrueType", "Type0")
    pub subtype: String,
    /// Encoding information
    pub encoding: Encoding,
    /// Whether `/Encoding` names a base encoding: it is a name, or a dictionary with
    /// `/BaseEncoding`. Without one a simple font's base encoding is its embedded program's
    /// built-in encoding (ISO 32000-1 9.6.6.1), even where `encoding` guesses StandardEncoding.
    pub has_explicit_base_encoding: bool,
    /// ToUnicode CMap (character code to Unicode mapping)
    /// Lazily parsed on first character lookup for improved performance
    pub to_unicode: Option<LazyCMap>,
    /// Font weight from FontDescriptor (400 = normal, 700 = bold)
    pub font_weight: Option<i32>,
    /// Font descriptor flags (bit field)
    /// Bit 1: FixedPitch, Bit 2: Serif, Bit 3: Symbolic, Bit 4: Script,
    /// Bit 6: Nonsymbolic, Bit 7: Italic
    /// PDF Spec: ISO 32000-1:2008, Table 5.20
    pub flags: Option<i32>,
    /// Stem thickness (vertical) from FontDescriptor (used for weight inference)
    /// PDF Spec: ISO 32000-1:2008, Section 9.6.2
    /// Typical values: <80 = light, 80-110 = normal/medium, >110 = bold
    pub stem_v: Option<f32>,
    /// Ascent above the baseline (fraction of em, from FontDescriptor /Ascent).
    /// Converted from PDF's 1/1000-em units to a fraction of em (raw value ÷ 1000).
    /// Defaults to 0.95 when the font descriptor is absent (matching Poppler's fallback).
    pub ascent: f32,
    /// Descent below the baseline (fraction of em, from FontDescriptor /Descent).
    /// Converted from PDF's 1/1000-em units to a fraction of em; always ≤ 0.
    /// Defaults to -0.35 when the font descriptor is absent (matching Poppler's fallback).
    pub descent: f32,
    /// Embedded TrueType font data (from FontFile2 stream)
    /// Shared via Arc to avoid expensive cloning
    pub embedded_font_data: Option<Arc<Vec<u8>>>,
    /// Lazily-extracted TrueType cmap table (GID to Unicode mappings).
    /// Used as fallback when ToUnicode CMap is missing.
    /// Initialized on first access via `truetype_cmap()` accessor to avoid
    /// the 10-25ms per-font extraction cost when ToUnicode resolves all chars.
    pub truetype_cmap: std::sync::OnceLock<Option<TrueTypeCMap>>,
    /// Lazily-extracted embedded TrueType/CFF `post`-table glyph names,
    /// indexed by GID. `None` element = no name for that GID (post format 3,
    /// or the glyph name table is absent). Used by §9.10.2 Priority 3c
    /// fallback in `decode_char_to_unicode`: when `truetype_cmap.get_unicode`
    /// misses, we try this glyph name via `glyph_name_to_unicode` (AGL +
    /// `uniXXXX`/`uXXXXX` synth) before falling through to the hardcoded
    /// `gid_to_standard_glyph_name` ASCII map and CID-as-Unicode last
    /// resort. Resolves `•` → `❍` substitution and `fi`/`fl` ligature
    /// corruption on Identity-H subset fonts without `CIDToGIDMap`.
    ///
    pub embedded_glyph_names: std::sync::OnceLock<Option<Vec<Option<String>>>>,
    /// Whether this font has an embedded TrueType font (FontFile2).
    /// Controls whether lazy truetype_cmap extraction is attempted.
    pub is_truetype_font: bool,
    /// CID to GID mapping (Type0 fonts only, Phase 3)
    /// Converts Character IDs in the PDF to Glyph IDs in the embedded font
    /// Used to look up Unicode values via the TrueType cmap table
    /// Phase 3: Enables CFF/OpenType support via CIDToGIDMap parsing
    pub cid_to_gid_map: Option<CIDToGIDMap>,
    /// CIDFont character collection info (Type0 fonts only)
    /// Identifies the character set (e.g., Adobe-Japan1, Adobe-GB1)
    pub cid_system_info: Option<CIDSystemInfo>,
    /// CIDFont subtype ("CIDFontType0" for CFF, "CIDFontType2" for TrueType)
    pub cid_font_type: Option<String>,
    /// Charcode → CID mapping parsed from an embedded `/Encoding` CMap
    /// stream (GH #1631), when that stream contains real `begincidrange` /
    /// `begincidchar` data. `None` for every other case: `/Encoding` is a
    /// name (Identity-H/V or a predefined CMap name), the stream had no
    /// recognisable CID data (e.g. bare `usecmap`), or the font is not
    /// Type0. See [`FontInfo::code_to_cid`] for the full resolution order.
    ///
    /// `pub` (matching every other `FontInfo` field) but the value type
    /// ([`super::cid_cmap::CidCMap`]) is `#[doc(hidden)]` and has no public
    /// constructor — external code can read/hold/clone this field or set
    /// it to `None`, but cannot construct a non-`None` value itself. Not
    /// part of this crate's public API or semver contract.
    #[doc(hidden)]
    pub embedded_cid_map: Option<Arc<super::cid_cmap::CidCMap>>,
    /// `FontMatrix[a]` element — scales glyph-space widths to text-space units.
    /// Standard Type1/TrueType: 0.001 (widths in 1/1000 em).
    /// Type3 with `FontMatrix [1 0 0 1 0 0]`: 1.0 (widths already in text-space units).
    /// `advance_in_text_space = width × font_matrix_a × font_size`
    pub font_matrix_a: f32,
    /// Character widths in 1000ths of em (PDF units)
    /// For simple fonts (Type1, TrueType): array indexed by (char_code - first_char)
    /// PDF Spec: ISO 32000-1:2008, Section 9.7.4
    pub widths: Option<Vec<f32>>,
    /// First character code covered by widths array
    /// Used to map character codes to width array indices
    pub first_char: Option<u32>,
    /// Last character code covered by widths array
    pub last_char: Option<u32>,
    /// Default width for characters not in widths array (in 1000ths of em)
    /// Typical values: 500-600 for proportional fonts, 600 for monospace
    pub default_width: f32,
    /// CID to width mapping for Type0 (CIDFont) fonts
    /// Per PDF Spec ISO 32000-1:2008, Section 9.7.4.3
    /// Widths in 1000ths of em. Uses HashMap for sparse CID distributions.
    pub cid_widths: Option<HashMap<u16, f32>>,
    /// Default width for CIDs not in cid_widths (Type0 fonts only)
    /// Per PDF Spec: default is 1000 if /DW not specified
    pub cid_default_width: f32,
    /// Whether /DW was explicitly present in the CIDFont dictionary.
    /// Used by has_explicit_widths() and get_glyph_width() to distinguish
    /// a spec-default 1000 from an authored 1000 (F14/F15 fix).
    pub has_explicit_dw: bool,
    /// Multi-character encoding map for compound glyph names (e.g. f_f → "ff")
    /// Stores mappings from character code to multi-char strings
    pub multi_char_map: HashMap<u8, String>,
    /// CFF byte_code → glyph_id mapping for embedded CFF subset fonts.
    /// Allows direct glyph rendering without Unicode cmap.
    pub cff_gid_map: Option<HashMap<u8, u16>>,
    /// CID -> GID mapping read from a CID-keyed CFF's charset. When the Top
    /// DICT uses CIDFont operators the charset, not the CID value, names the
    /// glyph (ISO 32000-1:2008 §9.7.4.2). `None` means the font is not
    /// CID-keyed and the CID is the GID.
    pub cff_cid_to_gid: Option<HashMap<u16, u16>>,
    /// Pre-computed byte→char lookup for simple (non-Type0) fonts.
    /// Index by byte value (0-255). '\0' means "use full char_to_unicode fallback".
    /// Built lazily on first text decode. Avoids per-byte HashMap lookups.
    pub byte_to_char_table: std::sync::OnceLock<[char; 256]>,
    /// Per-font memo of `char_to_unicode`, holding at most [`MAX_UNICODE_MEMO_ENTRIES`] codes. Type0/CID fonts have no
    /// `byte_to_char_table`, so without this each glyph re-runs the decode
    /// cascade. `Arc<RwLock<…>>` keeps `FontInfo: Clone` (clones share the memo) and lets
    /// threads decoding through one shared font read it together.
    pub type0_unicode_memo: std::sync::Arc<std::sync::RwLock<std::collections::HashMap<u32, Option<String>>>>,
    /// Pre-computed byte→width lookup for simple (non-Type0) fonts.
    /// Index by byte value (0-255). Built lazily on first advance_position call.
    /// Eliminates per-byte bounds check and subtraction in get_glyph_width.
    pub byte_to_width_table: std::sync::OnceLock<[f32; 256]>,
    /// Memo of [`FontInfo::get_font_weight`]. The name-based fallback lowercases
    /// `base_font` and runs a dozen substring searches; text extraction asks for
    /// the weight once per glyph, where the answer is loop-invariant.
    pub weight_memo: std::sync::OnceLock<FontWeight>,
    /// Memo of [`FontInfo::is_italic`] — same per-glyph hot path as `weight_memo`.
    pub italic_memo: std::sync::OnceLock<bool>,
    /// Memo of the Standard-14 name classification. `get_standard_font_width`
    /// is called per glyph and otherwise re-strips the subset prefix and
    /// re-scans a 15-name table every time.
    pub std14_memo: std::sync::OnceLock<Option<Std14Flags>>,
    /// Raw `/Differences` glyph names retained by character code (simple fonts).
    /// Populated alongside the `Encoding::Custom` map during `parse_encoding`,
    /// but unlike the Custom map (which stores the *resolved* char) this keeps the
    /// authoritative glyph *name* the writer assigned via the encoding dictionary's
    /// `/Differences` array (ISO 32000-1 §9.6.6.1, Table 114). Used by
    /// `glyph_name_for_code` to recover punctuation (`period`/`comma`/`hyphen`/
    /// `minus`) when an upstream decode yields a non-sensible symbol — see the
    /// glyph-name-gated interceptions in `char_to_unicode`.
    pub diff_glyph_names: HashMap<u8, String>,
    /// Writing mode resolved from this font's encoding and (when available)
    /// from the embedded CMap stream's `/WMode` directive.
    ///
    /// - `0` (default): horizontal writing — glyph advance along x-axis.
    /// - `1`: vertical writing (tategaki) — glyph advance along y-axis with
    ///   per-CID vertical-origin offset applied per glyph.
    ///
    /// Resolution rules (highest precedence first):
    /// 1. The embedded CMap stream's `/WMode` directive when one is parsed
    ///    (via `LazyCMap::wmode()` on the encoding's CMap).
    /// 2. Predefined PDF CMap name ending in `-V` (Identity-V, UniJIS-UTF16-V,
    ///    UniGB-UTF16-V, UniCNS-UTF16-V, UniKS-UTF16-V) or the bare legacy
    ///    `V`. The original encoding name is retained even when the
    ///    `Encoding` enum collapses `Identity-H`/`Identity-V` into
    ///    `Encoding::Identity`.
    /// 3. Otherwise `0`.
    pub wmode: u8,
    /// Per-CID vertical-writing metrics parsed from the CIDFont's `/W2`
    /// array (ISO 32000-1 §9.7.4.3). `None` for horizontal-only fonts so
    /// they pay no allocation/hash-lookup cost.
    pub cid_vertical_metrics: Option<HashMap<u16, VerticalMetrics>>,
    /// Default vertical metrics for CIDs not covered by `cid_vertical_metrics`.
    /// Parsed from `/DW2` (defaults to [`VerticalMetrics::SPEC_DEFAULT`] when
    /// `/DW2` is absent). Held by value because the struct is `Copy`.
    pub cid_default_vertical_metrics: VerticalMetrics,
    /// `Some(collection)` when this is a Type0 CIDFont referencing one of
    /// Adobe's predefined CJK base names (`Ryumin-Light`, `GothicBBB-Medium`,
    /// `STSong-Light`, `MHei-Medium`, `HYSMyeongJo-Medium`, …), has no
    /// embedded font program (no `/FontFile{,2,3}` key on either the Type0
    /// wrapper's or the CIDFont descendant's descriptor), AND uses an
    /// Identity charcode→CID `/Encoding` (Identity-H/V or an
    /// Adobe-collection identity CMap stream). ISO 32000-2 §9.7.5.2 requires
    /// a conforming reader to supply glyphs for these character collections;
    /// the renderer consults this field to route the paint through a bundled
    /// covering font (see [`super::predefined_cidfont`]) and convert each CID
    /// through the appropriate [`super::cid_mappings`] table to a Unicode
    /// code point. The collection follows the descendant's `/CIDSystemInfo`
    /// Ordering when it names a known collection, falling back to the
    /// name-derived collection for Identity/unknown orderings.
    ///
    /// `None` for every other font, including:
    /// - Type0 fonts whose CIDFont declares an embedded program — even when
    ///   that program fails to load/decode, substitution would mask the
    ///   decode defect; the failure is logged instead;
    /// - Type0 fonts with a non-Identity predefined CMap (`90ms-RKSJ-H`,
    ///   `GBK-EUC-H`, …) whose charcodes are raw legacy multi-byte values,
    ///   not CIDs — unsupported until a charcode→CID CMap pass is wired;
    /// - Type0 fonts whose base name is not in the predefined registry (we
    ///   cannot safely guess a substitution);
    /// - Simple Type1 / TrueType fonts.
    pub cjk_substitution: Option<super::predefined_cidfont::CharacterCollection>,
}

/// Font encoding types.
#[derive(Debug, Clone)]
pub enum Encoding {
    /// Standard PDF encoding (WinAnsiEncoding, MacRomanEncoding, etc.)
    Standard(String),
    /// Custom encoding with explicit character mappings
    Custom(HashMap<u8, char>),
    /// Identity encoding (typically used for CID fonts)
    Identity,
}

/// CID to GID mapping for Type 2 CIDFonts (TrueType-based)
/// Per PDF Spec ISO 32000-1:2008, Section 9.7.4.2
///
/// This mapping converts Character IDs (CIDs) in the PDF document to Glyph IDs (GIDs)
/// in the embedded TrueType font, which can then be mapped to Unicode via the cmap table.
#[derive(Debug, Clone)]
pub enum CIDToGIDMap {
    /// Identity mapping: CID == GID (default, most common)
    /// Used when each character ID directly corresponds to a glyph ID
    Identity,

    /// Explicit mapping: CID → GID via uint16 stream
    /// Stream format: GID at bytes [2*CID, 2*CID+1], big-endian
    /// Used for non-standard glyph ID assignments
    Explicit(Vec<u16>),
}

impl CIDToGIDMap {
    /// Convert a Character ID (CID) to a Glyph ID (GID) using this mapping.
    ///
    /// Per PDF Spec ISO 32000-1:2008, Section 9.7.4.2:
    /// - Identity mapping: CID == GID (most common, default)
    /// - Explicit mapping: Use uint16 array lookup
    ///
    /// # Arguments
    ///
    /// * `cid` - The Character ID from the PDF document
    ///
    /// # Returns
    ///
    /// The corresponding Glyph ID in the embedded font
    pub fn get_gid(&self, cid: u16) -> u16 {
        match self {
            CIDToGIDMap::Identity => cid,
            CIDToGIDMap::Explicit(gid_array) => {
                if (cid as usize) < gid_array.len() {
                    gid_array[cid as usize]
                } else {
                    cid
                }
            }
        }
    }
}

/// CIDFont character collection identifier
/// Per PDF Spec ISO 32000-1:2008, Section 9.7.4.2
///
/// Identifies which character encoding the CIDFont uses, such as:
/// - Adobe-Japan1: Japanese text
/// - Adobe-GB1: Simplified Chinese
/// - Adobe-CNS1: Traditional Chinese
/// - Adobe-Korea1: Korean
#[derive(Debug, Clone)]
pub struct CIDSystemInfo {
    /// Registry name (typically "Adobe")
    pub registry: String,

    /// Ordering string (e.g., "Japan1", "GB1", "CNS1", "Korea1")
    pub ordering: String,

    /// Supplement number (version of the character collection)
    pub supplement: i32,
}

/// Per-CID vertical-writing metrics from a CIDFont's `/W2` array.
///
/// Per ISO 32000-1:2008 §9.7.4.3 and the Adobe CMap & CIDFont Files
/// Specification §9.7. In vertical writing mode the glyph advances along the
/// y-axis (not the x-axis) and is shifted from its default horizontal origin
/// to a vertical origin so that the glyph stacks correctly within a column.
///
/// All values are in 1000ths-of-em (glyph-space units), matching the
/// convention used throughout PDF font dictionaries.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VerticalMetrics {
    /// `w1y`: vertical displacement (advance) of the glyph along the y-axis.
    ///
    /// Typically negative (around `-1000` for a full-em CJK glyph) because PDF
    /// user space has y increasing upward, while vertical text advances
    /// downward. The text matrix is translated by `w1y * font_size / 1000`
    /// after the glyph is painted.
    pub w1y: f32,

    /// `v_x`: x-component of the vector from the default (horizontal) origin
    /// to the vertical origin, in 1000ths-of-em.
    ///
    /// Spec default `500` (half-em) places the vertical origin at the glyph's
    /// horizontal center, which is correct for monospaced full-width CJK
    /// glyphs.
    pub v_x: f32,

    /// `v_y`: y-component of the vertical-origin offset, in 1000ths-of-em.
    ///
    /// Spec default `880` places the vertical origin near the top of the em.
    pub v_y: f32,
}

impl VerticalMetrics {
    /// Spec default per ISO 32000-1 §9.7.4.3: vertical origin at
    /// `(500, 880)` and glyph displacement `-1000` (one full em downward).
    pub const SPEC_DEFAULT: VerticalMetrics = VerticalMetrics {
        w1y: -1000.0,
        v_x: 500.0,
        v_y: 880.0,
    };
}

/// Decide writing mode from a predefined PDF CMap name.
///
/// Per ISO 32000-1 §9.7.5.2 (Table 118) and the Adobe CMap & CIDFont Files
/// Specification, predefined CMap names whose suffix is `-V` (e.g.
/// `Identity-V`, `UniJIS-UTF16-V`, `UniGB-UTF16-V`, `UniCNS-UTF16-V`,
/// `UniKS-UTF16-V`, `GBK-EUC-V`, `90ms-RKSJ-V`, …) and the bare legacy `V`
/// declare vertical writing (`/WMode 1`). Every other name implies
/// horizontal writing (`/WMode 0`).
///
/// This function is the canonical name-to-wmode decision used by both
/// `FontInfo::resolve_encoding_writing_mode` and the encoding-name fallback
/// inside `FontInfo::from_dict`.
pub(crate) fn wmode_from_predefined_cmap_name(name: &str) -> u8 {
    if name == "V" || name.ends_with("-V") { 1 } else { 0 }
}

/// The predefined PDF CMap names (ISO 32000-1 Annex F / Adobe Technical
/// Notes #5078/#5079/#5080/#5093) whose character code is directly the
/// UCS-2 (BMP) Unicode value of the intended character. For these — and
/// only these — a code→CID lookup is exactly the inverse of the vendored
/// CID→Unicode tables in `cid_mappings`.
///
/// Deliberately excludes near-miss names this crate has NOT verified
/// against Adobe's actual CMap resource data: `UniJIS-UCS2-HW-*` (a
/// halfwidth-preferring variant of the JIS table, not proven identical for
/// every CID) and `UniJISPro-UCS2-*` (Pro variants add CIDs beyond the base
/// Adobe-Japan1 table). Those fall through to
/// `warn_unsupported_predefined_cmap_once` rather than risk a subtly wrong
/// mapping.
const UNICODE_KEYED_PREDEFINED_CMAP_NAMES: [&str; 16] = [
    "UniGB-UCS2-H",
    "UniGB-UCS2-V",
    "UniGB-UTF16-H",
    "UniGB-UTF16-V",
    "UniJIS-UCS2-H",
    "UniJIS-UCS2-V",
    "UniJIS-UTF16-H",
    "UniJIS-UTF16-V",
    "UniCNS-UCS2-H",
    "UniCNS-UCS2-V",
    "UniCNS-UTF16-H",
    "UniCNS-UTF16-V",
    "UniKS-UCS2-H",
    "UniKS-UCS2-V",
    "UniKS-UTF16-H",
    "UniKS-UTF16-V",
];

/// `true` when `name` is one of [`UNICODE_KEYED_PREDEFINED_CMAP_NAMES`].
fn is_unicode_keyed_predefined_cmap_name(name: &str) -> bool {
    UNICODE_KEYED_PREDEFINED_CMAP_NAMES.contains(&name)
}

/// The predefined UTF-8 CMaps of the four Adobe collections. A code is the
/// UTF-8 encoding of the intended character, so it maps to a CID through the
/// same collection tables once decoded to its Unicode scalar.
const UTF8_PREDEFINED_CMAP_NAMES: [&str; 8] = [
    "UniGB-UTF8-H",
    "UniGB-UTF8-V",
    "UniJIS-UTF8-H",
    "UniJIS-UTF8-V",
    "UniCNS-UTF8-H",
    "UniCNS-UTF8-V",
    "UniKS-UTF8-H",
    "UniKS-UTF8-V",
];

/// The Unicode scalar a predefined UTF-8 CMap code encodes: its bytes, read
/// big-endian without leading zero bytes, as exactly one UTF-8 character.
/// `None` for a malformed or truncated sequence.
fn utf8_code_scalar(code: u32) -> Option<u32> {
    let bytes = code.to_be_bytes();
    let start = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len() - 1);
    let mut chars = std::str::from_utf8(&bytes[start..]).ok()?.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Some(u32::from(c)),
        _ => None,
    }
}

/// Resolve the [`super::predefined_cidfont::CharacterCollection`] a
/// Unicode-keyed predefined CMap name belongs to.
///
/// `/CIDSystemInfo` `Ordering` is authoritative when it names a known
/// collection (ISO 32000-1 §9.7.3); otherwise the collection is derived
/// from the name's `Uni{GB,JIS,CNS,KS}` prefix. Mirrors the same
/// CIDSystemInfo-first, name-fallback precedence `from_dict` already uses
/// for `cjk_substitution`.
fn unicode_keyed_predefined_collection(
    name: &str,
    cid_system_info: Option<&CIDSystemInfo>,
) -> Option<super::predefined_cidfont::CharacterCollection> {
    use super::predefined_cidfont::CharacterCollection;

    if !is_unicode_keyed_predefined_cmap_name(name) && !UTF8_PREDEFINED_CMAP_NAMES.contains(&name) {
        return None;
    }

    let ordering_collection = cid_system_info.and_then(|info| match info.ordering.as_str() {
        "Japan1" => Some(CharacterCollection::AdobeJapan1),
        "GB1" => Some(CharacterCollection::AdobeGB1),
        "CNS1" => Some(CharacterCollection::AdobeCNS1),
        "Korea1" => Some(CharacterCollection::AdobeKorea1),
        _ => None,
    });
    if ordering_collection.is_some() {
        return ordering_collection;
    }

    if name.starts_with("UniGB") {
        Some(CharacterCollection::AdobeGB1)
    } else if name.starts_with("UniJIS") {
        Some(CharacterCollection::AdobeJapan1)
    } else if name.starts_with("UniCNS") {
        Some(CharacterCollection::AdobeCNS1)
    } else if name.starts_with("UniKS") {
        Some(CharacterCollection::AdobeKorea1)
    } else {
        None
    }
}

/// Logs once (per process) that `name` is a predefined CMap this crate has
/// no code→CID table for, so a Type0 font using it falls back to the
/// long-standing (still wrong, but not newly wrong) code-as-CID behaviour.
/// Covers the legacy multi-byte families (`90ms-RKSJ-H`, `GBK-EUC-H`,
/// `B5-H`, `EUC-H`, …), none of which have a vendored charcode→CID table in
/// this crate.
fn warn_unsupported_predefined_cmap_once(name: &str, base_font: &str) {
    if !first_unsupported_predefined_cmap_warning(name) {
        return;
    }
    crate::diagnostics::diag_warn!(
        target: crate::LOG_TARGET_ROOT,
        operation = "code_to_cid",
        error_code = "unsupported_predefined_cmap",
        cmap_name = name,
        font = base_font,
        "no charcode\u{2192}CID table for this predefined CMap; using the character code as the \
         CID, which is only correct by coincidence. Glyph widths and any CID-keyed lookups for \
         this font are likely wrong."
    );
}

/// Records `name` as warned about; `true` only for the first call per name in the process.
fn first_unsupported_predefined_cmap_warning(name: &str) -> bool {
    static WARNED: std::sync::OnceLock<std::sync::RwLock<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    thread_local! {
        // Names this thread has seen in `WARNED`. Entries are never removed from
        // `WARNED`, so a hit here is a repeat there too. ~keep
        static SEEN_BY_THREAD: std::cell::RefCell<std::collections::HashSet<String>> = Default::default();
    }
    // `code_to_cid` reaches this per glyph, so a repeat must neither allocate nor
    // touch the lock the other page threads share. ~keep
    if SEEN_BY_THREAD.with_borrow(|seen| seen.contains(name)) {
        return false;
    }
    let warned = WARNED.get_or_init(Default::default);
    let first = !warned
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(name)
        && warned
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(name.to_string());
    SEEN_BY_THREAD.with_borrow_mut(|seen| seen.insert(name.to_string()));
    first
}

impl FontInfo {
    /// Get the TrueType cmap, lazily extracting it on first access.
    /// Returns `None` if the font is not TrueType or has no embedded data.
    pub fn truetype_cmap(&self) -> Option<&TrueTypeCMap> {
        self.truetype_cmap
            .get_or_init(|| {
                if !self.is_truetype_font {
                    return None;
                }
                let font_data = self.embedded_font_data.as_ref()?;
                if font_data.is_empty() {
                    return None;
                }
                match TrueTypeCMap::from_font_data(font_data) {
                    Ok(cmap) if !cmap.is_empty() => {
                        tracing::debug!(
                            "Lazy-extracted TrueType cmap for font '{}': {} mappings",
                            self.base_font,
                            cmap.len()
                        );
                        Some(cmap)
                    }
                    Ok(_) => None,
                    Err(_) => {
                        // A descendant CIDFontType2 program is routinely subset without a
                        // cmap table; that is not a defect worth a warning per font. ~keep
                        if self.subtype != "Type0" {
                            crate::diagnostics::diag_warn!(
                                target: crate::LOG_TARGET_ROOT,
                                operation = "extract_truetype_cmap",
                                error_code = "invalid_font_data",
                                "using fallback font encoding"
                            );
                        }
                        None
                    }
                }
            })
            .as_ref()
    }

    /// Set the TrueType cmap directly (used by share_truetype_cmaps and tests).
    pub fn set_truetype_cmap(&mut self, cmap: Option<TrueTypeCMap>) {
        // A donated cmap can differ between clones that shared their old memo. ~keep
        self.type0_unicode_memo = Default::default();
        self.byte_to_char_table = Default::default();
        self.truetype_cmap = std::sync::OnceLock::new();
        if let Some(c) = cmap {
            let _ = self.truetype_cmap.set(Some(c));
        } else {
            let _ = self.truetype_cmap.set(None);
        }
    }

    /// Check if a TrueType cmap is available (either already extracted or extractable).
    pub fn has_truetype_cmap(&self) -> bool {
        self.truetype_cmap().is_some()
    }

    /// The most authoritative Unicode-mapping resource this font offers, as a
    /// [`MappingProvenance`](crate::fonts::MappingProvenance).
    ///
    /// This is a **fact** derived from the font's structure — which mapping
    /// resources exist — not a decode of any particular character code. It
    /// mirrors the ISO 32000-1 §9.10.2 priority order and covers every font
    /// type, so it is complete where a font-type-specific structural check is
    /// not.
    ///
    /// [`Fallback`](crate::fonts::MappingProvenance::Fallback) is the important
    /// value: it means the font carries **no** mapping resource — no usable
    /// `/ToUnicode`, no predefined CID→Unicode collection, no embedded `cmap`,
    /// and no simple-font encoding — so any Unicode extracted for its glyphs is
    /// a fabricated echo, not read from the file (§9.10.2: "there is no way to
    /// determine what the character code represents"). Callers compose their own
    /// policy from this (route to OCR, flag the page, keep the raw echo).
    pub fn best_mapping_provenance(&self) -> crate::fonts::MappingProvenance {
        use crate::fonts::MappingProvenance as P;
        // 1. A present, non-empty /ToUnicode CMap is authoritative (§9.10.2). ~keep
        if self
            .to_unicode
            .as_ref()
            .and_then(|c| c.get())
            .is_some_and(|m| !m.is_empty())
        {
            return P::ToUnicode;
        }
        // 2. A predefined CID→Unicode collection: a Type0 font whose descendant
        //    uses a known, non-Identity ordering (Adobe-GB1/CNS1/Japan1/Korea1). ~keep
        if self.subtype == "Type0"
            && let Some(info) = &self.cid_system_info
            && info.ordering != "Identity"
            && !info.ordering.is_empty()
        {
            return P::PredefinedCMap;
        }
        // 3. The embedded program's own cmap (recoverable byte-as-GID / Identity
        //    subsets that kept a usable cmap). ~keep
        if self.has_truetype_cmap() {
            return P::EmbeddedCmap;
        }
        // 4. A Type 3 font's /Differences glyph names identify CharProcs
        //    procedures, not Adobe Glyph List entries (§9.6.5) — a name like
        //    "g02" carries no Unicode meaning at all, unlike a simple font's
        //    /Differences overlay on a named base encoding (WinAnsi/MacRoman/
        //    Standard). GH#1782: without a ToUnicode CMap, a Type 3 font whose
        //    glyph names don't resolve through the AGL has no mapping path
        //    left — any text produced for it is fabricated, not read from the
        //    file. A font that happens to name its procedures after real AGL
        //    glyphs (some author-built Type 3 fonts do, deliberately) is left
        //    at `EncodingName`, matching case 4 below. ~keep
        if self.subtype == "Type3" && !self.diff_glyph_names.is_empty() {
            let any_resolves = self
                .diff_glyph_names
                .values()
                .any(|name| glyph_name_to_unicode(name).is_some());
            if !any_resolves {
                return P::Fallback;
            }
        }
        // 5. A simple font resolves through its /Encoding → glyph name → AGL, and
        //    symbolic Symbol/ZapfDingbats through their built-in encodings. ~keep
        if self.subtype != "Type0" {
            return P::EncodingName;
        }
        // 6. A Type0 font with none of the above severs every path to Unicode. ~keep
        P::Fallback
    }

    /// Look up the embedded font program's `post`-table glyph name for the
    /// given GID.
    ///
    /// Lazily parses the embedded TrueType/OpenType font (via `ttf-parser`)
    /// on first access, then caches a `Vec<Option<String>>` indexed by GID
    /// for O(1) subsequent lookups. The parsed font's `Face::glyph_name`
    /// abstracts over TrueType `post` Format 2 names and CFF `charset` SIDs,
    /// so this works for both TrueType (FontFile2) and CFF / Type1C
    /// (FontFile3) subset fonts.
    ///
    /// Returns `None` when:
    /// - the font has no embedded program (`embedded_font_data == None`),
    /// - the font program is empty or fails to parse,
    /// - the `post` table is Format 3 (no names) or the GID is out of range,
    /// - the parsed name is `.notdef` (which AGL doesn't map and isn't
    ///   useful as text anyway).
    ///
    /// Used by §9.10.2 Priority 3c in `decode_char_to_unicode`.
    pub(crate) fn embedded_glyph_name(&self, gid: u16) -> Option<&str> {
        let names = self
            .embedded_glyph_names
            .get_or_init(|| {
                let font_data = self.embedded_font_data.as_ref()?;
                if font_data.is_empty() {
                    return None;
                }
                let font = match skrifa::raw::FontRef::new(font_data) {
                    Ok(f) => f,
                    Err(e) => {
                        tracing::debug!(
                            "Font '{}': FontRef::new failed for glyph-name extraction: {:?}",
                            self.base_font,
                            e
                        );
                        return None;
                    }
                };
                let glyph_names = skrifa::MetadataProvider::glyph_names(&font);
                // Synthesized names are `gidDDD` placeholders invented when the
                // font carries neither a `post` table nor a CFF charset. They
                // are not glyph names and must never reach the §9.10.2
                // Priority 3c AGL lookup, which would map them to nothing (or,
                // worse, to whatever a `uniXXXX`-shaped placeholder resembles). ~keep
                if glyph_names.source() == skrifa::GlyphNameSource::Synthesized {
                    tracing::debug!(
                        "Font '{}': embedded program has no usable glyph names (post Format 3 or stripped)",
                        self.base_font
                    );
                    return None;
                }
                let n = u16::try_from(glyph_names.num_glyphs()).unwrap_or(u16::MAX);
                let mut out: Vec<Option<String>> = Vec::with_capacity(n as usize);
                let mut found_any = false;
                for g in 0..n {
                    let name = glyph_names
                        .get(skrifa::GlyphId::from(g))
                        .filter(|name| !name.is_synthesized())
                        .map(|name| name.as_str().to_string())
                        .filter(|s| !s.is_empty() && s != ".notdef");
                    if name.is_some() {
                        found_any = true;
                    }
                    out.push(name);
                }
                if !found_any {
                    tracing::debug!(
                        "Font '{}': embedded program has no usable glyph names (post Format 3 or stripped)",
                        self.base_font
                    );
                    return None;
                }
                tracing::debug!(
                    "Font '{}': cached {} embedded glyph names (post/charset) for §9.10.2 Priority 3c fallback",
                    self.base_font,
                    out.iter().filter(|n| n.is_some()).count(),
                );
                Some(out)
            })
            .as_ref()?;
        names.get(gid as usize).and_then(|n| n.as_deref())
    }

    /// The letters of a Type0 ligature glyph that /ToUnicode leaves unmapped (GH#2664): the
    /// components of the embedded program's GSUB ligature rules for the code's glyph, each mapped
    /// through /ToUnicode. `None` without a /ToUnicode map, an embedded program or such a rule.
    /// Only a CIDFontType2 descendant qualifies: its CIDs are glyph indices (through the
    /// CIDToGIDMap). A CIDFontType0 CID is a charset CID, so GSUB, which names glyph indices,
    /// would be read at the wrong glyph and invent the letters of an unrelated ligature. ~keep
    fn gsub_ligature_letters(&self, char_code: u32) -> Option<String> {
        if self.cid_font_type.as_deref() != Some("CIDFontType2") {
            return None;
        }
        let cid = u16::try_from(char_code).ok()?;
        let cmap = self.to_unicode.as_ref()?.get()?;
        let font_data = self.embedded_font_data.as_ref()?;
        let gid = self.cid_to_gid_map.as_ref().map_or(cid, |map| map.get_gid(cid));
        super::ligature_components::ligature_text(font_data, gid, |component| {
            self.cids_of_gid(component).into_iter().find_map(|component_cid| {
                cmap.get(&u32::from(component_cid))
                    .filter(|text| {
                        !text.is_empty()
                            && !text
                                .chars()
                                .any(|c| c.is_control() || matches!(c, '\u{FFFD}' | '\u{FFFE}' | '\u{FFFF}'))
                    })
                    .map(std::borrow::Cow::into_owned)
            })
        })
    }

    /// Every CID whose glyph is `gid` under the font's CIDToGIDMap (CID == GID without one).
    fn cids_of_gid(&self, gid: u16) -> Vec<u16> {
        match &self.cid_to_gid_map {
            Some(map @ CIDToGIDMap::Explicit(_)) => (0..=u16::MAX).filter(|&cid| map.get_gid(cid) == gid).collect(),
            Some(CIDToGIDMap::Identity) | None => vec![gid],
        }
    }

    /// Authoritative glyph name for a *simple* font character code, in priority
    /// order (ISO 32000-1 §9.6.6.1 / §9.10.2):
    /// (a) the `/Differences` glyph name retained in `diff_glyph_names`;
    /// (b) else the embedded post/charset glyph name for the code's GID
    ///     (`embedded_glyph_name`), when the embedded program carries names.
    ///
    /// Used by the Item 1 punctuation-recovery interceptions in `char_to_unicode`.
    fn glyph_name_for_code(&self, char_code: u32) -> Option<&str> {
        if let Some(name) = self.diff_glyph_names.get(&(char_code as u8)) {
            return Some(name.as_str());
        }
        // Fall back to the embedded program's glyph name for this code's GID.
        // For embedded CFF subsets the byte_code → GID map is authoritative;
        // otherwise treat the code as the GID (TrueType simple-font convention). ~keep
        let gid = self
            .cff_gid_map
            .as_ref()
            .and_then(|m| m.get(&(char_code as u8)).copied())
            .unwrap_or(char_code as u16);
        self.embedded_glyph_name(gid)
    }

    /// Parse font information from a font dictionary object.
    ///
    /// # Arguments
    ///
    /// * `dict` - The font dictionary object (should be a Dictionary or Stream)
    /// * `doc` - The PDF document (needed to load referenced objects)
    ///
    /// # Returns
    ///
    /// A FontInfo struct containing the parsed font information.
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - The object is not a dictionary
    /// - Required font dictionary entries are missing or invalid
    /// - Referenced objects cannot be loaded
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use xberg_native_pdf::document::PdfDocument;
    /// use xberg_native_pdf::fonts::FontInfo;
    /// use xberg_native_pdf::object::ObjectRef;
    ///
    /// # fn example(doc: PdfDocument, font_ref: ObjectRef) -> Result<(), Box<dyn std::error::Error>> {
    /// let font_obj = doc.load_object(font_ref)?;
    /// let font_info = FontInfo::from_dict(&font_obj, &doc)?;
    /// println!("Font: {}", font_info.base_font);
    /// # Ok(())
    /// # }
    /// ```
    pub fn from_dict(dict: &Object, doc: &PdfDocument) -> Result<Self> {
        let font_dict = dict.as_dict().ok_or_else(|| Error::ParseError {
            offset: 0,
            reason: "Font object is not a dictionary".to_string(),
        })?;

        let base_font = font_dict
            .get("BaseFont")
            .and_then(|obj| obj.as_name())
            .unwrap_or(UNNAMED_BASE_FONT)
            .to_string();

        let subtype = font_dict
            .get("Subtype")
            .and_then(|obj| obj.as_name())
            .unwrap_or("Unknown")
            .to_string();

        if subtype == "Type3" {
            let msg = format!(
                "Font '{}' is Type 3 - may require special glyph name mapping",
                base_font
            );
            crate::diagnostics::diag_warn!(
                target: crate::LOG_TARGET_ROOT,
                operation = "load_font",
                error_code = "type3_font",
                "using Type 3 glyph-name fallback"
            );
            // push into the structured warning
            // sink. PDF Spec §9.6.4 "Type 3 Fonts" describes the
            // user-defined CharProcs glyph-program model; the
            // standard glyph name registry doesn't apply, so
            // extraction may fall back to glyph-name heuristics. ~keep
            doc.push_structured_warning(crate::diagnostics::warnings::Warning {
                category: crate::diagnostics::warnings::WarningCategory::Type3Font,
                page: None,
                message: msg,
                spec_section: Some("9.6.4"),
            });
        }

        // Parse FontMatrix [a] for Type 3 fonts.
        // Standard Type 1 FontMatrix is [0.001 0 0 0.001 0 0], so widths are in 1/1000 em.
        // Type 3 fonts can use an identity FontMatrix [1 0 0 1 0 0], meaning widths are
        // in text-space units directly (no 1/1000 scaling needed). ~keep
        let font_matrix_a = if subtype == "Type3" {
            font_dict
                .get("FontMatrix")
                .and_then(|obj| obj.as_array())
                .and_then(|arr| arr.first())
                .and_then(|v| {
                    v.as_real()
                        .map(|r| r as f32)
                        .or_else(|| v.as_integer().map(|i| i as f32))
                })
                // A degenerate FontMatrix[0] — zero, near-zero, or non-finite —
                // is a malformed horizontal scale (ISO 32000-1 §9.2.4 / §9.6.5)
                // and would make the `default_width * 0.001 / font_matrix_a`
                // rescale below divide by ~0 → inf/NaN, and the
                // `font_size * font_matrix_a` advance collapse to 0. Reject it
                // and fall back to the standard 0.001 (Type 1) scale. ~keep
                .filter(|a| a.is_finite() && a.abs() > 1e-6)
                .unwrap_or(0.001)
        } else {
            0.001
        };

        // Parse FontDescriptor FIRST to get font flags (needed for encoding decision)
        // PDF Spec: ISO 32000-1:2008, Section 9.6.2 - Font Descriptor ~keep
        let (
            font_weight,
            flags,
            stem_v,
            mut embedded_font_data,
            mut is_truetype_font,
            raw_ascent,
            raw_descent,
            mut has_font_program,
        ) = Self::resolve_descriptor_fields(font_dict, doc, &base_font);

        // TrueType cmap extraction is now LAZY — deferred until first access via
        // truetype_cmap() accessor. This saves 10-25ms per font when ToUnicode CMap
        // (Priority 1) resolves all characters, making the cmap unnecessary.
        // The is_truetype_font flag is recorded here for the lazy accessor to use. ~keep

        // Parse encoding (now that we have flags)
        // PDF Spec: ISO 32000-1:2008, Section 9.6.6.1
        // "For symbolic fonts, the Encoding entry is ignored"
        //
        // However, many PDF generators (LaTeX, LibreOffice, etc.) incorrectly set the
        // Symbolic flag on non-symbolic fonts. When an explicit /Encoding entry exists,
        // we always parse it — real-world PDF viewers (MuPDF, poppler, pdf.js) do the same.
        // The Symbolic flag only controls behavior when NO /Encoding is present.
        // Pre-parse font program encoding (needed for /Differences base encoding per PDF spec)
        // ~keep
        let font_program_enc_cache: Option<HashMap<u8, char>> = if let Some(font_data) = &embedded_font_data {
            if subtype == "Type1" || subtype == "MMType1" {
                super::type1_encoding::parse_type1_encoding(font_data)
            } else {
                super::cff_encoding::parse_cff_encoding(font_data)
            }
        } else {
            None
        };

        let (
            encoding_wmode,
            mut encoding,
            has_explicit_base_encoding,
            diff_multi_char_map,
            diff_glyph_names,
            embedded_cid_map,
        ) = Self::resolve_encoding_fields(
            font_dict,
            doc,
            &base_font,
            flags,
            font_program_enc_cache,
            subtype == "Type3",
        )?;
        if subtype == "Type3" {
            Self::map_blank_type3_charprocs(font_dict, doc, &diff_glyph_names, &mut encoding);
        }

        // Parse ToUnicode CMap if present (Phase 5.1: Lazy Loading)
        // The CMap stream is stored raw and parsed only on first character lookup ~keep
        let to_unicode = if let Some(cmap_ref) = font_dict.get("ToUnicode").and_then(|obj| obj.as_reference()) {
            let stream_opt = match doc.load_object(cmap_ref) {
                Ok(cmap_obj) => match doc.decode_stream_with_encryption(&cmap_obj, cmap_ref) {
                    Ok(data) => Some(data),
                    Err(error) => {
                        crate::error::trace_recovery("decode_tounicode_cmap", &error);
                        None
                    }
                },
                Err(error) => {
                    crate::error::trace_recovery("load_tounicode_cmap", &error);
                    None
                }
            };

            if let Some(stream_bytes) = stream_opt {
                // Store raw bytes for lazy parsing — LazyCMap handles errors on first access.
                // Skipping eager validation avoids parsing every CMap twice. ~keep
                tracing::debug!(
                    "ToUnicode CMap stream loaded for font '{}': {} bytes (lazy parsing enabled)",
                    base_font,
                    stream_bytes.len()
                );
                Some(LazyCMap::new_for_font(stream_bytes, base_font.clone()))
            } else {
                // Specific error already logged above in the match arms ~keep
                None
            }
        } else {
            if subtype == "Type0" {
                crate::diagnostics::diag_warn!(
                    target: crate::LOG_TARGET_ROOT,
                    operation = "load_font",
                    error_code = "missing_tounicode",
                    "using composite-font fallback mapping"
                );
                record_missing_tounicode_warning(doc, &base_font);
            }
            None
        };

        // Parse /Widths array for glyph width information
        // PDF Spec: ISO 32000-1:2008, Section 9.7.4 - Font Widths
        //
        // For simple fonts (Type1, TrueType), widths are specified as an array
        // of integers in 1000ths of em, indexed from FirstChar to LastChar.
        //
        // Note: Type0 (CID) fonts use a different /W array format, parsed via parse_descendant_fonts below
        // ~keep
        let (widths, first_char, last_char) = if subtype != "Type0" {
            let widths_opt = font_dict.get("Widths").and_then(|widths_obj| {
                let resolved = if let Some(ref_obj) = widths_obj.as_reference() {
                    doc.load_object(ref_obj).ok()?
                } else {
                    widths_obj.clone()
                };

                resolved.as_array().map(|arr| {
                    // An unreadable entry keeps its slot so later codes do not shift. ~keep
                    arr.iter()
                        .map(|obj| Self::resolve_number(doc, obj).unwrap_or(0.0))
                        .collect::<Vec<f32>>()
                })
            });

            let first = font_dict
                .get("FirstChar")
                .and_then(|obj| Self::resolve_number(doc, obj))
                .map(|n| n as u32);

            let last = font_dict
                .get("LastChar")
                .and_then(|obj| Self::resolve_number(doc, obj))
                .map(|n| n as u32);

            if widths_opt.is_some() {
                tracing::debug!(
                    "Font '{}': parsed {} widths (FirstChar={:?}, LastChar={:?})",
                    base_font,
                    widths_opt.as_ref().map(|w| w.len()).unwrap_or(0),
                    first,
                    last
                );
            } else {
                tracing::debug!("Font '{}': no /Widths array found, will use default width", base_font);
            }

            (widths_opt, first, last)
        } else {
            tracing::debug!("Font '{}': Type0 font, widths parsed from CIDFont /W array", base_font);
            (None, None, None)
        };

        // Set default width based on font characteristics
        // PDF Spec: Typical values are 500-600 for proportional fonts, ~600 for monospace
        // ~keep
        let default_width = if let Some(flags_val) = flags {
            const FIXED_PITCH_BIT: i32 = 1 << 0;
            if (flags_val & FIXED_PITCH_BIT) != 0 {
                600.0
            } else {
                500.0
            }
        } else {
            550.0
        };

        // The heuristic above is calibrated for standard fonts where font_matrix_a = 0.001
        // (i.e. glyph-space units are 1/1000 em).  Type3 fonts can use an arbitrary
        // FontMatrix; if font_matrix_a differs from 0.001, rescale so that callers
        // multiplying by font_matrix_a still get the intended em-fraction result. ~keep
        let default_width = if subtype == "Type3" && font_matrix_a != 0.001 {
            default_width * 0.001 / font_matrix_a
        } else {
            default_width
        };

        // A zero /MissingWidth is the placeholder most producers emit, not a measured advance, so only a
        // positive value overrides the heuristic. ~keep
        let default_width = if subtype != "Type0" {
            Self::descriptor_missing_width(doc, font_dict)
                .filter(|missing| *missing > 0.0)
                .unwrap_or(default_width)
        } else {
            default_width
        };

        let (
            cid_to_gid_map,
            cid_system_info,
            cid_font_type,
            cid_widths,
            cid_default_width,
            has_explicit_dw,
            descendant_tt_cmap,
            desc_raw_ascent,
            desc_raw_descent,
            cid_vertical_metrics,
            cid_default_vertical_metrics,
        ) = if subtype == "Type0" {
            match Self::parse_descendant_fonts(font_dict, &base_font, doc) {
                Ok((
                    map,
                    info,
                    ftype,
                    widths,
                    dw,
                    explicit_dw,
                    desc_is_truetype,
                    (desc_has_font_program, desc_embedded),
                    d_ascent,
                    d_descent,
                    vmetrics,
                    dvmetrics,
                )) => {
                    tracing::debug!(
                        "Font '{}': Parsed DescendantFonts - CIDFontType={}, CIDSystemInfo={}-{}, widths={}, embedded={}",
                        base_font,
                        ftype.as_ref().unwrap_or(&"Unknown".to_string()),
                        info.as_ref().map(|s| s.registry.as_str()).unwrap_or("Unknown"),
                        info.as_ref().map(|s| s.ordering.as_str()).unwrap_or("Unknown"),
                        widths.as_ref().map(|m| m.len()).unwrap_or(0),
                        desc_embedded.is_some()
                    );
                    let mut tt_cmap = None;
                    if let Some(desc_data) = desc_embedded {
                        if embedded_font_data.is_none() {
                            // `truetype_cmap()` parses the adopted program on first use. ~keep
                            is_truetype_font |= desc_is_truetype;
                            embedded_font_data = Some(desc_data);
                        } else if desc_is_truetype {
                            // The lazy accessor would read the wrapper's own program instead. ~keep
                            tt_cmap = TrueTypeCMap::from_font_data(&desc_data)
                                .ok()
                                .filter(|cmap| !cmap.is_empty());
                        }
                    }
                    has_font_program |= desc_has_font_program;
                    (
                        map,
                        info,
                        ftype,
                        widths,
                        dw,
                        explicit_dw,
                        tt_cmap,
                        d_ascent,
                        d_descent,
                        vmetrics,
                        dvmetrics,
                    )
                }
                Err(error) => {
                    crate::error::trace_recovery("parse_descendant_fonts", &error);
                    (
                        Some(CIDToGIDMap::Identity),
                        None,
                        None,
                        None,
                        1000.0,
                        false,
                        None,
                        None,
                        None,
                        None,
                        VerticalMetrics::SPEC_DEFAULT,
                    )
                }
            }
        } else {
            (
                None,
                None,
                None,
                None,
                1000.0,
                false,
                None,
                None,
                None,
                None,
                VerticalMetrics::SPEC_DEFAULT,
            )
        };

        // For Type0 fonts the /FontDescriptor lives on the CIDFont descendant (§9.7.4).
        // If the top-level font had no descriptor (the common case), fall back to the
        // descendant's values so CID/CJK glyphs get real metrics instead of the 0.95/-0.35
        // Poppler-compatible default. ~keep
        let raw_ascent = raw_ascent.or(desc_raw_ascent);
        let raw_descent = raw_descent.or(desc_raw_descent);

        let truetype_cmap_lock = std::sync::OnceLock::new();
        if let Some(desc_cmap) = descendant_tt_cmap {
            let _ = truetype_cmap_lock.set(Some(desc_cmap));
        }

        // A CID-keyed CFF names glyphs through its charset, not by CID value
        // (§9.7.4.2); only Type0 fonts carry CIDs. ~keep
        let cff_cid_to_gid = if subtype == "Type0" {
            embedded_font_data.as_ref().and_then(|data| {
                super::cff_encoding::parse_cff_cid_to_gid(data).inspect(|map| {
                    tracing::debug!(
                        "Font '{}': CID-keyed CFF, {} CID->GID entries from the charset",
                        base_font,
                        map.len()
                    );
                })
            })
        } else {
            None
        };

        // Parse CFF GID mapping ONLY for simple (non-Type0) fonts with embedded CFF data.
        // Type0/CID fonts use Identity-H encoding and CIDToGIDMap, not CFF Standard Encoding.
        //
        // §9.6.6: the byte → GID resolution must use the PDF font dictionary's
        // /Encoding as the byte → glyph-name source and the CFF Charset as the
        // glyph-name → GID resolver. Subsetter-emitted custom CFF Encoding
        // tables are frequently sparse (some prepress subsetters emit only
        // `space` and `A`) and would silently drop most content bytes to
        // `.notdef` without this routing. ~keep
        let cff_gid_map = if subtype != "Type0" {
            embedded_font_data.as_ref().and_then(|data| {
                super::cff_encoding::parse_cff_gid_mapping_with_pdf_encoding(data, &encoding, &diff_glyph_names)
                    .inspect(|map| {
                        tracing::debug!(
                            "Font '{}': parsed CFF GID mapping via PDF /Encoding ({} entries)",
                            base_font,
                            map.len()
                        );
                    })
            })
        } else {
            None
        };

        // Normalize ascent/descent from 1000ths-of-em to fraction-of-em.
        // PDF spec says these are in 1/1000 of em (glyph space units).
        // Fall back to standard font metrics for the 14 standard PDF fonts,
        // then to Poppler-compatible defaults (0.95 / -0.35). ~keep
        let (default_ascent, default_descent) = standard_font_metrics(&base_font).unwrap_or((0.95, -0.35));
        let ascent = raw_ascent.map(|v| v / 1000.0).unwrap_or(default_ascent);
        // PDF Descent should be ≤ 0 (below baseline). Some PDFs store it as a positive
        // magnitude; Poppler normalizes by negating. Mirror that here. ~keep
        let descent = raw_descent
            .map(|v| {
                let d = v / 1000.0;
                if d > 0.0 { -d } else { d }
            })
            .unwrap_or(default_descent);

        // Final writing-mode resolution.
        //
        // Per ISO 32000-1:2008 §9.10.2 the ToUnicode CMap is for
        // extraction-time character → Unicode mapping ONLY. The active
        // writing mode is determined by the /Encoding CMap (§9.7.5):
        // either an embedded `/WMode 1 def` directive or a predefined
        // encoding name whose suffix is `-V`. Consulting the ToUnicode
        // CMap's `/WMode` here would silently flip a horizontal document
        // to vertical whenever a producer left a stale `/WMode 1 def`
        // in the ToUnicode prologue — a real-world tooling failure mode.
        //
        // We still emit a debug log when ToUnicode disagrees with the
        // /Encoding so producer bugs are diagnosable. ~keep
        let wmode = encoding_wmode;
        if let Some(tu) = to_unicode.as_ref() {
            let tu_wmode = tu.wmode();
            if tu_wmode != encoding_wmode {
                tracing::debug!(
                    "Font '{}': ToUnicode CMap declares /WMode {} but /Encoding wmode is {}. \
                     Honoring /Encoding per ISO 32000-1 §9.10.2.",
                    base_font,
                    tu_wmode,
                    encoding_wmode
                );
            }
        }

        // Detect Adobe predefined CIDFont substitution candidates.
        // Conditions (all must hold):
        //   1. Type0 font (the only place predefined CMaps are referenced).
        //   2. No embedded font program — neither the Type0 wrapper's nor the
        //      CIDFont descendant's FontDescriptor carries a `/FontFile{,2,3}`
        //      KEY. Key presence (not extraction success) is what gates here:
        //      a present-but-undecodable program means the document embeds its
        //      own outlines and the decode failure must surface as a warning,
        //      not be masked by a silent sans-serif substitution.
        //   3. The /Encoding resolves to an Identity charcode→CID mapping
        //      (Identity-H/V or an Adobe-collection identity CMap stream).
        //      Non-Identity predefined CMaps (90ms-RKSJ-H, GBK-EUC-H, …) carry
        //      raw legacy multi-byte codes, not CIDs — substituting would
        //      index the CID→Unicode tables with Shift-JIS / EUC values and
        //      paint wrong glyphs. Those CMaps stay unsubstituted until a
        //      charcode→CID CMap pass is wired.
        //   4. The base font name (after subset-prefix + CMap-suffix strip)
        //      matches one of the registered predefined names from
        //      Technical Notes #5078 / #5079 / #5080 / #5093.
        // The character collection comes from the descendant's /CIDSystemInfo
        // Ordering when it names a known collection (it is authoritative for
        // CID semantics per ISO 32000-1 §9.7.3); the name-derived collection
        // is the fallback for Identity/unknown orderings.
        // When all hold, the renderer routes the paint through the bundled
        // covering font; otherwise we leave `cjk_substitution` at `None` and
        // the existing render path runs unchanged. ~keep
        let cjk_substitution = if subtype == "Type0"
            && !has_font_program
            && embedded_font_data.is_none()
            && matches!(encoding, Encoding::Identity)
        {
            use super::predefined_cidfont::CharacterCollection;
            let name_collection = super::predefined_cidfont::is_predefined(&base_font);
            let ordering_collection = cid_system_info.as_ref().and_then(|info| match info.ordering.as_str() {
                "Japan1" => Some(CharacterCollection::AdobeJapan1),
                "GB1" => Some(CharacterCollection::AdobeGB1),
                "CNS1" => Some(CharacterCollection::AdobeCNS1),
                "Korea1" => Some(CharacterCollection::AdobeKorea1),
                _ => None,
            });
            let collection = match (name_collection, ordering_collection) {
                (Some(n), Some(o)) if n != o => {
                    tracing::debug!(
                        "Font '{}': base name implies collection {:?} but \
                         /CIDSystemInfo Ordering says {:?}; trusting CIDSystemInfo",
                        base_font,
                        n,
                        o
                    );
                    Some(o)
                }
                (Some(n), _) => Some(n),
                (None, _) => None,
            };
            if collection.is_some() {
                crate::diagnostics::diag_warn!(
                    target: crate::LOG_TARGET_ROOT,
                    operation = "load_cid_font",
                    error_code = "predefined_font_substitution",
                    "using bundled predefined CID font"
                );
            }
            collection
        } else {
            if subtype == "Type0" && super::predefined_cidfont::is_predefined(&base_font).is_some() {
                if has_font_program && embedded_font_data.is_none() {
                    crate::diagnostics::diag_warn!(
                        target: crate::LOG_TARGET_ROOT,
                        operation = "load_cid_font",
                        error_code = "embedded_font_unavailable",
                        "skipping predefined CID font substitution"
                    );
                } else if !has_font_program && !matches!(encoding, Encoding::Identity) {
                    crate::diagnostics::diag_warn!(
                        target: crate::LOG_TARGET_ROOT,
                        operation = "load_cid_font",
                        error_code = "unsupported_predefined_encoding",
                        "skipping predefined CID font substitution"
                    );
                }
            }
            None
        };

        Ok(FontInfo {
            base_font,
            subtype,
            encoding,
            has_explicit_base_encoding,
            to_unicode,
            font_weight,
            flags,
            stem_v,
            ascent,
            descent,
            embedded_font_data,
            truetype_cmap: truetype_cmap_lock,
            embedded_glyph_names: std::sync::OnceLock::new(),
            is_truetype_font,
            cid_to_gid_map,
            cid_system_info,
            cid_font_type,
            embedded_cid_map,
            font_matrix_a,
            widths,
            first_char,
            last_char,
            default_width,
            cid_widths,
            cid_default_width,
            has_explicit_dw,
            cff_gid_map,
            cff_cid_to_gid,
            multi_char_map: diff_multi_char_map,
            byte_to_char_table: std::sync::OnceLock::new(),
            type0_unicode_memo: std::sync::Arc::new(std::sync::RwLock::new(std::collections::HashMap::new())),
            byte_to_width_table: std::sync::OnceLock::new(),
            weight_memo: std::sync::OnceLock::new(),
            italic_memo: std::sync::OnceLock::new(),
            std14_memo: std::sync::OnceLock::new(),
            diff_glyph_names,
            wmode,
            cid_vertical_metrics,
            cid_default_vertical_metrics,
            cjk_substitution,
        })
    }

    /// Resolves the FontDescriptor-derived fields used by [`Self::from_dict`]: font
    /// weight, flags, StemV, the embedded font program (if any), whether that program
    /// is TrueType, raw ascent/descent, and whether any font-file key is present at
    /// all (even if its program failed to decode). Code moved verbatim out of
    /// `from_dict`; every failure path (missing descriptor, unresolved reference,
    /// load error, non-dictionary descriptor) returns the same all-default tuple the
    /// inline version did. ~keep
    fn resolve_descriptor_fields(
        font_dict: &HashMap<String, Object>,
        doc: &PdfDocument,
        base_font: &str,
    ) -> (
        Option<i32>,
        Option<i32>,
        Option<f32>,
        Option<Arc<Vec<u8>>>,
        bool,
        Option<f32>,
        Option<f32>,
        bool,
    ) {
        let defaults = (None, None, None, None, false, None, None, false);

        let Some(descriptor_ref) = font_dict.get("FontDescriptor").and_then(|obj| obj.as_reference()) else {
            return defaults;
        };
        let Ok(descriptor_obj) = doc.load_object(descriptor_ref) else {
            return defaults;
        };
        let Some(descriptor_dict) = descriptor_obj.as_dict() else {
            return defaults;
        };

        let weight = descriptor_dict
            .get("FontWeight")
            .and_then(|weight_obj| weight_obj.as_integer())
            .map(|w| w as i32);

        let descriptor_flags = descriptor_dict
            .get("Flags")
            .and_then(|flags_obj| flags_obj.as_integer())
            .map(|f| f as i32);

        let stem_v_value = descriptor_dict.get("StemV").and_then(|sv_obj| {
            sv_obj
                .as_real()
                .map(|r| r as f32)
                .or_else(|| sv_obj.as_integer().map(|i| i as f32))
        });

        let ascent_value = descriptor_dict.get("Ascent").and_then(|obj| {
            obj.as_real()
                .map(|r| r as f32)
                .or_else(|| obj.as_integer().map(|i| i as f32))
        });

        let descent_value = descriptor_dict.get("Descent").and_then(|obj| {
            obj.as_real()
                .map(|r| r as f32)
                .or_else(|| obj.as_integer().map(|i| i as f32))
        });

        // Load embedded font data from FontFile2 (TrueType), FontFile (Type 1), or FontFile3 (CFF/OpenType)
        // IMPORTANT: Track whether font is TrueType or CFF - only TrueType fonts have cmaps!
        // ~keep
        //
        // Key presence is recorded separately from extraction
        // success: a present-but-undecodable font program means
        // the document intended to be self-contained, which
        // downstream gates (CJK predefined-CIDFont substitution)
        // must distinguish from "no program at all". ~keep
        let has_font_program = descriptor_dict.contains_key("FontFile2")
            || descriptor_dict.contains_key("FontFile3")
            || descriptor_dict.contains_key("FontFile");
        let (embedded_font, is_truetype_font) = if let Some(ff2_obj) = descriptor_dict.get("FontFile2") {
            tracing::debug!("Font '{}' has FontFile2 entry (TrueType)", base_font);
            let font_data = ff2_obj
                .as_reference()
                .and_then(|ff2_ref| {
                    doc.load_object(ff2_ref)
                        .inspect_err(|error| {
                            crate::error::trace_recovery("load_truetype_font_program", error);
                        })
                        .ok()
                        .map(|obj| (obj, ff2_ref))
                })
                .and_then(|(ff2_stream, ff2_ref)| {
                    doc.decode_stream_with_encryption(&ff2_stream, ff2_ref)
                        .inspect_err(|error| {
                            crate::error::trace_recovery("decode_truetype_font_program", error);
                        })
                        .ok()
                })
                .map(|data| {
                    tracing::debug!(
                        "Font '{}' loaded embedded TrueType font ({} bytes)",
                        base_font,
                        data.len()
                    );
                    Arc::new(data)
                });
            (font_data, true)
        } else if let Some(ff3_obj) = descriptor_dict.get("FontFile3") {
            tracing::debug!(
                "Font '{}' has FontFile3 entry (CFF/OpenType - no TrueType cmap)",
                base_font
            );
            let font_data = ff3_obj
                .as_reference()
                .and_then(|ff3_ref| {
                    doc.load_object(ff3_ref)
                        .inspect_err(|error| {
                            crate::error::trace_recovery("load_cff_font_program", error);
                        })
                        .ok()
                        .map(|obj| (obj, ff3_ref))
                })
                .and_then(|(ff3_stream, ff3_ref)| {
                    doc.decode_stream_with_encryption(&ff3_stream, ff3_ref)
                        .inspect_err(|error| {
                            crate::error::trace_recovery("decode_cff_font_program", error);
                        })
                        .ok()
                })
                .map(|data| {
                    let data = if !data.is_empty() && data[0] == 1 && data.len() > 4 {
                        tracing::debug!(
                            "Font '{}': Wrapping raw CFF in OpenType ({} bytes)",
                            base_font,
                            data.len()
                        );
                        wrap_cff_in_opentype(&data)
                    } else {
                        tracing::debug!(
                            "Font '{}' loaded embedded CFF/OpenType font ({} bytes)",
                            base_font,
                            data.len()
                        );
                        data
                    };
                    Arc::new(data)
                });
            (font_data, false)
        } else if let Some(ff_obj) = descriptor_dict.get("FontFile") {
            tracing::debug!("Font '{}' has FontFile entry (Type 1)", base_font);
            let font_data = ff_obj
                .as_reference()
                .and_then(|ff_ref| {
                    doc.load_object(ff_ref)
                        .inspect_err(|error| {
                            crate::error::trace_recovery("load_type1_font_program", error);
                        })
                        .ok()
                        .map(|obj| (obj, ff_ref))
                })
                .and_then(|(ff_stream, ff_ref)| {
                    doc.decode_stream_with_encryption(&ff_stream, ff_ref)
                        .inspect_err(|error| {
                            crate::error::trace_recovery("decode_type1_font_program", error);
                        })
                        .ok()
                })
                .map(|data| {
                    tracing::debug!(
                        "Font '{}' loaded embedded Type 1 font ({} bytes)",
                        base_font,
                        data.len()
                    );
                    Arc::new(data)
                });
            (font_data, false)
        } else {
            tracing::debug!("Font '{}' has no embedded font data", base_font);
            (None, false)
        };

        (
            weight,
            descriptor_flags,
            stem_v_value,
            embedded_font,
            is_truetype_font,
            ascent_value,
            descent_value,
            has_font_program,
        )
    }

    /// Only a procedure containing d0 or d1 and no other operators is known
    /// blank; a path without a paint command is not sufficient evidence. ~keep
    fn is_blank_type3_charproc(doc: &PdfDocument, object: &Object) -> bool {
        let decoded = if let Some(reference) = object.as_reference() {
            doc.load_object(reference)
                .inspect_err(|error| crate::error::trace_recovery("load_type3_charproc", error))
                .ok()
                .and_then(|stream| {
                    doc.decode_stream_with_encryption(&stream, reference)
                        .inspect_err(|error| crate::error::trace_recovery("decode_type3_charproc", error))
                        .ok()
                })
        } else {
            doc.decode_stream(object)
                .inspect_err(|error| crate::error::trace_recovery("decode_type3_charproc", error))
                .ok()
        };
        let Some(decoded) = decoded else {
            return false;
        };
        let _warnings = doc.warning_scope();
        let Ok(operators) =
            crate::content::parser::parse_content_stream_with_limit(&decoded, doc.limits().max_operators)
                .inspect_err(|error| crate::error::trace_recovery("parse_type3_charproc", error))
        else {
            return false;
        };
        matches!(
            operators.as_slice(),
            [crate::content::Operator::Other { name, .. }] if name == "d0" || name == "d1"
        )
    }

    fn map_blank_type3_charprocs(
        font_dict: &HashMap<String, Object>,
        doc: &PdfDocument,
        glyph_names: &HashMap<u8, String>,
        encoding: &mut Encoding,
    ) {
        let Encoding::Custom(map) = encoding else {
            return;
        };
        let Some(charprocs_obj) = font_dict.get("CharProcs") else {
            return;
        };
        let resolved = charprocs_obj.as_reference().and_then(|reference| {
            doc.load_object(reference)
                .inspect_err(|error| crate::error::trace_recovery("load_type3_charprocs", error))
                .ok()
        });
        let Some(charprocs) = resolved.as_ref().unwrap_or(charprocs_obj).as_dict() else {
            return;
        };
        for (&code, name) in glyph_names {
            if map.contains_key(&code) {
                continue;
            }
            let Some(procedure) = charprocs.get(name) else {
                continue;
            };
            if Self::is_blank_type3_charproc(doc, procedure) {
                // A d0/d1-only procedure advances but paints no glyph; it is
                // whitespace, not fabricated visible text. GH#1782. ~keep
                map.insert(code, ' ');
            }
        }
    }

    /// Resolves the encoding-related fields used by [`Self::from_dict`]: the writing
    /// mode, the [`Encoding`], whether `/Encoding` names a base encoding, the two
    /// `/Differences`-derived side maps and the embedded CID map. Code moved
    /// verbatim out of `from_dict`; `encoding_wmode` was previously mutated in place via
    /// a captured local and is now returned instead — same value, same only-set-when-an-
    /// `/Encoding` entry-is-present behavior. ~keep
    fn resolve_encoding_fields(
        font_dict: &HashMap<String, Object>,
        doc: &PdfDocument,
        base_font: &str,
        flags: Option<i32>,
        font_program_enc_cache: Option<HashMap<u8, char>>,
        is_type3: bool,
    ) -> Result<(
        u8,
        Encoding,
        bool,
        HashMap<u8, String>,
        HashMap<u8, String>,
        Option<Arc<super::cid_cmap::CidCMap>>,
    )> {
        fn is_symbolic_font(flags_opt: Option<i32>, base_font: &str) -> bool {
            if let Some(flags_value) = flags_opt {
                const SYMBOLIC_BIT: i32 = 1 << 2;
                (flags_value & SYMBOLIC_BIT) != 0
            } else {
                let name_lower = base_font.to_lowercase();
                name_lower.contains("symbol") || name_lower.contains("zapf") || name_lower.contains("dingbat")
            }
        }

        // Writing-mode signal sourced from the encoding object. Resolved
        // here because the `Encoding` enum collapses `Identity-H` and
        // `Identity-V` to the same `Encoding::Identity` variant — we need
        // the original name to recover wmode. Defaults to `0` (horizontal)
        // when no encoding object is present. ~keep
        let mut encoding_wmode: u8 = 0;
        let mut embedded_cid_map: Option<Arc<super::cid_cmap::CidCMap>> = None;
        let mut has_explicit_base_encoding = false;
        let (encoding, diff_multi_char_map, diff_glyph_names) = if let Some(enc_obj) = font_dict.get("Encoding") {
            let resolved_enc_obj = if let Some(obj_ref) = enc_obj.as_reference() {
                doc.load_object(obj_ref)?
            } else {
                enc_obj.clone()
            };

            // Inspect for `-V` predefined name or embedded `/WMode 1 def`
            // before parse_encoding flattens the variant. ~keep
            let (_enc_name, wm) = Self::resolve_encoding_writing_mode(&resolved_enc_obj, doc);
            encoding_wmode = wm;
            has_explicit_base_encoding = resolved_enc_obj.as_name().is_some()
                || resolved_enc_obj
                    .as_dict()
                    .is_some_and(|dict| dict.contains_key("BaseEncoding"));

            // GH #1631: when `/Encoding` is a genuine CMap stream, attempt
            // to parse its real charcode→CID data (`begincidrange`/
            // `begincidchar`/`begincodespacerange`) rather than relying on
            // `/CMapName` heuristics alone. GH #1795: a `/Name` (predefined
            // encoding) or a `/Differences` dictionary is not a CID CMap and
            // is not a stream either — `decode_stream_data` on a plain
            // dictionary logs a WARN ("dictionary used where stream
            // expected"), so only call it when `/Encoding` actually is a
            // stream. A stream that decodes but carries no recognisable CID
            // data (e.g. bare `usecmap`) also stays `None` — `parse_cid_cmap`
            // reports that as an empty map, and an empty map is treated
            // identically to "no embedded map" by every caller. ~keep
            embedded_cid_map = if matches!(resolved_enc_obj, Object::Stream { .. }) {
                doc.decode_stream(&resolved_enc_obj)
                    .ok()
                    .and_then(|bytes| super::cid_cmap::parse_cid_cmap(&bytes).ok())
                    .filter(|cid_map| !cid_map.is_empty())
                    .map(Arc::new)
            } else {
                None
            };

            if is_symbolic_font(flags, base_font) {
                tracing::debug!(
                    "Font '{}' is symbolic (Flags={:?}) but has /Encoding — parsing it anyway (common in LaTeX/LibreOffice PDFs)",
                    base_font,
                    flags
                );
            } else {
                tracing::debug!("Font '{}' using /Encoding entry", base_font);
            }
            let (mut parsed_enc, mut multi_map, glyph_names) =
                Self::parse_encoding(&resolved_enc_obj, doc, font_program_enc_cache.as_ref(), is_type3)?;

            // When /Encoding is a named encoding (e.g., /WinAnsiEncoding) AND the font
            // has an embedded program, merge the font program's encoding. Per ISO 32000-1
            // §9.6.6.1 the named encoding is the base, so the program's built-in encoding
            // only fills the codes the named encoding leaves undefined. ~keep
            if matches!(parsed_enc, Encoding::Standard(_))
                && let Some(prog_enc) = &font_program_enc_cache
            {
                let std_name = match &parsed_enc {
                    Encoding::Standard(n) => n.clone(),
                    _ => "StandardEncoding".to_string(),
                };

                // Decide whether the embedded program's built-in encoding is a
                // meaningful text encoding (a few non-standard slots to overlay,
                // e.g. space at 0xCA) or a re-indexed *cipher* — a subset font's
                // own glyph ordering that bears no relation to the producer's
                // declared named base encoding. Overlaying a cipher rewrites every
                // mapped code into mojibake. Discriminate by agreement: count how
                // many program codes resolve to the SAME character the named base
                // already gives. A real encoding agrees on most; a cipher on
                // almost none. ~keep
                let looks_like_cipher = builtin_encoding_looks_like_cipher(prog_enc, &std_name);

                if looks_like_cipher {
                    tracing::debug!(
                        "Font '{base_font}': built-in encoding disagrees with {std_name} on most overlapping codes — treating as a subset cipher and keeping the named encoding"
                    );
                } else {
                    tracing::debug!(
                        "Font '{}': merging {} font program encoding entries with {}",
                        base_font,
                        prog_enc.len(),
                        std_name,
                    );
                    let mut custom_map: HashMap<u8, char> = HashMap::new();
                    for code in 0u8..=255 {
                        let Some(unicode_str) = standard_encoding_lookup(&std_name, code) else {
                            continue;
                        };
                        let Some(ch) = unicode_str.chars().next() else {
                            continue;
                        };
                        custom_map.insert(code, ch);
                    }
                    for (&code, &ch) in prog_enc {
                        if custom_map.contains_key(&code) {
                            continue;
                        }
                        custom_map.insert(code, ch);
                        if !is_ligature_char(ch) {
                            continue;
                        }
                        let Some(expanded) = expand_ligature_char(ch) else {
                            continue;
                        };
                        multi_map.insert(code, expanded.to_string());
                    }
                    parsed_enc = Encoding::Custom(custom_map);
                }
            }

            (parsed_enc, multi_map, glyph_names)
        } else if let Some(prog_enc) = font_program_enc_cache {
            tracing::debug!(
                "Font '{}' using built-in font program encoding ({} mappings)",
                base_font,
                prog_enc.len()
            );
            let mut multi_map: HashMap<u8, String> = HashMap::new();
            for (&code, &ch) in &prog_enc {
                if !is_ligature_char(ch) {
                    continue;
                }
                let Some(expanded) = expand_ligature_char(ch) else {
                    continue;
                };
                multi_map.insert(code, expanded.to_string());
            }
            (Encoding::Custom(prog_enc), multi_map, HashMap::new())
        } else if is_symbolic_font(flags, base_font) {
            tracing::debug!(
                "Font '{}' is symbolic with no /Encoding - will use built-in encoding (Symbol/ZapfDingbats)",
                base_font
            );
            (
                Encoding::Standard("SymbolicBuiltIn".to_string()),
                HashMap::new(),
                HashMap::new(),
            )
        } else {
            tracing::debug!(
                "Font '{}' has no /Encoding entry - defaulting to StandardEncoding",
                base_font
            );
            (
                Encoding::Standard("StandardEncoding".to_string()),
                HashMap::new(),
                HashMap::new(),
            )
        };

        Ok((
            encoding_wmode,
            encoding,
            has_explicit_base_encoding,
            diff_multi_char_map,
            diff_glyph_names,
            embedded_cid_map,
        ))
    }

    /// Parse encoding from an encoding object.
    ///
    /// Phase 3: Parse CIDSystemInfo from CIDFont dictionary
    /// Extracts Registry, Ordering, and Supplement for character collection identification
    /// Per PDF Spec ISO 32000-1:2008, Section 9.7.3
    fn parse_cidsysteminfo(cidfont_dict: &HashMap<String, Object>, doc: &PdfDocument) -> Result<CIDSystemInfo> {
        let sysinfo_obj = cidfont_dict.get("CIDSystemInfo").ok_or_else(|| Error::ParseError {
            offset: 0,
            reason: "CIDFont missing required /CIDSystemInfo entry".to_string(),
        })?;

        let resolved = if let Some(ref_obj) = sysinfo_obj.as_reference() {
            doc.load_object(ref_obj)?
        } else {
            sysinfo_obj.clone()
        };

        let sysinfo_dict = resolved.as_dict().ok_or_else(|| Error::ParseError {
            offset: 0,
            reason: "CIDSystemInfo is not a dictionary".to_string(),
        })?;

        let registry = sysinfo_dict
            .get("Registry")
            .and_then(|obj| obj.as_string())
            .map(|s| String::from_utf8_lossy(s).to_string())
            .unwrap_or_else(|| "Unknown".to_string());

        let ordering = sysinfo_dict
            .get("Ordering")
            .and_then(|obj| obj.as_string())
            .map(|s| String::from_utf8_lossy(s).to_string())
            .unwrap_or_else(|| "Unknown".to_string());

        let supplement = sysinfo_dict
            .get("Supplement")
            .and_then(|obj| obj.as_integer())
            .unwrap_or(0) as i32;

        tracing::debug!(
            "CIDSystemInfo parsed: Registry={}, Ordering={}, Supplement={}",
            registry,
            ordering,
            supplement
        );

        Ok(CIDSystemInfo {
            registry,
            ordering,
            supplement,
        })
    }

    /// Phase 3: Parse DescendantFonts array for Type0 fonts
    /// Extracts CIDFont dictionary and related information
    /// Per PDF Spec ISO 32000-1:2008, Section 9.7.1
    ///
    /// Returns: (CIDToGIDMap, CIDSystemInfo, CIDFontType, CIDWidths, DefaultWidth,
    ///          has_explicit_dw, TrueTypeCMap, (has_font_program, EmbeddedFontData),
    ///          raw_ascent, raw_descent, vertical_metrics, dw2)
    ///
    /// The embedded-font element pairs descriptor `/FontFile{,2,3}` key
    /// presence with the extracted bytes so callers can tell "no program"
    /// apart from "program present but failed to load/decode".
    #[allow(clippy::type_complexity)]
    fn parse_descendant_fonts(
        font_dict: &HashMap<String, Object>,
        base_font: &str,
        doc: &PdfDocument,
    ) -> Result<(
        Option<CIDToGIDMap>,
        Option<CIDSystemInfo>,
        Option<String>,
        Option<HashMap<u16, f32>>,
        f32,
        bool,
        bool,
        (bool, Option<Arc<Vec<u8>>>),
        Option<f32>,
        Option<f32>,
        Option<HashMap<u16, VerticalMetrics>>,
        VerticalMetrics,
    )> {
        let descendant_obj = font_dict.get("DescendantFonts").ok_or_else(|| Error::ParseError {
            offset: 0,
            reason: format!("Type0 font '{}' missing required /DescendantFonts entry", base_font),
        })?;

        let resolved = if let Some(ref_obj) = descendant_obj.as_reference() {
            doc.load_object(ref_obj)?
        } else {
            descendant_obj.clone()
        };

        let array = resolved.as_array().ok_or_else(|| Error::ParseError {
            offset: 0,
            reason: format!("Type0 font '{}': DescendantFonts is not an array", base_font),
        })?;

        if array.is_empty() {
            return Err(Error::ParseError {
                offset: 0,
                reason: format!(
                    "Type0 font '{}': DescendantFonts array is empty - must have at least 1 element",
                    base_font
                ),
            });
        }

        // Use first element (PDF spec: "Usually contains a single element") ~keep
        if array.len() > 1 {
            crate::diagnostics::diag_warn!(
                target: crate::LOG_TARGET_ROOT,
                operation = "parse_descendant_fonts",
                error_code = "extra_descendants",
                descendant_count = array.len(),
                "using first descendant font"
            );
        }

        // accept both indirect
        // references AND direct dictionary objects in DescendantFonts.
        // PDF spec §9.7.6 mandates indirect refs, but Persian / Farsi
        // PDFs from older XeTeX / pdfTeX writers (Nazanin, Yagut,
        // Mitra, Lotus fonts) commonly inline the CIDFont dict
        // directly. Older versions rejected the inline form with
        // "DescendantFonts[0] is not a reference" and fell back to
        // Identity-H, which emits CIDs as Latin-Extended-B garbage
        // instead of mapping through the CIDSystemInfo collection.
        // Accepting the inline form gets the parser past this gate;
        // bundling the official Adobe-Persian-1-UCS2 /
        // Adobe-Arabic-1-UCS2 CMap data is a separate follow-up. ~keep
        let cidfont_obj_owned;
        let cidfont_dict = match array[0].as_reference() {
            Some(cidfont_ref) => {
                cidfont_obj_owned = doc.load_object(cidfont_ref)?;
                cidfont_obj_owned.as_dict().ok_or_else(|| Error::ParseError {
                    offset: 0,
                    reason: format!("Type0 font '{}': CIDFont is not a dictionary", base_font),
                })?
            }
            None => {
                // Inline-dict path — accept it per §9.7.6 lenient
                // reader posture. ~keep
                crate::diagnostics::diag_warn!(
                    target: crate::LOG_TARGET_ROOT,
                    operation = "parse_descendant_fonts",
                    error_code = "inline_descendant",
                    "parsing inline descendant font"
                );
                array[0].as_dict().ok_or_else(|| Error::ParseError {
                    offset: 0,
                    reason: format!(
                        "Type0 font '{}': DescendantFonts[0] is neither a reference \
                         nor a dictionary",
                        base_font
                    ),
                })?
            }
        };

        let cid_font_type = cidfont_dict
            .get("Subtype")
            .and_then(|obj| obj.as_name())
            .ok_or_else(|| Error::ParseError {
                offset: 0,
                reason: format!("Type0 font '{}': CIDFont missing required /Subtype", base_font),
            })?
            .to_string();

        if cid_font_type != "CIDFontType0" && cid_font_type != "CIDFontType2" {
            return Err(Error::ParseError {
                offset: 0,
                reason: format!(
                    "Type0 font '{}': Invalid CIDFontType '{}' (must be CIDFontType0 or CIDFontType2)",
                    base_font, cid_font_type
                ),
            });
        }

        let cid_system_info = match Self::parse_cidsysteminfo(cidfont_dict, doc) {
            Ok(info) => Some(info),
            Err(error) => {
                crate::error::trace_recovery("parse_cid_system_info", &error);
                None
            }
        };

        let cid_to_gid_map = Self::resolve_cid_to_gid_map(cidfont_dict, &cid_font_type, base_font, doc);

        let dw_value = cidfont_dict.get("DW").and_then(|obj| {
            let resolved = if let Some(r) = obj.as_reference() {
                doc.load_object(r).ok()
            } else {
                Some(obj.clone())
            };
            resolved.and_then(|o| match &o {
                Object::Integer(i) => Some(*i as f32),
                Object::Real(r) => Some(*r as f32),
                _ => None,
            })
        });
        let has_explicit_dw = dw_value.is_some();
        let cid_default_width = dw_value.unwrap_or(1000.0);

        let resolved_cidfont_dict = if let Some(w_obj) = cidfont_dict.get("W") {
            if let Some(r) = w_obj.as_reference() {
                match doc.load_object(r) {
                    Ok(resolved) => {
                        let mut dict_clone = cidfont_dict.clone();
                        dict_clone.insert("W".to_string(), resolved);
                        std::borrow::Cow::Owned(dict_clone)
                    }
                    Err(error) => {
                        crate::error::trace_recovery("resolve_cid_widths", &error);
                        std::borrow::Cow::Borrowed(cidfont_dict)
                    }
                }
            } else {
                std::borrow::Cow::Borrowed(cidfont_dict)
            }
        } else {
            std::borrow::Cow::Borrowed(cidfont_dict)
        };
        let cid_widths = Self::parse_cid_widths(&resolved_cidfont_dict, base_font);

        if cid_widths.is_some() {
            tracing::debug!(
                "Font '{}': Parsed CID widths - {} entries, default width {}",
                base_font,
                cid_widths.as_ref().map(|m| m.len()).unwrap_or(0),
                cid_default_width
            );
        }

        let resolved_for_w2 = if let Some(w2_obj) = cidfont_dict.get("W2") {
            if let Some(r) = w2_obj.as_reference() {
                match doc.load_object(r) {
                    Ok(resolved) => {
                        let mut dict_clone = resolved_cidfont_dict.clone().into_owned();
                        dict_clone.insert("W2".to_string(), resolved);
                        std::borrow::Cow::Owned(dict_clone)
                    }
                    Err(error) => {
                        crate::error::trace_recovery("resolve_cid_vertical_metrics", &error);
                        resolved_cidfont_dict.clone()
                    }
                }
            } else {
                resolved_cidfont_dict.clone()
            }
        } else {
            resolved_cidfont_dict.clone()
        };
        let cid_vertical_metrics = Self::parse_cid_vertical_metrics(&resolved_for_w2, base_font);
        let cid_default_vertical_metrics = Self::parse_dw2(&resolved_for_w2);
        if cid_vertical_metrics.is_some() {
            tracing::debug!(
                "Font '{}': Parsed /W2 vertical metrics - {} entries, /DW2 defaults w1y={} v_x={} v_y={}",
                base_font,
                cid_vertical_metrics.as_ref().map(|m| m.len()).unwrap_or(0),
                cid_default_vertical_metrics.w1y,
                cid_default_vertical_metrics.v_x,
                cid_default_vertical_metrics.v_y,
            );
        }

        let (desc_has_font_program, descendant_embedded, from_font_file2) =
            Self::extract_embedded_font_from_descriptor(cidfont_dict, base_font, doc);
        let descendant_is_truetype = cid_font_type == "CIDFontType2" && from_font_file2;

        let (desc_raw_ascent, desc_raw_descent) = Self::read_raw_ascent_descent_from_descriptor(cidfont_dict, doc);

        Ok((
            cid_to_gid_map,
            cid_system_info,
            Some(cid_font_type),
            cid_widths,
            cid_default_width,
            has_explicit_dw,
            descendant_is_truetype,
            (desc_has_font_program, descendant_embedded),
            desc_raw_ascent,
            desc_raw_descent,
            cid_vertical_metrics,
            cid_default_vertical_metrics,
        ))
    }

    /// Resolves `/CIDToGIDMap` for a descendant CIDFont, moved verbatim out of
    /// [`Self::parse_descendant_fonts`]. `None` for CIDFontType0 (CFF/OpenType has no
    /// GID indirection); every failure path for CIDFontType2 (missing key, non-Identity
    /// name, non-name/non-reference value, unreadable stream, malformed stream length,
    /// empty stream) falls back to `CIDToGIDMap::Identity`, exactly as the inline
    /// version did. ~keep
    fn resolve_cid_to_gid_map(
        cidfont_dict: &HashMap<String, Object>,
        cid_font_type: &str,
        base_font: &str,
        doc: &PdfDocument,
    ) -> Option<CIDToGIDMap> {
        if cid_font_type != "CIDFontType2" {
            tracing::debug!(
                "Font '{}': CIDFontType0 (CFF/OpenType) - no CIDToGIDMap needed",
                base_font
            );
            return None;
        }

        let Some(cidtogid_obj) = cidfont_dict.get("CIDToGIDMap") else {
            tracing::debug!(
                "Font '{}': CIDToGIDMap not specified, defaulting to Identity",
                base_font
            );
            return Some(CIDToGIDMap::Identity);
        };

        if let Some(name) = cidtogid_obj.as_name() {
            if name == "Identity" {
                tracing::debug!("Font '{}': CIDToGIDMap is Identity", base_font);
            } else {
                crate::diagnostics::diag_warn!(
                    target: crate::LOG_TARGET_ROOT,
                    operation = "parse_cid_to_gid_map",
                    error_code = "invalid_map_name",
                    "using identity CID-to-GID map"
                );
            }
            return Some(CIDToGIDMap::Identity);
        }

        let Some(stream_ref) = cidtogid_obj.as_reference() else {
            crate::diagnostics::diag_warn!(
                target: crate::LOG_TARGET_ROOT,
                operation = "parse_cid_to_gid_map",
                error_code = "invalid_map_type",
                "using identity CID-to-GID map"
            );
            return Some(CIDToGIDMap::Identity);
        };

        let stream_data = doc
            .load_object(stream_ref)
            .inspect_err(|error| crate::error::trace_recovery("load_cid_to_gid_map", error))
            .ok()
            .and_then(|stream_obj| {
                doc.decode_stream_with_encryption(&stream_obj, stream_ref)
                    .inspect_err(|error| crate::error::trace_recovery("decode_cid_to_gid_map", error))
                    .ok()
            });

        let Some(stream_data) = stream_data else {
            return Some(CIDToGIDMap::Identity);
        };

        if stream_data.len() % 2 != 0 {
            crate::diagnostics::diag_warn!(
                target: crate::LOG_TARGET_ROOT,
                operation = "parse_cid_to_gid_map",
                error_code = "odd_stream_length",
                byte_count = stream_data.len(),
                "using identity CID-to-GID map"
            );
            return Some(CIDToGIDMap::Identity);
        }
        if stream_data.is_empty() {
            crate::diagnostics::diag_warn!(
                target: crate::LOG_TARGET_ROOT,
                operation = "parse_cid_to_gid_map",
                error_code = "empty_stream",
                byte_count = 0usize,
                "using identity CID-to-GID map"
            );
            return Some(CIDToGIDMap::Identity);
        }

        let num_entries = stream_data.len() / 2;
        let mut map = Vec::with_capacity(num_entries);
        for i in 0..num_entries {
            let gid = u16::from_be_bytes([stream_data[i * 2], stream_data[i * 2 + 1]]);
            map.push(gid);
        }
        tracing::debug!(
            "Font '{}': Loaded explicit CIDToGIDMap with {} entries",
            base_font,
            num_entries
        );
        Some(CIDToGIDMap::Explicit(map))
    }

    /// Read raw /Ascent and /Descent from a font dictionary's /FontDescriptor.
    /// Returns (raw_ascent, raw_descent) in PDF 1/1000-em units, or None if absent.
    /// Used to pull ascent/descent off a CIDFont descendant (§9.7.4 / Table 117).
    fn read_raw_ascent_descent_from_descriptor(
        font_dict: &HashMap<String, Object>,
        doc: &PdfDocument,
    ) -> (Option<f32>, Option<f32>) {
        let desc_obj = match font_dict.get("FontDescriptor") {
            Some(obj) => obj,
            None => return (None, None),
        };
        let desc = if let Some(r) = desc_obj.as_reference() {
            match doc.load_object(r) {
                Ok(obj) => obj,
                Err(_) => return (None, None),
            }
        } else {
            desc_obj.clone()
        };
        let desc_dict = match desc.as_dict() {
            Some(d) => d,
            None => return (None, None),
        };
        let read_f32 = |key: &str| -> Option<f32> {
            desc_dict.get(key).and_then(|o| {
                o.as_real()
                    .map(|r| r as f32)
                    .or_else(|| o.as_integer().map(|i| i as f32))
            })
        };
        (read_f32("Ascent"), read_f32("Descent"))
    }

    /// Extract embedded font data from a font dictionary's /FontDescriptor.
    /// Checks FontFile2 (TrueType), FontFile3 (CFF/OpenType), and FontFile (Type 1).
    /// The last element is whether the returned program is the /FontFile2 one.
    fn extract_embedded_font_from_descriptor(
        font_dict: &HashMap<String, Object>,
        base_font: &str,
        doc: &PdfDocument,
    ) -> (bool, Option<Arc<Vec<u8>>>, bool) {
        let Some(desc_obj) = font_dict.get("FontDescriptor") else {
            return (false, None, false);
        };
        let desc = if let Some(r) = desc_obj.as_reference() {
            match doc.load_object(r) {
                Ok(obj) => obj,
                Err(_) => return (false, None, false),
            }
        } else {
            desc_obj.clone()
        };
        let Some(desc_dict) = desc.as_dict() else {
            return (false, None, false);
        };

        let font_file_keys = ["FontFile2", "FontFile3", "FontFile"];
        // Key presence ≠ extraction success: callers gating on "the document
        // embeds its own outlines" must see `true` even when every present
        // stream fails to load/decode below. ~keep
        let has_font_program = font_file_keys.iter().any(|key| desc_dict.contains_key(*key));
        for key in &font_file_keys {
            if let Some(ff_obj) = desc_dict.get(*key) {
                let ff_ref = match ff_obj.as_reference() {
                    Some(r) => r,
                    None => continue,
                };
                let ff_stream = match doc.load_object(ff_ref) {
                    Ok(obj) => obj,
                    Err(error) => {
                        crate::error::trace_recovery("load_embedded_font_program", &error);
                        continue;
                    }
                };
                let font_data = match doc.decode_stream_with_encryption(&ff_stream, ff_ref) {
                    Ok(data) => data,
                    Err(error) => {
                        crate::error::trace_recovery("decode_embedded_font_program", &error);
                        continue;
                    }
                };
                if !font_data.is_empty() {
                    let font_data =
                        if *key == "FontFile3" && !font_data.is_empty() && font_data[0] == 1 && font_data.len() > 4 {
                            tracing::debug!(
                                "Font '{}': Wrapping raw CFF in OpenType container ({} bytes)",
                                base_font,
                                font_data.len()
                            );
                            wrap_cff_in_opentype(&font_data)
                        } else {
                            font_data
                        };
                    tracing::debug!(
                        "Font '{}': Extracted embedded font from {} ({} bytes)",
                        base_font,
                        key,
                        font_data.len()
                    );
                    return (has_font_program, Some(Arc::new(font_data)), *key == "FontFile2");
                }
            }
        }
        (has_font_program, None, false)
    }
}

/// Wrap raw CFF font data in a minimal OpenType container so ttf-parser can parse it.
/// Creates an OpenType font with `head` and `CFF ` tables (both required by ttf-parser).
fn wrap_cff_in_opentype(cff_data: &[u8]) -> Vec<u8> {
    let num_tables: u16 = 4;
    let search_range: u16 = 32;
    let entry_selector: u16 = 2;
    let range_shift: u16 = (num_tables * 16) - search_range;

    // The CFF's charstrings are drawn in its own /FontMatrix em, which subsetters
    // targeting a 2048-unit em set to 1/2048; the rasteriser scales outlines by
    // font_size / unitsPerEm read from this fabricated head. Only a uniform
    // scale is folded in; anything else keeps the CFF default of 1000. ~keep
    let units_per_em: u16 = crate::fonts::cff_encoding::parse_cff_font_matrix_scale(cff_data)
        .map(|sx| (1.0 / sx).round())
        .filter(|u| (16.0..=16384.0).contains(u))
        .map(|u| u as u16)
        .unwrap_or(1000);
    let [upem_hi, upem_lo] = units_per_em.to_be_bytes();

    let head_table: [u8; 54] = [
        0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x5F, 0x0F, 0x3C, 0xF5, 0x00, 0x0B,
        upem_hi, upem_lo, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0xFF, 0x38, 0xFF, 0x38, 0x03, 0xE8, 0x03, 0xE8, 0x00, 0x00, 0x00, 0x08, 0x00, 0x02, 0x00, 0x01, 0x00,
        0x00,
    ];

    let hhea_table: [u8; 36] = [
        0x00, 0x01, 0x00, 0x00, 0x03, 0x20, 0xFF, 0x38, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
    ];

    // Minimal maxp table (6 bytes for CFF fonts — version 0.5) ~keep
    let maxp_table: [u8; 6] = [0x00, 0x00, 0x50, 0x00, 0x01, 0x00];

    let header_size: u32 = 12 + (num_tables as u32) * 16;
    // Place tables: head, hhea, maxp, CFF (alphabetical by tag within each group) ~keep
    let head_offset = (header_size + 3) & !3;
    let head_len = head_table.len() as u32;
    let hhea_offset = ((head_offset + head_len) + 3) & !3;
    let hhea_len = hhea_table.len() as u32;
    let maxp_offset = ((hhea_offset + hhea_len) + 3) & !3;
    let maxp_len = maxp_table.len() as u32;
    let cff_offset = ((maxp_offset + maxp_len) + 3) & !3;
    let cff_len = cff_data.len() as u32;

    fn table_checksum(data: &[u8]) -> u32 {
        let mut sum: u32 = 0;
        for chunk in data.chunks(4) {
            let mut bytes = [0u8; 4];
            bytes[..chunk.len()].copy_from_slice(chunk);
            sum = sum.wrapping_add(u32::from_be_bytes(bytes));
        }
        sum
    }

    let mut out = Vec::with_capacity((cff_offset + cff_len) as usize);

    out.extend_from_slice(b"OTTO");
    out.extend_from_slice(&num_tables.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());

    // Table record: CFF (alphabetical order: CFF before head) ~keep
    out.extend_from_slice(b"CFF ");
    out.extend_from_slice(&table_checksum(cff_data).to_be_bytes());
    out.extend_from_slice(&cff_offset.to_be_bytes());
    out.extend_from_slice(&cff_len.to_be_bytes());

    out.extend_from_slice(b"head");
    out.extend_from_slice(&table_checksum(&head_table).to_be_bytes());
    out.extend_from_slice(&head_offset.to_be_bytes());
    out.extend_from_slice(&head_len.to_be_bytes());

    out.extend_from_slice(b"hhea");
    out.extend_from_slice(&table_checksum(&hhea_table).to_be_bytes());
    out.extend_from_slice(&hhea_offset.to_be_bytes());
    out.extend_from_slice(&hhea_len.to_be_bytes());

    out.extend_from_slice(b"maxp");
    out.extend_from_slice(&table_checksum(&maxp_table).to_be_bytes());
    out.extend_from_slice(&maxp_offset.to_be_bytes());
    out.extend_from_slice(&maxp_len.to_be_bytes());

    while out.len() < head_offset as usize {
        out.push(0);
    }
    out.extend_from_slice(&head_table);

    while out.len() < hhea_offset as usize {
        out.push(0);
    }
    out.extend_from_slice(&hhea_table);

    while out.len() < maxp_offset as usize {
        out.push(0);
    }
    out.extend_from_slice(&maxp_table);

    while out.len() < cff_offset as usize {
        out.push(0);
    }

    out.extend_from_slice(cff_data);

    out
}

impl FontInfo {
    /// Parse CIDFont /W array for glyph widths.
    ///
    /// Per PDF Spec ISO 32000-1:2008, Section 9.7.4.3, the /W array has two formats:
    /// - `c [w1 w2 ... wn]` - CID c has width w1, c+1 has width w2, etc.
    /// - `cfirst clast w` - CIDs from cfirst to clast all have width w
    ///
    /// These formats can be mixed in a single array.
    ///
    /// # Example /W array
    /// ```pdf
    /// /W [
    ///   1 [500 600 700] % CID 1=500, CID 2=600, CID 3=700
    ///   100 200 300 % CIDs 100-200 all have width 300
    /// ]
    /// ```
    /// Inspect a Type0 font's `/Encoding` object and resolve the writing
    /// mode it implies, plus the encoding name preserved for diagnostics.
    ///
    /// Returns a pair `(name, wmode)` where:
    /// - `name` is the predefined-CMap name when `/Encoding` is a `/Name`
    ///   atom (`Identity-H`, `Identity-V`, `UniJIS-UTF16-V`, …) or the
    ///   embedded CMap stream's `/CMapName` value when `/Encoding` is a
    ///   stream/dict reference.
    /// - `wmode` is `1` when the resolved name ends in `-V` or equals the
    ///   bare legacy `V`, or when the embedded CMap stream contains a
    ///   `/WMode 1 def` directive. `0` otherwise (including unknown).
    ///
    /// The two signals are surfaced separately so callers can apply the
    /// precedence rules from ISO 32000-1 §9.7.5.4: an embedded CMap stream's
    /// explicit `/WMode` overrides what the name might suggest.
    fn resolve_encoding_writing_mode(enc_obj: &Object, doc: &PdfDocument) -> (Option<String>, u8) {
        if let Some(name) = enc_obj.as_name() {
            let wmode = wmode_from_predefined_cmap_name(name);
            return (Some(name.to_string()), wmode);
        }

        let dict = enc_obj.as_dict();
        let name = dict
            .and_then(|d| d.get("CMapName"))
            .and_then(|n| n.as_name())
            .map(|s| s.to_string());

        // Try to decode the CMap stream and scan for /WMode. We swallow
        // decode errors here — if the stream cannot be decoded, the existing
        // `parse_encoding` path will eventually log it; for wmode detection
        // we silently fall back to the name-based signal. GH #1795: a
        // `/Differences` dictionary is not a stream, so only attempt this
        // when `/Encoding` actually is one — otherwise `decode_stream_data`
        // logs a spurious "dictionary used where stream expected" WARN for
        // a perfectly valid encoding dictionary. ~keep
        let stream_wmode = if matches!(enc_obj, Object::Stream { .. }) {
            match doc.decode_stream(enc_obj) {
                Ok(bytes) => {
                    let content = String::from_utf8_lossy(&bytes);
                    crate::fonts::cmap::parse_wmode_directive_public(&content)
                }
                Err(_) => None,
            }
        } else {
            None
        };
        let _ = doc;

        let name_wmode = name.as_deref().map(wmode_from_predefined_cmap_name).unwrap_or(0);
        let wmode = stream_wmode.unwrap_or(name_wmode);
        (name, wmode)
    }

    /// Parse `/DW2` from a CIDFont dictionary.
    ///
    /// Per ISO 32000-1 §9.7.4.3 the value is an array of two numbers:
    /// `[v_y_default w1y_default]`. Spec default when `/DW2` is absent is
    /// `[880 -1000]`. The default `v_x` is always `500` (half-em) — the spec
    /// does not provide a way to override it via `/DW2`.
    ///
    /// Returns the parsed defaults, or [`VerticalMetrics::SPEC_DEFAULT`] when
    /// `/DW2` is missing or malformed.
    fn parse_dw2(cidfont_dict: &HashMap<String, Object>) -> VerticalMetrics {
        let Some(dw2_obj) = cidfont_dict.get("DW2") else {
            return VerticalMetrics::SPEC_DEFAULT;
        };
        let Some(arr) = dw2_obj.as_array() else {
            return VerticalMetrics::SPEC_DEFAULT;
        };
        if arr.len() < 2 {
            return VerticalMetrics::SPEC_DEFAULT;
        }
        let v_y = match &arr[0] {
            Object::Integer(i) => *i as f32,
            Object::Real(r) => *r as f32,
            _ => return VerticalMetrics::SPEC_DEFAULT,
        };
        let w1y = match &arr[1] {
            Object::Integer(i) => *i as f32,
            Object::Real(r) => *r as f32,
            _ => return VerticalMetrics::SPEC_DEFAULT,
        };
        VerticalMetrics { w1y, v_x: 500.0, v_y }
    }

    /// Parse `/W2` (per-CID vertical metrics) from a CIDFont dictionary.
    ///
    /// Per ISO 32000-1 §9.7.4.3 the `/W2` array uses two forms, both of which
    /// may be intermixed within a single `/W2`:
    ///
    /// - Form A — explicit per-CID metrics:
    ///   `c [ w1y v_x v_y w1y v_x v_y … ]` — the inner array holds successive
    ///   `(w1y, v_x, v_y)` triples assigned to CIDs `c, c+1, c+2, …`.
    ///
    /// - Form B — range:
    ///   `c_first c_last w1y v_x v_y` — every CID in `c_first..=c_last`
    ///   shares the same `(w1y, v_x, v_y)`.
    ///
    /// Returns `None` when `/W2` is absent or empty, allowing callers to skip
    /// the HashMap allocation entirely on horizontal fonts.
    /// Applies the `/W2` array-form group `c [ w1y v_x v_y … ]` (Form A) for one CID
    /// range. Extracted verbatim from `parse_cid_vertical_metrics`'s `Object::Array`
    /// arm: every `break` in the original body only left the arm's own inner `while`
    /// loop, never the caller's outer loop, so this is pure code motion. ~keep
    fn apply_cid_vertical_metrics_triples(
        cid_start: u16,
        triples: &[Object],
        metrics: &mut HashMap<u16, VerticalMetrics>,
    ) {
        // Walk the inner array in groups of three. A triple is atomic: if any of its
        // three elements is non-numeric we drop the WHOLE triple (advance j+=3,
        // emitted+=1) so the CID alignment of the rest of the inner array is
        // preserved. The original implementation advanced j by 1 on a malformed
        // element, which silently shifted every subsequent CID by one slot. ~keep
        let mut j = 0;
        let mut emitted: u32 = 0;
        let read_num = |obj: &Object| -> Option<f32> {
            match obj {
                Object::Integer(v) => Some(*v as f32),
                Object::Real(v) => Some(*v as f32),
                _ => None,
            }
        };
        while j + 2 < triples.len() {
            let triple = (
                read_num(&triples[j]),
                read_num(&triples[j + 1]),
                read_num(&triples[j + 2]),
            );
            // Compute CID with overflow detection BEFORE writing. saturating_add(emitted)
            // would collapse every overflowing slot onto u16::MAX; instead we stop. ~keep
            let Some(cid) = (cid_start as u32).checked_add(emitted) else {
                crate::diagnostics::diag_warn!(
                    target: crate::LOG_TARGET_ROOT,
                    operation = "parse_cid_vertical_metrics",
                    error_code = "cid_overflow",
                    start_cid = cid_start,
                    emitted_count = emitted,
                    "stopping vertical metrics parsing"
                );
                break;
            };
            if cid > u16::MAX as u32 {
                crate::diagnostics::diag_warn!(
                    target: crate::LOG_TARGET_ROOT,
                    operation = "parse_cid_vertical_metrics",
                    error_code = "cid_out_of_range",
                    start_cid = cid_start,
                    emitted_count = emitted,
                    "stopping vertical metrics parsing"
                );
                break;
            }
            match triple {
                (Some(w1y), Some(v_x), Some(v_y)) => {
                    metrics.insert(cid as u16, VerticalMetrics { w1y, v_x, v_y });
                }
                _ => {
                    crate::diagnostics::diag_warn!(
                        target: crate::LOG_TARGET_ROOT,
                        operation = "parse_cid_vertical_metrics",
                        error_code = "invalid_metric_triple",
                        start_cid = cid_start,
                        emitted_count = emitted,
                        "skipping invalid vertical metric"
                    );
                }
            }
            emitted += 1;
            j += 3;
        }
    }

    fn parse_cid_vertical_metrics(
        cidfont_dict: &HashMap<String, Object>,
        _base_font: &str,
    ) -> Option<HashMap<u16, VerticalMetrics>> {
        let w2_obj = cidfont_dict.get("W2")?;
        let w2_array = w2_obj.as_array()?;

        if w2_array.is_empty() {
            return None;
        }

        let mut metrics: HashMap<u16, VerticalMetrics> = HashMap::new();
        let mut range_budget = MAX_CID_RANGE_INSERTS;
        let mut i = 0;

        while i < w2_array.len() {
            let cid_start = match &w2_array[i] {
                Object::Integer(c) => *c as u16,
                _ => {
                    crate::diagnostics::diag_warn!(
                        target: crate::LOG_TARGET_ROOT,
                        operation = "parse_cid_vertical_metrics",
                        error_code = "invalid_start_cid",
                        entry_index = i,
                        "skipping invalid vertical metrics entry"
                    );
                    i += 1;
                    continue;
                }
            };
            i += 1;

            if i >= w2_array.len() {
                break;
            }

            match &w2_array[i] {
                Object::Array(triples) => {
                    Self::apply_cid_vertical_metrics_triples(cid_start, triples, &mut metrics);
                    i += 1;
                }
                Object::Integer(cid_end_int) => {
                    let cid_end = *cid_end_int as u16;
                    i += 1;
                    if i + 2 >= w2_array.len() {
                        crate::diagnostics::diag_warn!(
                            target: crate::LOG_TARGET_ROOT,
                            operation = "parse_cid_vertical_metrics",
                            error_code = "truncated_range",
                            start_cid = cid_start,
                            "stopping truncated vertical metrics range"
                        );
                        break;
                    }
                    let read = |obj: &Object| -> Option<f32> {
                        match obj {
                            Object::Integer(v) => Some(*v as f32),
                            Object::Real(v) => Some(*v as f32),
                            _ => None,
                        }
                    };
                    let Some(w1y) = read(&w2_array[i]) else {
                        i += 3;
                        continue;
                    };
                    let Some(v_x) = read(&w2_array[i + 1]) else {
                        i += 3;
                        continue;
                    };
                    let Some(v_y) = read(&w2_array[i + 2]) else {
                        i += 3;
                        continue;
                    };
                    i += 3;
                    let metric = VerticalMetrics { w1y, v_x, v_y };
                    if !Self::spend_cid_range_budget(
                        &mut range_budget,
                        cid_start,
                        cid_end,
                        "parse_cid_vertical_metrics",
                    ) {
                        break;
                    }
                    for cid in cid_start..=cid_end {
                        #[cfg(test)]
                        CID_RANGE_INSERTS.set(CID_RANGE_INSERTS.get() + 1);
                        metrics.insert(cid, metric);
                    }
                }
                _ => {
                    crate::diagnostics::diag_warn!(
                        target: crate::LOG_TARGET_ROOT,
                        operation = "parse_cid_vertical_metrics",
                        error_code = "invalid_range_type",
                        start_cid = cid_start,
                        "skipping invalid vertical metrics range"
                    );
                    i += 1;
                }
            }
        }

        if metrics.is_empty() { None } else { Some(metrics) }
    }

    fn resolve_number(doc: &PdfDocument, obj: &Object) -> Option<f32> {
        match obj.as_reference() {
            Some(reference) => doc.load_number(reference),
            None => obj
                .as_integer()
                .map(|i| i as f32)
                .or_else(|| obj.as_real().map(|r| r as f32)),
        }
    }

    fn descriptor_missing_width(doc: &PdfDocument, font_dict: &HashMap<String, Object>) -> Option<f32> {
        let descriptor = font_dict.get("FontDescriptor")?;
        let descriptor = match descriptor.as_reference() {
            Some(reference) => doc.load_object(reference).ok()?,
            None => descriptor.clone(),
        };
        Self::resolve_number(doc, descriptor.as_dict()?.get("MissingWidth")?)
    }

    /// Charges one `cfirst clast` range against the per-font insert budget. Each range can touch 65536 CIDs, so
    /// an unbounded run of them costs billions of inserts into a map that never exceeds 65536 keys. ~keep
    fn spend_cid_range_budget(budget: &mut usize, cid_start: u16, cid_end: u16, operation: &'static str) -> bool {
        let span = (cid_end as usize).saturating_sub(cid_start as usize) + 1;
        if span > *budget {
            crate::diagnostics::diag_warn!(
                target: crate::LOG_TARGET_ROOT,
                operation,
                error_code = "range_budget_exhausted",
                "stopping CID range parsing after {MAX_CID_RANGE_INSERTS} expanded entries"
            );
            return false;
        }
        *budget -= span;
        true
    }

    /// Applies the `/W` array-form width group `c [w1 w2 …]` for one CID range.
    /// Extracted verbatim from `parse_cid_widths`'s `Object::Array` arm — no control
    /// flow crosses into the caller's loop, so this is pure code motion. ~keep
    fn apply_cid_width_array(cid_start: u16, width_array: &[Object], widths: &mut HashMap<u16, f32>) {
        for (j, width_obj) in width_array.iter().enumerate() {
            let width = match width_obj {
                Object::Integer(w) => *w as f32,
                Object::Real(w) => *w as f32,
                _ => continue,
            };
            let cid = cid_start.saturating_add(j as u16);
            widths.insert(cid, width);
        }
    }

    fn parse_cid_widths(cidfont_dict: &HashMap<String, Object>, _base_font: &str) -> Option<HashMap<u16, f32>> {
        let w_obj = cidfont_dict.get("W")?;
        let w_array = w_obj.as_array()?;

        if w_array.is_empty() {
            return None;
        }

        let mut widths: HashMap<u16, f32> = HashMap::new();
        let mut range_budget = MAX_CID_RANGE_INSERTS;
        let mut i = 0;

        while i < w_array.len() {
            let cid_start = match &w_array[i] {
                Object::Integer(c) => *c as u16,
                _ => {
                    crate::diagnostics::diag_warn!(
                        target: crate::LOG_TARGET_ROOT,
                        operation = "parse_cid_widths",
                        error_code = "invalid_start_cid",
                        entry_index = i,
                        "skipping invalid width entry"
                    );
                    i += 1;
                    continue;
                }
            };
            i += 1;

            if i >= w_array.len() {
                break;
            }

            // Second element is either:
            // - An array of widths (format: c [w1 w2 ...])
            // - An integer CID end (format: cfirst clast w) ~keep
            match &w_array[i] {
                Object::Array(width_array) => {
                    Self::apply_cid_width_array(cid_start, width_array, &mut widths);
                    i += 1;
                }
                Object::Integer(cid_end) => {
                    let cid_end = *cid_end as u16;
                    i += 1;

                    if i >= w_array.len() {
                        crate::diagnostics::diag_warn!(
                            target: crate::LOG_TARGET_ROOT,
                            operation = "parse_cid_widths",
                            error_code = "missing_range_width",
                            start_cid = cid_start,
                            end_cid = cid_end,
                            "stopping truncated width range"
                        );
                        break;
                    }

                    let width = match &w_array[i] {
                        Object::Integer(w) => *w as f32,
                        Object::Real(w) => *w as f32,
                        _ => {
                            crate::diagnostics::diag_warn!(
                                target: crate::LOG_TARGET_ROOT,
                                operation = "parse_cid_widths",
                                error_code = "invalid_range_width",
                                start_cid = cid_start,
                                end_cid = cid_end,
                                "skipping invalid width range"
                            );
                            i += 1;
                            continue;
                        }
                    };
                    i += 1;

                    if !Self::spend_cid_range_budget(&mut range_budget, cid_start, cid_end, "parse_cid_widths") {
                        break;
                    }
                    for cid in cid_start..=cid_end {
                        #[cfg(test)]
                        CID_RANGE_INSERTS.set(CID_RANGE_INSERTS.get() + 1);
                        widths.insert(cid, width);
                    }
                }
                _ => {
                    crate::diagnostics::diag_warn!(
                        target: crate::LOG_TARGET_ROOT,
                        operation = "parse_cid_widths",
                        error_code = "invalid_range_type",
                        start_cid = cid_start,
                        "skipping invalid width range"
                    );
                    i += 1;
                }
            }
        }

        if widths.is_empty() { None } else { Some(widths) }
    }

    /// Vertical advance and origin offset for a CID, in 1000ths-of-em.
    ///
    /// Lookup order:
    /// 1. Per-CID entry from `/W2` (if `cid_vertical_metrics` is populated).
    /// 2. `/DW2` defaults (`cid_default_vertical_metrics`).
    /// 3. Spec defaults from [`VerticalMetrics::SPEC_DEFAULT`] when the font
    ///    is not a CIDFont (e.g. simple Type1/TrueType): callers that
    ///    reach this with a non-Type0 font are degenerate, but returning
    ///    spec defaults is safe.
    ///
    /// This is the vertical counterpart to [`FontInfo::get_glyph_width`] and
    /// is read on the hot path of the renderer / extractor whenever
    /// `self.wmode == 1`.
    #[inline]
    pub fn get_vertical_metrics(&self, cid: u16) -> VerticalMetrics {
        if let Some(map) = &self.cid_vertical_metrics
            && let Some(&m) = map.get(&cid)
        {
            return m;
        }
        self.cid_default_vertical_metrics
    }

    /// If `dict` (an /Encoding dictionary) carries a /CMapName, resolves the Type0
    /// CMap-stream encoding case and returns `Some` of the result to return early;
    /// returns `None` when there is no /CMapName, telling the caller to continue with
    /// the /BaseEncoding + /Differences path. Extracted verbatim from `parse_encoding`
    /// — a pure early-return block, so wrapping it in `Option` preserves the original
    /// `return Ok(...)` behavior exactly. ~keep
    fn try_parse_cmap_stream_encoding(
        dict: &HashMap<String, Object>,
    ) -> Option<Result<(Encoding, HashMap<u8, String>, HashMap<u8, String>)>> {
        let cmap_name = dict.get("CMapName").and_then(|n| n.as_name())?;

        let is_adobe_collection = cmap_name.starts_with("Adobe-")
            && (cmap_name.contains("Japan")
                || cmap_name.contains("GB")
                || cmap_name.contains("CNS")
                || cmap_name.contains("Korea"));
        if is_adobe_collection {
            tracing::debug!(
                "Encoding is Adobe CMap stream (CMapName={:?}), treating as Identity",
                cmap_name
            );
            return Some(Ok((Encoding::Identity, HashMap::new(), HashMap::new())));
        }
        if cmap_name == "Identity-H" || cmap_name == "Identity-V" {
            return Some(Ok((Encoding::Identity, HashMap::new(), HashMap::new())));
        }
        tracing::debug!(
            "Encoding is custom CMap stream (CMapName={:?}), treating as Standard",
            cmap_name
        );
        Some(Ok((
            Encoding::Standard(cmap_name.to_string()),
            HashMap::new(),
            HashMap::new(),
        )))
    }

    /// Resolves the base `code → char` map an /Encoding dictionary's /Differences
    /// array (if any) is layered on top of: an explicit /BaseEncoding name, else the
    /// font program's built-in encoding (PDF Spec ISO 32000-1:2008 §9.6.6.1), else
    /// plain StandardEncoding. Extracted verbatim from `parse_encoding`. ~keep
    fn resolve_base_encoding_map(
        dict: &HashMap<String, Object>,
        doc: &PdfDocument,
        font_program_encoding: Option<&HashMap<u8, char>>,
        is_type3: bool,
    ) -> HashMap<u8, char> {
        if let Some(base_enc_obj) = dict.get("BaseEncoding") {
            let resolved_base = if let Some(obj_ref) = base_enc_obj.as_reference() {
                doc.load_object(obj_ref).ok()
            } else {
                None
            };
            let base_obj = resolved_base.as_ref().unwrap_or(base_enc_obj);

            let Some(base_name) = base_obj.as_name() else {
                return HashMap::new();
            };
            let mut map = HashMap::new();
            for code in 0u8..=255 {
                let Some(unicode_str) = standard_encoding_lookup(base_name, code) else {
                    continue;
                };
                let Some(ch) = unicode_str.chars().next() else {
                    continue;
                };
                map.insert(code, ch);
            }
            map
        } else if let Some(prog_enc) = font_program_encoding {
            // PDF Spec ISO 32000-1:2008, Section 9.6.6.1:
            // "If BaseEncoding is absent and the font has a built-in encoding,
            // the built-in encoding shall be used as the base encoding." ~keep
            prog_enc.clone()
        } else if is_type3 {
            // GH#1782: a Type 3 font has no implicit "built-in" character
            // set — every code is defined solely by /Differences (§9.6.5).
            // Defaulting unmapped codes to StandardEncoding invents a
            // plausible-looking ASCII punctuation character (codes 0x20-0x7E
            // land on real StandardEncoding glyphs) for a code that has no
            // font-defined meaning at all, masking a fabricated-mapping page
            // as ordinary text and shrinking the fabricated/total ratio used
            // to route such pages to OCR. An empty base map leaves every
            // code with no AGL-resolvable /Differences name mapped to
            // nothing, correctly signaling "no mapping" instead. ~keep
            HashMap::new()
        } else {
            let mut map = HashMap::new();
            for code in 0u8..=255 {
                let Some(unicode_str) = standard_encoding_lookup("StandardEncoding", code) else {
                    continue;
                };
                let Some(ch) = unicode_str.chars().next() else {
                    continue;
                };
                map.insert(code, ch);
            }
            map
        }
    }

    /// Applies an /Encoding dictionary's `/Differences` array (if present) on top of
    /// `encoding_map`, filling in `multi_char_map` (compound glyph names) and
    /// `diff_glyph_names` (the raw glyph name per code, for downstream punctuation
    /// recovery) as it goes. A no-op when `/Differences` is absent. Extracted verbatim
    /// from `parse_encoding`; no control flow crosses into the caller. ~keep
    fn apply_differences_array(
        dict: &HashMap<String, Object>,
        doc: &PdfDocument,
        encoding_map: &mut HashMap<u8, char>,
        multi_char_map: &mut HashMap<u8, String>,
        diff_glyph_names: &mut HashMap<u8, String>,
        is_type3: bool,
    ) {
        let Some(differences_obj) = dict.get("Differences") else {
            return;
        };
        tracing::debug!("Found /Differences array in encoding dictionary");

        let resolved_diff = if let Some(obj_ref) = differences_obj.as_reference() {
            doc.load_object(obj_ref).ok()
        } else {
            None
        };
        let diff_obj = resolved_diff.as_ref().unwrap_or(differences_obj);

        let Some(diff_array) = diff_obj.as_array() else {
            crate::diagnostics::diag_warn!(
                target: crate::LOG_TARGET_ROOT,
                operation = "parse_font_encoding",
                error_code = "invalid_differences_type",
                "ignoring malformed font differences"
            );
            return;
        };

        tracing::debug!("/Differences array has {} items", diff_array.len());
        let mut current_code: u32 = 0;

        for item in diff_array {
            let resolved_item = if let Some(obj_ref) = item.as_reference() {
                doc.load_object(obj_ref).ok()
            } else {
                None
            };
            let actual_item = resolved_item.as_ref().unwrap_or(item);

            match actual_item {
                Object::Integer(code) => {
                    current_code = *code as u32;
                }
                Object::Name(glyph_name) => {
                    // Retain the authoritative glyph name for this code
                    // (ISO 32000-1 §9.6.6.1, Table 114). Kept regardless
                    // of whether it resolves to a single/compound/unknown
                    // Unicode value, so the punctuation-recovery
                    // interceptions in `char_to_unicode` can consult it. ~keep
                    if current_code <= 255 {
                        diff_glyph_names.insert(current_code as u8, glyph_name.clone());
                    }
                    let components = glyph_name_components_to_string(glyph_name);
                    let single = match components {
                        Some(_) => None,
                        None => glyph_name_to_unicode(glyph_name),
                    };
                    if let Some(unicode_char) = single {
                        if current_code <= 255 {
                            encoding_map.insert(current_code as u8, unicode_char);
                            if is_ligature_char(unicode_char) {
                                tracing::debug!(
                                    "/Differences: code {} → /{} → '{}' (U+{:04X})",
                                    current_code,
                                    glyph_name,
                                    unicode_char,
                                    unicode_char as u32
                                );
                            }
                        }
                    } else if let Some(unicode_string) = components.or_else(|| glyph_name_to_unicode_string(glyph_name))
                    {
                        // Compound glyph name (e.g. f_f → "ff", f_f_i → "ffi")
                        // ~keep
                        if current_code <= 255 {
                            // Decoding checks the single-character map first; a compound replaces that entry. ~keep
                            encoding_map.remove(&(current_code as u8));
                            multi_char_map.insert(current_code as u8, unicode_string.clone());
                            tracing::debug!(
                                "/Differences: code {} → /{} → {:?} (compound)",
                                current_code,
                                glyph_name,
                                unicode_string
                            );
                        }
                    } else if let Ok(code) = u8::try_from(current_code)
                        // A Type 3 name selects a drawing procedure (§9.6.5), so a number in it says
                        // nothing about the character. Elsewhere the base encoding's letter wins. ~keep
                        && !is_type3
                        && !encoding_map.contains_key(&code)
                        && !multi_char_map.contains_key(&code)
                        && let Some(unicode_char) = decimal_glyph_name_to_unicode(glyph_name)
                    {
                        encoding_map.insert(code, unicode_char);
                    } else {
                        tracing::debug!(
                            "Unknown glyph name '{}' at code {} in /Differences array",
                            glyph_name,
                            current_code
                        );
                    }
                    current_code += 1;
                }
                _ => {
                    crate::diagnostics::diag_warn!(
                        target: crate::LOG_TARGET_ROOT,
                        operation = "parse_font_encoding",
                        error_code = "invalid_differences_entry",
                        "skipping malformed font encoding entry"
                    );
                }
            }
        }

        tracing::debug!("Parsed /Differences array with {} custom mappings", encoding_map.len());
    }

    /// Handles both named encodings (e.g., /WinAnsiEncoding) and encoding dictionaries
    /// with /Differences arrays that override specific character codes.
    ///
    /// # PDF Spec Reference
    ///
    /// ISO 32000-1:2008, Section 9.6.6.2 - Character Encoding
    ///
    /// A /Differences array has the format:
    /// ```pdf
    /// /Encoding <<
    ///     /BaseEncoding /WinAnsiEncoding
    ///     /Differences [code1 /name1 /name2 ... codeN /nameN ...]
    /// >>
    /// ```
    ///
    /// Where integers specify starting codes, and names specify glyphs for consecutive codes.
    ///
    /// The third element of the returned tuple is the `diff_glyph_names` side
    /// map: `code → /Differences glyph name` for simple fonts (empty otherwise).
    /// It retains the authoritative glyph *name* (not the resolved char) so the
    /// punctuation-recovery interceptions in `char_to_unicode` can consult it.
    fn parse_encoding(
        enc_obj: &Object,
        doc: &PdfDocument,
        font_program_encoding: Option<&HashMap<u8, char>>,
        is_type3: bool,
    ) -> Result<(Encoding, HashMap<u8, String>, HashMap<u8, String>)> {
        let empty_map = HashMap::new();
        if let Some(name) = enc_obj.as_name() {
            // Standard encoding names (no /Differences ⇒ no glyph-name side map) ~keep
            match name {
                "WinAnsiEncoding" => Ok((
                    Encoding::Standard("WinAnsiEncoding".to_string()),
                    empty_map,
                    HashMap::new(),
                )),
                "MacRomanEncoding" => Ok((
                    Encoding::Standard("MacRomanEncoding".to_string()),
                    empty_map,
                    HashMap::new(),
                )),
                "MacExpertEncoding" => Ok((
                    Encoding::Standard("MacExpertEncoding".to_string()),
                    empty_map,
                    HashMap::new(),
                )),
                "Identity-H" | "Identity-V" => Ok((Encoding::Identity, empty_map, HashMap::new())),
                _ => Ok((Encoding::Standard(name.to_string()), empty_map, HashMap::new())),
            }
        } else if let Some(dict) = enc_obj.as_dict() {
            // Check if this is a CMap stream (Type0 font encoding reference)
            // Per PDF Spec §9.7.5.2, Type0 fonts can reference a CMap stream
            // via /Encoding. For known Adobe character collections (Japan1, GB1,
            // CNS1, Korea1), these define charcode→CID identity mappings and we
            // can resolve CIDs via predefined CID-to-Unicode tables.
            // For custom CMaps (e.g., "Prince-ArialMT-H"), we preserve the default
            // behavior since we can't parse arbitrary CMap programs yet. ~keep
            if let Some(result) = Self::try_parse_cmap_stream_encoding(dict) {
                return result;
            }

            let mut multi_char_map: HashMap<u8, String> = HashMap::new();
            let mut diff_glyph_names: HashMap<u8, String> = HashMap::new();

            let mut encoding_map: HashMap<u8, char> =
                Self::resolve_base_encoding_map(dict, doc, font_program_encoding, is_type3);

            Self::apply_differences_array(
                dict,
                doc,
                &mut encoding_map,
                &mut multi_char_map,
                &mut diff_glyph_names,
                is_type3,
            );

            if !encoding_map.is_empty() || !multi_char_map.is_empty() || is_type3 {
                // GH#1782: an empty `encoding_map`/`multi_char_map` for a Type 3
                // font (every /Differences glyph name failed to resolve) must
                // stay `Encoding::Custom` with nothing in it, not fall through
                // to `Encoding::Standard("StandardEncoding")` below — the
                // `Standard` variant's `char_to_unicode` branch runs a raw
                // `standard_encoding_lookup` for ANY code, reintroducing the
                // exact fabricated ASCII-punctuation guess
                // `resolve_base_encoding_map` was just taught to withhold. ~keep
                Ok((Encoding::Custom(encoding_map), multi_char_map, diff_glyph_names))
            } else {
                Ok((
                    Encoding::Standard("StandardEncoding".to_string()),
                    HashMap::new(),
                    diff_glyph_names,
                ))
            }
        } else {
            Ok((
                Encoding::Standard("StandardEncoding".to_string()),
                HashMap::new(),
                HashMap::new(),
            ))
        }
    }

    /// Map a character code to a Unicode string.
    ///
    /// Priority:
    /// 1. ToUnicode CMap (most accurate)
    /// 2. Built-in encoding
    /// 3. Symbol font encoding (for Symbol/ZapfDingbats fonts)
    /// 4. Ligature expansion (for ligature characters)
    /// 5. Identity mapping (as fallback)
    ///
    /// # Arguments
    ///
    /// * `char_code` - The character code from the PDF content stream
    ///
    /// # Returns
    ///
    /// The Unicode string for this character, or None if no mapping exists.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use xberg_native_pdf::fonts::FontInfo;
    /// # fn example(font: &FontInfo) {
    /// if let Some(unicode) = font.char_to_unicode(0x41) {
    ///     println!("Character: {}", unicode); // Should print "A"
    /// }
    /// # }
    /// ```
    /// Convert a character code to Unicode string.
    ///
    /// Per PDF Spec ISO 32000-1:2008, Section 9.10.2 "Mapping Character Codes to Unicode Values":
    ///
    /// Priority order (STRICTLY FOLLOWED):
    /// 1. ToUnicode CMap (if present) - highest priority, NO EXCEPTIONS
    /// 2. Predefined encodings for simple fonts with standard glyphs
    /// 3. Font descriptor's symbolic flag + built-in encoding (e.g., Symbol, ZapfDingbats)
    /// 4. Font's /Encoding + /Differences
    ///
    /// IMPORTANT: We do NOT apply heuristics to override ToUnicode. If the PDF has
    /// a buggy ToUnicode CMap, that is a PDF authoring error, not our responsibility
    /// to "fix" by guessing what the author meant.
    /// Resolve a Type0 character code (from the content stream) to its CID.
    ///
    /// GH #1631: a Type0/CIDFont font maps character codes to CIDs through a
    /// CMap, and CIDs to glyph metrics through `/W`/`/DW` — two distinct
    /// steps. Callers that skip the first and feed a raw character code
    /// into [`Self::get_glyph_width`] get systematically wrong widths on
    /// any Type0 font that is not Identity-H/V.
    ///
    /// Resolution order:
    ///
    /// 1. An embedded `/Encoding` CMap stream with real `begincidrange`/
    ///    `begincidchar` data ([`Self::embedded_cid_map`]) — the actual
    ///    PDF-authored mapping, so it takes precedence over everything
    ///    else. A code outside every declared range/char returns CID `0`
    ///    (`.notdef`) rather than falling through to a guess: for a real,
    ///    intentionally partial embedded CMap, the code truly has no CID.
    /// 2. `Encoding::Identity` (`Identity-H`/`Identity-V`, or an
    ///    Adobe-collection stream this crate already treats as identity):
    ///    CID == code, per ISO 32000-1 §9.7.5.2.
    /// 3. A named predefined CMap recognised as one of the Unicode-keyed
    ///    `Uni*-UCS2-*` / `Uni*-UTF16-*` family: the code IS the UCS-2/BMP
    ///    Unicode value of the intended character, so the CID is looked up
    ///    by inverting the vendored CID→Unicode table for the font's
    ///    character collection (`/CIDSystemInfo` `Ordering` when present,
    ///    else derived from the CMap name). A `Uni*-UTF8-*` code is first
    ///    decoded from UTF-8 to that Unicode value.
    /// 4. Anything else — legacy multi-byte predefined CMaps this crate has
    ///    no table for (`90ms-RKSJ-H`, `GBK-EUC-H`, `B5-H`, …), or an unrecognised embedded CMap that parsed to no usable
    ///    data. There is no honest CID to produce here; this preserves the
    ///    long-standing code-as-CID behaviour (still wrong for these fonts,
    ///    but not made *newly* wrong by this change) and logs once per
    ///    font so the limitation is diagnosable rather than silent.
    pub fn code_to_cid(&self, code: u32) -> u16 {
        if let Some(cid_map) = &self.embedded_cid_map {
            return cid_map.lookup(code).unwrap_or(0);
        }
        match &self.encoding {
            Encoding::Identity => u16::try_from(code).unwrap_or(0),
            Encoding::Standard(name) => {
                if UTF8_PREDEFINED_CMAP_NAMES.contains(&name.as_str()) {
                    // As for the UCS-2 family below, a code that decodes to no CID takes CID 0. ~keep
                    return utf8_code_scalar(code)
                        .and_then(|unicode| {
                            unicode_keyed_predefined_collection(name, self.cid_system_info.as_ref())?
                                .unicode_to_cid(unicode)
                        })
                        .unwrap_or(0);
                }
                if let Some(collection) = unicode_keyed_predefined_collection(name, self.cid_system_info.as_ref())
                    && let Some(cid) = collection.unicode_to_cid(code)
                {
                    return cid;
                }
                if is_unicode_keyed_predefined_cmap_name(name) {
                    // Recognised as UCS2/UTF16-family by name but no CID
                    // collection could be resolved (unknown ordering, code
                    // outside the table) — CID 0 lets /DW apply rather than
                    // guessing with the raw code. ~keep
                    return 0;
                }
                warn_unsupported_predefined_cmap_once(name, &self.base_font);
                u16::try_from(code).unwrap_or(0)
            }
            _ => u16::try_from(code).unwrap_or(0),
        }
    }

    /// Whether [`Self::code_to_cid`] resolves this Type0 font's codes to CIDs
    /// rather than returning the raw code. `false` for a predefined CMap this
    /// crate carries no table for (`90ms-RKSJ-H`, `GBK-EUC-H`, ...), where the
    /// code is not a CID and CID-keyed glyph lookups would select wrong glyphs.
    pub(crate) fn resolves_codes_to_cids(&self) -> bool {
        self.embedded_cid_map.is_some()
            || match &self.encoding {
                Encoding::Standard(name) => {
                    is_unicode_keyed_predefined_cmap_name(name) || UTF8_PREDEFINED_CMAP_NAMES.contains(&name.as_str())
                }
                _ => true,
            }
    }

    /// [`Self::code_to_cid`], guarded for callers that read a raw
    /// content-stream code (from `TextCharIter`/`char_codes_with_len`) without
    /// already knowing whether this font is Type0.
    ///
    /// A non-Type0 (simple) font has no code→CID step at all — `code`
    /// (truncated to `u16`) is its own width-table key — so this returns it
    /// unchanged. Calling `code_to_cid` directly on a simple font would
    /// misinterpret its ordinary `/Encoding` name (e.g. `WinAnsiEncoding`)
    /// as an unrecognised *predefined CID CMap* and spuriously log the
    /// "unsupported predefined CMap" warning meant for CID fonts (GH
    /// #1631). Every call site that does not already sit inside a
    /// `subtype == "Type0"` branch should use this instead.
    pub fn code_to_cid_if_type0(&self, code: u32) -> u16 {
        if self.subtype == "Type0" {
            self.code_to_cid(code)
        } else {
            u16::try_from(code).unwrap_or(0)
        }
    }

    /// Get glyph width for a character code.
    ///
    /// Returns width in 1000ths of em (PDF units) per PDF Spec ISO 32000-1:2008, Section 9.7.4.
    /// Must be multiplied by (font_size / 1000) to get actual width in user space units.
    ///
    /// For a Type0 (CID) font, `char_code` must already be a **CID**, not a
    /// raw content-stream character code — see [`Self::code_to_cid`] for the
    /// step this method deliberately does not perform (GH #1631).
    ///
    /// # Arguments
    ///
    /// * `char_code` - Character code from PDF content stream (e.g., byte value from Tj/TJ operator)
    ///
    /// # Returns
    ///
    /// Width in 1000ths of em. Returns `default_width` if the character code is not
    /// in the widths array or if widths are not available for this font.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use xberg_native_pdf::fonts::FontInfo;
    ///
    /// # fn example(font: &FontInfo) {
    /// // Get width for character 'A' (code 65)
    /// let width = font.get_glyph_width(65);
    /// let font_size = 12.0;
    /// let actual_width = width * font_size / 1000.0;
    /// println!("Width of 'A' at 12pt: {:.2}pt", actual_width);
    /// # }
    /// ```
    pub fn get_glyph_width(&self, char_code: u16) -> f32 {
        // For Type0 (CID) fonts, use /W array then fall back to /DW (cid_default_width).
        // F15 fix: when /DW was NOT explicitly set (has_explicit_dw=false) and the char
        // code has no entry in /W, fall through to default_width instead of returning
        // the spec-default 1000.
        // NOTE: ISO 32000-1 §9.7.4 Table 117 specifies the default for a missing /DW
        // as 1000 units. This implementation intentionally deviates from that default
        // because many non-fullwidth CID fonts omit /DW; returning 1000 for their glyphs
        // over-estimates widths and disables the gap-correction heuristic. Purely
        // fullwidth CJK fonts that omit /DW may have glyph widths under-estimated as
        // a consequence — an acceptable trade-off for the common mixed-script case. ~keep
        if self.subtype == "Type0" {
            if let Some(cid_widths) = &self.cid_widths
                && let Some(&width) = cid_widths.get(&char_code)
            {
                return width;
            }
            if self.has_explicit_dw {
                return self.cid_default_width;
            }
            // Fall through to default_width — same path as simple fonts without /Widths. ~keep
        }

        if let Some(widths) = &self.widths
            && let Some(first_char) = self.first_char
        {
            let index = char_code as i32 - first_char as i32;
            if index >= 0 && (index as usize) < widths.len() {
                return widths[index as usize];
            }
        }
        if let Some(w) = self.get_standard_font_width(char_code) {
            return w;
        }
        self.default_width
    }

    /// Look up width from standard 14 font metrics when /Widths array is absent
    /// or the char code falls outside the [FirstChar, LastChar] range.
    fn get_standard_font_width(&self, char_code: u16) -> Option<f32> {
        // If a /Widths array covers this specific char code, trust it — don't override
        // with standard metrics. For chars OUTSIDE the range (including the common case
        // where space U+0020 = 32 is below a FirstChar like 66) we prefer named-font
        // metrics over the generic default_width (500), which is often too wide. ~keep
        if let Some(widths) = &self.widths
            && let Some(first_char) = self.first_char
        {
            let index = char_code as i32 - first_char as i32;
            if index >= 0 && (index as usize) < widths.len() {
                return None;
            }
        }
        self.get_standard_font_intrinsic_width(char_code)
    }

    fn get_standard_font_intrinsic_width(&self, char_code: u16) -> Option<f32> {
        // The name classification below is a pure function of `base_font`, but
        // this runs once per glyph — so it is resolved once and memoized. ~keep
        let std14 = (*self.std14_memo.get_or_init(|| self.classify_std14()))?;
        let is_bold = std14.is_bold;
        if std14.is_courier {
            return Some(600.0);
        }
        let is_times = std14.is_times;
        let code = char_code as u8;
        if let Some(w) = self.winansi_punctuation_width(std14, is_times, is_bold, code) {
            return Some(w);
        }
        if self.decodes_to_spacing_accent(code) {
            return Some(SPACING_ACCENT_WIDTH);
        }
        self.std14_width(std14, is_times, is_bold, code)
    }

    /// Whether `code` decodes to a spacing accent glyph in this font's encoding, whichever
    /// code the encoding gives it: `/BaseEncoding` dictionaries, StandardEncoding (acute at
    /// 194) and MacRomanEncoding (acute at 171) place the accents elsewhere than WinAnsi.
    /// ASCII `^` and `~` are full-width characters, not accents, and keep their widths.
    fn decodes_to_spacing_accent(&self, code: u8) -> bool {
        const ACCENTS: [char; 13] = [
            '\u{0060}', '\u{00B4}', '\u{00A8}', '\u{00AF}', '\u{00B8}', '\u{02C6}', '\u{02DC}', '\u{02DA}', '\u{02D8}',
            '\u{02D9}', '\u{02DD}', '\u{02DB}', '\u{02C7}',
        ];
        match &self.encoding {
            // The per-family tables already measure the ASCII range of a named encoding;
            // MacRomanEncoding's 96 is the grave, StandardEncoding's is `quoteleft`. ~keep
            Encoding::Standard(name) if code > 126 || (code == 96 && name == "MacRomanEncoding") => {
                standard_encoding_lookup(name, code).is_some_and(|glyph| {
                    let mut glyphs = glyph.chars();
                    matches!((glyphs.next(), glyphs.next()), (Some(accent), None) if ACCENTS.contains(&accent))
                })
            }
            Encoding::Custom(map) => map.get(&code).is_some_and(|glyph| ACCENTS.contains(glyph)),
            Encoding::Standard(_) | Encoding::Identity => false,
        }
    }

    /// Standard-14 widths for the WinAnsi punctuation above ASCII.
    ///
    /// The per-family tables in [`Self::std14_width`] stop at 126, so an en dash
    /// (150) or em dash (151) would fall through to the generic `default_width`.
    /// Values are the Adobe Core-14 AFM advances. WinAnsiEncoding names these
    /// glyphs at these codes; StandardEncoding is admitted because Annex D.2
    /// leaves 128..=159 unused there, so a byte in that range against a
    /// Standard-14 font is a producer writing CP1252. MacRomanEncoding defines
    /// that range and any `/Differences` is custom, so both keep the previous
    /// behaviour. ~keep
    fn winansi_punctuation_width(&self, std14: Std14Flags, is_times: bool, is_bold: bool, code: u8) -> Option<f32> {
        let is_italic = std14.is_italic || std14.is_bold_italic;
        let endash = if is_times { 500.0 } else { 556.0 };
        let emdash = if is_times && is_italic && !is_bold {
            889.0
        } else {
            1000.0
        };
        let ellipsis = emdash;
        let quotedbl = match (is_times, is_bold, is_italic) {
            (true, false, true) => 556.0,
            (true, true, _) => 500.0,
            (true, _, _) => 444.0,
            (false, true, _) => 500.0,
            (false, false, _) => 333.0,
        };
        let quotesingle = if is_times {
            333.0
        } else if is_bold {
            278.0
        } else {
            222.0
        };
        // Code 39 is `quotesingle` and 96 `grave` in WinAnsi, not the
        // `quoteright`/`quoteleft` the StandardEncoding tables give them. ~keep
        let ascii_quotesingle = match (is_times, is_bold, is_italic) {
            (true, false, false) => 180.0,
            (true, false, true) => 214.0,
            (true, true, _) => 278.0,
            (false, true, _) => 238.0,
            (false, false, _) => 191.0,
        };
        let Encoding::Standard(name) = &self.encoding else {
            return None;
        };
        Some(match (name.as_str(), code) {
            ("WinAnsiEncoding", 150) => endash,
            ("WinAnsiEncoding", 151) => emdash,
            ("WinAnsiEncoding", 133) => ellipsis,
            ("WinAnsiEncoding", 149) => 350.0,
            ("WinAnsiEncoding", 145 | 146) => quotesingle,
            ("WinAnsiEncoding", 147 | 148) => quotedbl,
            ("WinAnsiEncoding", 39) => ascii_quotesingle,
            ("WinAnsiEncoding", 96) => 333.0,
            ("StandardEncoding", 177) => endash,
            ("StandardEncoding", 208) => emdash,
            ("StandardEncoding", 188) => ellipsis,
            ("StandardEncoding", 183) => 350.0,
            ("StandardEncoding", 170) => quotedbl,
            ("StandardEncoding", 186) => quotedbl,
            _ => return None,
        })
    }

    /// Classify `base_font` against the Standard-14 set (ISO 32000-1 Annex D).
    /// `None` when the font is not one of the width-bearing standard families.
    fn classify_std14(&self) -> Option<Std14Flags> {
        // F13 fix: use exact match against the canonical 14 standard PDF font names
        // after stripping any SUBSET+ prefix (e.g. "ABCDEF+Helvetica" → "Helvetica").
        // `contains` would incorrectly match "HelveticaCorp-Custom" as Helvetica. ~keep
        let raw_name = &self.base_font;
        let name: &str = if let Some(idx) = raw_name.find('+') {
            // Strip subset prefix: the part after '+' is the actual font name ~keep
            let suffix = &raw_name[idx + 1..];
            if suffix.is_empty() { raw_name } else { suffix }
        } else {
            raw_name
        };
        // Canonical Standard-14 font names per ISO 32000-1 Annex D.
        // "Helvetica-Oblique" is the name used by virtually all real-world PDFs;
        // the spec's canonical PostScript name is "HelveticaOblique" (no hyphen).
        // Both are accepted. ~keep
        const STANDARD_14: &[&str] = &[
            "Courier",
            "Courier-Bold",
            "Courier-BoldOblique",
            "Courier-Oblique",
            "Helvetica",
            "Helvetica-Bold",
            "Helvetica-BoldOblique",
            "Helvetica-Oblique",
            "HelveticaOblique",
            "Times-Roman",
            "Times-Bold",
            "Times-BoldItalic",
            "Times-Italic",
            "Symbol",
            "ZapfDingbats",
        ];
        if !STANDARD_14.contains(&name) {
            return None;
        }
        let is_times = name.starts_with("Times");
        let is_helvetica = name.starts_with("Helvetica");
        let is_courier = name.starts_with("Courier");

        if !is_times && !is_helvetica && !is_courier {
            return None;
        }

        Some(Std14Flags {
            is_times,
            is_courier,
            is_bold: name.contains("Bold"),
            is_bold_italic: name.contains("BoldItalic"),
            is_helvetica,
            is_italic: name.contains("Italic"),
        })
    }

    /// Standard-14 width tables, keyed off the memoized classification.
    fn std14_width(&self, std14: Std14Flags, is_times: bool, is_bold: bool, code: u8) -> Option<f32> {
        // Times-Roman / Times-Bold / Times-BoldItalic standard widths (Adobe AFM metrics) ~keep
        if is_times {
            if std14.is_bold_italic {
                // Times-BoldItalic widths (Adobe Core 14 Fonts AFM). ~keep
                return Some(match code {
                    32 => 250.0,
                    33 => 389.0,
                    34 => 555.0,
                    35 => 500.0,
                    36 => 500.0,
                    37 => 833.0,
                    38 => 778.0,
                    39 => 333.0,
                    40 => 333.0,
                    41 => 333.0,
                    42 => 500.0,
                    43 => 570.0,
                    44 => 250.0,
                    45 => 333.0,
                    46 => 250.0,
                    47 => 278.0,
                    48..=57 => 500.0,
                    58 => 333.0,
                    59 => 333.0,
                    60 => 570.0,
                    61 => 570.0,
                    62 => 570.0,
                    63 => 500.0,
                    64 => 832.0,
                    65 => 667.0,
                    66 => 667.0,
                    67 => 667.0,
                    68 => 722.0,
                    69 => 667.0,
                    70 => 667.0,
                    71 => 722.0,
                    72 => 778.0,
                    73 => 389.0,
                    74 => 500.0,
                    75 => 667.0,
                    76 => 611.0,
                    77 => 889.0,
                    78 => 722.0,
                    79 => 722.0,
                    80 => 611.0,
                    81 => 722.0,
                    82 => 667.0,
                    83 => 556.0,
                    84 => 611.0,
                    85 => 722.0,
                    86 => 667.0,
                    87 => 889.0,
                    88 => 667.0,
                    89 => 611.0,
                    90 => 611.0,
                    91 => 333.0,
                    92 => 278.0,
                    93 => 333.0,
                    94 => 570.0,
                    95 => 500.0,
                    96 => 333.0,
                    97 => 500.0,
                    98 => 500.0,
                    99 => 444.0,
                    100 => 500.0,
                    101 => 444.0,
                    102 => 333.0,
                    103 => 500.0,
                    104 => 556.0,
                    105 => 278.0,
                    106 => 278.0,
                    107 => 500.0,
                    108 => 278.0,
                    109 => 778.0,
                    110 => 556.0,
                    111 => 500.0,
                    112 => 500.0,
                    113 => 500.0,
                    114 => 389.0,
                    115 => 389.0,
                    116 => 278.0,
                    117 => 556.0,
                    118 => 444.0,
                    119 => 667.0,
                    120 => 500.0,
                    121 => 444.0,
                    122 => 389.0,
                    123 => 348.0,
                    124 => 220.0,
                    125 => 348.0,
                    126 => 570.0,
                    _ => return None,
                });
            }
            if is_bold {
                // Times-Bold widths (Adobe Core 14 Fonts AFM). ~keep
                return Some(match code {
                    32 => 250.0,
                    33 => 333.0,
                    34 => 555.0,
                    35 => 500.0,
                    36 => 500.0,
                    37 => 1000.0,
                    38 => 833.0,
                    39 => 333.0,
                    40 => 333.0,
                    41 => 333.0,
                    42 => 500.0,
                    43 => 570.0,
                    44 => 250.0,
                    45 => 333.0,
                    46 => 250.0,
                    47 => 278.0,
                    48..=57 => 500.0,
                    58 => 333.0,
                    59 => 333.0,
                    60 => 570.0,
                    61 => 570.0,
                    62 => 570.0,
                    63 => 500.0,
                    64 => 930.0,
                    65 => 722.0,
                    66 => 667.0,
                    67 => 722.0,
                    68 => 722.0,
                    69 => 667.0,
                    70 => 611.0,
                    71 => 778.0,
                    72 => 778.0,
                    73 => 389.0,
                    74 => 500.0,
                    75 => 778.0,
                    76 => 667.0,
                    77 => 944.0,
                    78 => 722.0,
                    79 => 778.0,
                    80 => 611.0,
                    81 => 778.0,
                    82 => 722.0,
                    83 => 556.0,
                    84 => 667.0,
                    85 => 722.0,
                    86 => 722.0,
                    87 => 1000.0,
                    88 => 722.0,
                    89 => 722.0,
                    90 => 667.0,
                    91 => 333.0,
                    92 => 278.0,
                    93 => 333.0,
                    94 => 581.0,
                    95 => 500.0,
                    96 => 333.0,
                    97 => 500.0,
                    98 => 556.0,
                    99 => 444.0,
                    100 => 556.0,
                    101 => 444.0,
                    102 => 333.0,
                    103 => 500.0,
                    104 => 556.0,
                    105 => 278.0,
                    106 => 333.0,
                    107 => 556.0,
                    108 => 278.0,
                    109 => 833.0,
                    110 => 556.0,
                    111 => 500.0,
                    112 => 556.0,
                    113 => 556.0,
                    114 => 444.0,
                    115 => 389.0,
                    116 => 333.0,
                    117 => 556.0,
                    118 => 500.0,
                    119 => 722.0,
                    120 => 500.0,
                    121 => 500.0,
                    122 => 444.0,
                    123 => 394.0,
                    124 => 220.0,
                    125 => 394.0,
                    126 => 520.0,
                    _ => return None,
                });
            }
            if std14.is_italic {
                // Times-Italic widths (Adobe Core 14 Fonts AFM). ~keep
                return Some(match code {
                    32 => 250.0,
                    33 => 333.0,
                    34 => 420.0,
                    35 => 500.0,
                    36 => 500.0,
                    37 => 833.0,
                    38 => 778.0,
                    39 => 333.0,
                    40 => 333.0,
                    41 => 333.0,
                    42 => 500.0,
                    43 => 675.0,
                    44 => 250.0,
                    45 => 333.0,
                    46 => 250.0,
                    47 => 278.0,
                    48..=57 => 500.0,
                    58 => 333.0,
                    59 => 333.0,
                    60 => 675.0,
                    61 => 675.0,
                    62 => 675.0,
                    63 => 500.0,
                    64 => 920.0,
                    65 => 611.0,
                    66 => 611.0,
                    67 => 667.0,
                    68 => 722.0,
                    69 => 611.0,
                    70 => 611.0,
                    71 => 722.0,
                    72 => 722.0,
                    73 => 333.0,
                    74 => 444.0,
                    75 => 667.0,
                    76 => 556.0,
                    77 => 833.0,
                    78 => 667.0,
                    79 => 722.0,
                    80 => 611.0,
                    81 => 722.0,
                    82 => 611.0,
                    83 => 500.0,
                    84 => 556.0,
                    85 => 722.0,
                    86 => 611.0,
                    87 => 833.0,
                    88 => 611.0,
                    89 => 556.0,
                    90 => 556.0,
                    91 => 389.0,
                    92 => 278.0,
                    93 => 389.0,
                    94 => 422.0,
                    95 => 500.0,
                    96 => 333.0,
                    97 => 500.0,
                    98 => 500.0,
                    99 => 444.0,
                    100 => 500.0,
                    101 => 444.0,
                    102 => 278.0,
                    103 => 500.0,
                    104 => 500.0,
                    105 => 278.0,
                    106 => 278.0,
                    107 => 444.0,
                    108 => 278.0,
                    109 => 722.0,
                    110 => 500.0,
                    111 => 500.0,
                    112 => 500.0,
                    113 => 500.0,
                    114 => 389.0,
                    115 => 389.0,
                    116 => 278.0,
                    117 => 500.0,
                    118 => 444.0,
                    119 => 667.0,
                    120 => 444.0,
                    121 => 444.0,
                    122 => 389.0,
                    123 => 400.0,
                    124 => 275.0,
                    125 => 400.0,
                    126 => 541.0,
                    _ => return None,
                });
            }
            return Some(match code {
                32 => 250.0,
                33 => 333.0,
                34 => 408.0,
                35 => 500.0,
                36 => 500.0,
                37 => 833.0,
                38 => 778.0,
                39 => 333.0,
                40 => 333.0,
                41 => 333.0,
                42 => 500.0,
                43 => 564.0,
                44 => 250.0,
                45 => 333.0,
                46 => 250.0,
                47 => 278.0,
                48 => 500.0,
                49 => 500.0,
                50 => 500.0,
                51 => 500.0,
                52 => 500.0,
                53 => 500.0,
                54 => 500.0,
                55 => 500.0,
                56 => 500.0,
                57 => 500.0,
                58 => 278.0,
                59 => 278.0,
                60 => 564.0,
                61 => 564.0,
                62 => 564.0,
                63 => 444.0,
                64 => 921.0,
                65 => 722.0,
                66 => 667.0,
                67 => 667.0,
                68 => 722.0,
                69 => 611.0,
                70 => 556.0,
                71 => 722.0,
                72 => 722.0,
                73 => 333.0,
                74 => 389.0,
                75 => 722.0,
                76 => 611.0,
                77 => 889.0,
                78 => 722.0,
                79 => 722.0,
                80 => 556.0,
                81 => 722.0,
                82 => 667.0,
                83 => 556.0,
                84 => 611.0,
                85 => 722.0,
                86 => 722.0,
                87 => 944.0,
                88 => 722.0,
                89 => 722.0,
                90 => 611.0,
                91 => 333.0,
                92 => 278.0,
                93 => 333.0,
                94 => 469.0,
                95 => 500.0,
                96 => 333.0,
                97 => 444.0,
                98 => 500.0,
                99 => 444.0,
                100 => 500.0,
                101 => 444.0,
                102 => 333.0,
                103 => 500.0,
                104 => 500.0,
                105 => 278.0,
                106 => 278.0,
                107 => 500.0,
                108 => 278.0,
                109 => 778.0,
                110 => 500.0,
                111 => 500.0,
                112 => 500.0,
                113 => 500.0,
                114 => 333.0,
                115 => 389.0,
                116 => 278.0,
                117 => 500.0,
                118 => 500.0,
                119 => 722.0,
                120 => 500.0,
                121 => 500.0,
                122 => 444.0,
                123 => 480.0,
                124 => 200.0,
                125 => 480.0,
                126 => 541.0,
                _ => return None,
            });
        }

        // Helvetica / Helvetica-Bold standard widths (Adobe AFM metrics) ~keep
        if std14.is_helvetica {
            if is_bold {
                // Helvetica-Bold / Helvetica-BoldOblique widths (Adobe Core 14 Fonts AFM). ~keep
                return Some(match code {
                    32 => 278.0,
                    33 => 333.0,
                    34 => 474.0,
                    35 => 556.0,
                    36 => 556.0,
                    37 => 889.0,
                    38 => 722.0,
                    39 => 278.0,
                    40 => 333.0,
                    41 => 333.0,
                    42 => 389.0,
                    43 => 584.0,
                    44 => 278.0,
                    45 => 333.0,
                    46 => 278.0,
                    47 => 278.0,
                    48..=57 => 556.0,
                    58 => 333.0,
                    59 => 333.0,
                    60 => 584.0,
                    61 => 584.0,
                    62 => 584.0,
                    63 => 611.0,
                    64 => 975.0,
                    65 => 722.0,
                    66 => 722.0,
                    67 => 722.0,
                    68 => 722.0,
                    69 => 667.0,
                    70 => 611.0,
                    71 => 778.0,
                    72 => 722.0,
                    73 => 278.0,
                    74 => 556.0,
                    75 => 722.0,
                    76 => 611.0,
                    77 => 833.0,
                    78 => 722.0,
                    79 => 778.0,
                    80 => 667.0,
                    81 => 778.0,
                    82 => 722.0,
                    83 => 667.0,
                    84 => 611.0,
                    85 => 722.0,
                    86 => 667.0,
                    87 => 944.0,
                    88 => 667.0,
                    89 => 667.0,
                    90 => 611.0,
                    91 => 333.0,
                    92 => 278.0,
                    93 => 333.0,
                    94 => 584.0,
                    95 => 556.0,
                    96 => 278.0,
                    97 => 556.0,
                    98 => 611.0,
                    99 => 556.0,
                    100 => 611.0,
                    101 => 556.0,
                    102 => 333.0,
                    103 => 611.0,
                    104 => 611.0,
                    105 => 278.0,
                    106 => 278.0,
                    107 => 556.0,
                    108 => 278.0,
                    109 => 889.0,
                    110 => 611.0,
                    111 => 611.0,
                    112 => 611.0,
                    113 => 611.0,
                    114 => 389.0,
                    115 => 556.0,
                    116 => 333.0,
                    117 => 611.0,
                    118 => 556.0,
                    119 => 778.0,
                    120 => 556.0,
                    121 => 556.0,
                    122 => 500.0,
                    123 => 389.0,
                    124 => 280.0,
                    125 => 389.0,
                    126 => 584.0,
                    _ => return None,
                });
            }
            return Some(match code {
                32 => 278.0,
                33 => 278.0,
                34 => 355.0,
                35 => 556.0,
                36 => 556.0,
                37 => 889.0,
                38 => 667.0,
                39 => 222.0,
                40 => 333.0,
                41 => 333.0,
                42 => 389.0,
                43 => 584.0,
                44 => 278.0,
                45 => 333.0,
                46 => 278.0,
                47 => 278.0,
                48..=57 => 556.0,
                58 => 278.0,
                59 => 278.0,
                60 => 584.0,
                61 => 584.0,
                62 => 584.0,
                63 => 556.0,
                64 => 1015.0,
                65 => 667.0,
                66 => 667.0,
                67 => 722.0,
                68 => 722.0,
                69 => 667.0,
                70 => 611.0,
                71 => 778.0,
                72 => 722.0,
                73 => 278.0,
                74 => 500.0,
                75 => 667.0,
                76 => 556.0,
                77 => 833.0,
                78 => 722.0,
                79 => 778.0,
                80 => 667.0,
                81 => 778.0,
                82 => 722.0,
                83 => 667.0,
                84 => 611.0,
                85 => 722.0,
                86 => 667.0,
                87 => 944.0,
                88 => 667.0,
                89 => 667.0,
                90 => 611.0,
                91 => 278.0,
                92 => 278.0,
                93 => 278.0,
                94 => 469.0,
                95 => 556.0,
                96 => 222.0,
                97 => 556.0,
                98 => 556.0,
                99 => 500.0,
                100 => 556.0,
                101 => 556.0,
                102 => 278.0,
                103 => 556.0,
                104 => 556.0,
                105 => 222.0,
                106 => 222.0,
                107 => 500.0,
                108 => 222.0,
                109 => 833.0,
                110 => 556.0,
                111 => 556.0,
                112 => 556.0,
                113 => 556.0,
                114 => 333.0,
                115 => 500.0,
                116 => 278.0,
                117 => 556.0,
                118 => 500.0,
                119 => 722.0,
                120 => 500.0,
                121 => 500.0,
                122 => 500.0,
                123 => 334.0,
                124 => 260.0,
                125 => 334.0,
                126 => 584.0,
                _ => return None,
            });
        }
        None
    }

    /// Get the width of the space glyph (U+0020) in font units.
    ///
    /// Returns the width in 1000ths of em per PDF spec Section 9.7.4.
    /// Used for font-aware spacing threshold calculations.
    ///
    /// Per PDF Spec Section 9.4.4, word spacing should be based on actual font metrics
    /// rather than fixed ratios. This method returns the actual space glyph width,
    /// which is used to compute adaptive TJ offset thresholds that account for
    /// different font sizes and families.
    ///
    /// # Returns
    ///
    /// The width of the space character (code 0x20) in 1000ths of em. When no
    /// real space glyph is defined — a simple font with a near-zero 0x20, or a
    /// CID font with no explicit /W entry for 0x20 — returns the 0.25 em (250)
    /// typographic default rather than the font's (often much wider) /DW.
    pub fn get_space_glyph_width(&self) -> f32 {
        // The space advance feeds the caller's geometric word-gap threshold
        // (threshold = space_width × ratio); a value that is not actually the
        // space glyph's advance skews that threshold and mis-detects word
        // boundaries.
        //
        // Type0 (CID-keyed) fonts under Identity-H/V — the encoding of nearly
        // every embedded subset — map character code 0x20 to CID 32, an
        // arbitrary font-internal glyph, NOT the space. The space glyph, if
        // present, lives at a CID reached through the font's CMap / ToUnicode,
        // never at code 0x20 (ISO 32000-2 §9.7.5.2, §9.10.2). So `cid_widths`
        // keyed by 0x20 is the advance of whatever glyph sits at CID 32 —
        // frequently ~0.5 em+ (TimesNewRomanPSMT reports 563) — and feeding it
        // into the threshold makes it so wide that real justified word gaps
        // fall below it and adjacent words glue together ("All rights reserved"
        // -> "Allrightsreserved"). For Identity-encoded Type0 fonts,
        // ignore code 0x20 entirely and use the 0.25 em typographic default. ~keep
        if self.subtype == "Type0" {
            if matches!(self.encoding, Encoding::Identity) {
                return 250.0;
            }
            // Non-Identity predefined CMap (e.g. 90ms-RKSJ-H): code 0x20 can map
            // to a real space CID, so an explicit /W entry is meaningful. ~keep
            return match self.cid_widths.as_ref().and_then(|w| w.get(&0x20)) {
                Some(&w) if w >= 50.0 => w,
                _ => 250.0,
            };
        }
        if matches!(self.subtype.as_str(), "Type1" | "TrueType")
            && let (Some(widths), Some(first)) = (&self.widths, self.first_char)
        {
            let explicit_space = 0x20u32.checked_sub(first).and_then(|index| widths.get(index as usize));
            const FIXED_PITCH_BIT: i32 = 1;
            let fixed_pitch = self.flags.is_some_and(|flags| flags & FIXED_PITCH_BIT != 0);
            // ~keep Subsets often omit unused space glyphs. Their generic missing-glyph width is not a space advance.
            if explicit_space.is_none() && !fixed_pitch && self.get_standard_font_width(0x20).is_none() {
                return 250.0;
            }
        }
        let w = self.get_glyph_width(0x20);
        // A Type3 face gives its widths in glyph space, which its font matrix maps to text space. A matrix finer
        // than a thousandth of an em gives widths above the thousand-unit scale, so they are brought down to it.
        // A coarser matrix keeps its width as declared. ~keep
        let w = if self.subtype == "Type3" && self.font_matrix_a < 0.001 {
            w * self.font_matrix_a / 0.001
        } else {
            w
        };
        // Many simple subset fonts (notably shaped Arabic from Chrome /
        // browser print) omit a glyph for code 0x20 entirely, so this returns
        // ~0. A zero width collapses the threshold to 0, so *every* inter-glyph
        // kerning gap is read as a word boundary and cursive Arabic words
        // shatter into single letters. Fall back to a typographic
        // default of 0.25 em (250 font units) — the same value
        // `should_insert_space` uses when the font is absent. ~keep
        if w < 50.0 { 250.0 } else { w }
    }

    /// Map a Glyph ID (GID) to a standard PostScript glyph name.
    ///
    /// This is used as a fallback for Type0 fonts without ToUnicode CMaps.
    /// For ASCII range GIDs (32-126), maps to standard PostScript glyph names
    /// that can be looked up in the Adobe Glyph List.
    ///
    /// Phase 1.2: Adobe Glyph List Fallback
    ///
    /// # Arguments
    ///
    /// * `gid` - The Glyph ID to map (typically 0x20-0x7E for ASCII)
    ///
    /// # Returns
    ///
    /// The standard glyph name if GID is in the ASCII range, None otherwise
    ///
    /// # Examples
    ///
    /// ```ignore
    /// assert_eq!(FontInfo::gid_to_standard_glyph_name(0x41), Some("A"));
    /// assert_eq!(FontInfo::gid_to_standard_glyph_name(0x20), Some("space"));
    /// assert_eq!(FontInfo::gid_to_standard_glyph_name(0xFFFF), None);
    /// ```
    pub fn gid_to_standard_glyph_name(gid: u16) -> Option<&'static str> {
        match gid {
            0x20 => Some("space"),
            0x21 => Some("exclam"),
            0x22 => Some("quotedbl"),
            0x23 => Some("numbersign"),
            0x24 => Some("dollar"),
            0x25 => Some("percent"),
            0x26 => Some("ampersand"),
            0x27 => Some("quoteright"),
            0x28 => Some("parenleft"),
            0x29 => Some("parenright"),
            0x2A => Some("asterisk"),
            0x2B => Some("plus"),
            0x2C => Some("comma"),
            0x2D => Some("hyphen"),
            0x2E => Some("period"),
            0x2F => Some("slash"),
            0x30 => Some("zero"),
            0x31 => Some("one"),
            0x32 => Some("two"),
            0x33 => Some("three"),
            0x34 => Some("four"),
            0x35 => Some("five"),
            0x36 => Some("six"),
            0x37 => Some("seven"),
            0x38 => Some("eight"),
            0x39 => Some("nine"),
            0x3A => Some("colon"),
            0x3B => Some("semicolon"),
            0x3C => Some("less"),
            0x3D => Some("equal"),
            0x3E => Some("greater"),
            0x3F => Some("question"),
            0x40 => Some("at"),
            0x41 => Some("A"),
            0x42 => Some("B"),
            0x43 => Some("C"),
            0x44 => Some("D"),
            0x45 => Some("E"),
            0x46 => Some("F"),
            0x47 => Some("G"),
            0x48 => Some("H"),
            0x49 => Some("I"),
            0x4A => Some("J"),
            0x4B => Some("K"),
            0x4C => Some("L"),
            0x4D => Some("M"),
            0x4E => Some("N"),
            0x4F => Some("O"),
            0x50 => Some("P"),
            0x51 => Some("Q"),
            0x52 => Some("R"),
            0x53 => Some("S"),
            0x54 => Some("T"),
            0x55 => Some("U"),
            0x56 => Some("V"),
            0x57 => Some("W"),
            0x58 => Some("X"),
            0x59 => Some("Y"),
            0x5A => Some("Z"),
            0x5B => Some("bracketleft"),
            0x5C => Some("backslash"),
            0x5D => Some("bracketright"),
            0x5E => Some("asciicircum"),
            0x5F => Some("underscore"),
            0x60 => Some("quoteleft"),
            0x61 => Some("a"),
            0x62 => Some("b"),
            0x63 => Some("c"),
            0x64 => Some("d"),
            0x65 => Some("e"),
            0x66 => Some("f"),
            0x67 => Some("g"),
            0x68 => Some("h"),
            0x69 => Some("i"),
            0x6A => Some("j"),
            0x6B => Some("k"),
            0x6C => Some("l"),
            0x6D => Some("m"),
            0x6E => Some("n"),
            0x6F => Some("o"),
            0x70 => Some("p"),
            0x71 => Some("q"),
            0x72 => Some("r"),
            0x73 => Some("s"),
            0x74 => Some("t"),
            0x75 => Some("u"),
            0x76 => Some("v"),
            0x77 => Some("w"),
            0x78 => Some("x"),
            0x79 => Some("y"),
            0x7A => Some("z"),
            0x7B => Some("braceleft"),
            0x7C => Some("bar"),
            0x7D => Some("braceright"),
            0x7E => Some("asciitilde"),

            // ==================================================================================
            // Extended Latin / Windows-1252 range (0x80-0xFF)
            // ==================================================================================
            // These mappings cover the extended ASCII characters commonly found in Western
            // European PDFs. When a Type0 font with Identity CMap encounters these GIDs,
            // we map them to their standard PostScript glyph names for AGL lookup.
            //
            // Per PDF Spec ISO 32000-1:2008 Section 9.10.2, when ToUnicode CMap is unavailable,
            // readers may use glyph name lookup as a fallback mechanism. ~keep
            0x80 => Some("euro"),
            0x82 => Some("quotesinglbase"),
            0x83 => Some("florin"),
            0x84 => Some("quotedblbase"),
            0x85 => Some("ellipsis"),
            0x86 => Some("dagger"),
            0x87 => Some("daggerdbl"),
            0x88 => Some("circumflex"),
            0x89 => Some("perthousand"),
            0x8A => Some("Scaron"),
            0x8B => Some("guilsinglleft"),
            0x8C => Some("OE"),
            0x8E => Some("Zcaron"),

            0x91 => Some("quoteleft"),
            0x92 => Some("quoteright"),
            0x93 => Some("quotedblleft"),
            0x94 => Some("quotedblright"),
            0x95 => Some("bullet"),
            0x96 => Some("endash"),
            0x97 => Some("emdash"),
            0x98 => Some("tilde"),
            0x99 => Some("trademark"),
            0x9A => Some("scaron"),
            0x9B => Some("guilsinglright"),
            0x9C => Some("oe"),
            0x9E => Some("zcaron"),
            0x9F => Some("Ydieresis"),

            0xA0 => Some("space"),
            0xA1 => Some("exclamdown"),
            0xA2 => Some("cent"),
            0xA3 => Some("sterling"),
            0xA4 => Some("currency"),
            0xA5 => Some("yen"),
            0xA6 => Some("brokenbar"),
            0xA7 => Some("section"),
            0xA8 => Some("dieresis"),
            0xA9 => Some("copyright"), // U+00A9 (Copyright sign)
            0xAA => Some("ordfeminine"),
            0xAB => Some("guillemotleft"),
            0xAC => Some("logicalnot"),
            0xAD => Some("uni00AD"),
            0xAE => Some("registered"),
            0xAF => Some("macron"),
            0xB0 => Some("degree"),
            0xB1 => Some("plusminus"),
            0xB2 => Some("twosuperior"),
            0xB3 => Some("threesuperior"),
            0xB4 => Some("acute"),
            0xB5 => Some("mu"),
            0xB6 => Some("paragraph"),
            0xB7 => Some("middot"),
            0xB8 => Some("cedilla"),
            0xB9 => Some("onesuperior"),
            0xBA => Some("ordmasculine"),
            0xBB => Some("guillemotright"),
            0xBC => Some("onequarter"),
            0xBD => Some("onehalf"),
            0xBE => Some("threequarters"),
            0xBF => Some("questiondown"),

            0xC0 => Some("Agrave"),
            0xC1 => Some("Aacute"),
            0xC2 => Some("Acircumflex"),
            0xC3 => Some("Atilde"),
            0xC4 => Some("Adieresis"),
            0xC5 => Some("Aring"),
            0xC6 => Some("AE"),
            0xC7 => Some("Ccedilla"),
            0xC8 => Some("Egrave"),
            0xC9 => Some("Eacute"),
            0xCA => Some("Ecircumflex"),
            0xCB => Some("Edieresis"),
            0xCC => Some("Igrave"),
            0xCD => Some("Iacute"),
            0xCE => Some("Icircumflex"),
            0xCF => Some("Idieresis"),
            0xD0 => Some("Eth"),
            0xD1 => Some("Ntilde"),
            0xD2 => Some("Ograve"),
            0xD3 => Some("Oacute"),
            0xD4 => Some("Ocircumflex"),
            0xD5 => Some("Otilde"),
            0xD6 => Some("Odieresis"),
            0xD7 => Some("multiply"),
            0xD8 => Some("Oslash"),
            0xD9 => Some("Ugrave"),
            0xDA => Some("Uacute"),
            0xDB => Some("Ucircumflex"),
            0xDC => Some("Udieresis"),
            0xDD => Some("Yacute"),
            0xDE => Some("Thorn"),
            0xDF => Some("germandbls"),
            0xE0 => Some("agrave"),
            0xE1 => Some("aacute"),
            0xE2 => Some("acircumflex"),
            0xE3 => Some("atilde"),
            0xE4 => Some("adieresis"),
            0xE5 => Some("aring"),
            0xE6 => Some("ae"),
            0xE7 => Some("ccedilla"),
            0xE8 => Some("egrave"),
            0xE9 => Some("eacute"),
            0xEA => Some("ecircumflex"),
            0xEB => Some("edieresis"),
            0xEC => Some("igrave"),
            0xED => Some("iacute"),
            0xEE => Some("icircumflex"),
            0xEF => Some("idieresis"),
            0xF0 => Some("eth"),
            0xF1 => Some("ntilde"),
            0xF2 => Some("ograve"),
            0xF3 => Some("oacute"),
            0xF4 => Some("ocircumflex"),
            0xF5 => Some("otilde"),
            0xF6 => Some("odieresis"),
            0xF7 => Some("divide"),
            0xF8 => Some("oslash"),
            0xF9 => Some("ugrave"),
            0xFA => Some("uacute"),
            0xFB => Some("ucircumflex"),
            0xFC => Some("udieresis"),
            0xFD => Some("yacute"),
            0xFE => Some("thorn"),
            0xFF => Some("ydieresis"),

            _ => None,
        }
    }

    /// Get the pre-computed byte→char lookup table for OneByte (simple) fonts.
    /// Built lazily on first call by running `char_to_unicode` for all 256 byte values.
    /// Returns a 256-element array: non-'\0' = single printable char, '\0' = needs fallback.
    /// Control chars (except tab/newline/cr), multi-char, and \u{FFFD} are stored as '\0'.
    pub fn get_byte_to_char_table(&self) -> &[char; 256] {
        self.byte_to_char_table.get_or_init(|| {
            let mut tbl = ['\0'; 256];
            for i in 0..=255u8 {
                self.with_char_to_unicode(i as u32, |mapped| {
                    let mut chars = mapped.unwrap_or_default().chars();
                    if let Some(c) = chars.next()
                        && chars.next().is_none()
                        && c != '\u{FFFD}'
                        && (c >= '\x20' || c == '\t' || c == '\n' || c == '\r')
                    {
                        tbl[i as usize] = c;
                    }
                });
            }
            tbl
        })
    }

    /// Pre-computed byte→width lookup for simple (non-Type0) fonts.
    /// Returns a 256-entry array where index i = glyph width for byte i.
    /// Eliminates per-byte bounds check and subtraction in advance_position.
    #[inline]
    pub fn get_byte_to_width_table(&self) -> &[f32; 256] {
        self.byte_to_width_table.get_or_init(|| self.declared_byte_widths())
    }

    fn declared_byte_widths(&self) -> [f32; 256] {
        let mut table = [self.default_width; 256];
        if let (Some(widths), Some(first_char)) = (&self.widths, self.first_char) {
            for (index, &width) in widths.iter().enumerate() {
                let code = first_char as usize + index;
                if code < 256 {
                    table[code] = width;
                }
            }
        } else if self.widths.is_none() {
            for byte_code in 0..256u16 {
                if let Some(width) = self.get_standard_font_width(byte_code) {
                    table[byte_code as usize] = width;
                }
            }
        }
        table
    }

    fn declared_zero_byte_codes(&self) -> Vec<u8> {
        let Some(widths) = self.widths.as_ref() else {
            return Vec::new();
        };
        let Some(first_char) = self.first_char else {
            return Vec::new();
        };
        widths
            .iter()
            .enumerate()
            .filter_map(|(index, width)| {
                let code = first_char as usize + index;
                (*width == 0.0 && code < 256).then_some(code as u8)
            })
            .collect()
    }

    fn extraction_fallback_width<'font>(
        &self,
        code: u8,
        decoded: char,
        font_ref: Option<&FontRef<'font>>,
        embedded_metrics: Option<&(Metrics, GlyphMetrics<'font>)>,
    ) -> Option<f32> {
        let embedded_width = embedded_metrics.and_then(|(metrics, glyph_metrics)| {
            let font = font_ref?;
            let gid = self
                .truetype_cmap()
                .and_then(|cmap| cmap.code_to_gid(code as u16))
                .map(GlyphId::from)
                .or_else(|| font.charmap().map(decoded))?;
            let advance = glyph_metrics.advance_width(gid)?;
            (metrics.units_per_em > 0 && advance > 0.0).then_some(advance * 1000.0 / metrics.units_per_em as f32)
        });
        embedded_width
            .or_else(|| self.get_standard_font_intrinsic_width(code as u16))
            .filter(|width| width.is_finite() && *width > 0.0)
    }

    fn repair_zero_extraction_widths(&self, widths: &mut [f32; 256]) {
        if self.subtype == "Type3" || self.subtype == "Type0" || self.wmode != 0 {
            return;
        }
        let font_ref = self
            .embedded_font_data
            .as_deref()
            .and_then(|data| FontRef::new(data).ok());
        let embedded_metrics = font_ref.as_ref().map(|font| {
            (
                Metrics::new(font, Size::unscaled(), LocationRef::default()),
                GlyphMetrics::new(font, Size::unscaled(), LocationRef::default()),
            )
        });
        for code in self.declared_zero_byte_codes() {
            let decoded =
                self.with_char_to_unicode(code as u32, |mapped| mapped.and_then(|value| value.chars().next()));
            if decoded.is_some_and(|character| unicode_bidi::bidi_class(character) == unicode_bidi::BidiClass::NSM) {
                continue;
            }
            let Some(width) = decoded.and_then(|character| {
                self.extraction_fallback_width(code, character, font_ref.as_ref(), embedded_metrics.as_ref())
            }) else {
                continue;
            };
            widths[code as usize] = width;
        }
    }

    /// Builds extraction-only widths without changing either public authored-width API. ~keep
    pub(crate) fn build_extraction_byte_widths(&self) -> [f32; 256] {
        let mut widths = self.declared_byte_widths();
        self.repair_zero_extraction_widths(&mut widths);
        widths
    }

    /// Convert a character code to Unicode string.
    ///
    /// Returns the Unicode mapping per PDF Spec §9.10.2. A glyph that maps to a
    /// Latin ligature presentation form (U+FB00–FB06) yields its letters, so a
    /// ligature takes the same path as a ToUnicode map to letter pairs.
    pub fn char_to_unicode(&self, char_code: u32) -> Option<String> {
        self.with_char_to_unicode(char_code, |mapped| mapped.map(str::to_owned))
    }

    /// [`Self::char_to_unicode`] handed to `f` as a borrow, so a caller that
    /// appends the mapping to its own buffer does not allocate per glyph.
    ///
    /// On a memo hit `f` runs while the memo's read lock is held, so `f` must not
    /// decode through this font again (a queued writer blocks a nested read). ~keep
    pub(crate) fn with_char_to_unicode<R>(&self, char_code: u32, f: impl FnOnce(Option<&str>) -> R) -> R {
        // Serve from the per-font memo. Read and write are separate lock scopes
        // so the decode in between never holds the lock. ~keep
        if let Ok(memo) = self.type0_unicode_memo.read()
            && let Some(cached) = memo.get(&char_code)
        {
            return f(cached.as_deref());
        }
        let result = self
            .char_to_unicode_uncached(char_code)
            .map(|s| expand_ligature_forms(&normalize_cjk_radical_forms(&s)))
            .map(|s| s.replace(crate::LOST_SYMBOL_GLYPH_MARKER, "\u{FFFD}"))
            // A symbol font's bracket pieces read as the Unicode pieces they draw, for every
            // reader of the decode (span text, the byte table, the rasterizer). ~keep
            .map(|s| {
                if self.is_symbol_font() {
                    super::symbol_brackets::normalize_brackets(&s)
                } else {
                    s
                }
            });
        let output = f(result.as_deref());
        if let Ok(mut memo) = self.type0_unicode_memo.write()
            && memo.len() < MAX_UNICODE_MEMO_ENTRIES
        {
            memo.insert(char_code, result);
        }
        output
    }

    /// Uncached decode cascade behind [`Self::char_to_unicode`].
    fn char_to_unicode_uncached(&self, char_code: u32) -> Option<String> {
        // char_code is now u32 to support 4-byte character codes (0x00000000-0xFFFFFFFF)
        // This is backward compatible - u16 values are automatically promoted to u32 ~keep

        // ==================================================================================
        // PRIORITY 1: ToUnicode CMap (PDF Spec Section 9.10.2, Method 1)
        // ==================================================================================
        //
        // Per §9.10.2: if a ToUnicode CMap is PRESENT it is the authoritative source.
        // For composite (Type0) fonts a present-but-incomplete ToUnicode means the
        // unmapped codes genuinely have no Unicode equivalent. Falling through to the
        // predefined-CMap path (Priority 3 §9.10.2) for Type0 would guess wrong CJK
        // characters and score near zero versus ground truth. Therefore:
        //
        //   • ToUnicode hit → return the mapped string (or U+FFFD if it maps to FFFD
        //     or a bare C0 control character).
        //   • ToUnicode miss AND font is Type0 → return U+FFFD, do NOT fall through.
        //   • ToUnicode miss AND font is NOT Type0 → fall through to lower priorities
        //     (simple fonts with standard encoding still benefit from further lookup).
        //
        // Fix A (§9.10.2 Priority-3 guard): implemented in the CMap-miss branch below.
        // Fix B (control-character filter): applied on CMap hits. ~keep
        if let Some(lazy_cmap) = &self.to_unicode {
            if let Some(cmap) = lazy_cmap.get() {
                let raw_unicode = cmap.get(&char_code);
                let had_hit = raw_unicode.is_some();

                // For Identity-encoded fonts, a U+FFFD (notdefrange) or a BMP
                // noncharacter (U+FFFE / U+FFFF) result is NOT a definitive
                // mapping — some producers stuff these into ToUnicode as a
                // "no glyph" placeholder (arial_unicode_ab_cidfont maps every
                // CID to U+FFFF). The CID→GID→embedded-cmap / CID-as-Unicode
                // fallback below recovers the real character, so treat them as a
                // CMap miss. Noncharacters are permanently reserved and never
                // valid text, so this can only ever improve Identity-font output. ~keep
                let effective_hit = raw_unicode.filter(|u| {
                    let is_placeholder =
                        !u.is_empty() && u.chars().all(|c| matches!(c, '\u{FFFD}' | '\u{FFFE}' | '\u{FFFF}'));
                    !(is_placeholder && matches!(self.encoding, Encoding::Identity))
                });

                if let Some(unicode) = effective_hit {
                    // Fix B: filter bare C0 control characters (U+0000–U+001F except
                    // tab/LF/CR which are legitimate whitespace in extracted text).
                    // These are never valid visible text and typically indicate a
                    // broken ToUnicode entry. Return U+FFFD, unless the font's own glyph
                    // name for the code decides it (below); do NOT fall through otherwise. ~keep
                    let is_c0_control = unicode
                        .chars()
                        .all(|c| matches!(c as u32, 0x00..=0x08 | 0x0B..=0x0C | 0x0E..=0x1F))
                        && !unicode.is_empty();

                    if unicode.as_ref() == "\u{FFFD}" {
                        tracing::trace!(
                            "ToUnicode CMap has U+FFFD for code 0x{:02X} in font '{}' - returning U+FFFD",
                            char_code,
                            self.base_font
                        );
                        return Some("\u{FFFD}".to_string());
                    }
                    if is_c0_control {
                        // A C0 value is a miss: the /Differences name of the font decides. The embedded
                        // program's name for the code is not used, because it can treat the code as a GID. ~keep
                        if self.subtype != "Type0"
                            && char_code <= 0xFF
                            && let Some(named) = self
                                .diff_glyph_names
                                .get(&(char_code as u8))
                                .and_then(|name| glyph_name_to_unicode_string(name))
                        {
                            return Some(named);
                        }
                        tracing::trace!(
                            "ToUnicode CMap maps code 0x{:04X} to C0 control char(s) in font '{}' - returning U+FFFD",
                            char_code,
                            self.base_font
                        );
                        return Some("\u{FFFD}".to_string());
                    }
                    // Interception A (Item 1): glyph-name-gated punctuation
                    // recovery. When a present ToUnicode CMap resolves a code to
                    // a non-sensible symbol (e.g. U+00AC `¬`) but the font's
                    // authoritative glyph name for that code is punctuation
                    // (`period`/`comma`/`hyphen`/`minus` via /Differences or the
                    // embedded post/charset table), prefer the §9.10.2(a)+(b) AGL
                    // result. Gated so a correctly-mapped period (whose hit is
                    // already `.`) never enters here. ~keep
                    if is_non_sensible_symbol(&unicode)
                        && let Some(glyph_name) = self.glyph_name_for_code(char_code)
                        && let Some(punct) = punctuation_unicode_for_glyph_name(glyph_name)
                    {
                        tracing::trace!(
                            "Interception A: code 0x{:04X} ToUnicode '{}' is a non-sensible symbol; glyph name '{}' → '{}' (font '{}')",
                            char_code,
                            unicode,
                            glyph_name,
                            punct,
                            self.base_font
                        );
                        return Some(punct.to_string());
                    }
                    return Some(unicode.into_owned());
                } else {
                    if had_hit {
                        tracing::trace!(
                            "Identity font '{}': notdefrange U+FFFD treated as miss for code 0x{:04X} — falling through to CID-as-Unicode",
                            self.base_font,
                            char_code
                        );
                    } else {
                        tracing::trace!(
                            "ToUnicode CMap MISS: font='{}' subtype='{}' code=0x{:04X} (cmap has {} entries)",
                            self.base_font,
                            self.subtype,
                            char_code,
                            cmap.len()
                        );
                    }

                    // Fix A (§9.10.2): for composite (Type0) fonts a present ToUnicode
                    // CMap is the authoritative mapping. A miss means the glyph has no
                    // Unicode equivalent — do NOT fall through to the predefined-CMap
                    // path which would produce plausible-looking but wrong CJK chars.
                    // Exception: Identity-encoded fonts map CID directly to Unicode, so
                    // a CMap miss still has a valid fallback (CID == Unicode codepoint).
                    // Blocking them here would suppress spaces and Latin characters. ~keep
                    if self.subtype == "Type0" && !matches!(self.encoding, Encoding::Identity) {
                        tracing::trace!(
                            "Type0 font '{}': ToUnicode present but code 0x{:04X} not covered → U+FFFD (no Priority-3 fallback per §9.10.2)",
                            self.base_font,
                            char_code
                        );
                        return Some("\u{FFFD}".to_string());
                    }
                }
            } else {
                // Deliberately TRACE, not WARN: `LazyCMap::get()` already
                // emits one memoized WARN naming this font when its CMap
                // fails to parse, so warning here too would report a single
                // broken ToUnicode twice. This line is per-character detail
                // for someone already debugging that font. ~keep
                tracing::trace!(
                    "Failed to parse lazy CMap for font '{}' - will fall back to Priority 2",
                    self.base_font
                );
            }
        } else if self.subtype == "Type0" {
            tracing::trace!(
                "Type0 font '{}' missing ToUnicode CMap - will fall back to Priority 2",
                self.base_font
            );
        }

        // ==================================================================================
        // PRIORITY 2: Predefined CMaps (PDF Spec Section 9.7.5.2)
        // ==================================================================================
        // Phase 3.1: Identity-H/Identity-V Predefined CMap Support
        //
        // For CID-keyed fonts (Type0 subtype), predefined CMaps provide character mapping
        // when no ToUnicode CMap is present. This is critical for CJK PDFs using standard
        // Adobe CID collections (Adobe-Identity, Adobe-GB1, Adobe-Japan1, etc.)
        //
        // Identity-H/Identity-V: The simplest predefined CMap
        // - Maps 2-byte CID directly to 2-byte Unicode code point: CID == Unicode
        // - Used with ANY font when encoding is "Identity-H" or "Identity-V"
        // - Per PDF Spec ISO 32000-1:2008 Section 9.7.5.2
        //
        // Examples:
        // - CID 0x4E00 → U+4E00 (CJK UNIFIED IDEOGRAPH "一" in Chinese/Japanese)
        // - CID 0x0041 → U+0041 (Latin Capital Letter A)
        //
        // NOTE: Identity-H/V is actually handled by checking the encoding field.
        // It is checked here for Type0 fonts to ensure it happens before other fallbacks.
        // ~keep
        if self.subtype == "Type0"
            && let Encoding::Standard(ref encoding_name) = self.encoding
            && (encoding_name == "Identity-H"
                || encoding_name == "Identity-V"
                || encoding_name.contains("UCS2")
                || encoding_name.contains("UTF16"))
        {
            // For Identity-H/V: CID value IS the Unicode code point (2-byte)
            // Valid Unicode range for 2-byte CID: 0x0000 to 0xFFFF
            // (Standard Unicode BMP - Basic Multilingual Plane)
            // Since char_code is u16, it's always in range [0x0000, 0xFFFF]
            //
            // IMPORTANT: Per PDF Spec 9.10.2, Type0 fonts require either:
            // 1. A ToUnicode CMap, OR
            // 2. A predefined CMap (which requires CIDSystemInfo)
            //
            // If neither exists, we should NOT treat Identity-H/V as valid for Type0.
            // This prevents "identity" treatment when there's no proper CIDSystemInfo. ~keep
            if self.cid_system_info.is_some() {
                // For Adobe-Identity ordering, CIDs are glyph indices (GIDs),
                // NOT Unicode code points. Try the embedded TrueType cmap first. ~keep
                let is_identity_ordering = self
                    .cid_system_info
                    .as_ref()
                    .map(|info| info.ordering == "Identity")
                    .unwrap_or(false);

                if is_identity_ordering && let Some(tt_cmap) = self.truetype_cmap() {
                    let gid = if let Some(ref cid_to_gid) = self.cid_to_gid_map {
                        cid_to_gid.get_gid(char_code as u16)
                    } else {
                        char_code as u16
                    };
                    if let Some(unicode_char) = tt_cmap.get_unicode(gid) {
                        return Some(unicode_char.to_string());
                    }
                }

                // For UCS2/UTF16 encodings, char codes ARE Unicode values directly.
                // For Identity-H/V with non-Identity ordering (e.g., Adobe-GB1),
                // char codes are CIDs that need CID-to-Unicode lookup. ~keep
                let is_ucs2_or_utf16 = encoding_name.contains("UCS2") || encoding_name.contains("UTF16");
                let is_non_identity_ordering = self
                    .cid_system_info
                    .as_ref()
                    .map(|info| info.ordering != "Identity")
                    .unwrap_or(false);

                if !is_ucs2_or_utf16 && is_non_identity_ordering {
                    // Identity-H/V with CJK collection: CIDs are NOT Unicode! ~keep
                    if let Some(unicode_codepoint) =
                        lookup_predefined_cmap(encoding_name, &self.cid_system_info, char_code as u16)
                        && let Some(unicode_char) = char::from_u32(unicode_codepoint)
                    {
                        return Some(unicode_char.to_string());
                    }
                    // CID lookup failed — fall through to Priority 2b and beyond ~keep
                } else {
                    if let Some(unicode_char) = char::from_u32(char_code)
                        && (!unicode_char.is_control() || unicode_char == ' ')
                    {
                        return Some(unicode_char.to_string());
                    }
                }
            } else {
                // No CIDSystemInfo — use CID-as-Unicode as last resort.
                // Many PDF generators assign CID values equal to Unicode code points
                // even without proper CIDSystemInfo. MuPDF uses this fallback. ~keep
                if let Some(unicode_char) = char::from_u32(char_code)
                    && (!unicode_char.is_control() || unicode_char == ' ')
                {
                    tracing::trace!(
                        "Identity-H/V CID-as-Unicode fallback (no CIDSystemInfo): font='{}' CID=0x{:04X} → '{}' (U+{:04X})",
                        self.base_font,
                        char_code,
                        unicode_char,
                        unicode_char as u32
                    );
                    return Some(unicode_char.to_string());
                }
                tracing::trace!(
                    "Type0 font '{}' with {} encoding: CID 0x{:04X} is not a valid Unicode code point",
                    self.base_font,
                    encoding_name,
                    char_code
                );
            }
        }

        // ==================================================================================
        // PRIORITY 2a: Shift-JIS (RKSJ) direct decoding
        // ==================================================================================
        // For fonts using 90ms-RKSJ-H/V encoding, the char_code is a Shift-JIS value
        // (after byte grouping in decode_text_to_unicode). Convert directly to Unicode. ~keep
        if self.subtype == "Type0"
            && let Encoding::Standard(ref enc) = self.encoding
            && enc.contains("RKSJ")
            && let Some(unicode_char) = shift_jis_to_unicode(char_code as u16)
        {
            return Some(unicode_char.to_string());
        }

        // ==================================================================================
        // PRIORITY 2b: Unicode-based Predefined CMaps (Phase 3.2)
        // ==================================================================================
        // For Type0 fonts without a ToUnicode CMap: follow PDF §9.10.2 priority order.
        //
        // The spec defines two distinct encoding CMap kinds:
        //
        //   (a) Byte-encoding CMaps (GBpc-EUC-H, GB-EUC-H, B5pc-H, EUC-H, KSC-EUC-H,
        //       etc.): the value in the content stream is a raw multi-byte code in a
        //       legacy encoding (GBK, EUC-CN, Big5, EUC-JP, EUC-KR). §9.10.2 says to
        //       map char code → CID first, but those encoding CMap tables are not
        //       embedded here. Decoding the raw bytes directly with encoding_rs is
        //       equivalent (same Unicode output) and is permitted by the spec's fallback
        //       clause: "there is no way to determine … a conforming reader may choose a
        //       character code of their choosing."
        //
        //   (b) Identity / UCS2 CMaps (Identity-H, UniGB-UCS2-H, etc.): the value in
        //       the content stream IS (or approximates) a CID. Use the Adobe-XX CID →
        //       Unicode table directly (§9.10.2 step b).
        //
        // `decode_cjk_raw_charcode` returns None for non-byte-encoding CMaps, so
        // trying it first is safe: it is a no-op for Identity/UCS2 fonts. ~keep
        if self.subtype == "Type0" {
            let enc_name = match &self.encoding {
                Encoding::Standard(name) => name.clone(),
                Encoding::Identity => "Identity-H".to_string(),
                Encoding::Custom(_) => String::new(),
            };

            // Step (a): try direct byte decode for legacy CJK byte-encoding CMaps.
            // This is the correct primary path for GBpc-EUC-H, GB-EUC-H, B5pc-H,
            // EUC-H, KSC-EUC-H, etc. Returns None for Identity/UCS2 CMaps, in
            // which case we fall through to the CID lookup below. ~keep
            if let Some(result) = decode_cjk_raw_charcode(char_code, &enc_name, &self.cid_system_info) {
                return Some(result);
            }

            // Step (b): CID → Unicode lookup for identity / UCS2 CMaps where the
            // char code in the stream is already a CID (or very close to one). ~keep
            if let Some(unicode_codepoint) = lookup_predefined_cmap(&enc_name, &self.cid_system_info, char_code as u16)
                && let Some(unicode_char) = char::from_u32(unicode_codepoint)
            {
                return Some(unicode_char.to_string());
            }
        }

        // ==================================================================================
        // PRIORITY 2: Predefined Encodings (PDF Spec Section 9.10.2, Method 2)
        // ==================================================================================
        // For symbolic fonts (Flags bit 3 set), the PDF spec requires us to IGNORE any
        // /Encoding entry and use the font's built-in encoding directly.
        //
        // PDF Spec ISO 32000-1:2008, Section 9.6.6.1:
        // "For symbolic fonts, the Encoding entry is ignored; characters are mapped directly
        // using their character codes to glyphs in the font."
        //
        // Common symbolic fonts: Symbol (Greek/math), ZapfDingbats (decorative)
        //
        // A `/Differences` name that resolves says what this font's code means (§9.6.6.1), so it
        // outranks the predefined tables, which describe other fonts. ~keep
        if self.is_symbolic() && !self.differences_name_resolves(char_code) {
            let font_name_lower = self.base_font.to_lowercase();

            // Symbol font: Maps character codes to Greek letters and mathematical symbols
            // Standard encoding defined in PDF spec Annex D.4 ~keep
            if font_name_lower.contains("symbol") {
                if let Some(unicode_char) = symbol_encoding_lookup(char_code as u8) {
                    tracing::trace!(
                        "Symbolic font '{}': code 0x{:02X} → '{}' (U+{:04X}) [using Symbol encoding]",
                        self.base_font,
                        char_code,
                        unicode_char,
                        unicode_char as u32
                    );
                    return Some(unicode_char.to_string());
                }
            }
            // ZapfDingbats font: Maps character codes to decorative symbols
            // Standard encoding defined in PDF spec Annex D.5 ~keep
            else if (font_name_lower.contains("zapf") || font_name_lower.contains("dingbat"))
                && let Some(unicode_char) = zapf_dingbats_encoding_lookup(char_code as u8)
            {
                tracing::trace!(
                    "Symbolic font '{}': code 0x{:02X} → '{}' (U+{:04X}) [using ZapfDingbats encoding]",
                    self.base_font,
                    char_code,
                    unicode_char,
                    unicode_char as u32
                );
                return Some(unicode_char.to_string());
            }

            // For other symbolic fonts without specific encoding, fall through to /Encoding
            // (though spec says to ignore /Encoding, some PDFs may still work with it) ~keep
        }

        // ==================================================================================
        // PRIORITY 3: Font's /Encoding Entry (PDF Spec Section 9.10.2, Method 3)
        // ==================================================================================
        // For non-symbolic fonts, use the /Encoding entry which can be:
        // - A predefined encoding name (e.g., WinAnsiEncoding, MacRomanEncoding)
        // - A custom encoding dictionary with /BaseEncoding and /Differences array
        //
        // The /Differences array allows overriding specific character codes with custom
        // glyph names, which are then mapped to Unicode via the Adobe Glyph List (AGL). ~keep
        match &self.encoding {
            Encoding::Standard(name) => {
                if name == "Identity-H" || name == "Identity-V" {
                    // NOTE: Type0 fonts with Identity-H/V are handled at Priority 2 (predefined CMaps)
                    // above, so this code path is only reached for simple fonts (Type1, TrueType).
                    // Type0 fonts will have already returned at Priority 2 if the CID is valid Unicode.
                    // ~keep
                    if self.subtype == "Type0" {
                        // Priority 2 didn't map this CID. Use CID-as-Unicode fallback. ~keep
                        if let Some(unicode_char) = char::from_u32(char_code)
                            && (!unicode_char.is_control() || unicode_char == ' ')
                        {
                            tracing::trace!(
                                "Type0 font '{}' {} encoding Priority 3 CID-as-Unicode: CID 0x{:04X} → '{}' (U+{:04X})",
                                self.base_font,
                                name,
                                char_code,
                                unicode_char,
                                unicode_char as u32
                            );
                            return Some(unicode_char.to_string());
                        }
                        return Some("\u{FFFD}".to_string());
                    }
                    if let Some(ch) = char::from_u32(char_code) {
                        return Some(ch.to_string());
                    }
                }

                // For TrueType subset fonts with no /Encoding, character codes are often
                // GIDs (glyph indices), not standard encoding values. Per PDF Spec 9.6.5.4,
                // when no /Encoding exists and the font has a (3,1) cmap, character codes
                // map through the cmap. Try TrueType cmap first for these fonts. ~keep
                if (self.subtype == "TrueType" || self.subtype == "Type1")
                    && name == "StandardEncoding"
                    && let Some(tt_cmap) = self.truetype_cmap()
                {
                    let gid = tt_cmap.code_to_gid(char_code as u16).unwrap_or(char_code as u16);
                    if let Some(unicode_char) = tt_cmap.get_unicode(gid) {
                        return Some(unicode_char.to_string());
                    }
                }

                if let Some(unicode) = standard_encoding_lookup(name, char_code as u8) {
                    tracing::trace!("Standard encoding '{}': code 0x{:02X} → '{}'", name, char_code, unicode);
                    return Some(unicode);
                }
            }
            Encoding::Custom(map) => {
                if let Some(&custom_char) = map.get(&(char_code as u8)) {
                    tracing::trace!(
                        "Custom encoding: code 0x{:02X} → '{}' (U+{:04X})",
                        char_code,
                        custom_char,
                        custom_char as u32
                    );

                    // Interception B (Item 1): glyph-name-gated punctuation
                    // override. If the base/program encoding resolved this code to a
                    // non-sensible symbol but the /Differences glyph name is
                    // punctuation, the name is authoritative (ISO 32000-1 §9.6.6.1) —
                    // return the AGL punctuation so a `/period`-named code always wins
                    // as `.` regardless of how the resolved char came out. ~keep
                    if is_non_sensible_symbol(&custom_char.to_string())
                        && let Some(glyph_name) = self.diff_glyph_names.get(&(char_code as u8))
                        && let Some(punct) = punctuation_unicode_for_glyph_name(glyph_name)
                    {
                        tracing::trace!(
                            "Interception B: code 0x{:02X} resolved to non-sensible symbol '{}'; /Differences name '{}' → '{}' (font '{}')",
                            char_code,
                            custom_char,
                            glyph_name,
                            punct,
                            self.base_font
                        );
                        return Some(punct.to_string());
                    }

                    // Handle ligatures (ff, fi, fl, ffi, ffl) by expanding to component characters
                    // This is NOT in the PDF spec but improves text extraction usability ~keep
                    if is_ligature_char(custom_char)
                        && let Some(expanded) = expand_ligature_char(custom_char)
                    {
                        return Some(expanded.to_string());
                    }

                    return Some(custom_char.to_string());
                }
                if let Some(multi_str) = self.multi_char_map.get(&(char_code as u8)) {
                    return Some(multi_str.clone());
                }
            }
            Encoding::Identity => {
                // CRITICAL: Identity encoding assumes char_code == Unicode.
                // This is ONLY valid for simple fonts, NOT Type0/CID fonts.
                // Per PDF Spec ISO 32000-1:2008 Section 9.7.6.3:
                // "Type0 fonts REQUIRE ToUnicode CMaps for proper character mapping" ~keep

                if self.subtype == "Type0" {
                    // Type0 fonts: character codes are CID (glyph indices), NOT Unicode
                    // Per PDF Spec ISO 32000-1:2008 Section 9.7.4.2, when no ToUnicode CMap exists,
                    // conforming readers SHALL use the TrueType font's internal "cmap" table as fallback.
                    // This requires translating CID → GID via the CIDToGIDMap, then looking up Unicode.
                    // ~keep

                    if let Some(tt_cmap) = self.truetype_cmap() {
                        // Translate CID → GID using the CIDToGIDMap
                        // Note: CIDToGIDMap only works with u16 CIDs (2-byte codes)
                        // For CIDs > 0xFFFF, we skip CIDToGIDMap and use char_code as GID if it fits in u16
                        // ~keep
                        if char_code > 0xFFFF {
                            tracing::trace!(
                                "CID 0x{:X} in font '{}' is too large (> 0xFFFF) for CIDToGIDMap - skipping TrueType cmap",
                                char_code,
                                self.base_font
                            );
                            return None;
                        }
                        let gid = if let Some(ref cid_to_gid) = self.cid_to_gid_map {
                            cid_to_gid.get_gid(char_code as u16)
                        } else {
                            char_code as u16
                        };

                        if let Some(unicode_char) = tt_cmap.get_unicode(gid) {
                            tracing::trace!(
                                "TrueType cmap fallback SUCCESS: font='{}' CID=0x{:04X} (GID={}) → '{}' (U+{:04X})",
                                self.base_font,
                                char_code,
                                gid,
                                unicode_char,
                                unicode_char as u32
                            );
                            return Some(unicode_char.to_string());
                        } else {
                            tracing::trace!(
                                "TrueType cmap: GID {} not found in font '{}' (CID 0x{:04X} mapped via {})",
                                gid,
                                self.base_font,
                                char_code,
                                if self.cid_to_gid_map.is_some() {
                                    "explicit CIDToGIDMap"
                                } else {
                                    "Identity mapping"
                                }
                            );
                        }

                        // ==========================================================================
                        // PRIORITY 3c: embedded post/charset glyph name → AGL+synth
                        // ==========================================================================
                        // Per ISO 32000-1:2008 §9.10.2 fallback chain, consult the embedded font
                        // program's own glyph-name table when the TrueType `cmap` reverse lookup
                        // misses. Common on PowerPoint/Acrobat-exported Type0 Identity-H subset
                        // fonts that strip the Unicode `cmap` but keep `post` Format 2 names —
                        // bullets and `fi`/`fl` ligatures only recover via this path. Mirrors
                        // pdf.js / MuPDF / PDFBox 3.x behaviour. The earlier `gid_to_standard_
                        // glyph_name` (P5) only knows hardcoded ASCII-range GID → name; the post
                        // table is the font's own authoritative source. ~keep
                        if let Some(glyph_name) = self.embedded_glyph_name(gid) {
                            if let Some(unicode) = super::character_mapper::glyph_name_to_unicode(glyph_name) {
                                tracing::trace!(
                                    "Priority 3c (embedded post glyph name): font='{}' CID=0x{:04X} (GID={}) → '{}' → '{}'",
                                    self.base_font,
                                    char_code,
                                    gid,
                                    glyph_name,
                                    unicode,
                                );
                                return Some(unicode);
                            } else {
                                tracing::trace!(
                                    "Priority 3c: font='{}' GID={} → name='{}' but AGL/synth lookup failed",
                                    self.base_font,
                                    gid,
                                    glyph_name,
                                );
                            }
                        }
                    }

                    // PRIORITY 3d: a ligature glyph with no /ToUnicode entry and no usable glyph name
                    // takes the letters of its GSUB components (GH#2664). ~keep
                    if let Some(letters) = self.gsub_ligature_letters(char_code) {
                        tracing::trace!(
                            "Priority 3d (GSUB ligature components): font='{}' CID=0x{:04X} → '{}'",
                            self.base_font,
                            char_code,
                            letters,
                        );
                        return Some(letters);
                    }

                    // ==================================================================================
                    // PRIORITY 5: Adobe Glyph List Fallback (Phase 1.2)
                    // ==================================================================================
                    // When TrueType cmap fails (or is not available), try Adobe Glyph List fallback.
                    // This handles Type0 fonts with standard glyph names (e.g., Aptos, LMRoman)
                    // that don't have ToUnicode CMaps or embedded TrueType fonts.
                    //
                    // Process: CID → GID (via CIDToGIDMap) → Glyph Name → Unicode (via AGL)
                    //
                    // IMPORTANT: Only apply AGL fallback if a CIDToGIDMap is explicitly defined
                    // (even if it's Identity). This distinguishes between:
                    // - Type0 fonts with proper CIDToGIDMap (may have standard glyphs)
                    // - Malformed Type0 fonts without CIDToGIDMap (unlikely to work)
                    //
                    // Per PDF Spec ISO 32000-1:2008 Section 9.10.2:
                    // "If a ToUnicode CMap is not available, conforming readers may fall back
                    // to predefined encodings and glyph name lookup." ~keep

                    // A present-but-empty /ToUnicode (0 bfchar/bfrange) maps nothing, so it
                    // counts as absent — otherwise an Identity-ordered font with an empty CMap
                    // would suppress the fallbacks below and drop all its text. ~keep
                    let has_usable_tounicode = self
                        .to_unicode
                        .as_ref()
                        .and_then(|c| c.get())
                        .is_some_and(|cmap| !cmap.is_empty());
                    let is_identity_ordered = self
                        .cid_system_info
                        .as_ref()
                        .map(|info| info.ordering == "Identity")
                        .unwrap_or(false);

                    // The GID→AGL fallback below is a numeric *guess*: it reads the GID as a
                    // codepoint via the standard glyph-name table → AGL. It is meaningless for
                    // Identity-ordered subset fonts, whose GIDs are arbitrary — a remapped GID
                    // lands on an unrelated punctuation name (e.g. "Justin" → "J)'(i#") and would
                    // shadow the CID-as-Unicode mapping below — so it is skipped there. With a
                    // usable /ToUnicode present a code reaching here is genuinely unmapped, so the
                    // guess is suppressed entirely — prefer U+FFFD so the gap is detectable.
                    // ~keep
                    if !has_usable_tounicode
                        && !is_identity_ordered
                        && let Some(ref cid_to_gid) = self.cid_to_gid_map
                    {
                        if char_code > 0xFFFF {
                            tracing::trace!(
                                "CID 0x{:X} in font '{}' is too large (> 0xFFFF) for CIDToGIDMap AGL fallback - skipping",
                                char_code,
                                self.base_font
                            );
                            // Fall through to continue fallback attempts ~keep
                        } else {
                            let gid = cid_to_gid.get_gid(char_code as u16);

                            if let Some(glyph_name) = Self::gid_to_standard_glyph_name(gid)
                                && let Some(&unicode_char) = ADOBE_GLYPH_LIST.get(glyph_name)
                            {
                                tracing::trace!(
                                    "Adobe Glyph List fallback SUCCESS: font='{}' CID=0x{:04X} (GID={}) → glyph '{}' → '{}' (U+{:04X})",
                                    self.base_font,
                                    char_code,
                                    gid,
                                    glyph_name,
                                    unicode_char,
                                    unicode_char as u32
                                );
                                return Some(unicode_char.to_string());
                            }
                        }
                    }

                    // CID-as-Unicode fallback: many producers assign CID == Unicode codepoint.
                    // Used when there is no usable /ToUnicode, and — for Identity-ordered fonts —
                    // also for uncovered whitespace (CID 0x20 → space, which producers routinely
                    // omit and is reliably U+0020; dropping it would wreck word boundaries). Any
                    // other uncovered CID in a font that *has* a /ToUnicode has no codepoint we can
                    // trust (e.g. a ligature subset slot), so it decodes to U+FFFD instead of a
                    // plausible-but-wrong, per-file-varying guess. ~keep
                    let identity_whitespace = is_identity_ordered && char_code == 0x20;
                    if (!has_usable_tounicode || identity_whitespace)
                        && let Some(unicode_char) = char::from_u32(char_code)
                        && (!unicode_char.is_control() || unicode_char == ' ')
                    {
                        tracing::trace!(
                            "Type0 font '{}' Identity encoding CID-as-Unicode fallback: CID 0x{:04X} → '{}' (U+{:04X})",
                            self.base_font,
                            char_code,
                            unicode_char,
                            unicode_char as u32
                        );
                        return Some(unicode_char.to_string());
                    }
                    // Semantically a WARN ("glyph could not be mapped"), but this
                    // is the terminal branch of the per-character decode cascade
                    // (memoized per distinct char code, not per font) — a CJK
                    // document can hit this for thousands of CIDs, so WARN would
                    // flood the consumer. ~keep
                    tracing::trace!(
                        "Type0 font '{}' using Identity encoding: CID 0x{:04X} could not be mapped to Unicode. \
                         Embedded font: {} bytes.",
                        self.base_font,
                        char_code,
                        self.embedded_font_data.as_ref().map(|d| d.len()).unwrap_or(0)
                    );
                    return Some("\u{FFFD}".to_string());
                }

                if let Some(ch) = char::from_u32(char_code) {
                    tracing::trace!(
                        "Identity encoding (simple font '{}'): code 0x{:02X} → '{}' (U+{:04X})",
                        self.base_font,
                        char_code,
                        ch,
                        ch as u32
                    );
                    return Some(ch.to_string());
                }
            }
        }

        // ==================================================================================
        // PRIORITY 4: TrueType cmap fallback for simple fonts
        // ==================================================================================
        // When all encoding-based lookups fail, try the embedded TrueType cmap as a last
        // resort. For subset fonts, character codes may be GIDs that the encoding table
        // doesn't cover. The cmap provides GID → Unicode mapping. ~keep
        if self.subtype != "Type0"
            && let Some(tt_cmap) = self.truetype_cmap()
        {
            // Symbolic TrueType fonts index glyphs by content byte through a
            // (3,0)/(1,0) symbol cmap, so the byte is not the GID. Resolve
            // byte→GID first; fall back to byte-as-GID when no symbol cmap. ~keep
            let gid = tt_cmap.code_to_gid(char_code as u16).unwrap_or(char_code as u16);
            if let Some(unicode_char) = tt_cmap.get_unicode(gid) {
                return Some(unicode_char.to_string());
            }
        }

        // ==================================================================================
        // PRIORITY 5: Fallback - No Mapping Found
        // ==================================================================================
        // If we reach here, the character is either:
        // - A control character (0x00-0x1F, 0x7F-0x9F) - intentionally omitted
        // - A character code outside all known encodings
        // - From a malformed PDF missing encoding information
        //
        // Control characters don't have visible representations, so returning None
        // (which becomes empty string) is more appropriate than returning � (U+FFFD). ~keep
        tracing::trace!(
            "No Unicode mapping for font '{}' code=0x{:02X} (symbolic={}, encoding={:?}) - likely control char",
            self.base_font,
            char_code,
            self.is_symbolic(),
            self.encoding
        );

        // ==================================================================================
        // PRIORITY 6: Unicode Ligature Fallback
        // ==================================================================================
        // If no encoding mapping was found and the raw character code falls
        // in the Unicode ligature block (U+FB00-U+FB06), decompose into the
        // component letters. This is a pure-fallback codepath — when no
        // font data identifies the glyph, standard ligature decomposition
        // is the safest recovery. LaTeX and scientific PDF producers emit
        // these codes directly. ~keep
        let ligature_components = match char_code {
            0xFB00 => Some("ff"),
            0xFB01 => Some("fi"),
            0xFB02 => Some("fl"),
            0xFB03 => Some("ffi"),
            0xFB04 => Some("ffl"),
            0xFB05 | 0xFB06 => Some("st"),
            _ => None,
        };
        if let Some(s) = ligature_components {
            return Some(s.to_string());
        }

        unmapped_minus::recover(self, char_code).map(|minus| minus.to_string())
    }

    /// Determine the font weight using a comprehensive cascade of PDF spec methods.
    ///
    /// Priority order per PDF Spec ISO 32000-1:2008:
    /// 1. FontWeight field from FontDescriptor (Table 122) - MOST RELIABLE
    /// 2. ForceBold flag (bit 19) from Flags field (Table 123)
    /// 3. Font name heuristics (fallback for legacy PDFs): weight words, then TeX
    ///    fontname shape codes, then a regular style suffix
    /// 4. StemV analysis (stem thickness correlates with weight)
    ///
    /// # Returns
    ///
    /// FontWeight enum value (Thin to Black scale)
    ///
    /// # PDF Spec References
    ///
    /// - Table 122 (page 456): FontWeight values 100-900
    /// - Table 123 (page 457): ForceBold flag at bit 19 (0x40000)
    /// - Section 9.6.2: StemV field interpretation
    pub fn get_font_weight(&self) -> FontWeight {
        *self.weight_memo.get_or_init(|| self.compute_font_weight())
    }

    /// Uncached [`Self::get_font_weight`] body. Everything it reads is fixed at
    /// font-load time, so `weight_memo` can hold the answer for the font's life.
    fn compute_font_weight(&self) -> FontWeight {
        if let Some(weight_value) = self.font_weight {
            return FontWeight::from_pdf_value(weight_value);
        }

        if let Some(flags_value) = self.flags {
            const FORCE_BOLD_BIT: i32 = 1 << 18;
            if (flags_value & FORCE_BOLD_BIT) != 0 {
                tracing::debug!("Font '{}': ForceBold flag set (bit 19) → Bold", self.base_font);
                return FontWeight::Bold;
            }
        }

        let name_lower = self.base_font.to_lowercase();

        if name_lower.contains("black") || name_lower.contains("heavy") {
            return FontWeight::Black;
        }
        if name_lower.contains("extrabold") || name_lower.contains("ultrabold") {
            return FontWeight::ExtraBold;
        }
        if name_lower.contains("bold") {
            if name_lower.contains("semibold") || name_lower.contains("demibold") {
                return FontWeight::SemiBold;
            }
            return FontWeight::Bold;
        }
        if name_lower.contains("medium") {
            return FontWeight::Medium;
        }
        if name_lower.contains("light") {
            if name_lower.contains("extralight") || name_lower.contains("ultralight") {
                return FontWeight::ExtraLight;
            }
            return FontWeight::Light;
        }
        if name_lower.contains("thin") {
            return FontWeight::Thin;
        }

        // A producer-written StemV is unreliable: one arXiv converter writes 151 for CMR10
        // (the font program says 69) and 140 for CMBX10, which turned whole papers bold.
        // A weight the name states outright is the better evidence. ~keep
        if let Some(weight) = Self::tex_font_name_weight(&name_lower) {
            return weight;
        }
        if Self::names_bold_style_extension(&name_lower) {
            return FontWeight::Bold;
        }
        if Self::names_regular_style(&name_lower) {
            return FontWeight::Normal;
        }

        // ==================================================================================
        // PRIORITY 4: StemV Analysis (EXPERIMENTAL)
        // ==================================================================================
        // StemV measures vertical stem thickness. Empirically:
        // - StemV > 110: Usually bold (700+)
        // - StemV 80-110: Medium (500-600)
        // - StemV < 80: Normal or lighter (400-)
        //
        // NOTE: This is a heuristic and may not be reliable for all fonts.
        // PDF spec does not mandate this correlation. ~keep
        if let Some(stem_v) = self.stem_v {
            tracing::debug!("Font '{}': Using StemV analysis (StemV={})", self.base_font, stem_v);

            if stem_v > 110.0 {
                return FontWeight::Bold;
            } else if stem_v >= 80.0 {
                return FontWeight::Medium;
            }
            // If StemV < 80, continue to default (Normal) ~keep
        }

        FontWeight::Normal
    }

    /// Weight encoded in a TeX font name (Karl Berry's fontname scheme): `cmr10`,
    /// `cmbx12`, `sfrm1000`, `ecbx1200`, `eufb10`. Only a whole name of family prefix,
    /// lowercase shape letters and a design size qualifies, so no foundry font matches.
    /// `name_lower` may carry a subset tag (`ABCDEF+cmr10`).
    fn tex_font_name_weight(name_lower: &str) -> Option<FontWeight> {
        let name = name_lower.rsplit('+').next().unwrap_or(name_lower);
        let letters_end = name.find(|c: char| c.is_ascii_digit())?;
        let (letters, size) = name.split_at(letters_end);
        if !size.bytes().all(|b| b.is_ascii_digit()) || !letters.bytes().all(|b| b.is_ascii_lowercase()) {
            return None;
        }
        let bold = if let Some(shape) = letters.strip_prefix("cm") {
            if shape.is_empty() {
                return None;
            }
            // `cmbr` is CM Bright, a regular face; its bold is `cmbrbx`. ~keep
            // `dc` is demibold condensed (`cmssdc10`). ~keep
            (shape.starts_with('b') && !shape.starts_with("br"))
                || shape.contains("bx")
                || shape.starts_with("mib")
                || shape.ends_with("dc")
        } else if let Some(shape) = ["ec", "tc", "sf"]
            .iter()
            .find_map(|family| letters.strip_prefix(family))
        {
            if shape.len() != 2 {
                return None;
            }
            // `x` marks bold extended (`sx`, `xc` bold caps), `rb` roman bold. ~keep
            shape.starts_with('b') || shape.contains('x') || shape.ends_with("rb") || shape == "so"
        } else if let Some(shape) = letters.strip_prefix("eu") {
            if shape.len() != 2 {
                return None;
            }
            shape.ends_with('b')
        } else if matches!(letters, "msam" | "msbm") {
            false
        } else {
            return None;
        };
        Some(if bold { FontWeight::Bold } else { FontWeight::Normal })
    }

    /// Whether the name ends in a bold style extension, as the Advent 3B2 typesetter writes
    /// its hashed face names: `AdvOT3b30f6db.B` (bold), `.BI` (bold italic), `.I` (italic),
    /// optionally followed by an encoding variant (`AdvOT8b40f9c2.B+03`). These fonts carry no
    /// FontWeight, no ForceBold flag and a StemV of 0, so the extension is the only evidence.
    /// `name_lower` may carry a subset tag (`GLCEJD+advot3b30f6db.b`).
    fn names_bold_style_extension(name_lower: &str) -> bool {
        let name = match name_lower.split_once('+') {
            Some((tag, rest)) if tag.len() == 6 && tag.bytes().all(|b| b.is_ascii_alphabetic()) => rest,
            _ => name_lower,
        };
        let name = match name.rsplit_once('+') {
            Some((face, variant)) if !variant.is_empty() && variant.bytes().all(|b| b.is_ascii_digit()) => face,
            _ => name,
        };
        name.rsplit_once('.')
            .is_some_and(|(face, style)| !face.is_empty() && matches!(style, "b" | "bi"))
    }

    /// Whether a style suffix of the name says regular weight: `Arial-ItalicMT`,
    /// `SourceSansPro-Regular`, `Times-Roman`, `NimbusRomNo9L-Regu`. Weight words
    /// (`BoldItalic`) are matched before this runs; an abbreviated weight token
    /// (`Bookman-Demi-Italic`) leaves the decision to StemV.
    fn names_regular_style(name_lower: &str) -> bool {
        const REGULAR_STYLES: [&str; 10] = [
            "regular", "regu", "roman", "book", "normal", "plain", "italic", "it", "oblique", "obli",
        ];
        const WEIGHT_ABBREVIATIONS: [&str; 13] = [
            "demi", "semi", "bd", "blk", "hv", "medi", "extra", "ultra", "sb", "md", "xb", "eb", "dm",
        ];
        let styles: Vec<&str> = name_lower
            .split(['-', ','])
            .skip(1)
            .map(|style| style.strip_suffix("mt").unwrap_or(style))
            .collect();
        !styles
            .iter()
            .any(|style| WEIGHT_ABBREVIATIONS.iter().any(|weight| style.starts_with(weight)))
            && styles.iter().any(|style| REGULAR_STYLES.contains(style))
    }

    /// Check if this font is bold (convenience method).
    ///
    /// Returns true if font weight is SemiBold (600) or higher.
    ///
    /// # Examples
    ///
    /// ```ignore
    /// if font.is_bold() {
    ///     // Apply bold markdown formatting
    /// }
    /// ```
    pub fn is_bold(&self) -> bool {
        self.get_font_weight().is_bold()
    }

    /// Return true when this font's per-glyph widths come from the PDF's
    /// `/Widths` array (for simple fonts) or `/W` array (for Type0/CID
    /// fonts), rather than from the generic 500/550/600-thousandths-of-em
    /// fallback that `FontInfo::new` uses when neither is present.
    ///
    /// Callers use this to decide whether `byte_to_width_table` is
    /// trustworthy: when it returns false, every glyph reports the same
    /// fallback advance, so bounding-box widths computed from those
    /// advances systematically over- or under-estimate the visible text
    /// extent. On affected PDFs that collapses the real gap between
    /// adjacent `Tj`-positioned words, gluing words together in
    /// `extract_text` output even though the PDF itself places them on
    /// distinct positions.
    pub fn has_explicit_widths(&self) -> bool {
        // F14 fix: return true only when the font actually has explicit width data.
        // Previously returned true for ALL Type0 fonts, which disabled gap-correction
        // for Type0 fonts with no /W or /DW — exactly the fonts that need correction.
        // Now: true when /Widths is present (simple fonts), or when /W has entries
        // (CID fonts), or when /DW was explicitly set in the CIDFont dictionary. ~keep
        self.widths.is_some() || self.cid_widths.is_some() || self.has_explicit_dw
    }

    /// Whether the glyph widths come from the Adobe metrics of a standard-14 Times, Helvetica or
    /// Courier font when the font dictionary gives none, as [`Self::get_glyph_width`] does.
    pub(crate) fn has_standard_font_metrics(&self) -> bool {
        self.std14_memo.get_or_init(|| self.classify_std14()).is_some()
    }

    /// Check if this font is likely italic based on the font name.
    ///
    /// This is a heuristic check looking for "Italic" or "Oblique" in the font name.
    pub fn is_italic(&self) -> bool {
        *self.italic_memo.get_or_init(|| {
            let name_lower = self.base_font.to_lowercase();
            name_lower.contains("italic") || name_lower.contains("oblique")
        })
    }

    fn differences_name_resolves(&self, char_code: u32) -> bool {
        let Ok(code) = u8::try_from(char_code) else {
            return false;
        };
        let Some(name) = self.diff_glyph_names.get(&code) else {
            return false;
        };
        // Decimal names are left out: they fill only codes no base encoding defines, and a symbolic
        // font's built-in table is its base. ~keep
        glyph_name_to_unicode_string(name).is_some()
    }

    /// Check if this is a symbolic font based on FontDescriptor flags.
    ///
    /// Symbolic fonts (bit 3 set in /Flags) contain glyphs outside the Adobe standard
    /// Latin character set. For symbolic fonts, the PDF spec requires ignoring any
    /// Encoding entry and using direct character code mapping to the font's built-in encoding.
    ///
    /// Common symbolic fonts: Symbol, ZapfDingbats
    ///
    /// PDF Spec: ISO 32000-1:2008, Table 5.20 - Font descriptor flags
    /// Bit 3: Symbolic - Font contains glyphs outside Adobe standard Latin character set
    /// Bit 6: Nonsymbolic - Font uses Adobe standard Latin character set (mutually exclusive with bit 3)
    pub fn is_symbolic(&self) -> bool {
        if let Some(flags_value) = self.flags {
            // Bit 3 = 0x04 (1 << 2, since bits are numbered starting at 1 in PDF spec) ~keep
            const SYMBOLIC_BIT: i32 = 1 << 2;
            return (flags_value & SYMBOLIC_BIT) != 0;
        }

        let name_lower = self.base_font.to_lowercase();
        name_lower.contains("symbol") || name_lower.contains("zapf") || name_lower.contains("dingbat")
    }

    /// Whether the font's glyphs are symbols and not letters, by its name: Symbol, ZapfDingbats
    /// and Dingbats, Wingdings, Webdings and Marlett, with or without a subset tag. The descriptor
    /// flags cannot tell this: a subset text font is symbolic too. ~keep
    pub fn is_symbol_font(&self) -> bool {
        const SYMBOL_FONT_NAMES: [&str; 5] = ["symbol", "zapf", "dingbat", "wingdings", "webdings"];
        let name = super::unicode_decode::strip_subset_prefix(&self.base_font).to_lowercase();
        SYMBOL_FONT_NAMES.iter().any(|fragment| name.contains(fragment)) || name.starts_with("marlett")
    }

    /// Get character from encoding (custom or standard).
    ///
    /// Custom encoding support
    ///
    /// This method normalizes a raw character code through the font's encoding,
    /// converting it to the actual Unicode character. This ensures word boundary
    /// detection works on real characters, not raw byte codes.
    ///
    /// Per PDF Spec ISO 32000-1:2008, Section 9.6.6:
    /// - Custom encodings with /Differences override standard encodings
    /// - Standard encodings have well-defined mappings
    /// - Identity encoding passes codes through as-is
    ///
    /// # Arguments
    ///
    /// * `code` - The raw byte value from the PDF content stream
    ///
    /// # Returns
    ///
    /// The normalized Unicode character, or None if no mapping exists
    ///
    /// # Examples
    ///
    /// ```ignore
    /// use xberg_native_pdf::fonts::FontInfo;
    ///
    /// let font_info = /* ... load font ... */;
    /// if let Some(ch) = font_info.get_encoded_char(0x64) {
    ///     println!("Code 0x64 maps to: {}", ch);
    /// }
    /// ```
    pub fn get_encoded_char(&self, code: u8) -> Option<char> {
        match &self.encoding {
            Encoding::Custom(mappings) => mappings.get(&code).copied(),
            Encoding::Standard(_encoding_name) => {
                // Standard encoding: for now, assume ToUnicode CMap handles this
                // If we need explicit standard encoding tables, add them here
                // For basic ASCII range, we can pass through ~keep
                if code < 128 { Some(code as char) } else { None }
            }
            Encoding::Identity => {
                if code < 128 {
                    Some(code as char)
                } else {
                    None
                }
            }
        }
    }

    /// Check if font has custom encoding.
    ///
    /// Custom encoding support
    ///
    /// Returns true if the font uses a custom encoding with /Differences array,
    /// which overrides standard encoding for specific character codes.
    ///
    /// # Returns
    ///
    /// true if the font has a custom encoding, false otherwise
    ///
    /// # Examples
    ///
    /// ```ignore
    /// use xberg_native_pdf::fonts::FontInfo;
    ///
    /// let font_info = /* ... load font ... */;
    /// if font_info.has_custom_encoding() {
    ///     println!("Font uses custom encoding");
    /// }
    /// ```
    pub fn has_custom_encoding(&self) -> bool {
        matches!(self.encoding, Encoding::Custom(_))
    }
}

/// Map a PDF glyph name to a Unicode character.
///
/// This function implements the Adobe Glyph List (AGL) specification,
/// which defines standard mappings from PostScript glyph names to Unicode.
/// This is essential for parsing /Differences arrays in custom encodings.
///
/// # Arguments
///
/// * `glyph_name` - The PostScript glyph name (e.g., "bullet", "emdash", "Aacute")
///
/// # Returns
///
/// The corresponding Unicode character, or None if the glyph name is not recognized.
///
/// # References
///
/// - Adobe Glyph List Specification: https://github.com/adobe-type-tools/agl-specification
/// - PDF 32000-1:2008, Section 9.6.6.2 (Differences Arrays)
///
/// # Examples
///
/// ```ignore
/// # use xberg_native_pdf::fonts::font_dict::glyph_name_to_unicode;
/// assert_eq!(glyph_name_to_unicode("bullet"), Some('•'));
/// assert_eq!(glyph_name_to_unicode("emdash"), Some('—'));
/// assert_eq!(glyph_name_to_unicode("A"), Some('A'));
/// assert_eq!(glyph_name_to_unicode("unknown"), None);
/// ```ignore
///
/// Extended glyph names from TeX/math fonts (MSAM, MSBM, Computer Modern, etc.)
/// not present in the standard Adobe Glyph List.
static TEX_MATH_GLYPH_NAMES: phf::Map<&'static str, char> = phf::phf_map! {
    "square" => '\u{25A1}',
    "squaredot" => '\u{22A1}',
    "blacksquare" => '\u{25A0}',
    "dblarrowup" => '\u{21C8}',
    "dblarrowdwn" => '\u{21CA}',
    "dblarrowleft" => '\u{21C7}',
    "dblarrowright" => '\u{21C9}',
    "triangle" => '\u{25B3}',
    "triangledown" => '\u{25BD}',
    "triangleleft" => '\u{25C1}',
    "triangleright" => '\u{25B7}',
    "blacktriangle" => '\u{25B2}',
    "blacktriangledown" => '\u{25BC}',
    "blacktriangleleft" => '\u{25C0}',
    "blacktriangleright" => '\u{25B6}',
    "diamond" => '\u{25C7}',
    "blackdiamond" => '\u{25C6}',
    "circle" => '\u{25CB}',
    "bullet1" => '\u{2219}',
    "star" => '\u{22C6}',
    "bigstar" => '\u{2605}',
    "checkmark" => '\u{2713}',
    "maltese" => '\u{2720}',
    "arrowleft" => '\u{2190}',
    "arrowright" => '\u{2192}',
    "arrowup" => '\u{2191}',
    "arrowdown" => '\u{2193}',
    "arrowboth" => '\u{2194}',
    "arrowdblup" => '\u{21D1}',
    "arrowdbldown" => '\u{21D3}',
    "arrowdblleft" => '\u{21D0}',
    "arrowdblright" => '\u{21D2}',
    "arrowdblboth" => '\u{21D4}',
    "langle" => '\u{27E8}',
    "rangle" => '\u{27E9}',
    "lfloor" => '\u{230A}',
    "rfloor" => '\u{230B}',
    "lceil" => '\u{2308}',
    "rceil" => '\u{2309}',
    "emptyset" => '\u{2205}',
    "infty" => '\u{221E}',
    "nabla" => '\u{2207}',
    "partial" => '\u{2202}',
    "forall" => '\u{2200}',
    "exists" => '\u{2203}',
    "neg" => '\u{00AC}',
    "backslash" => '\u{005C}',
    "prime" => '\u{2032}',
    "natural" => '\u{266E}',
    "flat" => '\u{266D}',
    "sharp" => '\u{266F}',
};

/// Convert a Shift-JIS encoded byte sequence (1 or 2 bytes) to a Unicode character.
/// Uses the encoding_rs crate for correct, complete Shift-JIS decoding.
fn shift_jis_to_unicode(code: u16) -> Option<char> {
    let bytes = if code <= 0xFF {
        vec![code as u8]
    } else {
        vec![(code >> 8) as u8, (code & 0xFF) as u8]
    };
    let (decoded, _, had_errors) = encoding_rs::SHIFT_JIS.decode(&bytes);
    if had_errors {
        return None;
    }
    let mut chars = decoded.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    Some(c)
}

/// Normalize CJK radical "presentation" codepoints to their canonical unified
/// ideograph: CJK Radicals Supplement (U+2E80–2EFF) and Kangxi Radicals
/// (U+2F00–2FDF). These blocks hold the radical glyphs used in dictionaries and
/// are never part of running text — but a font cmap that maps a glyph shared
/// between a radical and its ideograph to the *radical* codepoint (and a
/// GID→Unicode reverse lookup that then prefers it) surfaces e.g. 欠→⽋, 立→⽴.
///
/// The mapping is Unicode's `Equivalent_Unified_Ideograph` property, not NFKC:
/// NFKC decomposes the whole Kangxi block but only 2 of the 115 Supplement
/// codepoints, so an NFKC-based pass silently no-ops on e.g. ⻘ (U+2ED8).
/// Fast-path returns the input untouched when it contains no radical-block char.
fn normalize_cjk_radical_forms(s: &str) -> String {
    use super::radical_forms::radical_to_unified_ideograph;
    if !s.chars().any(|c| matches!(c as u32, 0x2E80..=0x2FDF)) {
        return s.to_string();
    }
    s.chars()
        .map(|c| radical_to_unified_ideograph(c).unwrap_or(c))
        .collect()
}

pub(crate) fn glyph_name_to_unicode(glyph_name: &str) -> Option<char> {
    // Priority 1: Adobe Glyph List (AGL) lookup - O(1) with perfect hash
    // PDF Spec: ISO 32000-1:2008, Section 9.10.2 ~keep
    if let Some(&unicode_char) = super::adobe_glyph_list::ADOBE_GLYPH_LIST.get(glyph_name) {
        return Some(unicode_char);
    }

    // Priority 1b: Extended glyph names from TeX/math fonts (MSAM, MSBM, etc.)
    // These are well-known glyph names not in the standard AGL but common in
    // academic/mathematical PDFs generated by TeX/LaTeX. ~keep
    if let Some(&unicode_char) = TEX_MATH_GLYPH_NAMES.get(glyph_name) {
        return Some(unicode_char);
    }

    // Priority 2: Parse "uniXXXX" format (e.g., uni0041 -> A)
    // Common in custom fonts and font subsets ~keep
    if glyph_name.starts_with("uni")
        && glyph_name.len() == 7
        && let Ok(code_point) = u32::from_str_radix(&glyph_name[3..], 16)
        && let Some(c) = char::from_u32(code_point)
    {
        return Some(c);
    }

    // Priority 3: Parse "uXXXX" format (e.g., u0041 -> A)
    // Alternative format used by some PDF generators ~keep
    if glyph_name.starts_with('u')
        && glyph_name.len() >= 5
        && let Ok(code_point) = u32::from_str_radix(&glyph_name[1..], 16)
        && let Some(c) = char::from_u32(code_point)
    {
        return Some(c);
    }

    // Priority 4: Underscore-delimited compound glyph names (AGL spec section 2)
    // e.g. "f_f" → 'f'+'f', "f_i" → 'f'+'i', "T_h" → 'T'+'h'
    // Return the first component character for single-char return type ~keep
    if glyph_name.contains('_') {
        let parts: Vec<&str> = glyph_name.split('_').collect();
        if let Some(first) = parts.first()
            && let Some(&ch) = super::adobe_glyph_list::ADOBE_GLYPH_LIST.get(first)
        {
            return Some(ch);
        }
    }

    // Priority 5: delegate to the unified fallback chain
    // in `character_mapper::glyph_name_to_unicode`. The newer chain adds:
    //   - Variant-suffix stripping (`A.sc`, `bullet.alt`, `fi.001`) — common in
    //     subset fonts where producers append stylistic-variant tags.
    //   - Stricter `uniXXXX` (exactly 4 hex, no control chars) and `uXXXXX`
    //     (4..6 hex, no surrogates, no control chars) validation.
    // This brings simple-font / Type1 / CFF / Differences-array callers (which
    // route through this `font_dict::glyph_name_to_unicode` entry) onto the
    // same fallback chain as the Type0 Identity-H path. Inline-
    // image font streams (PDF spec §8.9.7) that resolve glyph names by this
    // path inherit the same behaviour transparently — no separate inline-image
    // codepath exists in this crate; inline images per spec carry only image
    // data, but any future inline-image font-resolution callsite will use this
    // unified chain by construction. ~keep
    if let Some(unicode_str) = super::character_mapper::glyph_name_to_unicode(glyph_name) {
        // The newer chain returns `String` (to allow multi-codepoint AGL
        // entries like ligatures, though current AGL values are all single
        // BMP codepoints). For the legacy `Option<char>` surface we only
        // forward if the result is exactly one `char` — multi-codepoint
        // results are handled by `glyph_name_to_unicode_string` below. ~keep
        let mut chars = unicode_str.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            return Some(c);
        }
    }

    tracing::trace!("Unknown glyph name not in Adobe Glyph List: '{}'", glyph_name);
    None
}

/// The character code a glyph name of decimal digits only spells, such as `/72`. A producer
/// convention, not a rule of the specification, so it applies to a whole name only. A simple
/// font's code is one byte, and a control character is never the intent.
fn decimal_glyph_name_to_unicode(glyph_name: &str) -> Option<char> {
    if !glyph_name.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    glyph_name
        .parse::<u8>()
        .ok()
        .map(char::from)
        .filter(|c| !c.is_control())
}

/// One `_` component of a glyph name: `uni` followed by a multiple of four hex digits is that
/// sequence of code points (surrogates reject it, per the AGL specification); anything else is a
/// single-name lookup.
fn component_to_string(component: &str) -> Option<String> {
    if let Some(hex) = component.strip_prefix("uni")
        && !hex.is_empty()
        && hex.len() % 4 == 0
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        let decoded: Option<String> = (0..hex.len())
            .step_by(4)
            .map(|start| {
                u32::from_str_radix(&hex[start..start + 4], 16)
                    .ok()
                    .and_then(char::from_u32)
            })
            .collect();
        if decoded.is_some() {
            return decoded;
        }
    }
    glyph_name_to_unicode(component).map(String::from)
}

/// The letters of an underscore-joined glyph name, by the Adobe Glyph List specification: drop
/// everything from the first `.`, split on `_`, map each component (an AGL name, `uniXXXX` or
/// `uXXXX`) and skip the empty and unknown ones. `None` when the name has neither an underscore nor
/// several `uni` code points, or no component maps.
fn glyph_name_components_to_string(glyph_name: &str) -> Option<String> {
    let base = glyph_name.split('.').next().unwrap_or_default();
    let multi_code_point_uni = base.strip_prefix("uni").is_some_and(|hex| hex.len() > 4);
    if !glyph_name.contains('_') && !multi_code_point_uni {
        return None;
    }
    let letters: String = base
        .split('_')
        .filter(|component| !component.is_empty())
        .filter_map(component_to_string)
        .collect();
    (!letters.is_empty()).then_some(letters)
}

/// Resolve a glyph name to a Unicode string, handling compound names.
///
/// Like `glyph_name_to_unicode` but returns a full String for compound glyph names
/// (underscore-delimited per AGL spec, e.g. "f_f" → "ff", "f_f_i" → "ffi").
pub(crate) fn glyph_name_to_unicode_string(glyph_name: &str) -> Option<String> {
    if let Some(joined) = glyph_name_components_to_string(glyph_name) {
        return Some(joined);
    }

    if let Some(ch) = glyph_name_to_unicode(glyph_name) {
        return Some(ch.to_string());
    }

    // Final fallback: unified chain — variant-suffix
    // stripping + strict uniXXXX / uXXXXX synth. Returns the full `String` shape
    // (multi-codepoint AGL entries are forwarded unchanged). ~keep
    super::character_mapper::glyph_name_to_unicode(glyph_name)
}

/// AGL Unicode for the closed set of punctuation glyph names that the Item 1
/// fix recovers (ISO 32000-1 §9.10.2(a)+(b)). Restricted deliberately to these
/// four names — generalising to all AGL names would re-introduce regression risk
/// against fonts whose ToUnicode is genuinely authoritative.
///
/// `period`→`"."`, `comma`→`","`, `hyphen`→`"-"`, `minus`→`"\u{2212}"`;
/// anything else → `None`.
fn punctuation_unicode_for_glyph_name(name: &str) -> Option<&'static str> {
    match name {
        "period" => Some("."),
        "comma" => Some(","),
        "hyphen" => Some("-"),
        "minus" => Some("\u{2212}"),
        _ => None,
    }
}

/// True iff `s` is a single character that is a "non-sensible symbol" — i.e. a
/// symbol/arrow/math glyph that is clearly not the punctuation a `period`/
/// `comma`/`hyphen`/`minus` glyph name denotes. This gates the Item 1
/// interceptions so they fire only when an upstream decode produced a wrong
/// symbol (e.g. U+00AC `¬` or an arrow/math char) for a punctuation-named code.
///
/// Covers the Latin-1 supplement symbol range (U+00A1..=U+00BF, which includes
/// U+00AC `¬`) and the arrow/math/symbol blocks (U+2190..=U+2BFF). Returns
/// `false` for `.`, `,`, `-`, ASCII digits, and any alphabetic letter.
fn is_non_sensible_symbol(s: &str) -> bool {
    let mut chars = s.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        // Empty or multi-char strings are not single non-sensible symbols. ~keep
        return false;
    };
    if c.is_alphabetic() || c.is_ascii_digit() || c.is_ascii_punctuation() {
        return false;
    }
    let cp = c as u32;
    matches!(cp, 0x00A1..=0x00BF | 0x2190..=0x2BFF)
}

// The old match-based glyph_name_to_unicode implementation has been replaced
// with a lookup in the complete Adobe Glyph List static map.
// See super::adobe_glyph_list::ADOBE_GLYPH_LIST for the new implementation. ~keep

/// Check if a character is a ligature.
///
/// This function identifies Unicode ligature characters (U+FB00 to U+FB06)
/// that are commonly used in PDFs for typographic ligatures.
///
/// # Arguments
///
/// * `c` - The character to check
///
/// # Returns
///
/// `true` if the character is a ligature, `false` otherwise.
///
/// # Examples
///
/// ```ignore
/// # use xberg_native_pdf::fonts::font_dict::is_ligature_char;
/// assert_eq!(is_ligature_char('ﬁ'), true); // U+FB01
/// assert_eq!(is_ligature_char('ﬂ'), true); // U+FB02
/// assert_eq!(is_ligature_char('A'), false);
/// ```ignore
fn is_ligature_char(c: char) -> bool {
    matches!(c, 'ﬀ' | 'ﬁ' | 'ﬂ' | 'ﬃ' | 'ﬄ' | 'ﬅ' | 'ﬆ')
}

/// Replace each Latin ligature presentation form (U+FB00-U+FB06) in `s` with its letters.
fn expand_ligature_forms(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match expand_ligature_char(c) {
            Some(letters) => out.push_str(letters),
            None => out.push(c),
        }
    }
    out
}

/// Expand a ligature character to its ASCII equivalent.
///
/// This function handles the Unicode ligature characters (U+FB00 to U+FB06)
/// and expands them to their multi-character ASCII equivalents.
///
/// # Arguments
///
/// * `c` - The character to potentially expand
///
/// # Returns
///
/// The expanded string if `c` is a ligature, None otherwise.
///
/// # Examples
///
/// ```ignore
/// # use xberg_native_pdf::fonts::font_dict::expand_ligature_char;
/// assert_eq!(expand_ligature_char('ﬁ'), Some("fi"));
/// assert_eq!(expand_ligature_char('ﬂ'), Some("fl"));
/// assert_eq!(expand_ligature_char('A'), None);
/// ```ignore
fn expand_ligature_char(c: char) -> Option<&'static str> {
    match c {
        'ﬀ' => Some("ff"),
        'ﬁ' => Some("fi"),
        'ﬂ' => Some("fl"),
        'ﬃ' => Some("ffi"),
        'ﬄ' => Some("ffl"),
        'ﬅ' => Some("st"),
        'ﬆ' => Some("st"),
        _ => None,
    }
}

/// Expand a Unicode ligature character code to its ASCII equivalent.
///
/// This function handles the Unicode ligature character codes (U+FB00 to U+FB04)
/// and expands them to their multi-character ASCII equivalents.
///
/// This is the u16 character code variant, used in the character mapping priority chain
/// where character codes come as u16 values directly from the PDF.
///
/// # Arguments
///
/// * `char_code` - The character code (as u16) to potentially expand
///
/// # Returns
///
/// The expanded string if `char_code` is a ligature, None otherwise.
///
/// # Examples
/// Look up a character in the Adobe Symbol font encoding.
///
/// This function implements the Symbol font encoding table as defined in
/// PDF Specification Appendix D.4 (ISO 32000-1:2008, pages 996-997).
///
/// Symbol font is used extensively in mathematical and scientific documents
/// for Greek letters, mathematical operators, and special symbols.
///
/// # Arguments
///
/// * `code` - The character code (0-255)
///
/// # Returns
///
/// The corresponding Unicode character, or None if not in the encoding.
///
/// # References
///
/// - PDF 32000-1:2008, Appendix D.4 - Symbol Encoding
///
/// # Examples
///
/// ```ignore
/// # use xberg_native_pdf::fonts::font_dict::symbol_encoding_lookup;
/// assert_eq!(symbol_encoding_lookup(0x72), Some('ρ')); // rho
/// assert_eq!(symbol_encoding_lookup(0x61), Some('α')); // alpha
/// assert_eq!(symbol_encoding_lookup(0xF2), Some('∫')); // integral
/// ```ignore
fn symbol_encoding_lookup(code: u8) -> Option<char> {
    match code {
        0x61 => Some('α'),
        0x62 => Some('β'),
        0x63 => Some('χ'),
        0x64 => Some('δ'),
        0x65 => Some('ε'),
        0x66 => Some('φ'),
        0x67 => Some('γ'),
        0x68 => Some('η'),
        0x69 => Some('ι'),
        0x6A => Some('ϕ'),
        0x6B => Some('κ'),
        0x6C => Some('λ'),
        0x6D => Some('μ'),
        0x6E => Some('ν'),
        0x6F => Some('ο'),
        0x70 => Some('π'),
        0x71 => Some('θ'),
        0x72 => Some('ρ'),
        0x73 => Some('σ'),
        0x74 => Some('τ'),
        0x75 => Some('υ'),
        0x76 => Some('ϖ'),
        0x77 => Some('ω'),
        0x78 => Some('ξ'),
        0x79 => Some('ψ'),
        0x7A => Some('ζ'),

        0x41 => Some('Α'),
        0x42 => Some('Β'),
        0x43 => Some('Χ'),
        0x44 => Some('Δ'),
        0x45 => Some('Ε'),
        0x46 => Some('Φ'),
        0x47 => Some('Γ'),
        0x48 => Some('Η'),
        0x49 => Some('Ι'),
        0x4B => Some('Κ'),
        0x4C => Some('Λ'),
        0x4D => Some('Μ'),
        0x4E => Some('Ν'),
        0x4F => Some('Ο'),
        0x50 => Some('Π'),
        0x51 => Some('Θ'),
        0x52 => Some('Ρ'),
        0x53 => Some('Σ'),
        0x54 => Some('Τ'),
        0x55 => Some('Υ'),
        0x57 => Some('Ω'),
        0x58 => Some('Ξ'),
        0x59 => Some('Ψ'),
        0x5A => Some('Ζ'),

        0xB1 => Some('±'),
        0xB4 => Some('÷'),
        0xB5 => Some('∞'),
        0xB6 => Some('∂'),
        0xB7 => Some('•'),
        0xB9 => Some('≠'),
        0xBA => Some('≡'),
        0xBB => Some('≈'),
        0xBC => Some('…'),
        0xBE => Some('⊥'),
        0xBF => Some('⊙'),

        0xD0 => Some('°'),
        0xD1 => Some('∇'),
        0xD2 => Some('¬'),
        0xD3 => Some('∧'),
        0xD4 => Some('∨'),
        0xD5 => Some('∏'),
        0xD6 => Some('√'),
        0xD7 => Some('⋅'),
        0xD8 => Some('⊕'),
        0xD9 => Some('⊗'),

        0xDA => Some('∈'),
        0xDB => Some('∉'),
        0xDC => Some('∠'),
        0xDD => Some('∇'),
        0xDE => Some('®'),
        0xDF => Some('©'), // copyright
        0xE0 => Some('™'),

        0xE1 => Some('∑'),
        0xE2 => Some('⊂'),
        0xE3 => Some('⊃'),
        0xE4 => Some('⊆'),
        0xE5 => Some('⊇'),
        0xE6 => Some('∪'),
        0xE7 => Some('∩'),
        0xE8 => Some('∀'),
        0xE9 => Some('∃'),
        0xEA => Some('¬'),

        0xF1 => Some('〈'),
        0xF2 => Some('∫'),
        0xF3 => Some('⌠'),
        0xF4 => Some('⌡'),
        0xF5 => Some('⊓'),
        0xF6 => Some('⊔'),
        0xF7 => Some('〉'),

        0x20 => Some(' '),
        0x21 => Some('!'),
        0x22 => Some('∀'),
        0x23 => Some('#'),
        0x24 => Some('∃'),
        0x25 => Some('%'),
        0x26 => Some('&'),
        0x27 => Some('∋'),
        0x28 => Some('('),
        0x29 => Some(')'),
        0x2A => Some('∗'),
        0x2B => Some('+'),
        0x2C => Some(','),
        0x2D => Some('−'),
        0x2E => Some('.'),
        0x2F => Some('/'),

        0x30..=0x39 => Some(code as char),

        0x3A => Some(':'),
        0x3B => Some(';'),
        0x3C => Some('<'),
        0x3D => Some('='),
        0x3E => Some('>'),
        0x3F => Some('?'),

        0x40 => Some('≅'),

        0x5B => Some('['),
        0x5C => Some('∴'),
        0x5D => Some(']'),
        0x5E => Some('⊥'),
        0x5F => Some('_'),

        0x7B => Some('{'),
        0x7C => Some('|'),
        0x7D => Some('}'),
        0x7E => Some('∼'),

        // Math operators previously missing from the Adobe Symbol set (Annex D.5). ~keep
        0xA3 => Some('\u{2264}'),
        0xA5 => Some('\u{221E}'),
        0xB3 => Some('\u{2265}'),

        _ => None,
    }
}

/// Look up a character in the Adobe ZapfDingbats font encoding.
///
/// This function implements a subset of the ZapfDingbats font encoding table
/// as defined in PDF Specification Appendix D.5 (ISO 32000-1:2008, page 998).
///
/// ZapfDingbats font is used for ornamental symbols, arrows, and decorative characters.
///
/// # Arguments
///
/// * `code` - The character code (0-255)
///
/// # Returns
///
/// The corresponding Unicode character, or None if not in the encoding.
///
/// # References
///
/// - PDF 32000-1:2008, Appendix D.5 - ZapfDingbats Encoding
fn zapf_dingbats_encoding_lookup(code: u8) -> Option<char> {
    match code {
        0x20 => Some(' '),
        0x21 => Some('✁'),
        0x22 => Some('✂'),
        0x23 => Some('✃'),
        0x24 => Some('✄'),
        0x25 => Some('☎'),
        0x26 => Some('✆'),
        0x27 => Some('✇'),
        0x28 => Some('✈'),
        0x29 => Some('✉'),
        0x2A => Some('☛'),
        0x2B => Some('☞'),
        0x2C => Some('✌'),
        0x2D => Some('✍'),
        0x2E => Some('✎'),
        0x2F => Some('✏'),

        0x30 => Some('✐'),
        0x31 => Some('✑'),
        0x32 => Some('✒'),
        0x33 => Some('✓'),
        0x34 => Some('✔'),
        0x35 => Some('✕'),
        0x36 => Some('✖'),
        0x37 => Some('✗'),
        0x38 => Some('✘'),
        0x39 => Some('✙'),
        0x3A => Some('✚'),
        0x3B => Some('✛'),
        0x3C => Some('✜'),
        0x3D => Some('✝'),
        0x3E => Some('✞'),
        0x3F => Some('✟'),

        0x40 => Some('✠'),
        0x41 => Some('✡'),
        0x42 => Some('✢'),
        0x43 => Some('✣'),
        0x44 => Some('✤'),
        0x45 => Some('✥'),
        0x46 => Some('✦'),
        0x47 => Some('✧'),
        0x48 => Some('★'),
        0x49 => Some('✩'),
        0x4A => Some('✪'),
        0x4B => Some('✫'),
        0x4C => Some('✬'),
        0x4D => Some('✭'),
        0x4E => Some('✮'),
        0x4F => Some('✯'),

        0x50 => Some('✰'),
        0x51 => Some('✱'),
        0x52 => Some('✲'),
        0x53 => Some('✳'),
        0x54 => Some('✴'),
        0x55 => Some('✵'),
        0x56 => Some('✶'),
        0x57 => Some('✷'),
        0x58 => Some('✸'),
        0x59 => Some('✹'),
        0x5A => Some('✺'),
        0x5B => Some('✻'),
        0x5C => Some('✼'),
        0x5D => Some('✽'),
        0x5E => Some('✾'),
        0x5F => Some('✿'),

        0x60 => Some('❀'),
        0x61 => Some('❁'),
        0x62 => Some('❂'),
        0x63 => Some('❃'),
        0x64 => Some('❄'),
        0x65 => Some('❅'),
        0x66 => Some('❆'),
        0x67 => Some('❇'),
        0x68 => Some('❈'),
        0x69 => Some('❉'),
        0x6A => Some('❊'),
        0x6B => Some('❋'),

        0x6C => Some('●'),
        0x6D => Some('○'),
        0x6E => Some('❍'),
        0x6F => Some('■'),
        0x70 => Some('□'),
        0x71 => Some('▢'),
        0x72 => Some('▣'),
        0x73 => Some('▤'),
        0x74 => Some('▥'),
        0x75 => Some('▦'),
        0x76 => Some('▧'),
        0x77 => Some('▨'),
        0x78 => Some('▩'),
        0x79 => Some('▪'),
        0x7A => Some('▫'),

        // Circled digits (Annex D.6, octal 254–323), previously dropped. Codes
        // are the spec's octal CODE in hex; each range is contiguous in Unicode. ~keep
        0xAC..=0xB5 => char::from_u32(0x2460 + (code as u32 - 0xAC)),
        0xB6..=0xBF => char::from_u32(0x2776 + (code as u32 - 0xB6)),
        0xC0..=0xC9 => char::from_u32(0x2780 + (code as u32 - 0xC0)),
        0xCA..=0xD3 => char::from_u32(0x278A + (code as u32 - 0xCA)),

        // Arrows (Annex D.6, octal 324–376): four singletons, then two runs. ~keep
        0xD4 => Some('\u{2794}'),
        0xD5 => Some('\u{2192}'),
        0xD6 => Some('\u{2194}'),
        0xD7 => Some('\u{2195}'),
        0xD8..=0xEF => char::from_u32(0x2798 + (code as u32 - 0xD8)),
        0xF1..=0xFE => char::from_u32(0x27B1 + (code as u32 - 0xF1)),

        _ => None,
    }
}

/// Look up a character in PDFDocEncoding.
///
/// PDFDocEncoding is a superset of ISO Latin-1 used as the default encoding
/// for PDF text strings and metadata (bookmarks, annotations, document info).
///
/// Codes 0-127 are identical to ASCII.
/// Codes 128-159 have special mappings (different from ISO Latin-1).
/// Codes 160-255 are identical to ISO Latin-1.
///
/// # PDF Spec Reference
///
/// ISO 32000-1:2008, Appendix D.2, Table D.2, page 994
///
/// # Arguments
///
/// * `code` - The byte code to look up (0-255)
///
/// # Returns
///
/// The Unicode character for this code, or None for undefined codes
pub fn pdfdoc_encoding_lookup(code: u8) -> Option<char> {
    match code {
        0x00..=0x17 | 0x20..=0x7F => Some(code as char),
        0x18 => Some('\u{02D8}'),
        0x19 => Some('\u{02C7}'),
        0x1A => Some('\u{02C6}'),
        0x1B => Some('\u{02D9}'),
        0x1C => Some('\u{02DD}'),
        0x1D => Some('\u{02DB}'),
        0x1E => Some('\u{02DA}'),
        0x1F => Some('\u{02DC}'),

        0x80 => Some('•'),
        0x81 => Some('†'),
        0x82 => Some('‡'),
        0x83 => Some('…'),
        0x84 => Some('—'),
        0x85 => Some('–'),
        0x86 => Some('ƒ'),
        0x87 => Some('⁄'),
        0x88 => Some('‹'),
        0x89 => Some('›'),
        0x8A => Some('−'),
        0x8B => Some('‰'),
        0x8C => Some('„'),
        0x8D => Some('\u{201C}'),
        0x8E => Some('\u{201D}'),
        0x8F => Some('\u{2018}'),
        0x90 => Some('\u{2019}'),
        0x91 => Some('‚'),
        0x92 => Some('™'),
        0x93 => Some('ﬁ'),
        0x94 => Some('ﬂ'),
        0x95 => Some('Ł'),
        0x96 => Some('Œ'),
        0x97 => Some('Š'),
        0x98 => Some('Ÿ'),
        0x99 => Some('Ž'),
        0x9A => Some('ı'),
        0x9B => Some('ł'),
        0x9C => Some('œ'),
        0x9D => Some('š'),
        0x9E => Some('ž'),
        0x9F => None,

        0xA0 => Some('\u{20AC}'),
        0xA1..=0xFF => Some(code as char),
    }
}

/// Look up a character in a standard PDF encoding.
///
/// This function provides support for standard PDF encodings including
/// PDFDocEncoding, WinAnsiEncoding, StandardEncoding, and MacRomanEncoding.
///
/// # Arguments
///
/// * `encoding` - The encoding name (e.g., "WinAnsiEncoding", "PDFDocEncoding")
/// * `code` - The character code (0-255)
///
/// # Returns
///
/// Whether an embedded font program's built-in `/Encoding` (`prog_enc`,
/// code→char) looks like a re-indexed subset **cipher** rather than a
/// meaningful text encoding to overlay on the producer-declared named base
/// `std_name`.
///
/// A real encoding (a few non-standard slots over a named base, e.g. space at
/// 0xCA) agrees with the named base on most of the codes they share; a subset
/// cipher — the font's own arbitrary glyph ordering — agrees on almost none,
/// and overlaying it would rewrite every mapped code into mojibake. Decide by
/// agreement: of the codes present in both, fewer than half resolving to the
/// same character means cipher. Empty overlap is treated as NOT a cipher (no
/// evidence either way; keep the prior overlay behaviour).
fn builtin_encoding_looks_like_cipher(prog_enc: &HashMap<u8, char>, std_name: &str) -> bool {
    let (mut agree, mut overlap) = (0u32, 0u32);
    for (&code, &ch) in prog_enc {
        if let Some(us) = standard_encoding_lookup(std_name, code)
            && let Some(sc) = us.chars().next()
        {
            overlap += 1;
            if sc == ch {
                agree += 1;
            }
        }
    }
    overlap > 0 && (agree as f32 / overlap as f32) < 0.5
}

/// The Unicode string for this character, or None if not in the encoding.
pub(super) fn standard_encoding_lookup(encoding: &str, code: u8) -> Option<String> {
    match encoding {
        "PDFDocEncoding" => pdfdoc_encoding_lookup(code).map(|c| c.to_string()),
        "WinAnsiEncoding" => {
            if (32..=126).contains(&code) {
                return Some((code as char).to_string());
            }

            // WinAnsiEncoding extended range (128-255)
            // Based on Windows-1252 encoding ~keep
            let unicode = match code {
                0x80 => '\u{20AC}',
                0x82 => '\u{201A}',
                0x83 => '\u{0192}',
                0x84 => '\u{201E}',
                0x85 => '\u{2026}',
                0x86 => '\u{2020}',
                0x87 => '\u{2021}',
                0x88 => '\u{02C6}',
                0x89 => '\u{2030}',
                0x8A => '\u{0160}',
                0x8B => '\u{2039}',
                0x8C => '\u{0152}',
                0x8E => '\u{017D}',
                0x91 => '\u{2018}',
                0x92 => '\u{2019}',
                0x93 => '\u{201C}',
                0x94 => '\u{201D}',
                0x95 => '\u{2022}',
                0x96 => '\u{2013}',
                0x97 => '\u{2014}',
                0x98 => '\u{02DC}',
                0x99 => '\u{2122}',
                0x9A => '\u{0161}',
                0x9B => '\u{203A}',
                0x9C => '\u{0153}',
                0x9E => '\u{017E}',
                0x9F => '\u{0178}',
                _ if code >= 0xA0 => char::from_u32(code as u32)?,
                _ => return None,
            };
            Some(unicode.to_string())
        }
        "StandardEncoding" => {
            // PostScript StandardEncoding per PDF Spec ISO 32000-1:2008, Annex D, Table D.1
            // NOTE: StandardEncoding differs significantly from ISO-8859-1 in the 0xA0-0xFF range.
            // Using ISO-8859-1 fallback here would produce wrong characters for ligatures,
            // smart quotes, accents, and other typographic characters. ~keep
            if (32..=126).contains(&code) {
                // Most codes in 32–126 match ASCII, with two exceptions:
                // 0x27 = "quoteright" → U+2019 (RIGHT SINGLE QUOTATION MARK)
                // 0x60 = "quoteleft" → U+2018 (LEFT SINGLE QUOTATION MARK)
                // All other printable ASCII codes are identity-mapped. ~keep
                let ch = match code {
                    0x27 => '\u{2019}',
                    0x60 => '\u{2018}',
                    _ => code as char,
                };
                Some(ch.to_string())
            } else {
                let unicode = match code {
                    0xA1 => '\u{00A1}',
                    0xA2 => '\u{00A2}',
                    0xA3 => '\u{00A3}',
                    0xA4 => '\u{2044}',
                    0xA5 => '\u{00A5}',
                    0xA6 => '\u{0192}',
                    0xA7 => '\u{00A7}',
                    0xA8 => '\u{00A4}',
                    0xA9 => '\u{0027}', // quotesingle (NOT copyright)
                    0xAA => '\u{201C}',
                    0xAB => '\u{00AB}',
                    0xAC => '\u{2039}',
                    0xAD => '\u{203A}',
                    0xAE => '\u{FB01}',
                    0xAF => '\u{FB02}',
                    0xB1 => '\u{2013}',
                    0xB2 => '\u{2020}',
                    0xB3 => '\u{2021}',
                    0xB4 => '\u{00B7}',
                    0xB6 => '\u{00B6}',
                    0xB7 => '\u{2022}',
                    0xB8 => '\u{201A}',
                    0xB9 => '\u{201E}',
                    0xBA => '\u{201D}',
                    0xBB => '\u{00BB}',
                    0xBC => '\u{2026}',
                    0xBD => '\u{2030}',
                    0xBF => '\u{00BF}',
                    0xC1 => '\u{0060}',
                    0xC2 => '\u{00B4}',
                    0xC3 => '\u{02C6}',
                    0xC4 => '\u{02DC}',
                    0xC5 => '\u{00AF}',
                    0xC6 => '\u{02D8}',
                    0xC7 => '\u{02D9}',
                    0xC8 => '\u{00A8}',
                    0xCA => '\u{02DA}',
                    0xCB => '\u{00B8}',
                    0xCD => '\u{02DD}',
                    0xCE => '\u{02DB}',
                    0xCF => '\u{02C7}',
                    0xD0 => '\u{2014}',
                    0xE1 => '\u{00C6}',
                    0xE3 => '\u{00AA}',
                    0xE8 => '\u{0141}',
                    0xE9 => '\u{00D8}',
                    0xEA => '\u{0152}',
                    0xEB => '\u{00BA}',
                    0xF1 => '\u{00E6}',
                    0xF5 => '\u{0131}',
                    0xF8 => '\u{0142}',
                    0xF9 => '\u{00F8}',
                    0xFA => '\u{0153}',
                    0xFB => '\u{00DF}',
                    _ => return None,
                };
                Some(unicode.to_string())
            }
        }
        "MacRomanEncoding" => {
            if (32..=126).contains(&code) {
                Some((code as char).to_string())
            } else {
                // Complete Mac OS Roman encoding per PDF Spec ISO 32000-1:2008, Annex D, Table D.2
                // ~keep
                let unicode = match code {
                    0x80 => '\u{00C4}',
                    0x81 => '\u{00C5}',
                    0x82 => '\u{00C7}',
                    0x83 => '\u{00C9}',
                    0x84 => '\u{00D1}',
                    0x85 => '\u{00D6}',
                    0x86 => '\u{00DC}',
                    0x87 => '\u{00E1}',
                    0x88 => '\u{00E0}',
                    0x89 => '\u{00E2}',
                    0x8A => '\u{00E4}',
                    0x8B => '\u{00E3}',
                    0x8C => '\u{00E5}',
                    0x8D => '\u{00E7}',
                    0x8E => '\u{00E9}',
                    0x8F => '\u{00E8}',
                    0x90 => '\u{00EA}',
                    0x91 => '\u{00EB}',
                    0x92 => '\u{00ED}',
                    0x93 => '\u{00EC}',
                    0x94 => '\u{00EE}',
                    0x95 => '\u{00EF}',
                    0x96 => '\u{00F1}',
                    0x97 => '\u{00F3}',
                    0x98 => '\u{00F2}',
                    0x99 => '\u{00F4}',
                    0x9A => '\u{00F6}',
                    0x9B => '\u{00F5}',
                    0x9C => '\u{00FA}',
                    0x9D => '\u{00F9}',
                    0x9E => '\u{00FB}',
                    0x9F => '\u{00FC}',
                    // 0xA0-0xBF: Symbols and punctuation (NOT Latin-1!) ~keep
                    0xA0 => '\u{2020}',
                    0xA1 => '\u{00B0}',
                    0xA2 => '\u{00A2}',
                    0xA3 => '\u{00A3}',
                    0xA4 => '\u{00A7}',
                    0xA5 => '\u{2022}',
                    0xA6 => '\u{00B6}',
                    0xA7 => '\u{00DF}',
                    0xA8 => '\u{00AE}',
                    0xA9 => '\u{00A9}', // copyright
                    0xAA => '\u{2122}',
                    0xAB => '\u{00B4}',
                    0xAC => '\u{00A8}',
                    0xAD => '\u{2260}',
                    0xAE => '\u{00C6}',
                    0xAF => '\u{00D8}',
                    0xB0 => '\u{221E}',
                    0xB1 => '\u{00B1}',
                    0xB2 => '\u{2264}',
                    0xB3 => '\u{2265}',
                    0xB4 => '\u{00A5}',
                    0xB5 => '\u{00B5}',
                    0xB6 => '\u{2202}',
                    0xB7 => '\u{2211}',
                    0xB8 => '\u{220F}',
                    0xB9 => '\u{03C0}',
                    0xBA => '\u{222B}',
                    0xBB => '\u{00AA}',
                    0xBC => '\u{00BA}',
                    0xBD => '\u{2126}',
                    0xBE => '\u{00E6}',
                    0xBF => '\u{00F8}',
                    0xC0 => '\u{00BF}',
                    0xC1 => '\u{00A1}',
                    0xC2 => '\u{00AC}',
                    0xC3 => '\u{221A}',
                    0xC4 => '\u{0192}',
                    0xC5 => '\u{2248}',
                    0xC6 => '\u{2206}',
                    0xC7 => '\u{00AB}',
                    0xC8 => '\u{00BB}',
                    0xC9 => '\u{2026}',
                    0xCA => '\u{00A0}',
                    0xCB => '\u{00C0}',
                    0xCC => '\u{00C3}',
                    0xCD => '\u{00D5}',
                    0xCE => '\u{0152}',
                    0xCF => '\u{0153}',
                    0xD0 => '\u{2013}',
                    0xD1 => '\u{2014}',
                    0xD2 => '\u{201C}',
                    0xD3 => '\u{201D}',
                    0xD4 => '\u{2018}',
                    0xD5 => '\u{2019}',
                    0xD6 => '\u{00F7}',
                    0xD7 => '\u{25CA}',
                    0xD8 => '\u{00FF}',
                    0xD9 => '\u{0178}',
                    0xDA => '\u{2044}',
                    0xDB => '\u{20AC}',
                    0xDC => '\u{2039}',
                    0xDD => '\u{203A}',
                    0xDE => '\u{FB01}',
                    0xDF => '\u{FB02}',
                    0xE0 => '\u{2021}',
                    0xE1 => '\u{00B7}',
                    0xE2 => '\u{201A}',
                    0xE3 => '\u{201E}',
                    0xE4 => '\u{2030}',
                    0xE5 => '\u{00C2}',
                    0xE6 => '\u{00CA}',
                    0xE7 => '\u{00C1}',
                    0xE8 => '\u{00CB}',
                    0xE9 => '\u{00C8}',
                    0xEA => '\u{00CD}',
                    0xEB => '\u{00CE}',
                    0xEC => '\u{00CF}',
                    0xED => '\u{00CC}',
                    0xEE => '\u{00D3}',
                    0xEF => '\u{00D4}',
                    0xF0 => '\u{F8FF}',
                    0xF1 => '\u{00D2}',
                    0xF2 => '\u{00DA}',
                    0xF3 => '\u{00DB}',
                    0xF4 => '\u{00D9}',
                    0xF5 => '\u{0131}',
                    0xF6 => '\u{02C6}',
                    0xF7 => '\u{02DC}',
                    0xF8 => '\u{00AF}',
                    0xF9 => '\u{02D8}',
                    0xFA => '\u{02D9}',
                    0xFB => '\u{02DA}',
                    0xFC => '\u{00B8}',
                    0xFD => '\u{02DD}',
                    0xFE => '\u{02DB}',
                    0xFF => '\u{02C7}',
                    _ => return None,
                };
                Some(unicode.to_string())
            }
        }
        _ => {
            if code.is_ascii() && code >= 32 {
                Some((code as char).to_string())
            } else {
                None
            }
        }
    }
}

/// Decode a raw CJK multi-byte character code to Unicode using legacy encodings.
///
/// For Type0 fonts using named CJK CMaps (e.g., "GBK-EUC-H", "GB-EUC-H",
/// "ETen-B5-H", "EUC-H", "KSC-EUC-H"), the 2-byte value read from the content
/// stream is NOT an Adobe CID — it is a raw multi-byte encoding value (GBK,
/// EUC-CN, Big5, EUC-JP, or EUC-KR). Adobe-GB1 CIDs cap at ~30 553, so
/// `lookup_predefined_cmap` always returns None for GBK values ≥ 0xA1A1,
/// the caller falls through to a broken `char::from_u32` path that maps them
/// to Korean Hangul (same code-point range).
///
/// This function catches that case and decodes with encoding_rs so the correct
/// CJK characters come out.
/// Selects the legacy multi-byte encoding for a non-Unicode-based predefined CMap name,
/// given the CIDSystemInfo ordering. Extracted verbatim from `decode_cjk_raw_charcode`'s
/// `enc` binding — pure code motion, same condition order and same `None` fallback. ~keep
fn select_cjk_legacy_encoding(enc_name: &str, ordering: &str) -> Option<&'static encoding_rs::Encoding> {
    if enc_name.contains("GBK")
        || enc_name.contains("GB-")
        || enc_name.contains("GBpc")
        || (enc_name.contains("EUC") && (ordering == "GB1" || enc_name.starts_with("GB")))
    {
        Some(encoding_rs::GBK)
    } else if enc_name.contains("B5") || enc_name.contains("CNS") || (enc_name.contains("EUC") && ordering == "CNS1") {
        Some(encoding_rs::BIG5)
    } else if enc_name.contains("EUC") && ordering == "Japan1" {
        Some(encoding_rs::EUC_JP)
    } else if (enc_name.contains("KSC") || enc_name.contains("KSCms")) && ordering == "Korea1" {
        Some(encoding_rs::EUC_KR)
    } else {
        None
    }
}

fn decode_cjk_raw_charcode(char_code: u32, enc_name: &str, cid_system_info: &Option<CIDSystemInfo>) -> Option<String> {
    let ordering = cid_system_info.as_ref().map(|i| i.ordering.as_str()).unwrap_or("");

    if enc_name.starts_with("CNS-EUC") {
        // Every CNS-EUC code belongs to this CMap's codespace: unmapped or
        // damaged codes must not fall through to the truncated-CID lookup or
        // raw-codepoint fallback below (GH #4978). ~keep
        return Some(
            super::cns_euc::decode_cns_euc_char(char_code, enc_name.ends_with("-V"))
                .map(String::from)
                .unwrap_or_else(|| "\u{FFFD}".to_string()),
        );
    }

    // CORPUS-3: the bare Adobe predefined CMaps "H"/"V" are (overwhelmingly)
    // Adobe-Japan1-H/V and carry JIS X 0208 codes in GL form (both bytes
    // 0x21–0x7E). encoding_rs decodes EUC-JP (high bit set), so lift GL→EUC by
    // OR-ing 0x8080, then decode. Recovers non-embedded Japanese (noembed-jis7:
    // "あいうえお" was emitted as garbage "CACCCECGCI"). ~keep
    if (enc_name == "H" || enc_name == "V") && (ordering == "Japan1" || ordering.is_empty()) {
        let hi = (char_code >> 8) & 0xFF;
        let lo = char_code & 0xFF;
        if (0x21..=0x7E).contains(&hi) && (0x21..=0x7E).contains(&lo) {
            let euc = [(hi | 0x80) as u8, (lo | 0x80) as u8];
            let (decoded, _, errors) = encoding_rs::EUC_JP.decode(&euc);
            if !errors {
                let r = decoded.replace('\u{FFFD}', "");
                if !r.is_empty() {
                    return Some(r);
                }
            }
        }
        if char_code <= 0x7E
            && let Some(c) = char::from_u32(char_code)
        {
            return Some(c.to_string());
        }
    }

    let enc = select_cjk_legacy_encoding(enc_name, ordering)?;

    // The code's own bytes: a single-byte code must not gain a NUL lead byte. ~keep
    let bytes = char_code.to_be_bytes();
    let start = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len() - 1);

    let (decoded, _, errors) = enc.decode(&bytes[start..]);
    if errors {
        return None;
    }
    let result = decoded.replace('\u{FFFD}', "");
    if result.is_empty() { None } else { Some(result) }
}

// Maximum valid CID for each Adobe character collection (Fix C – OOB guard).
// CIDs beyond these values have no defined Unicode mapping; return None early
// to avoid accidental wrap-around in future table expansions.
//
// Sources:
//   Adobe-GB1-5 (TN #5079): 30,283 CIDs (0–30,283)
//   Adobe-Japan1-7 (TN #5078): 23,059 CIDs (0–23,059)
//   Adobe-CNS1-7 (TN #5080): 20,316 CIDs (0–20,316)
//   Adobe-Korea1-2 (TN #5093): 18,351 CIDs (0–18,351) ~keep
const CID_MAX_GB1: u16 = 30_283;
const CID_MAX_JAPAN1: u16 = 23_059;
const CID_MAX_CNS1: u16 = 20_316;
const CID_MAX_KOREA1: u16 = 18_351;

/// Lookup Unicode code point for a CID in a predefined Unicode-based CMap.
///
/// Predefined CMaps for CJK fonts map CID values from Adobe character collections to Unicode.
/// Per PDF Spec ISO 32000-1:2008 Section 9.7.5.2.
///
/// # Arguments
///
/// * `cmap_name` - The predefined CMap name (e.g., "UniGB-UCS2-H")
/// * `cid_system_info` - The CIDSystemInfo identifying the character collection
/// * `cid` - The Character ID (CID) to look up
///
/// # Returns
///
/// The corresponding Unicode code point, or None if not found.
///
/// # Predefined CMaps Supported
///
/// - UniGB-UCS2-H: Adobe-GB1 (Simplified Chinese)
/// - UniJIS-UCS2-H: Adobe-Japan1 (Japanese)
/// - UniCNS-UCS2-H: Adobe-CNS1 (Traditional Chinese)
/// - UniKS-UCS2-H: Adobe-Korea1 (Korean)
fn lookup_predefined_cmap(cmap_name: &str, cid_system_info: &Option<CIDSystemInfo>, cid: u16) -> Option<u32> {
    let system_info = cid_system_info.as_ref()?;

    // Fix C: guard out-of-bounds CIDs before hitting the lookup table.
    // CIDs beyond the collection maximum have no defined Unicode mapping. ~keep
    let max_cid = match system_info.ordering.as_str() {
        "GB1" => CID_MAX_GB1,
        "Japan1" => CID_MAX_JAPAN1,
        "CNS1" => CID_MAX_CNS1,
        "Korea1" => CID_MAX_KOREA1,
        // Adobe-Arabic-1 / Adobe-Persian-1: `lookup_adobe_arabic` rejects
        // unmapped CIDs itself, so the bound is just an early-out. ~keep
        "Arabic" | "Persian" => u16::MAX,
        _ => return None,
    };
    if cid > max_cid {
        tracing::trace!(
            "CID {} exceeds max {} for ordering '{}' → returning None (OOB)",
            cid,
            max_cid,
            system_info.ordering
        );
        return None;
    }

    match (cmap_name, system_info.ordering.as_str()) {
        ("UniGB-UCS2-H", "GB1") => lookup_adobe_gb1_to_unicode(cid),
        ("UniJIS-UCS2-H", "Japan1") => lookup_adobe_japan1_to_unicode(cid),
        ("UniCNS-UCS2-H", "CNS1") => lookup_adobe_cns1_to_unicode(cid),
        ("UniKS-UCS2-H", "Korea1") => lookup_adobe_korea1_to_unicode(cid),
        // Fallback: match by CIDSystemInfo ordering alone.
        // Some PDFs use encoding CMaps with custom names (e.g., "Adobe-Japan1-2")
        // that are identity mappings (charcode == CID). The CID→Unicode lookup
        // should still work based on the character collection ordering. ~keep
        (_, "GB1") => lookup_adobe_gb1_to_unicode(cid),
        (_, "Japan1") => lookup_adobe_japan1_to_unicode(cid),
        (_, "CNS1") => lookup_adobe_cns1_to_unicode(cid),
        (_, "Korea1") => lookup_adobe_korea1_to_unicode(cid),
        // Adobe-Arabic-1 / Adobe-Persian-1 CIDFonts without /ToUnicode (Nazanin,
        // Yagut, Mitra, Lotus). `lookup_adobe_arabic` is the §9.10.3 step-3
        // identity fallback; without it these decode as Latin-Extended-B garbage. ~keep
        (_, "Arabic") | (_, "Persian") => crate::fonts::cid_mappings::lookup_adobe_arabic(cid),
        _ => None,
    }
}

/// Map CID from Adobe-GB1 character collection to Unicode.
///
/// Adobe-GB1 contains Simplified Chinese characters from GB 2312 and extensions.
/// Reference: Adobe Technical Note #5079 (Adobe-GB1-4 Character Collection)
fn lookup_adobe_gb1_to_unicode(cid: u16) -> Option<u32> {
    crate::fonts::cid_mappings::lookup_adobe_gb1(cid)
}

/// Map CID from Adobe-Japan1 character collection to Unicode.
///
/// Adobe-Japan1 contains Japanese characters from JIS X 0208, JIS X 0212, etc.
/// Reference: Adobe Technical Note #5078 (Adobe-Japan1-4 Character Collection)
fn lookup_adobe_japan1_to_unicode(cid: u16) -> Option<u32> {
    crate::fonts::cid_mappings::lookup_adobe_japan1(cid)
}

/// Map CID from Adobe-CNS1 character collection to Unicode.
///
/// Adobe-CNS1 contains Traditional Chinese characters from CNS 11643 and extensions.
/// Reference: Adobe Technical Note #5080 (Adobe-CNS1-4 Character Collection)
fn lookup_adobe_cns1_to_unicode(cid: u16) -> Option<u32> {
    crate::fonts::cid_mappings::lookup_adobe_cns1(cid)
}

/// Map CID from Adobe-Korea1 character collection to Unicode.
///
/// Adobe-Korea1 contains Korean characters from KS X 1001 and KS X 1002.
/// Reference: Adobe Technical Note #5093 (Adobe-Korea1-2 Character Collection)
fn lookup_adobe_korea1_to_unicode(cid: u16) -> Option<u32> {
    crate::fonts::cid_mappings::lookup_adobe_korea1(cid)
}

/// Ascent/descent (as fractions of em) for the 14 standard PDF fonts.
/// Values from Adobe AFM files; used when no FontDescriptor is present.
fn standard_font_metrics(base_font: &str) -> Option<(f32, f32)> {
    // Strip subset prefix (e.g. "ABCDEF+Courier" -> "Courier") ~keep
    let name = if let Some(pos) = base_font.find('+') {
        &base_font[pos + 1..]
    } else {
        base_font
    };
    match name {
        "Courier" | "Courier-Bold" | "Courier-Oblique" | "Courier-BoldOblique" => Some((0.629, -0.157)),
        "Helvetica" | "Helvetica-Bold" | "Helvetica-Oblique" | "Helvetica-BoldOblique" => Some((0.718, -0.207)),
        "Times-Roman" => Some((0.683, -0.217)),
        "Times-Bold" => Some((0.676, -0.205)),
        "Times-Italic" => Some((0.683, -0.205)),
        "Times-BoldItalic" => Some((0.683, -0.205)),
        "Symbol" => Some((1.010, -0.293)),
        "ZapfDingbats" => Some((0.820, -0.143)),
        _ => None,
    }
}

/// Distinct character codes one font memoizes: every two-byte code, so a hostile document that
/// shows four-byte codes cannot grow a font that outlives it in the global font cache.
const MAX_UNICODE_MEMO_ENTRIES: usize = 1 << 16;

#[cfg(test)]
mod tests;
