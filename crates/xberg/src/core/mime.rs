//! MIME type detection and validation.
//!
//! This module provides utilities for detecting MIME types from file extensions
//! and validating them against supported types.
//!
//! Format information is centralized in the `FORMATS` registry. All extension-to-MIME
//! mappings and supported MIME type validation are derived from this single source of truth.

use crate::security::SecurityLimits;
use crate::{Result, XbergError};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::LazyLock;

/// A supported document format entry.
///
/// Represents a file extension, its corresponding MIME type that Xberg can process and the
/// aliases that are accepted for that type.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct SupportedFormat {
    /// File extension (without leading dot), e.g., "pdf", "docx". Empty for a type that has
    /// no file extension, such as `text/x-source-code`.
    pub extension: String,
    /// MIME type string, e.g., "application/pdf"
    pub mime_type: String,
    /// Other MIME types accepted for this format; each one is returned as `mime_type`.
    #[serde(default)]
    pub aliases: Vec<String>,
}

pub(crate) const OCTET_STREAM_MIME_TYPE: &str = "application/octet-stream";
pub(crate) const HTML_MIME_TYPE: &str = "text/html";
const DBF_MIME_TYPE: &str = "application/vnd.dbf";
const MIME_SNIFF_LENGTH: usize = 4096;
const NAMED_MIME_SNIFF_LENGTH: usize = 8192;
const SQLITE_APPLICATION_ID_OFFSET: usize = 68;
const SQLITE_APPLICATION_ID_LENGTH: usize = 4;
const GEOPACKAGE_APPLICATION_ID: &[u8; SQLITE_APPLICATION_ID_LENGTH] = b"GPKG";
const GEOPACKAGE_LEGACY_APPLICATION_ID: &[u8; SQLITE_APPLICATION_ID_LENGTH] = b"GP10";
const J2C_CODESTREAM_MAGIC: &[u8; 4] = b"\xFF\x4F\xFF\x51";
/// MS-CFB (compound binary file) signature, shared by legacy .doc/.xls/.ppt.
#[cfg(any(feature = "office", feature = "hwp", feature = "email"))]
const OLE2_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

#[derive(Clone, Copy, PartialEq, Eq)]
enum PackageInspection {
    HeaderOnly,
    FullArchive,
}

/// Element names that identify a markup fragment as HTML rather than generic XML.
///
/// Deliberately conservative: every entry is an element that exists in HTML and is not a
/// plausible root for the XML vocabularies this crate also extracts (DocBook, JATS, FB2,
/// OPML, RSS). Ambiguous names shared with those vocabularies — `title`, `table`, `para`,
/// `section`, `article`, `link`, `code` — are omitted on purpose, so a borderline document
/// keeps its current XML routing instead of being silently rerouted.
const HTML_FRAGMENT_ELEMENTS: &[&str] = &[
    "a",
    "b",
    "blockquote",
    "body",
    "br",
    "button",
    "div",
    "em",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "header",
    "hr",
    "i",
    "iframe",
    "img",
    "input",
    "label",
    "li",
    "main",
    "meta",
    "nav",
    "ol",
    "option",
    "p",
    "pre",
    "script",
    "select",
    "span",
    "strong",
    "style",
    "table",
    "tbody",
    "td",
    "textarea",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
];

/// Return `true` when `trimmed` opens as HTML rather than as generic XML.
///
/// Recognises the two document preambles case-insensitively (`<!doctype html>` is at least
/// as common in the wild as the uppercase spelling) and, for fragments that carry no
/// preamble at all, the name of the first element.
fn looks_like_html(trimmed: &str) -> bool {
    let lowered_prefix: String = trimmed.chars().take(16).flat_map(char::to_lowercase).collect();
    if lowered_prefix.starts_with("<!doctype html") || lowered_prefix.starts_with("<html") {
        return true;
    }

    let Some(after_bracket) = trimmed.strip_prefix('<') else {
        return false;
    };
    let name_length = after_bracket
        .find(|character: char| !character.is_ascii_alphanumeric())
        .unwrap_or(after_bracket.len());
    let (name, rest) = after_bracket.split_at(name_length);
    // Require the tag to actually close here, so `<tr:foo>` (a namespace prefix that happens
    // to collide with an HTML name) stays XML.
    if !matches!(
        rest.chars().next(),
        Some('>') | Some(' ') | Some('/') | Some('\t') | Some('\n') | Some('\r')
    ) {
        return false;
    }

    let name = name.to_ascii_lowercase();
    HTML_FRAGMENT_ELEMENTS.contains(&name.as_str())
}
pub(crate) const DOCBOOK_MIME_TYPE: &str = "application/docbook+xml";
pub(crate) const JATS_MIME_TYPE: &str = "application/x-jats+xml";

/// Return the XML vocabulary that `trimmed` declares, if it declares one.
///
/// Real DocBook and JATS documents use the `.xml` extension, so the extension
/// map alone routes them to the generic XML extractor and their structure and
/// equations are lost.
///
/// The test is structural, not a search of the text. A public identifier counts
/// only inside the DOCTYPE declaration, and a namespace counts only when the
/// root element declares it. A stylesheet, a schema or a catalog that merely
/// names DocBook keeps its generic XML routing.
fn xml_vocabulary(trimmed: &str) -> Option<&'static str> {
    let doctype = declaration_of(trimmed, "<!DOCTYPE");
    if let Some(doctype) = doctype {
        if doctype.contains("//OASIS//DTD DocBook") {
            return Some(DOCBOOK_MIME_TYPE);
        }
        if doctype.contains("//NLM//DTD JATS") || doctype.contains("//NLM//DTD Journal") {
            return Some(JATS_MIME_TYPE);
        }
    }
    let root = root_start_tag(trimmed)?;
    if root_is_in_namespace(root, "http://docbook.org/ns/docbook") {
        return Some(DOCBOOK_MIME_TYPE);
    }
    if root_has_name_in_namespace(root, "kml", "http://www.opengis.net/kml/2.2") {
        return Some(KML_MIME_TYPE);
    }
    if root_has_name_in_namespace(root, "gpx", "http://www.topografix.com/GPX/1/1")
        || root_has_name_in_namespace(root, "gpx", "http://www.topografix.com/GPX/1/0")
    {
        return Some(GPX_MIME_TYPE);
    }
    if root_is_gml(root) {
        return Some(GML_MIME_TYPE);
    }
    if root_has_name_in_namespace(root, "document", ODF_OFFICE_NAMESPACE) {
        match root_attribute_value(root, "office:mimetype") {
            Some(ODG_MIME_TYPE) => return Some(ODG_FLAT_MIME_TYPE),
            Some(ODT_MIME_TYPE) => return Some(FODT_MIME_TYPE),
            Some(ODS_MIME_TYPE) => return Some(FODS_MIME_TYPE),
            _ => {}
        }
    }
    root_has_name_in_namespace(root, "html", "http://www.w3.org/1999/xhtml").then_some("application/xhtml+xml")
}

const GML_NAMESPACES: [&str; 2] = ["http://www.opengis.net/gml", "http://www.opengis.net/gml/3.2"];

/// A GML document's root is a GML element (`gml:FeatureCollection`) or, for a WFS response or an
/// application schema, a `FeatureCollection` that binds the `gml` prefix to a GML namespace.
/// A stylesheet that merely declares the prefix keeps its generic XML routing.
fn root_is_gml(root: &str) -> bool {
    GML_NAMESPACES.iter().any(|namespace| {
        root_is_in_namespace(root, namespace)
            || (root_has_local_name(root, "FeatureCollection")
                && root_attribute_value(root, "xmlns:gml").is_some_and(|uri| uri == *namespace))
    })
}

fn root_has_local_name(root: &str, expected_name: &str) -> bool {
    let qualified_name = root
        .trim_start_matches('<')
        .split([' ', '\t', '\n', '\r', '>', '/'])
        .next()
        .unwrap_or_default();
    qualified_name.rsplit(':').next() == Some(expected_name)
}

fn root_has_name_in_namespace(root: &str, expected_name: &str, namespace: &str) -> bool {
    let qualified_name = root
        .trim_start_matches('<')
        .split([' ', '\t', '\n', '\r', '>', '/'])
        .next()
        .unwrap_or_default();
    let local_name = qualified_name.rsplit(':').next().unwrap_or_default();
    local_name.eq_ignore_ascii_case(expected_name) && root_is_in_namespace(root, namespace)
}

/// Report whether the root element itself belongs to `namespace`.
///
/// A declaration alone proves nothing: an XSL stylesheet that transforms
/// DocBook binds the namespace on its own root. The element belongs to the
/// namespace only when the binding it carries is the one its name uses.
fn root_is_in_namespace(root: &str, namespace: &str) -> bool {
    let name = root
        .trim_start_matches('<')
        .split([' ', '\t', '\n', '\r', '>', '/'])
        .next()
        .unwrap_or_default();
    let binding = match name.split_once(':') {
        Some((prefix, _)) => format!("xmlns:{prefix}"),
        None => "xmlns".to_string(),
    };
    root_attribute_value(root, &binding).is_some_and(|uri| uri == namespace)
}

fn root_attribute_value<'a>(root: &'a str, expected_name: &str) -> Option<&'a str> {
    let mut rest = root.trim_start_matches('<');
    rest = &rest[rest.find(|character: char| character.is_ascii_whitespace())?..];
    loop {
        rest = rest.trim_start();
        if rest.starts_with('>') || rest.starts_with('/') {
            return None;
        }
        let name_length = rest
            .find(|character: char| character.is_ascii_whitespace() || matches!(character, '=' | '>' | '/'))
            .unwrap_or(rest.len());
        let (name, after_name) = rest.split_at(name_length);
        rest = after_name.trim_start();
        rest = rest.strip_prefix('=')?.trim_start();
        let quote = rest
            .chars()
            .next()
            .filter(|character| matches!(character, '"' | '\''))?;
        let value = &rest[quote.len_utf8()..];
        let end = value.find(quote)?;
        if name == expected_name {
            return Some(&value[..end]);
        }
        rest = &value[end + quote.len_utf8()..];
    }
}

/// Return the text of the first declaration that opens with `opener`.
///
/// The declaration ends at its own `>`. An internal subset may hold a `>`
/// inside brackets, so the scan tracks bracket depth rather than searching for
/// a `]` anywhere in the document: a `]` in the body would otherwise stretch
/// the declaration over the whole file.
fn declaration_of<'a>(trimmed: &'a str, opener: &str) -> Option<&'a str> {
    let start = trimmed.find(opener)?;
    let rest = &trimmed[start..];
    let tail = &rest[opener.len()..];
    let end = crate::utils::xml_utils::doctype_end(tail)?;
    Some(&rest[..opener.len() + end])
}

/// Return the start tag of the root element, skipping the prolog.
///
/// The scan stops at the first element, so a namespace bound deeper in the
/// document cannot claim the file.
fn root_start_tag(trimmed: &str) -> Option<&str> {
    let mut rest = trimmed;
    loop {
        let open = rest.find('<')?;
        rest = &rest[open..];
        if rest.starts_with("<?") || rest.starts_with("<!") {
            let skip = if rest.starts_with("<!DOCTYPE") {
                declaration_of(rest, "<!DOCTYPE").map(str::len)?
            } else {
                rest.find('>')?
            };
            debug_assert!(skip < rest.len(), "a declaration ends inside the input");
            rest = &rest[skip + 1..];
            continue;
        }
        let end = rest.find('>')?;
        return Some(&rest[..=end]);
    }
}

pub(crate) const PDF_MIME_TYPE: &str = "application/pdf";
pub(crate) const PLAIN_TEXT_MIME_TYPE: &str = "text/plain";
pub(crate) const POWER_POINT_MIME_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.presentation";
pub(crate) const DOCX_MIME_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
pub(crate) const LEGACY_WORD_MIME_TYPE: &str = "application/msword";
pub(crate) const LEGACY_WORKS_MIME_TYPE: &str = "application/vnd.ms-works";
pub(crate) const LEGACY_POWERPOINT_MIME_TYPE: &str = "application/vnd.ms-powerpoint";
pub(crate) const PUBLISHER_MIME_TYPE: &str = "application/x-mspublisher";
/// Only reachable from `detect_ole2_package`, which is gated on the feature set that pulls in
/// the `cfb` crate; without one of those features nothing names this constant and `-D warnings`
/// rejects it as dead code. Gate must track that function's. ~keep
#[cfg(any(feature = "office", feature = "hwp", feature = "email"))]
pub(crate) const LEGACY_EXCEL_MIME_TYPE: &str = "application/vnd.ms-excel";

pub(crate) const PST_MIME_TYPE: &str = "application/vnd.ms-outlook-pst";
pub(crate) const WPD_MIME_TYPE: &str = "application/vnd.wordperfect";
pub(crate) const ONENOTE_MIME_TYPE: &str = "application/onenote";
/// `guidFileType` of a OneNote section, in file byte order. A `.onetoc2` table of contents has another one.
pub(crate) const ONENOTE_SECTION_MAGIC: [u8; 16] = [
    0xE4, 0x52, 0x5C, 0x7B, 0x8C, 0xD8, 0xA7, 0x4D, 0xAE, 0xB1, 0x53, 0x78, 0xD0, 0x29, 0x96, 0xD3,
];
pub(crate) const JSON_MIME_TYPE: &str = "application/json";
pub(crate) const GEOJSON_MIME_TYPE: &str = "application/geo+json";
pub(crate) const SQLITE_MIME_TYPE: &str = "application/vnd.sqlite3";
pub(crate) const GEOPACKAGE_MIME_TYPE: &str = "application/geopackage+sqlite3";
pub(crate) const PARQUET_MIME_TYPE: &str = "application/vnd.apache.parquet";
pub(crate) const XML_MIME_TYPE: &str = "application/xml";
pub(crate) const KML_MIME_TYPE: &str = "application/vnd.google-earth.kml+xml";
pub(crate) const KMZ_MIME_TYPE: &str = "application/vnd.google-earth.kmz";
pub(crate) const GPX_MIME_TYPE: &str = "application/gpx+xml";
pub(crate) const SHP_MIME_TYPE: &str = "application/vnd.shp";
pub(crate) const SHAPEFILE_ZIP_MIME_TYPE: &str = "application/vnd.shp+zip";
pub(crate) const GML_MIME_TYPE: &str = "application/gml+xml";
pub(crate) const DXF_MIME_TYPE: &str = "image/vnd.dxf";
const DXF_SNIFF_BYTES: usize = 4096;
/// The Parquet magic, then the header of the first field of the page header or footer that follows it.
/// Text can start with the four letters alone.
const PARQUET_PREFIX: &[u8] = b"PAR1\x15";
const BINARY_DXF_SENTINEL: &[u8] = b"AutoCAD Binary DXF\r\n\x1a\x00";
pub(crate) const IGES_MIME_TYPE: &str = "model/iges";
const IGES_RECORD_BYTES: usize = 80;
const IGES_SECTION_COLUMN: usize = 72;
const IGES_HEAD_RECORDS: usize = 16;
const IGES_HEAD_MIN_RECORDS: usize = 4;
pub(crate) const IFC_MIME_TYPE: &str = "application/x-ifc";
pub(crate) const STEP_MIME_TYPE: &str = "model/step";
const STEP_SNIFF_BYTES: usize = 64 * 1024;
const STEP_MAGIC: &[u8] = b"ISO-10303-21;";
pub(crate) const SOURCE_CODE_MIME_TYPE: &str = "text/x-source-code";

pub(crate) const XPS_MIME_TYPE: &str = "application/vnd.ms-xpsdocument";
pub(crate) const OXPS_MIME_TYPE: &str = "application/oxps";
pub(crate) const EXCEL_MIME_TYPE: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
pub(crate) const ODT_MIME_TYPE: &str = "application/vnd.oasis.opendocument.text";
pub(crate) const ODP_MIME_TYPE: &str = "application/vnd.oasis.opendocument.presentation";
pub(crate) const ODS_MIME_TYPE: &str = "application/vnd.oasis.opendocument.spreadsheet";
pub(crate) const ODG_MIME_TYPE: &str = "application/vnd.oasis.opendocument.graphics";
pub(crate) const OTT_MIME_TYPE: &str = "application/vnd.oasis.opendocument.text-template";
pub(crate) const FODT_MIME_TYPE: &str = "application/vnd.oasis.opendocument.text-flat-xml";
pub(crate) const FODS_MIME_TYPE: &str = "application/vnd.oasis.opendocument.spreadsheet-flat-xml";
pub(crate) const TAR_MIME_TYPE: &str = "application/x-tar";
pub(crate) const TAR_BZIP2_MIME_TYPE: &str = "application/x-bzip-compressed-tar";
pub(crate) const TAR_XZ_MIME_TYPE: &str = "application/x-xz-compressed-tar";
pub(crate) const TAR_ZSTD_MIME_TYPE: &str = "application/x-zstd-compressed-tar";
/// Flat single-file XML variant of [`ODG_MIME_TYPE`] (`.fodg`): the whole
/// package's `content.xml` inlined as one document, with no ZIP layer. The
/// packaged MIME type is carried inside it as the root element's
/// `office:mimetype` attribute rather than as a separate file, so content
/// detection reads that attribute (see `xml_vocabulary`) instead of sniffing
/// a ZIP signature. ~keep
pub(crate) const ODG_FLAT_MIME_TYPE: &str = "application/vnd.oasis.opendocument.graphics-flat-xml";
/// ODF namespace bound to the `office:` prefix, used to confirm the root
/// element of a flat ODF document is actually `office:document` before
/// trusting its `office:mimetype` attribute. ~keep
const ODF_OFFICE_NAMESPACE: &str = "urn:oasis:names:tc:opendocument:xmlns:office:1.0";
#[cfg(any(feature = "office", feature = "hwpx", feature = "iwork", feature = "archives"))]
const ZIP_MIME_TYPE: &str = "application/zip";

#[cfg(feature = "hwpx")]
pub(crate) const HWPX_MIME_TYPE: &str = "application/haansofthwpx";
pub(crate) const IWORK_PAGES_MIME_TYPE: &str = "application/x-iwork-pages-sffpages";
pub(crate) const IWORK_NUMBERS_MIME_TYPE: &str = "application/x-iwork-numbers-sffnumbers";
pub(crate) const IWORK_KEYNOTE_MIME_TYPE: &str = "application/x-iwork-keynote-sffkey";

/// Docling DocTags. The format has no registered media type, and its files are
/// conventionally named `*.doctags.txt`, so callers reading those will need to
/// pass this explicitly rather than relying on the extension.
pub(crate) const DOCTAGS_MIME_TYPE: &str = "text/vnd.docling.doctags";

/// A format definition in the centralized registry.
///
/// Each entry defines a document format with its file extensions, primary MIME type,
/// and any MIME type aliases that should also be accepted for this format.
struct FormatEntry {
    /// File extensions (without leading dot). First is canonical.
    extensions: &'static [&'static str],
    /// Primary MIME type for this format.
    mime_type: &'static str,
    /// Additional MIME type aliases that should also be accepted.
    aliases: &'static [&'static str],
}

/// Centralized format registry - the single source of truth for all supported formats.
///
/// Adding a new format requires only adding a single entry here. Both `EXT_TO_MIME`
/// (extension-to-MIME mapping) and `SUPPORTED_MIME_TYPES` (validation set) are
/// derived from this array automatically.
static FORMATS: &[FormatEntry] = &[
    FormatEntry {
        extensions: &["txt"],
        mime_type: "text/plain",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["adoc", "asciidoc"],
        mime_type: "text/asciidoc",
        aliases: &["text/x-asciidoc"],
    },
    FormatEntry {
        extensions: &["vtt"],
        mime_type: "text/vtt",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["srt"],
        mime_type: "application/x-subrip",
        aliases: &["text/srt", "text/x-subrip"],
    },
    FormatEntry {
        extensions: &["ass"],
        mime_type: "text/x-ass",
        aliases: &["text/x-ssa"],
    },
    FormatEntry {
        extensions: &["ics"],
        mime_type: "text/calendar",
        aliases: &["text/x-vcalendar"],
    },
    FormatEntry {
        extensions: &["vcf"],
        mime_type: "text/vcard",
        aliases: &["text/x-vcard"],
    },
    // text/troff, text/x-mdoc, text/x-pod and text/x-dokuwiki were removed here (#228). They
    // carried no extensions, so they were unreachable except via a caller-supplied MIME, and
    // the only "extractor" behind them was the plain-text one — which BOM-stripped and split
    // on blank lines, turning roff macros and POD commands into prose that looked like a
    // successful extraction. Listing them made `validate_mime_type` return Ok for formats
    // nothing could actually parse, which is the advertised-but-unroutable half of GH#1387.
    FormatEntry {
        extensions: &["md", "markdown"],
        mime_type: "text/markdown",
        aliases: &["text/x-markdown"],
    },
    FormatEntry {
        extensions: &["commonmark"],
        mime_type: "text/x-commonmark",
        aliases: &[],
    },
    FormatEntry {
        extensions: &[],
        mime_type: "text/x-gfm",
        aliases: &[],
    },
    FormatEntry {
        extensions: &[],
        mime_type: "text/x-markdown-extra",
        aliases: &[],
    },
    FormatEntry {
        extensions: &[],
        mime_type: "text/x-multimarkdown",
        aliases: &[],
    },
    FormatEntry {
        extensions: &[],
        mime_type: "text/x-pandoc",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["qmd"],
        mime_type: "text/x-quarto",
        aliases: &["application/x-quarto"],
    },
    FormatEntry {
        extensions: &["rmd"],
        mime_type: "text/x-r-markdown",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["mdx"],
        mime_type: "text/mdx",
        aliases: &["text/x-mdx"],
    },
    FormatEntry {
        extensions: &["djot", "dj"],
        mime_type: "text/x-djot",
        aliases: &["text/djot"],
    },
    FormatEntry {
        extensions: &["doctags"],
        mime_type: DOCTAGS_MIME_TYPE,
        aliases: &["application/vnd.docling.doctags"],
    },
    FormatEntry {
        extensions: &["pdf"],
        mime_type: "application/pdf",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["html", "htm"],
        mime_type: "text/html",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["xhtml", "xht"],
        mime_type: "application/xhtml+xml",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["xps"],
        mime_type: XPS_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["oxps"],
        mime_type: OXPS_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["docx"],
        mime_type: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        aliases: &["application/docx"],
    },
    FormatEntry {
        extensions: &["docm"],
        mime_type: "application/vnd.ms-word.document.macroEnabled.12",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["dotx"],
        mime_type: "application/vnd.openxmlformats-officedocument.wordprocessingml.template",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["dotm"],
        mime_type: "application/vnd.ms-word.template.macroEnabled.12",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["doc", "dot"],
        mime_type: "application/msword",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["wps"],
        mime_type: LEGACY_WORKS_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["odt"],
        mime_type: ODT_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["odp"],
        mime_type: ODP_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["pptx"],
        mime_type: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["ppsx"],
        mime_type: "application/vnd.openxmlformats-officedocument.presentationml.slideshow",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["pptm"],
        mime_type: "application/vnd.ms-powerpoint.presentation.macroEnabled.12",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["potx"],
        mime_type: "application/vnd.openxmlformats-officedocument.presentationml.template",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["potm"],
        mime_type: "application/vnd.ms-powerpoint.template.macroEnabled.12",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["ppt", "pot", "pps"],
        mime_type: "application/vnd.ms-powerpoint",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["pub"],
        mime_type: PUBLISHER_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["xlsx"],
        mime_type: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["xltx"],
        mime_type: "application/vnd.openxmlformats-officedocument.spreadsheetml.template",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["xls", "xlt", "xla"],
        mime_type: "application/vnd.ms-excel",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["xlsm"],
        mime_type: "application/vnd.ms-excel.sheet.macroEnabled.12",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["xlsb"],
        mime_type: "application/vnd.ms-excel.sheet.binary.macroEnabled.12",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["xlam"],
        mime_type: "application/vnd.ms-excel.addin.macroEnabled.12",
        aliases: &[],
    },
    // Not an alias of the `.12` type above: the Excel extractor reads it with the legacy `.xla` reader. ~keep
    FormatEntry {
        extensions: &[],
        mime_type: "application/vnd.ms-excel.addin.macroEnabled",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["xltm"],
        mime_type: "application/vnd.ms-excel.template.macroEnabled.12",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["ods"],
        mime_type: ODS_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["fodg"],
        mime_type: ODG_FLAT_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["odg"],
        mime_type: ODG_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["ott"],
        mime_type: OTT_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["fodt"],
        mime_type: FODT_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["fods"],
        mime_type: FODS_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["dbf"],
        mime_type: DBF_MIME_TYPE,
        aliases: &["application/x-dbf", "application/dbase"],
    },
    FormatEntry {
        extensions: &["sqlite", "sqlite3", "db"],
        mime_type: SQLITE_MIME_TYPE,
        aliases: &["application/x-sqlite3"],
    },
    FormatEntry {
        extensions: &["gpkg", "gpkx"],
        mime_type: GEOPACKAGE_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["parquet"],
        mime_type: PARQUET_MIME_TYPE,
        aliases: &["application/x-parquet", "application/parquet"],
    },
    FormatEntry {
        extensions: &["hwp"],
        mime_type: "application/x-hwp",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["hwpx"],
        mime_type: "application/haansofthwpx",
        aliases: &["application/hwp+zip"],
    },
    FormatEntry {
        extensions: &["wpd", "wp", "wp5", "wp6"],
        mime_type: WPD_MIME_TYPE,
        aliases: &["application/wordperfect"],
    },
    FormatEntry {
        extensions: &["one"],
        mime_type: ONENOTE_MIME_TYPE,
        aliases: &["application/msonenote"],
    },
    FormatEntry {
        extensions: &["bmp"],
        mime_type: "image/bmp",
        aliases: &["image/x-bmp", "image/x-ms-bmp"],
    },
    FormatEntry {
        extensions: &["gif"],
        mime_type: "image/gif",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["jpg", "jpeg"],
        mime_type: "image/jpeg",
        aliases: &["image/pjpeg", "image/jpg"],
    },
    FormatEntry {
        extensions: &["png"],
        mime_type: "image/png",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["tiff", "tif"],
        mime_type: "image/tiff",
        aliases: &["image/x-tiff"],
    },
    FormatEntry {
        extensions: &["webp"],
        mime_type: "image/webp",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["jp2", "jpg2"],
        mime_type: "image/jp2",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["j2c", "j2k", "jpc"],
        mime_type: "image/j2c",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["jbig2", "jb2"],
        mime_type: "image/x-jbig2",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["heic"],
        mime_type: "image/heic",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["heics"],
        mime_type: "image/heic-sequence",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["heif", "hif"],
        mime_type: "image/heif",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["heifs"],
        mime_type: "image/heif-sequence",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["avif"],
        mime_type: "image/avif",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["avcs"],
        mime_type: "image/avcs",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["pnm"],
        mime_type: "image/x-portable-anymap",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["pbm"],
        mime_type: "image/x-portable-bitmap",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["pgm"],
        mime_type: "image/x-portable-graymap",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["ppm"],
        mime_type: "image/x-portable-pixmap",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["csv"],
        mime_type: "text/csv",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["tsv"],
        mime_type: "text/tab-separated-values",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["json"],
        mime_type: "application/json",
        aliases: &["text/json"],
    },
    FormatEntry {
        extensions: &["geojson"],
        mime_type: GEOJSON_MIME_TYPE,
        aliases: &["application/vnd.geo+json"],
    },
    FormatEntry {
        extensions: &[],
        mime_type: "application/csl+json",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["jsonl", "ndjson"],
        mime_type: "application/x-ndjson",
        aliases: &["application/jsonl", "application/x-jsonlines"],
    },
    FormatEntry {
        extensions: &["yaml", "yml"],
        mime_type: "application/yaml",
        aliases: &["application/x-yaml", "text/yaml", "text/x-yaml"],
    },
    FormatEntry {
        extensions: &["toml"],
        mime_type: "application/toml",
        aliases: &["text/toml"],
    },
    FormatEntry {
        extensions: &["xml"],
        mime_type: "application/xml",
        aliases: &["text/xml"],
    },
    FormatEntry {
        extensions: &["kml"],
        mime_type: KML_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["kmz"],
        mime_type: KMZ_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["gpx"],
        mime_type: GPX_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["gml"],
        mime_type: GML_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["shp"],
        mime_type: SHP_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["shz"],
        mime_type: SHAPEFILE_ZIP_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["dxf"],
        mime_type: DXF_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["igs", "iges"],
        mime_type: IGES_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["ifc"],
        mime_type: IFC_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["stp", "step"],
        mime_type: STEP_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["svg"],
        mime_type: "image/svg+xml",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["eml"],
        mime_type: "message/rfc822",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["mht", "mhtml"],
        mime_type: "multipart/related",
        aliases: &["application/x-mimearchive"],
    },
    FormatEntry {
        extensions: &["mbox"],
        mime_type: "application/mbox",
        aliases: &["application/x-mbox"],
    },
    FormatEntry {
        extensions: &["msg"],
        mime_type: "application/vnd.ms-outlook",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["pst"],
        mime_type: "application/vnd.ms-outlook-pst",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["zip"],
        mime_type: "application/zip",
        aliases: &["application/x-zip-compressed"],
    },
    FormatEntry {
        extensions: &["tar"],
        mime_type: TAR_MIME_TYPE,
        aliases: &["application/tar", "application/x-gtar", "application/x-ustar"],
    },
    FormatEntry {
        extensions: &["gz", "tgz"],
        mime_type: "application/gzip",
        aliases: &["application/x-gzip"],
    },
    FormatEntry {
        extensions: &["tbz2"],
        mime_type: TAR_BZIP2_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["txz"],
        mime_type: TAR_XZ_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["tzst"],
        mime_type: TAR_ZSTD_MIME_TYPE,
        aliases: &[],
    },
    FormatEntry {
        extensions: &["7z"],
        mime_type: "application/x-7z-compressed",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["rst"],
        mime_type: "text/prs.fallenstein.rst",
        aliases: &["text/x-rst"],
    },
    FormatEntry {
        extensions: &["org"],
        mime_type: "text/org",
        aliases: &["text/x-org", "application/x-org"],
    },
    FormatEntry {
        extensions: &["epub"],
        mime_type: "application/epub+zip",
        aliases: &["application/x-epub+zip", "application/vnd.epub+zip"],
    },
    FormatEntry {
        extensions: &["rtf"],
        mime_type: "application/rtf",
        aliases: &["text/rtf"],
    },
    FormatEntry {
        extensions: &["bib"],
        mime_type: "application/x-bibtex",
        aliases: &["text/x-bibtex", "application/x-biblatex"],
    },
    FormatEntry {
        extensions: &["ris"],
        mime_type: "application/x-research-info-systems",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["nbib"],
        mime_type: "application/x-pubmed",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["enw"],
        mime_type: "application/x-endnote+xml",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["fb2"],
        mime_type: "application/x-fictionbook+xml",
        aliases: &["application/x-fictionbook", "text/x-fictionbook"],
    },
    FormatEntry {
        extensions: &["opml"],
        mime_type: "application/xml+opml",
        aliases: &["application/x-opml+xml", "text/x-opml"],
    },
    FormatEntry {
        extensions: &["dbk", "docbook", "docbook4", "docbook5"],
        mime_type: "application/docbook+xml",
        aliases: &["text/docbook"],
    },
    FormatEntry {
        extensions: &["jats", "nxml"],
        mime_type: "application/x-jats+xml",
        aliases: &["text/jats"],
    },
    FormatEntry {
        extensions: &["ipynb"],
        mime_type: "application/x-ipynb+json",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["tex", "latex"],
        mime_type: "application/x-latex",
        aliases: &["text/x-tex", "application/x-tex"],
    },
    FormatEntry {
        extensions: &["typst", "typ"],
        mime_type: "text/vnd.typst",
        aliases: &["text/x-typst", "application/x-typst"],
    },
    FormatEntry {
        extensions: &["pages"],
        mime_type: "application/x-iwork-pages-sffpages",
        aliases: &["application/vnd.apple.pages"],
    },
    FormatEntry {
        extensions: &["numbers"],
        mime_type: "application/x-iwork-numbers-sffnumbers",
        aliases: &["application/vnd.apple.numbers"],
    },
    FormatEntry {
        extensions: &["key"],
        mime_type: "application/x-iwork-keynote-sffkey",
        aliases: &["application/vnd.apple.keynote"],
    },
    FormatEntry {
        extensions: &["mp3", "mpga"],
        mime_type: "audio/mpeg",
        aliases: &["audio/mp3"],
    },
    FormatEntry {
        extensions: &["m4a"],
        mime_type: "audio/mp4",
        aliases: &["audio/x-m4a"],
    },
    FormatEntry {
        extensions: &["wav"],
        mime_type: "audio/wav",
        aliases: &["audio/x-wav"],
    },
    FormatEntry {
        extensions: &["flac"],
        mime_type: "audio/flac",
        aliases: &["audio/x-flac"],
    },
    FormatEntry {
        extensions: &["ogg", "oga", "opus"],
        mime_type: "audio/ogg",
        aliases: &["audio/opus", "application/ogg"],
    },
    FormatEntry {
        extensions: &["webm"],
        mime_type: "audio/webm",
        aliases: &["video/webm"],
    },
    FormatEntry {
        extensions: &["mkv"],
        mime_type: "video/x-matroska",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["mp4", "mpg4", "mp4v", "m4v"],
        mime_type: "video/mp4",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["mov"],
        mime_type: "video/quicktime",
        aliases: &[],
    },
    FormatEntry {
        extensions: &["mpeg", "mpg", "mpe"],
        mime_type: "video/mpeg",
        aliases: &[],
    },
    FormatEntry {
        extensions: &[],
        mime_type: "text/x-source-code",
        aliases: &["application/x-sh", "text/x-sh", "text/x-shellscript"],
    },
    // Source languages are types of their own: the canonical type is how the code extractor
    // knows the language of bytes that come without a path. ~keep
    FormatEntry {
        extensions: &[],
        mime_type: "text/x-python",
        aliases: &[],
    },
    FormatEntry {
        extensions: &[],
        mime_type: "text/x-r-source",
        aliases: &[],
    },
    FormatEntry {
        extensions: &[],
        mime_type: "text/x-julia",
        aliases: &[],
    },
    FormatEntry {
        extensions: &[],
        mime_type: "text/vnd.graphviz",
        aliases: &[],
    },
    FormatEntry {
        extensions: &[],
        mime_type: "text/x-plantuml",
        aliases: &[],
    },
];

const fn extensions_equal(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    if left.len() != right.len() {
        return false;
    }
    let mut index = 0;
    while index < left.len() {
        if left[index] != right[index] {
            return false;
        }
        index += 1;
    }
    true
}

const fn count_unique_extensions() -> usize {
    let mut count = 0;
    let mut format_index = 0;
    while format_index < FORMATS.len() {
        let mut extension_index = 0;
        while extension_index < FORMATS[format_index].extensions.len() {
            let extension = FORMATS[format_index].extensions[extension_index];
            let mut duplicate = false;
            let mut earlier_format = 0;
            while earlier_format <= format_index {
                let limit = if earlier_format == format_index {
                    extension_index
                } else {
                    FORMATS[earlier_format].extensions.len()
                };
                let mut earlier_extension = 0;
                while earlier_extension < limit {
                    if extensions_equal(extension, FORMATS[earlier_format].extensions[earlier_extension]) {
                        duplicate = true;
                    }
                    earlier_extension += 1;
                }
                earlier_format += 1;
            }
            if !duplicate {
                count += 1;
            }
            extension_index += 1;
        }
        format_index += 1;
    }
    count
}

/// Number of formats in Xberg's static MIME registry. ~keep
#[cfg_attr(alef, alef(skip))]
pub const SUPPORTED_FORMAT_COUNT: usize = FORMATS.len();

/// Number of unique file extensions in Xberg's static MIME registry. ~keep
#[cfg_attr(alef, alef(skip))]
pub const SUPPORTED_EXTENSION_COUNT: usize = count_unique_extensions();

/// Extension to MIME type mapping, derived from [`FORMATS`].
static EXT_TO_MIME: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    let mut m = HashMap::new();
    for entry in FORMATS {
        for ext in entry.extensions {
            m.insert(*ext, entry.mime_type);
        }
    }
    m
});

/// Lowercased MIME type or alias to the registered spelling of its canonical type.
static CANONICAL_MIME_TYPES: LazyLock<HashMap<String, &'static str>> = LazyLock::new(|| {
    FORMATS
        .iter()
        .flat_map(|entry| {
            std::iter::once(&entry.mime_type)
                .chain(entry.aliases)
                .map(|name| (name.to_ascii_lowercase(), entry.mime_type))
        })
        .collect()
});

/// Every `(alias, canonical type)` pair, in catalogue order.
static MIME_ALIASES: LazyLock<Vec<(&'static str, &'static str)>> = LazyLock::new(|| {
    FORMATS
        .iter()
        .flat_map(|entry| entry.aliases.iter().map(|alias| (*alias, entry.mime_type)))
        .collect()
});

/// Every MIME type alias Xberg accepts, as `(alias, canonical type)` pairs.
#[cfg_attr(alef, alef(skip))]
pub fn mime_aliases() -> &'static [(&'static str, &'static str)] {
    &MIME_ALIASES
}

/// The canonical type of a registered MIME type or alias, or `None` for a type the format
/// catalogue does not know. Parameters, letter case and surrounding whitespace are ignored.
///
/// # Example
///
/// ```
/// use xberg::core::mime::canonical_mime_type;
///
/// assert_eq!(canonical_mime_type("text/xml"), Some("application/xml"));
/// assert_eq!(canonical_mime_type("application/x-unknown"), None);
/// ```
pub fn canonical_mime_type(mime_type: &str) -> Option<&'static str> {
    let parsed = mime_type.trim().parse::<mime::Mime>().ok()?;
    CANONICAL_MIME_TYPES
        .get(&parsed.essence_str().to_ascii_lowercase())
        .copied()
}

/// All supported MIME types (primary + aliases), derived from [`FORMATS`].
static SUPPORTED_MIME_TYPES: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    let mut set = HashSet::new();
    for entry in FORMATS {
        set.insert(entry.mime_type);
        for alias in entry.aliases {
            set.insert(*alias);
        }
    }
    set
});

/// Detect MIME type from a file path.
///
/// Uses file extension to determine MIME type. Falls back to `mime_guess` crate
/// if extension-based detection fails.
///
/// # Arguments
///
/// * `path` - Path to the file
/// * `check_exists` - Whether to verify file existence
///
/// # Returns
///
/// The detected MIME type string.
///
/// # Errors
///
/// Returns `XbergError::Io` if file doesn't exist (when `check_exists` is true).
/// Returns `XbergError::UnsupportedFormat` if MIME type cannot be determined.
pub fn detect_mime_type(path: impl AsRef<Path>, check_exists: bool) -> Result<String> {
    let path = path.as_ref();

    if check_exists && !path.exists() {
        return Err(XbergError::from(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("File does not exist: {}", path.display()),
        )));
    }

    let extension = path.extension().and_then(|ext| ext.to_str()).map(|s| s.to_lowercase());
    tracing::debug!(path = %path.display(), extension = ?extension, "detecting MIME type from path");

    if let Some(mime_type) = compressed_tar_mime_type(path) {
        return Ok(mime_type.to_string());
    }

    if let Some(ext) = &extension
        && let Some(mime_type) = EXT_TO_MIME.get(ext.as_str())
    {
        tracing::debug!(ext = %ext, mime_type = %mime_type, "matched via EXT_TO_MIME");
        return Ok(mime_type.to_string());
    }

    // `mime_guess` below types these video-only streams as `video/mpeg`, which is read for audio.
    if let Some(ext @ ("m1v" | "m2v")) = extension.as_deref() {
        return Err(XbergError::UnsupportedFormat(format!("Video-only stream: .{ext}")));
    }

    #[cfg(feature = "tree-sitter")]
    {
        if let Some(ext) = &extension {
            let lang = tree_sitter_language_pack::detect_language_from_extension(ext);
            tracing::debug!(ext = %ext, detected_language = ?lang, "tree-sitter extension detection");
            if lang.is_some() {
                return Ok(SOURCE_CODE_MIME_TYPE.to_string());
            }
        }
    }

    let guess = mime_guess::from_path(path).first();
    tracing::debug!(guess = ?guess, "mime_guess fallback");
    if let Some(mime) = guess {
        return Ok(mime.to_string());
    }

    if let Some(ext) = extension {
        return Err(XbergError::UnsupportedFormat(format!("Unknown extension: .{}", ext)));
    }

    Err(XbergError::validation(format!(
        "Could not determine MIME type from file path: {}",
        path.display()
    )))
}

/// The type of a compressed tar named with two extensions, of which [`EXT_TO_MIME`] sees only the
/// compression.
fn compressed_tar_mime_type(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    [
        (".tar.bz2", TAR_BZIP2_MIME_TYPE),
        (".tar.xz", TAR_XZ_MIME_TYPE),
        (".tar.zst", TAR_ZSTD_MIME_TYPE),
    ]
    .into_iter()
    .find_map(|(suffix, mime_type)| name.ends_with(suffix).then_some(mime_type))
}

/// Validate that a MIME type is supported.
///
/// # Arguments
///
/// * `mime_type` - The MIME type to validate
///
/// # Returns
///
/// The canonical MIME type, without parameters. Matching ignores letter case and surrounding
/// whitespace, and every alias returns its canonical type: for example, `text/x-tex` becomes
/// `application/x-latex`, `audio/mp3` becomes `audio/mpeg` and `text/yaml` becomes
/// `application/yaml`. Extraction results report the canonical type in `mime_type`.
///
/// Validation checks the format catalogue, not whether this build has an extractor.
/// Without `tree-sitter`, `text/x-source-code` and its shell aliases use plain-text
/// extraction; with that feature, the code extractor handles them. The source language types
/// (`text/x-python`, `text/x-r-source`, `text/x-julia`, `text/vnd.graphviz`,
/// `text/x-plantuml`) require `tree-sitter`.
///
/// # Errors
///
/// Returns `XbergError::UnsupportedFormat` if not supported.
#[cfg_attr(alef, alef(skip))]
pub fn validate_mime_type(mime_type: &str) -> Result<String> {
    if let Some(canonical) = canonical_mime_type(mime_type) {
        tracing::trace!(mime_type = %mime_type, canonical = %canonical, "MIME type validated");
        return Ok(canonical.to_string());
    }

    tracing::debug!(mime_type = %mime_type, "MIME type has invalid syntax or is not in the supported set");
    Err(XbergError::UnsupportedFormat(mime_type.to_string()))
}

pub(crate) fn is_generic_mime_type(mime_type: &str) -> bool {
    mime_type
        .trim()
        .parse::<mime::Mime>()
        .is_ok_and(|parsed| parsed.essence_str().eq_ignore_ascii_case(OCTET_STREAM_MIME_TYPE))
}

/// Detect or validate MIME type.
///
/// If `mime_type` is provided, validates it. Otherwise, detects from `path`.
///
/// # Arguments
///
/// * `path` - Optional path to detect MIME type from
/// * `mime_type` - Optional explicit MIME type to validate
///
/// # Returns
///
/// The validated MIME type string.
#[cfg(test)]
pub(crate) fn detect_or_validate(path: Option<&str>, mime_type: Option<&str>) -> Result<String> {
    if let Some(mime) = mime_type {
        tracing::debug!(mime_type = %mime, "validating caller-provided MIME type");
        validate_mime_type(mime)
    } else if let Some(p) = path.map(Path::new) {
        let detected = detect_mime_type(p, true);
        let mut file = std::fs::File::open(p).ok();
        resolve_file_mime(p, detected, file.as_mut(), &SecurityLimits::default())
    } else {
        Err(XbergError::validation(
            "Must provide either path or mime_type".to_string(),
        ))
    }
}

pub(crate) fn detect_or_validate_file(
    path: &Path,
    file: &mut std::fs::File,
    mime_type: Option<&str>,
    policy: crate::core::config::MimeDetectionPolicy,
    limits: &SecurityLimits,
) -> Result<String> {
    if let Some(mime) = mime_type.filter(|mime| !is_generic_mime_type(mime)) {
        tracing::debug!(mime_type = %mime, "validating caller-provided MIME type");
        return validate_mime_type(mime);
    }

    use crate::core::config::MimeDetectionPolicy;

    match policy {
        MimeDetectionPolicy::PreferContent => {
            resolve_file_mime(path, detect_mime_type(path, false), Some(file), limits)
        }
        MimeDetectionPolicy::TrustExtension => {
            let extension = detect_mime_type(path, false);
            if let Ok(ref detected) = extension
                && let Ok(validated) = validate_mime_type(detected)
            {
                return Ok(validated);
            }
            resolve_file_mime(path, extension, Some(file), limits)
        }
        MimeDetectionPolicy::ContentOnly => {
            detect_mime_type_from_file_content(file, PackageInspection::FullArchive, limits)
                .ok_or_else(|| XbergError::validation("Could not detect MIME type from file content".to_string()))
                .and_then(|detected| validate_mime_type(&detected))
        }
    }
}

pub(crate) fn detect_or_validate_bytes(
    content: &[u8],
    filename: Option<&str>,
    mime_type: Option<&str>,
    policy: crate::core::config::MimeDetectionPolicy,
    limits: &SecurityLimits,
) -> Result<String> {
    if let Some(mime) = mime_type.filter(|mime| !is_generic_mime_type(mime)) {
        tracing::debug!(mime_type = %mime, "validating caller-provided MIME type");
        return validate_mime_type(mime);
    }

    use crate::core::config::MimeDetectionPolicy;
    match policy {
        MimeDetectionPolicy::TrustExtension => {
            let extension = filename.and_then(|name| detect_mime_type(name, false).ok());
            if let Some(ref detected) = extension
                && let Ok(validated) = validate_mime_type(detected)
            {
                return Ok(validated);
            }
            detect_mime_type_from_bytes_with_limits(content, limits).and_then(|detected| validate_mime_type(&detected))
        }
        MimeDetectionPolicy::ContentOnly => {
            detect_mime_type_from_bytes_with_limits(content, limits).and_then(|detected| validate_mime_type(&detected))
        }
        MimeDetectionPolicy::PreferContent => {
            let extension = filename.and_then(|name| detect_mime_type(name, false).ok());
            let from_content = detect_mime_type_from_bytes_with_limits(content, limits);
            match (extension, from_content) {
                (Some(extension), Ok(content_mime)) => {
                    if is_email_mbox_mismatch(&extension, &content_mime)
                        && is_single_mbox_message(std::io::Cursor::new(content), limits)
                    {
                        return validate_mime_type(&extension);
                    }
                    if needs_named_content_probe(&extension, &content_mime) {
                        let head = &content[..content.len().min(named_mime_sniff_length(&extension))];
                        if let Some(detected) = sniff_named_content(&extension, head, content.len() as u64) {
                            return validate_mime_type(detected);
                        }
                    }
                    prefer_content_mime(&extension, &content_mime, filename.map(Path::new))
                }
                (Some(extension), Err(_)) => validate_mime_type(&extension),
                (None, Ok(content_mime)) => validate_mime_type(&content_mime),
                (None, Err(error)) => Err(error),
            }
        }
    }
}

/// [`detect_or_validate_bytes`], reporting an encrypted OOXML package whose type cannot be
/// detected as encrypted rather than as undetectable.
fn detect_bytes_mime_or_encryption(
    content: &[u8],
    filename: Option<&str>,
    mime_type: Option<&str>,
    policy: crate::core::config::MimeDetectionPolicy,
    limits: &SecurityLimits,
) -> Result<String> {
    detect_or_validate_bytes(content, filename, mime_type, policy, limits).or_else(|error| {
        reject_encrypted_ooxml(std::io::Cursor::new(content), mime_type.unwrap_or_default(), limits)?;
        Err(error)
    })
}

#[cfg(async_native)]
pub(crate) async fn resolve_owned_bytes_mime(
    content: impl Into<bytes::Bytes>,
    filename: Option<String>,
    mime_type: Option<String>,
    policy: crate::core::config::MimeDetectionPolicy,
    limits: SecurityLimits,
) -> Result<(bytes::Bytes, String)> {
    let content = content.into();
    if let Some(explicit) = mime_type.as_deref().filter(|mime| !is_generic_mime_type(mime)) {
        return validate_mime_type(explicit).map(|validated| (content, validated));
    }
    if policy == crate::core::config::MimeDetectionPolicy::TrustExtension
        && let Some(filename) = filename.as_deref()
        && let Ok(detected) = detect_mime_type(filename, false)
        && let Ok(validated) = validate_mime_type(&detected)
    {
        return Ok((content, validated));
    }

    tokio::task::spawn_blocking(move || {
        let detected =
            detect_bytes_mime_or_encryption(&content, filename.as_deref(), mime_type.as_deref(), policy, &limits)?;
        Ok((content, detected))
    })
    .await
    .map_err(|error| {
        tracing::error!(%error, "byte MIME detection task failed");
        XbergError::Other("Byte MIME detection task failed".to_string())
    })?
}

#[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
pub(crate) async fn resolve_owned_bytes_mime(
    content: impl Into<bytes::Bytes>,
    filename: Option<String>,
    mime_type: Option<String>,
    policy: crate::core::config::MimeDetectionPolicy,
    limits: SecurityLimits,
) -> Result<(bytes::Bytes, String)> {
    let content = content.into();
    let detected =
        detect_bytes_mime_or_encryption(&content, filename.as_deref(), mime_type.as_deref(), policy, &limits)?;
    Ok((content, detected))
}

#[cfg(feature = "tree-sitter")]
fn is_plain_graphviz_dot(path: Option<&Path>, content_mime: &str) -> bool {
    content_mime == PLAIN_TEXT_MIME_TYPE
        && path
            .and_then(Path::extension)
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("dot"))
}

fn prefer_content_mime(extension_mime: &str, content_mime: &str, _path: Option<&Path>) -> Result<String> {
    #[cfg(feature = "tree-sitter")]
    if is_plain_graphviz_dot(_path, content_mime) {
        return Ok(SOURCE_CODE_MIME_TYPE.to_string());
    }
    if keep_named_mime(extension_mime, content_mime) {
        return validate_mime_type(extension_mime);
    }
    validate_mime_type(content_mime).or_else(|_| validate_mime_type(extension_mime))
}

fn resolve_file_mime(
    path: &Path,
    path_detection: Result<String>,
    file: Option<&mut std::fs::File>,
    limits: &SecurityLimits,
) -> Result<String> {
    let detected = match path_detection {
        Ok(detected) => detected,
        Err(path_error) => {
            if let Some(from_content) =
                file.and_then(|file| detect_mime_type_from_file_content(file, PackageInspection::HeaderOnly, limits))
                && let Ok(validated) = validate_mime_type(&from_content)
            {
                tracing::debug!(path = %path.display(), mime_type = %validated,
                        "path MIME unavailable; matched via content");
                return Ok(validated);
            }
            return Err(path_error);
        }
    };
    let resolved = match file.and_then(|file| magic_override(file, &detected, path, limits)) {
        Some(from_magic) => {
            tracing::debug!(path = %path.display(), extension_mime = %detected, magic_mime = %from_magic,
                    "extension/content MIME disagree; preferring content");
            from_magic
        }
        None => detected,
    };
    validate_mime_type(&resolved)
}

/// If the file's magic bytes confidently indicate a different supported MIME
/// type than the extension did, return it. Returns `None` when the content has
/// no signature, the read fails, or content and extension agree.
fn magic_override(
    file: &mut std::fs::File,
    extension_mime: &str,
    _path: &Path,
    limits: &SecurityLimits,
) -> Option<String> {
    let from_magic = detect_mime_type_from_file_content(file, PackageInspection::FullArchive, limits)?;

    if is_email_mbox_mismatch(extension_mime, &from_magic) && is_single_mbox_file(file, limits) {
        return None;
    }

    #[cfg(feature = "tree-sitter")]
    if is_plain_graphviz_dot(Some(_path), &from_magic) {
        return Some(SOURCE_CODE_MIME_TYPE.to_string());
    }
    if needs_named_content_probe(extension_mime, &from_magic)
        && let Some(detected) = probe_named_file_content(file, extension_mime)
    {
        return (detected != extension_mime).then(|| detected.to_string());
    }
    if keep_named_mime(extension_mime, &from_magic) {
        return None;
    }
    if from_magic != extension_mime && validate_mime_type(&from_magic).is_ok() {
        Some(from_magic)
    } else {
        None
    }
}

fn needs_named_content_probe(extension_mime: &str, content_mime: &str) -> bool {
    (content_mime == PLAIN_TEXT_MIME_TYPE
        && (matches!(extension_mime, PDF_MIME_TYPE | DBF_MIME_TYPE)
            || (cfg!(feature = "archives") && extension_mime == TAR_MIME_TYPE)))
        || (cfg!(feature = "image-encode")
            && matches!(content_mime, PLAIN_TEXT_MIME_TYPE | OCTET_STREAM_MIME_TYPE)
            && matches!(
                extension_mime,
                "image/x-portable-anymap"
                    | "image/x-portable-bitmap"
                    | "image/x-portable-graymap"
                    | "image/x-portable-pixmap"
            ))
}

fn named_mime_sniff_length(extension_mime: &str) -> usize {
    if extension_mime == DBF_MIME_TYPE {
        // The format stores the first record offset in a 16-bit field.
        usize::from(u16::MAX)
    } else {
        NAMED_MIME_SNIFF_LENGTH
    }
}

fn probe_named_file_content(file: &mut std::fs::File, extension_mime: &str) -> Option<&'static str> {
    let source_len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut head = Vec::new();
    file.take(named_mime_sniff_length(extension_mime) as u64)
        .read_to_end(&mut head)
        .ok()?;
    sniff_named_content(extension_mime, &head, source_len)
}

fn sniff_named_content(extension_mime: &str, head: &[u8], source_len: u64) -> Option<&'static str> {
    if extension_mime == PDF_MIME_TYPE {
        return sniff_late_pdf_header(head).then_some(PDF_MIME_TYPE);
    }
    if extension_mime == DBF_MIME_TYPE {
        return sniff_named_dbf_header(head, source_len).then_some(DBF_MIME_TYPE);
    }
    #[cfg(feature = "archives")]
    if extension_mime == TAR_MIME_TYPE {
        return sniff_named_tar_header(head, source_len).then_some(TAR_MIME_TYPE);
    }
    #[cfg(feature = "image-encode")]
    if let Some(short) = head.get(..MIME_SNIFF_LENGTH).filter(|short| short.len() < head.len())
        && matches!(short, [b'P', b'1'..=b'7', space, ..] if netpbm_space(*space))
    {
        // A later frame can start in the first window without its full header.
        // Revalidate the longer continuation instead of guessing from a partial signature.
        return sniff_netpbm_mime(head, source_len);
    }
    None
}

#[cfg(feature = "archives")]
fn sniff_named_tar_header(head: &[u8], source_len: u64) -> bool {
    const HEADER_BYTES: usize = 512;
    let Some(block) = head.get(..HEADER_BYTES) else {
        return false;
    };
    let header = tar::Header::from_byte_slice(block);
    let (Ok(checksum), Ok(size)) = (header.cksum(), header.entry_size()) else {
        return false;
    };
    if header.path_bytes().is_empty() || size > source_len.saturating_sub(HEADER_BYTES as u64) {
        return false;
    }
    // Old tar has no magic. Match tar's unsigned and historic signed-byte checksums.
    let bytes = || block[..148].iter().chain(&block[156..]);
    let unsigned = bytes().map(|&byte| u32::from(byte)).sum::<u32>() + 8 * 32;
    unsigned == checksum || bytes().map(|&byte| i64::from(byte as i8)).sum::<i64>() + 8 * 32 == i64::from(checksum)
}

fn sniff_named_dbf_header(head: &[u8], source_len: u64) -> bool {
    let [
        version,
        _,
        _,
        _,
        count0,
        count1,
        count2,
        count3,
        offset0,
        offset1,
        width0,
        width1,
        ..,
    ] = head
    else {
        return false;
    };
    let backlink_bytes = match version {
        0x30..=0x32 => 263,
        0x02 | 0x03 | 0x04 | 0x43 | 0x63 | 0x83 | 0x8b | 0xcb | 0xf5 | 0xfb => 0,
        _ => return false,
    };
    let first_record = u16::from_le_bytes([*offset0, *offset1]);
    let record_width = u16::from_le_bytes([*width0, *width1]);
    let record_count = u32::from_le_bytes([*count0, *count1, *count2, *count3]);
    // The 32-byte fixed header is followed by 32-byte field descriptors and a terminator.
    // Visual FoxPro leaves a backlink area between the terminator and the first record.
    let Some(last_field_byte) = first_record.checked_sub(1 + backlink_bytes) else {
        return false;
    };
    // Match the reader's whole-descriptor count when the record offset includes padding.
    let terminator = last_field_byte / 32 * 32;
    terminator >= 32
        && head.get(usize::from(terminator)) == Some(&0x0d)
        && record_width > 0
        && u64::from(first_record) + u64::from(record_width) * u64::from(record_count) <= source_len
}

fn sniff_late_pdf_header(head: &[u8]) -> bool {
    let mut lines = head.split(|byte| matches!(byte, b'\r' | b'\n'));
    let Some(header) = lines.find(|line| line.starts_with(b"%PDF-")) else {
        return false;
    };
    if !matches!(
        header.trim_ascii_end(),
        [b'%', b'P', b'D', b'F', b'-', b'1' | b'2', b'.', b'0'..=b'9']
    ) {
        return false;
    }

    // A quoted version marker in prose does not supply a PDF body.
    let Some(first_object) = lines
        .map(<[u8]>::trim_ascii)
        .find(|line| !line.is_empty() && line[0] != b'%')
    else {
        return false;
    };
    let mut tokens = first_object
        .split(|byte| byte.is_ascii_whitespace())
        .filter(|token| !token.is_empty());
    let is_number = |token: &[u8]| token.iter().all(u8::is_ascii_digit);
    tokens.next().is_some_and(is_number)
        && tokens.next().is_some_and(is_number)
        && tokens
            .next()
            .and_then(|token| token.strip_prefix(b"obj"))
            .is_some_and(|suffix| {
                suffix.first().is_none_or(|byte| {
                    matches!(
                        byte,
                        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
                    )
                })
            })
}

fn keep_named_mime(extension_mime: &str, content_mime: &str) -> bool {
    SUPPORTED_MIME_TYPES.contains(extension_mime)
        && ((content_mime == PLAIN_TEXT_MIME_TYPE && is_text_based_mime(extension_mime))
            || is_markup_in_text_format(extension_mime, content_mime)
            || (is_generic_xml_mime(content_mime) && is_specific_xml_mime(extension_mime))
            || (content_mime == JSON_MIME_TYPE && is_specific_json_mime(extension_mime))
            || is_compatible_ooxml_mime(extension_mime, content_mime))
}

/// The filename supplies the syntax when content looks like plain text.
fn is_text_based_mime(mime_type: &str) -> bool {
    if mime_type.starts_with("text/")
        || is_generic_xml_mime(mime_type)
        || is_specific_xml_mime(mime_type)
        || is_specific_json_mime(mime_type)
        || (!cfg!(feature = "image-encode")
            && matches!(
                mime_type,
                "image/x-portable-anymap"
                    | "image/x-portable-bitmap"
                    | "image/x-portable-graymap"
                    | "image/x-portable-pixmap"
            ))
    {
        return true;
    }

    matches!(
        mime_type,
        JSON_MIME_TYPE
            | DXF_MIME_TYPE
            | IGES_MIME_TYPE
            | IFC_MIME_TYPE
            | STEP_MIME_TYPE
            | "application/mbox"
            | "application/rtf"
            | "application/toml"
            | "application/x-bibtex"
            | "application/x-latex"
            | "application/x-pubmed"
            | "application/x-research-info-systems"
            | "application/x-subrip"
            | "application/yaml"
            | "message/rfc822"
            | "multipart/related"
    )
}

fn detect_mime_type_from_file_content(
    file: &mut std::fs::File,
    package_inspection: PackageInspection,
    limits: &SecurityLimits,
) -> Option<String> {
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut header = [0_u8; MIME_SNIFF_LENGTH];
    let bytes_read = file.read(&mut header).ok()?;
    if bytes_read == 0 {
        return None;
    }

    let header = &header[..bytes_read];
    let source_len = file.metadata().map_or(bytes_read as u64, |metadata| metadata.len());
    let content_continues = bytes_read == MIME_SNIFF_LENGTH && source_len > bytes_read as u64;
    let json_candidate = bounded_content_may_be_json(file, header, content_continues);
    let iges_head = content_continues && looks_like_iges_head(header);
    let text_head = if content_continues {
        without_split_character(header)
    } else {
        header
    };
    let mut from_magic =
        match detect_mime_type_from_bytes_with_inspection(text_head, source_len, package_inspection, limits) {
            _ if iges_head => IGES_MIME_TYPE.to_string(),
            Ok(detected) => detected,
            Err(_) if json_candidate => JSON_MIME_TYPE.to_string(),
            Err(_) => {
                // An MS-CFB compound document (.doc/.xls/.ppt) cannot be typed from a
                // fixed-size prefix: identifying it means following the FAT sector
                // chain to the root directory entry, and a truncated buffer references
                // sectors that are not present in `header` (#1590). Escape to a
                // structure-aware read over the file the same way the ZIP branch below
                // escapes to `detect_zip_package` for an inconclusive archive header. ~keep
                #[cfg(any(feature = "office", feature = "hwp", feature = "email"))]
                if package_inspection == PackageInspection::FullArchive && header.starts_with(&OLE2_MAGIC[..]) {
                    return detect_ole2_package(&mut *file, limits);
                }
                return None;
            }
        };
    if matches!(from_magic.as_str(), PLAIN_TEXT_MIME_TYPE | OCTET_STREAM_MIME_TYPE) && json_candidate {
        from_magic = JSON_MIME_TYPE.to_string();
    }
    if from_magic == JSON_MIME_TYPE && content_continues && file_is_geojson(file) {
        return Some(GEOJSON_MIME_TYPE.to_string());
    }
    #[cfg(any(feature = "office", feature = "hwpx", feature = "iwork", feature = "archives"))]
    if package_inspection == PackageInspection::FullArchive
        && (from_magic == ZIP_MIME_TYPE || from_magic.starts_with("application/vnd.oasis.opendocument."))
        && let Some(package_mime) = detect_zip_package(&mut *file, limits)
    {
        return Some(package_mime.to_string());
    }

    Some(from_magic)
}

/// `header` without the UTF-8 character that its end cuts in two. Bytes that are invalid for any
/// other reason are kept, for the legacy text check.
fn without_split_character(header: &[u8]) -> &[u8] {
    match std::str::from_utf8(header) {
        Err(error) if error.error_len().is_none() => &header[..error.valid_up_to()],
        _ => header,
    }
}

fn bounded_content_may_be_json(file: &mut std::fs::File, header: &[u8], content_continues: bool) -> bool {
    let mut probe = Vec::with_capacity(MIME_SNIFF_LENGTH * 2);
    probe.extend_from_slice(header);
    if content_continues {
        let mut continuation = [0_u8; MIME_SNIFF_LENGTH];
        let bytes_read = file.read(&mut continuation).unwrap_or_default();
        probe.extend_from_slice(&continuation[..bytes_read]);
        let _ = file.seek(SeekFrom::Start(header.len() as u64));
    }

    if !probe
        .iter()
        .copied()
        .find(|byte| !matches!(byte, b' ' | b'\n' | b'\r' | b'\t'))
        .is_some_and(|byte| matches!(byte, b'{' | b'['))
    {
        return false;
    }

    let mut deserializer = serde_json::Deserializer::from_slice(&probe);
    match serde::de::IgnoredAny::deserialize(&mut deserializer) {
        Ok(_) => deserializer.end().is_ok(),
        Err(error) => error.is_eof() && content_continues,
    }
}

/// Whether `content_mime` is only the sign of a tag or comment at the start of a file whose
/// extension names another text format. Markdown, SVG and XML files may all open with one.
/// A `.txt` file is still read as what its content looks like.
fn is_markup_in_text_format(extension_mime: &str, content_mime: &str) -> bool {
    (content_mime == HTML_MIME_TYPE || is_generic_xml_mime(content_mime))
        && extension_mime != PLAIN_TEXT_MIME_TYPE
        && (extension_mime.starts_with("text/")
            || is_specific_xml_mime(extension_mime)
            || is_generic_xml_mime(extension_mime)
            || matches!(
                extension_mime,
                "application/x-latex" | "application/yaml" | "application/toml" | "application/x-bibtex"
            ))
}

/// Generic XML signatures cannot distinguish specialized XML vocabularies.
/// Preserve a supported extension-specific XML MIME so extractor selection can
/// route formats such as FictionBook and DocBook to their semantic parsers.
fn is_specific_xml_mime(mime_type: &str) -> bool {
    mime_type != XML_MIME_TYPE
        && (mime_type.ends_with("+xml") || mime_type.contains("xml+") || mime_type.ends_with("-flat-xml"))
}

fn is_generic_xml_mime(mime_type: &str) -> bool {
    matches!(mime_type, XML_MIME_TYPE | "text/xml")
}

/// Generic JSON detection cannot distinguish JSON-based document formats.
/// Preserve extension-specific routing for notebooks and line-delimited JSON. ~keep
fn is_specific_json_mime(mime_type: &str) -> bool {
    mime_type != JSON_MIME_TYPE
        && (mime_type.ends_with("+json")
            || matches!(
                mime_type,
                "application/x-ndjson" | "application/jsonl" | "application/x-jsonlines"
            ))
}

fn is_compatible_ooxml_mime(extension_mime: &str, content_mime: &str) -> bool {
    match content_mime {
        DOCX_MIME_TYPE => matches!(
            extension_mime,
            DOCX_MIME_TYPE
                | "application/vnd.ms-word.document.macroEnabled.12"
                | "application/vnd.openxmlformats-officedocument.wordprocessingml.template"
                | "application/vnd.ms-word.template.macroEnabled.12"
        ),
        POWER_POINT_MIME_TYPE => matches!(
            extension_mime,
            POWER_POINT_MIME_TYPE
                | "application/vnd.ms-powerpoint.presentation.macroEnabled.12"
                | "application/vnd.openxmlformats-officedocument.presentationml.slideshow"
                | "application/vnd.openxmlformats-officedocument.presentationml.template"
                | "application/vnd.ms-powerpoint.template.macroEnabled.12"
        ),
        EXCEL_MIME_TYPE => matches!(
            extension_mime,
            EXCEL_MIME_TYPE
                | "application/vnd.ms-excel.sheet.macroEnabled.12"
                | "application/vnd.ms-excel.addin.macroEnabled.12"
                | "application/vnd.ms-excel.template.macroEnabled.12"
                | "application/vnd.ms-excel.sheet.binary.macroEnabled.12"
                | "application/vnd.openxmlformats-officedocument.spreadsheetml.template"
        ),
        _ => false,
    }
}

/// Detect MIME type from raw file bytes.
///
/// Uses magic byte signatures to detect file type from content.
/// Falls back to `infer` crate for comprehensive detection.
///
/// For ZIP-based files, inspects contents to distinguish Office Open XML
/// formats (DOCX, XLSX, PPTX) from plain ZIP archives.
///
/// # Arguments
///
/// * `content` - Raw file bytes
///
/// # Returns
///
/// The detected MIME type string. A registered type is returned in its canonical form, the one
/// [`canonical_mime_type`] gives: for example, XML content is `application/xml`.
///
/// # Errors
///
/// Returns `XbergError::UnsupportedFormat` if MIME type cannot be determined.
pub fn detect_mime_type_from_bytes(content: &[u8]) -> Result<String> {
    detect_mime_type_from_bytes_with_limits(content, &SecurityLimits::default())
}

/// [`detect_mime_type_from_bytes`] with the caller's limits on what package inspection may open.
pub(crate) fn detect_mime_type_from_bytes_with_limits(content: &[u8], limits: &SecurityLimits) -> Result<String> {
    let detected = detect_mime_type_from_bytes_with_inspection(
        content,
        content.len() as u64,
        PackageInspection::FullArchive,
        limits,
    );
    #[cfg(feature = "office")]
    let detected = detected.or_else(|error| {
        if content.starts_with(&OLE2_MAGIC)
            && let Some(mime) = detect_ole2_package(std::io::Cursor::new(content), limits)
            && mime == PUBLISHER_MIME_TYPE
        {
            return Ok(mime);
        }
        Err(error)
    });
    let detected = detected?;
    Ok(canonical_mime_type(&detected).map_or(detected, str::to_string))
}

/// The MIME type a file inside another document (an archive member, an attachment, an embedded
/// object) is extracted as, or `None` when nothing tells.
///
/// A concrete type read from the bytes wins. Sniffing reads CSV, Markdown and the like as plain
/// text, so for those bytes a supported type named by the extension, or declared as `text/*`,
/// wins over it. An extension naming a binary format does not: exports that are really text
/// often carry one. A tag or comment at the start of another text format does not change its
/// type, as for a file of its own.
#[cfg(any(feature = "archives", feature = "email", feature = "office", feature = "iwork"))]
pub(crate) fn member_mime_type(
    name: &str,
    bytes: &[u8],
    declared: Option<&str>,
    limits: &SecurityLimits,
) -> Option<String> {
    let sniffed = detect_mime_type_from_bytes_with_limits(bytes, limits).ok();
    let named = detect_mime_type(name, false).ok();
    if let Some(format) = named.as_deref().and_then(canonical_mime_type)
        && sniffed
            .as_deref()
            .is_some_and(|mime| is_markup_in_text_format(format, mime))
    {
        return Some(format.to_string());
    }
    let detected = match sniffed {
        Some(mime) if mime != PLAIN_TEXT_MIME_TYPE => Some(mime),
        sniffed => {
            named
                .as_deref()
                .and_then(canonical_mime_type)
                .filter(|mime| *mime != "application/octet-stream")
                .filter(|mime| sniffed.is_none() || !is_binary_format(mime))
                .or_else(|| {
                    let declared = canonical_mime_type(declared?)?;
                    (sniffed.is_none() || declared.starts_with("text/")).then_some(declared)
                })
                .map(str::to_string)
                .or(sniffed)
                // A plugin may extract a type this crate does not list. ~keep
                .or(named)
        }
    };
    detected.filter(|mime| mime != "application/octet-stream")
}

#[cfg(any(feature = "archives", feature = "email", feature = "office", feature = "iwork"))]
fn is_binary_format(mime: &str) -> bool {
    const PREFIXES: [&str; 8] = [
        "application/pdf",
        "application/zip",
        "application/msword",
        "application/vnd.ms-",
        "application/vnd.openxmlformats",
        "application/vnd.oasis.",
        "audio/",
        "video/",
    ];
    PREFIXES.iter().any(|prefix| mime.starts_with(prefix)) || (mime.starts_with("image/") && !mime.ends_with("+xml"))
}

/// The lines of an ASCII DXF head. Leading blank lines are skipped; a blank line after that is a
/// real, empty group value (`999` with an empty comment), and CRLF is one break.
fn ascii_dxf_lines(head: &[u8]) -> impl Iterator<Item = &[u8]> {
    let head = head.trim_ascii_start();
    let mut rest = Some(head);
    std::iter::from_fn(move || {
        let text = rest?;
        match text.iter().position(|byte| *byte == b'\n' || *byte == b'\r') {
            Some(end) => {
                let line = &text[..end];
                let after = &text[end..];
                let skip = if after.starts_with(b"\r\n") { 2 } else { 1 };
                rest = Some(&after[skip..]);
                Some(line.trim_ascii())
            }
            None => {
                rest = None;
                (!text.is_empty()).then(|| text.trim_ascii())
            }
        }
    })
}

/// An ASCII DXF starts with the group-code pair `0` / `SECTION`, optionally after `999`
/// comment pairs and a UTF-8 BOM. Lines end in LF, CRLF or a bare CR.
pub(crate) fn looks_like_ascii_dxf(content: &[u8]) -> bool {
    let head = &content[..content.len().min(DXF_SNIFF_BYTES)];
    let head = head.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(head);
    let mut lines = ascii_dxf_lines(head);
    loop {
        let (Some(code), Some(value)) = (lines.next(), lines.next()) else {
            return false;
        };
        match code {
            b"999" => {}
            b"0" => return value == b"SECTION",
            _ => return false,
        }
    }
}

/// The record split of an IGES file: on line endings or, when the file has none at all,
/// every 80 bytes.
pub(crate) fn iges_is_fixed_length(content: &[u8]) -> bool {
    !trim_iges_tail(content).iter().any(iges_is_break)
}

fn iges_is_break(byte: &u8) -> bool {
    *byte == b'\n' || *byte == b'\r'
}

/// Drops the trailing whitespace and the single trailing `0x1A` (DOS end-of-file) that older
/// IGES writers append, so the sniffer and the extractor agree on where the last record ends.
pub(crate) fn trim_iges_tail(content: &[u8]) -> &[u8] {
    let trimmed = content.trim_ascii_end();
    let trimmed = trimmed.strip_suffix(&[0x1A]).unwrap_or(trimmed);
    trimmed.trim_ascii_end()
}

/// The section letter and sequence number of one IGES record, or `None` when the record is not
/// 80-column printable text with a numeric sequence field.
fn iges_record_section(record: &[u8]) -> Option<(u8, u32)> {
    if record.len() <= IGES_SECTION_COLUMN + 1
        || record.len() > IGES_RECORD_BYTES
        || !record[..IGES_SECTION_COLUMN]
            .iter()
            .all(|byte| (0x20..0x7F).contains(byte))
    {
        return None;
    }
    let sequence = record[IGES_SECTION_COLUMN + 1..].trim_ascii();
    if sequence.is_empty() || !sequence.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let sequence = std::str::from_utf8(sequence).ok()?.parse().ok()?;
    Some((record[IGES_SECTION_COLUMN], sequence))
}

fn iges_first_record(content: &[u8]) -> Option<&[u8]> {
    if iges_is_fixed_length(content) {
        content.get(..IGES_RECORD_BYTES)
    } else {
        content.split(iges_is_break).next()
    }
}

/// An IGES file is 80-column text whose records end in a section letter in column 73 and a
/// sequence number: the first record is `S` number 1 and the last is the `T` terminate record.
/// Records are split on line endings or, when the file has none, every 80 bytes.
pub(crate) fn looks_like_iges(content: &[u8]) -> bool {
    if iges_first_record(content).and_then(iges_record_section) != Some((b'S', 1)) {
        return false;
    }
    let trimmed = trim_iges_tail(content);
    let last = if iges_is_fixed_length(content) {
        if !trimmed.len().is_multiple_of(IGES_RECORD_BYTES) {
            return false;
        }
        trimmed.get(trimmed.len().saturating_sub(IGES_RECORD_BYTES)..)
    } else {
        trimmed.rsplit(iges_is_break).next()
    };
    last.is_some_and(|record| record.len() > IGES_SECTION_COLUMN && record[IGES_SECTION_COLUMN] == b'T')
}

/// The lenient IGES check the extractor applies to input already typed as IGES: only a first
/// record with `S` in column 73. Damage elsewhere (a missing terminate record, a partial last
/// record, stray non-ASCII bytes) is left for the extractor to report as warnings.
#[cfg(feature = "office")]
pub(crate) fn has_iges_start_record(content: &[u8]) -> bool {
    let first = if iges_is_fixed_length(content) {
        &content[..content.len().min(IGES_RECORD_BYTES)]
    } else {
        content.split(iges_is_break).next().unwrap_or_default()
    };
    first.len() > IGES_SECTION_COLUMN && first[IGES_SECTION_COLUMN] == b'S'
}

/// The IGES check for a truncated head, which holds no `T` terminate record: the first record
/// is `S` number 1 and the next complete records name sections in the order S, G, D, P with
/// consecutive sequence numbers within each section. A global (`G`) record must appear among
/// them, so a run of prose lines that all carry an `S` in column 73 is not enough.
pub(crate) fn looks_like_iges_head(content: &[u8]) -> bool {
    let records: Vec<&[u8]> = if iges_is_fixed_length(content) {
        content
            .as_chunks::<IGES_RECORD_BYTES>()
            .0
            .iter()
            .take(IGES_HEAD_RECORDS)
            .map(|record| &record[..])
            .collect()
    } else {
        let mut parts: Vec<&[u8]> = content.split(iges_is_break).collect();
        parts.pop();
        parts
            .into_iter()
            .enumerate()
            .filter(|(index, record)| *index == 0 || !record.is_empty())
            .map(|(_, record)| record)
            .take(IGES_HEAD_RECORDS)
            .collect()
    };
    if records.len() < IGES_HEAD_MIN_RECORDS {
        return false;
    }
    let mut previous: Option<(u8, u32)> = None;
    let mut saw_global = false;
    for record in records {
        let Some((letter, sequence)) = iges_record_section(record) else {
            return false;
        };
        let Some(rank) = b"SGDP".iter().position(|section| *section == letter) else {
            return false;
        };
        let valid = match previous {
            None => (letter, sequence) == (b'S', 1),
            Some((last_letter, last_sequence)) if last_letter == letter => sequence == last_sequence + 1,
            Some((last_letter, _)) => {
                let last_rank = b"SGDP".iter().position(|section| *section == last_letter);
                last_rank.is_some_and(|last_rank| rank > last_rank) && sequence == 1
            }
        };
        if !valid {
            return false;
        }
        saw_global |= letter == b'G';
        previous = Some((letter, sequence));
    }
    saw_global
}

/// An ISO 10303-21 exchange file (STEP, IFC) starts with `ISO-10303-21;`, optionally after a
/// UTF-8 BOM, whitespace and `/* */` comments. An IFC file names an `IFC*` schema in `FILE_SCHEMA`.
/// Returns `None` for anything else, and the STEP type when no schema is named.
pub(crate) fn sniff_step_family(content: &[u8]) -> Option<&'static str> {
    let head = &content[..content.len().min(STEP_SNIFF_BYTES)];
    let mut rest = head.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(head).trim_ascii_start();
    while let Some(after) = rest.strip_prefix(b"/*") {
        let end = after.windows(2).position(|pair| pair == b"*/")?;
        rest = after[end + 2..].trim_ascii_start();
    }
    if !rest.starts_with(STEP_MAGIC) {
        return None;
    }
    let text = String::from_utf8_lossy(rest).to_ascii_uppercase();
    // FILE_SCHEMA belongs to the HEADER section, which ends at the first ENDSEC.
    let text = &text[..text.find("ENDSEC").unwrap_or(text.len())];
    let Some(schema) = text.find("FILE_SCHEMA").map(|at| &text[at..]) else {
        return Some(STEP_MIME_TYPE);
    };
    let schema = &schema[..schema.find(';').unwrap_or(schema.len())];
    Some(if schema.contains("'IFC") {
        IFC_MIME_TYPE
    } else {
        STEP_MIME_TYPE
    })
}

const EBML_MAGIC: &[u8; 4] = b"\x1A\x45\xDF\xA3";
const EBML_DOC_TYPE_ID: u64 = 0x4282;
const OGG_PAGE_HEADER_LEN: usize = 27;
const OGG_BEGINNING_OF_STREAM: u8 = 0x02;

/// The media types of Ogg, WebM, Matroska and MPEG program-stream containers, `Some(Err)` for a video
/// stream that nothing here reads, and `None` for any other content.
fn sniff_media_container(content: &[u8]) -> Option<Result<&'static str>> {
    let unsupported = |name: &str| Some(Err(XbergError::UnsupportedFormat(name.to_string())));
    match content {
        [0x00, 0x00, 0x01, 0xBA, ..] => Some(Ok("video/mpeg")),
        [0x00, 0x00, 0x01, 0xB0..=0xBF, ..] => unsupported("MPEG video elementary stream"),
        [b'O', b'g', b'g', b'S', 0x00, ..] if ogg_has_theora_stream(content) => unsupported("Ogg Theora video"),
        [b'O', b'g', b'g', b'S', 0x00, ..] => Some(Ok("audio/ogg")),
        _ if content.starts_with(EBML_MAGIC) => match ebml_doc_type(content) {
            Some(b"webm") => Some(Ok("audio/webm")),
            Some(b"matroska") => Some(Ok("video/x-matroska")),
            _ => None,
        },
        _ => None,
    }
}

/// Whether one of the streams that begin the Ogg file is Theora video. Their first pages precede
/// all others.
fn ogg_has_theora_stream(content: &[u8]) -> bool {
    let mut rest = content;
    while rest.starts_with(b"OggS") && rest.get(5).is_some_and(|flags| flags & OGG_BEGINNING_OF_STREAM != 0) {
        let Some(&segment_count) = rest.get(OGG_PAGE_HEADER_LEN - 1) else {
            break;
        };
        let body_start = OGG_PAGE_HEADER_LEN + usize::from(segment_count);
        let Some(segment_table) = rest.get(OGG_PAGE_HEADER_LEN..body_start) else {
            break;
        };
        let body_len: usize = segment_table.iter().map(|&len| usize::from(len)).sum();
        if rest[body_start..].starts_with(b"\x80theora") {
            return true;
        }
        rest = rest.get(body_start + body_len..).unwrap_or_default();
    }
    false
}

/// An EBML variable-length integer and the bytes after it. An element id keeps its length marker.
fn ebml_vint(data: &[u8], keep_marker: bool) -> Option<(u64, &[u8])> {
    let &first = data.first()?;
    let len = first.leading_zeros() as usize + 1;
    if len > 8 {
        return None;
    }
    let (bytes, rest) = data.split_at_checked(len)?;
    let mask = if keep_marker { 0xFF } else { 0xFF_u64 >> len };
    let mut value = u64::from(first) & mask;
    for &byte in &bytes[1..] {
        value = value << 8 | u64::from(byte);
    }
    Some((value, rest))
}

/// The `DocType` of an EBML file, such as `webm` or `matroska`.
fn ebml_doc_type(content: &[u8]) -> Option<&[u8]> {
    let (header_len, rest) = ebml_vint(content.get(EBML_MAGIC.len()..)?, false)?;
    let mut header = &rest[..rest.len().min(usize::try_from(header_len).unwrap_or(usize::MAX))];
    while !header.is_empty() {
        let (id, after_id) = ebml_vint(header, true)?;
        let (len, after_len) = ebml_vint(after_id, false)?;
        let (data, next) = after_len.split_at_checked(usize::try_from(len).ok()?)?;
        if id == EBML_DOC_TYPE_ID {
            return data.split(|&byte| byte == 0).next();
        }
        header = next;
    }
    None
}

/// Recognize a conventional mbox envelope, including its time and year.
/// A bare "From " line in prose is not sufficient.
pub(crate) fn is_mbox_envelope(line: &[u8]) -> bool {
    let line = line.trim_ascii_end();
    if !line.starts_with(b"From ") {
        return false;
    }
    let fields = line
        .split(|byte| byte.is_ascii_whitespace())
        .filter(|field| !field.is_empty());
    let mut count = 0usize;
    let mut has_time = false;
    let mut last = &[][..];
    for field in fields {
        count += 1;
        if count > 2
            && field.len() == 8
            && field[2] == b':'
            && field[5] == b':'
            && [0, 1, 3, 4, 6, 7].iter().all(|index| field[*index].is_ascii_digit())
        {
            has_time = true;
        }
        last = field;
    }
    count >= 7 && has_time && last.len() == 4 && last.iter().all(u8::is_ascii_digit)
}

/// A named EML may carry a single Unix envelope, which is also valid mbox content.
fn is_email_mbox_mismatch(extension_mime: &str, content_mime: &str) -> bool {
    extension_mime == "message/rfc822" && content_mime == "application/mbox"
}

pub(crate) fn is_mboxrd_quoted_line(line: &[u8]) -> bool {
    let quotes = line.iter().take_while(|byte| **byte == b'>').count();
    quotes > 0 && line[quotes..].starts_with(b"From ")
}

/// Keep the mailbox route for mboxrd quoting and ambiguous or incomplete scans. ~keep
fn is_single_mbox_message(mut reader: impl BufRead, limits: &SecurityLimits) -> bool {
    let mut prefix = Vec::with_capacity(MIME_SNIFF_LENGTH);
    let mut truncated = false;
    let mut bytes_read = 0usize;
    let mut lines_read = 0usize;
    let mut in_body = false;
    loop {
        let buffer = match reader.fill_buf() {
            Ok(buffer) => buffer,
            Err(_) => return false,
        };
        if buffer.is_empty() && prefix.is_empty() && !truncated {
            return lines_read > 0;
        }
        let eof = buffer.is_empty();
        let available = &buffer[..buffer.len().min(limits.max_archive_size.saturating_sub(bytes_read))];
        if !eof && available.is_empty() {
            return false;
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let line_len = newline.unwrap_or(available.len());
        let keep = line_len.min(MIME_SNIFF_LENGTH - prefix.len());
        prefix.extend_from_slice(&available[..keep]);
        truncated |= keep < line_len;
        let consumed = line_len + usize::from(newline.is_some());
        bytes_read += consumed;
        reader.consume(consumed);

        if newline.is_some() || eof {
            if lines_read >= limits.max_iterations {
                return false;
            }
            if lines_read == 0 {
                if truncated || !is_mbox_envelope(&prefix) {
                    return false;
                }
            } else if (truncated && prefix.starts_with(b"From ")) || (!truncated && is_mbox_envelope(&prefix)) {
                return false;
            } else if in_body {
                if is_mboxrd_quoted_line(&prefix) || (truncated && prefix.starts_with(b">")) {
                    return false;
                }
            } else if !truncated && prefix.trim_ascii().is_empty() {
                in_body = true;
            }
            lines_read += 1;
            if eof {
                return true;
            }
            prefix.clear();
            truncated = false;
        }
    }
}

fn is_single_mbox_file(file: &mut std::fs::File, limits: &SecurityLimits) -> bool {
    let Ok(position) = file.stream_position() else {
        return false;
    };
    if file.seek(SeekFrom::Start(0)).is_err() {
        return false;
    }
    let single = is_single_mbox_message(BufReader::new(&mut *file), limits);
    file.seek(SeekFrom::Start(position)).is_ok() && single
}

/// Require a mail header after the envelope when sniffing unnamed input.
fn looks_like_mbox(content: &[u8]) -> bool {
    let mut lines = content.split(|byte| *byte == b'\n');
    if !lines.next().is_some_and(is_mbox_envelope) {
        return false;
    }
    lines
        .take(32)
        .take_while(|line| !line.trim_ascii().is_empty())
        .any(|line| {
            [
                b"From:".as_slice(),
                b"Subject:",
                b"Date:",
                b"Received:",
                b"Return-Path:",
                b"Message-ID:",
            ]
            .iter()
            .any(|header| {
                line.get(..header.len())
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(header))
            })
        })
}

#[cfg(feature = "image-encode")]
fn netpbm_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r')
}

#[cfg(feature = "image-encode")]
fn netpbm_ascii_raster_matches(raster: &[u8], samples: u64, max: u32, bitmap: bool, unseen: u64) -> bool {
    if bitmap {
        let mut count = 0;
        for byte in raster.iter().copied().filter(|byte| !netpbm_space(*byte)) {
            if !matches!(byte, b'0' | b'1') {
                return false;
            }
            count += 1;
        }
        return samples.checked_sub(count).is_some_and(|missing| missing <= unseen);
    }

    let mut count = 0;
    for sample in raster
        .split(|byte| netpbm_space(*byte))
        .filter(|sample| !sample.is_empty())
    {
        let value = sample.iter().try_fold(0_u32, |value, byte| {
            let digit = u32::from(byte.checked_sub(b'0')?);
            (digit <= 9).then_some(())?;
            value.checked_mul(10)?.checked_add(digit)
        });
        if value.is_none_or(|value| value > max) {
            return false;
        }
        count += 1;
    }
    let Some(missing) = samples.checked_sub(count) else {
        return false;
    };
    if missing == 0 {
        return true;
    }
    // A numeric sample needs at least one digit. Consecutive samples also need a separator.
    // The first missing sample can use a separator already present at the end of the probe.
    let separator_present = raster.last().is_none_or(|byte| netpbm_space(*byte));
    missing
        .checked_mul(2)
        .is_some_and(|minimum| minimum - u64::from(separator_present) <= unseen)
}

#[cfg(feature = "image-encode")]
fn netpbm_raw_raster_bytes(header: &image::codecs::pnm::PnmHeader, color: image::ColorType) -> Option<u64> {
    use image::codecs::pnm::PnmSubtype;

    let width = u64::from(header.width());
    let row_bytes = if matches!(header.subtype(), PnmSubtype::Bitmap(_)) {
        width.div_ceil(8)
    } else {
        width.checked_mul(u64::from(color.bytes_per_pixel()))?
    };
    row_bytes
        .checked_mul(u64::from(header.height()))
        .filter(|bytes| *bytes > 0)
}

#[cfg(feature = "image-encode")]
/// Parse a bounded Netpbm header without decoding pixels.
///
/// `PnmDecoder::new` reads input-controlled PAM lines. Keep its input within the largest MIME
/// prefix; raster bytes remain in the caller's original slice for the separate size check.
fn bounded_netpbm_header(input: &[u8]) -> Option<(image::ColorType, image::codecs::pnm::PnmHeader, usize)> {
    use image::ImageDecoder;
    use image::codecs::pnm::PnmDecoder;
    use std::io::Cursor;

    let bounded = input.get(..input.len().min(NAMED_MIME_SNIFF_LENGTH))?;
    // This is header parsing only. The caller retains the original input for raster accounting.
    let decoder = PnmDecoder::new(Cursor::new(bounded)).ok()?;
    let color = decoder.color_type();
    let (reader, header) = decoder.into_inner();
    let raster_offset = usize::try_from(reader.position()).ok()?;
    Some((color, header, raster_offset))
}

#[cfg(feature = "image-encode")]
fn netpbm_raw_raster_matches(mut raster: &[u8], mut raster_bytes: u64, unseen: u64) -> Option<()> {
    loop {
        if raster_bytes > (raster.len() as u64).checked_add(unseen)? {
            return None;
        }
        let Ok(frame_len) = usize::try_from(raster_bytes) else {
            return Some(());
        };
        let Some(tail) = raster.get(frame_len..) else {
            return Some(());
        };
        let Some(next_header_offset) = tail.iter().position(|byte| !netpbm_space(*byte)) else {
            return Some(());
        };
        let tail = &tail[next_header_offset..];

        // Raw Netpbm streams can carry multiple frames. Each header starts after
        // the complete preceding raster, so pixel bytes cannot masquerade as a header.
        if !matches!(tail, [b'P', b'4'..=b'7', space, ..] if netpbm_space(*space)) {
            return None;
        }
        let (color, next_header, raster_offset) = bounded_netpbm_header(tail)?;
        let next_raster = tail.get(raster_offset..)?;
        raster_bytes = netpbm_raw_raster_bytes(&next_header, color)?;
        raster = next_raster;
    }
}

#[cfg(feature = "image-encode")]
fn sniff_netpbm_mime(content: &[u8], source_len: u64) -> Option<&'static str> {
    use image::codecs::pnm::{PnmSubtype, SampleEncoding};

    if !matches!(content, [b'P', b'1'..=b'7', space, ..] if netpbm_space(*space)) {
        return None;
    }
    let head = content;
    let (color, header, raster_offset) = bounded_netpbm_header(head)?;
    let raster = head.get(raster_offset..)?;
    let width = u64::from(header.width());
    let height = u64::from(header.height());
    if width == 0 || height == 0 {
        return None;
    }

    let subtype = header.subtype();
    let unseen = source_len.checked_sub(head.len() as u64)?;
    let plausible = if subtype.sample_encoding() == SampleEncoding::Ascii {
        let samples = width
            .checked_mul(height)?
            .checked_mul(u64::from(color.channel_count()))?;
        netpbm_ascii_raster_matches(
            raster,
            samples,
            header.maximal_sample(),
            matches!(subtype, PnmSubtype::Bitmap(_)),
            unseen,
        )
    } else {
        netpbm_raw_raster_matches(raster, netpbm_raw_raster_bytes(&header, color)?, unseen).is_some()
    };
    if !plausible {
        return None;
    }
    Some(match subtype {
        PnmSubtype::Bitmap(_) => "image/x-portable-bitmap",
        PnmSubtype::Graymap(_) => "image/x-portable-graymap",
        PnmSubtype::Pixmap(_) => "image/x-portable-pixmap",
        PnmSubtype::ArbitraryMap => "image/x-portable-anymap",
    })
}

fn detect_mime_type_from_bytes_with_inspection(
    content: &[u8],
    _source_len: u64,
    package_inspection: PackageInspection,
    limits: &SecurityLimits,
) -> Result<String> {
    #[cfg(any(feature = "office", feature = "hwp", feature = "email"))]
    if package_inspection == PackageInspection::FullArchive
        && content.starts_with(&OLE2_MAGIC)
        && let Some(mime_type) = detect_ole2_package(std::io::Cursor::new(content), limits)
        && mime_type == LEGACY_WORKS_MIME_TYPE
    {
        return Ok(mime_type);
    }
    if looks_like_mbox(content) {
        return Ok("application/mbox".to_string());
    }
    if content.starts_with(b"SQLite format 3\0") {
        let application_id =
            content.get(SQLITE_APPLICATION_ID_OFFSET..SQLITE_APPLICATION_ID_OFFSET + SQLITE_APPLICATION_ID_LENGTH);
        if application_id.is_some_and(|identifier| {
            identifier == GEOPACKAGE_APPLICATION_ID || identifier == GEOPACKAGE_LEGACY_APPLICATION_ID
        }) {
            return Ok(GEOPACKAGE_MIME_TYPE.to_string());
        }
    }
    if content.starts_with(b"SQLite format 3\0") {
        return Ok(SQLITE_MIME_TYPE.to_string());
    }
    if content.starts_with(PARQUET_PREFIX) {
        return Ok(PARQUET_MIME_TYPE.to_string());
    }
    if content.starts_with(J2C_CODESTREAM_MAGIC) {
        return Ok("image/j2c".to_string());
    }
    if content.starts_with(&ONENOTE_SECTION_MAGIC) {
        return Ok(ONENOTE_MIME_TYPE.to_string());
    }

    // Before `infer`: the free-text first record of an IGES file may start with a magic such as `BM`.
    if looks_like_iges(content) {
        return Ok(IGES_MIME_TYPE.to_string());
    }

    // Before `infer`, which takes every Ogg file for audio and a video elementary stream for
    // `video/mpeg`, and needs more than 256 bytes to recognise WebM or Matroska.
    if let Some(sniffed) = sniff_media_container(content) {
        return sniffed.map(str::to_string);
    }

    // infer also calls isolated moov/mdat atoms QuickTime, but the demuxer requires ftyp. ~keep
    if let Some(kind) = infer::get(content)
        .filter(|kind| kind.mime_type() != "video/quicktime" || matches!(content.get(4..12), Some(b"ftypqt  ")))
    {
        let mime_type = kind.mime_type();

        #[cfg(any(feature = "office", feature = "hwpx", feature = "iwork", feature = "archives"))]
        if mime_type.starts_with("application/vnd.oasis.opendocument.") {
            if package_inspection == PackageInspection::HeaderOnly {
                return Ok(ZIP_MIME_TYPE.to_string());
            }
            return Ok(detect_zip_package(std::io::Cursor::new(content), limits)
                .unwrap_or(ZIP_MIME_TYPE)
                .to_string());
        }

        if mime_type == "application/zip"
            && let Some(office_mime) = detect_office_format_from_zip(content, package_inspection, limits)
        {
            return Ok(office_mime.to_string());
        }

        if SUPPORTED_MIME_TYPES.contains(mime_type) || mime_type.starts_with("image/") {
            // `infer` reads the `<?xml` declaration and stops at generic XML, so
            // the vocabulary check has to run before that result is returned.
            // A caller may pass a truncated header, so decode lossily: a split
            // multi-byte character must not suppress the check.
            let prolog = String::from_utf8_lossy(&content[..content.len().min(8192)]);
            if is_generic_xml_mime(mime_type)
                && let Some(vocabulary) = xml_vocabulary(prolog.trim_start())
            {
                return Ok(vocabulary.to_string());
            }
            return Ok(mime_type.to_string());
        }
    }

    if content.len() >= 4 && content[..4] == [0x21, 0x42, 0x44, 0x4E] {
        return Ok(PST_MIME_TYPE.to_string());
    }

    // File code 9994 (big-endian) plus version 1000 (little-endian) at byte 28 and a full
    // 100-byte header. The `.shx` index shares this header but its first word is an offset, not record number 1,
    // so the first record header is checked too.
    if content.len() >= 100
        && content[..4] == [0x00, 0x00, 0x27, 0x0A]
        && content[28..32] == [0xE8, 0x03, 0x00, 0x00]
        && (content.len() < 104 || content[100..104] == [0x00, 0x00, 0x00, 0x01])
    {
        return Ok(SHP_MIME_TYPE.to_string());
    }

    if looks_like_ascii_dxf(content) || content.starts_with(BINARY_DXF_SENTINEL) {
        return Ok(DXF_MIME_TYPE.to_string());
    }

    if let Some(step_family) = sniff_step_family(content) {
        return Ok(step_family.to_string());
    }

    // WordPerfect (Windows/DOS variants): magic bytes `\xffWPC`. The Mac
    // WordPerfect variant has no reliable magic bytes and is routed by the
    // `.wpd` extension via `EXT_TO_MIME` instead.
    if content.len() >= 4 && content[..4] == [0xFF, 0x57, 0x50, 0x43] {
        return Ok(WPD_MIME_TYPE.to_string());
    }

    #[cfg(feature = "image-encode")]
    if let Some(mime) = sniff_netpbm_mime(&content[..content.len().min(MIME_SNIFF_LENGTH)], _source_len) {
        return Ok(mime.to_string());
    }

    if let Ok(text) = std::str::from_utf8(content) {
        let trimmed = text.trim_start();

        if (trimmed.starts_with('{') || trimmed.starts_with('['))
            && let Ok(value) = serde_json::from_str::<serde_json::Value>(text)
        {
            let mime_type = if is_geojson(&value) {
                GEOJSON_MIME_TYPE
            } else {
                JSON_MIME_TYPE
            };
            return Ok(mime_type.to_string());
        }

        // The HTML checks must precede the generic `<` fallback. They used to follow it,
        // where `trimmed.starts_with('<')` matched every tag first and made them dead code
        // (#235). HTML still routed correctly for whole documents only because `infer::get`
        // recognises those earlier in this function; a bare fragment reached here and was
        // typed `application/xml`, then handed to the XML extractor. ~keep
        if !trimmed.starts_with("<?xml") && looks_like_html(trimmed) {
            return Ok(HTML_MIME_TYPE.to_string());
        }

        if trimmed.starts_with("<?xml") || trimmed.starts_with('<') {
            if let Some(vocabulary) = xml_vocabulary(trimmed) {
                return Ok(vocabulary.to_string());
            }
            return Ok(XML_MIME_TYPE.to_string());
        }

        if trimmed.starts_with("%PDF") {
            return Ok(PDF_MIME_TYPE.to_string());
        }

        #[cfg(feature = "tree-sitter")]
        if tree_sitter_language_pack::detect_language_from_content(trimmed).is_some() {
            return Ok(SOURCE_CODE_MIME_TYPE.to_string());
        }

        return Ok(PLAIN_TEXT_MIME_TYPE.to_string());
    }

    // A legacy single-byte encoding (Windows-1252, ISO-8859-1) can also represent text our
    // extractors read, as in the CSV extractor's
    // `encoding_rs`/`chardetng` decoding (xberg-io/xberg#1625). Detecting that encoding
    // here would duplicate that decoder, so this only asks whether the raw bytes are
    // plausibly text at all, via the byte-value distribution a real single-byte-encoded
    // document has. ~keep
    if looks_like_legacy_encoded_text(content) {
        return Ok(PLAIN_TEXT_MIME_TYPE.to_string());
    }

    Err(XbergError::UnsupportedFormat(
        "Could not determine MIME type from bytes".to_string(),
    ))
}

/// Minimum fraction of `content` bytes that must fall in [`is_legacy_text_byte`]'s range for
/// non-UTF-8 `content` to be accepted as legacy-encoded plain text (#1625).
///
/// Genuine prose in a single-byte Western encoding is close to 100% printable ASCII plus a
/// small fraction of accented high bytes; unrelated binary formats mix in enough control and
/// otherwise-unmapped bytes to fall well short of this even though single-byte encodings like
/// Windows-1252 map every byte value and so "decode" without error either way.
const LEGACY_TEXT_PRINTABLE_BYTE_RATIO: f64 = 0.95;

/// The five byte values in `0x80..=0x9F` that Windows-1252 leaves undefined. Every other byte in
/// that range maps to a printable character -- including the curly quotes, en/em dashes and
/// ellipsis that Word and Excel emit, which are the most common marker that a file is CP1252 and
/// not ISO-8859-1. Treating the whole range as non-text rejected a 38-byte CP1252 sentence
/// containing one pair of curly quotes, because two bytes out of 38 already exceed
/// [`LEGACY_TEXT_PRINTABLE_BYTE_RATIO`]. ~keep
const WINDOWS_1252_UNDEFINED_BYTES: [u8; 5] = [0x81, 0x8D, 0x8F, 0x90, 0x9D];

/// Whether `byte` is one that a legacy single-byte text encoding (Windows-1252, ISO-8859-1) maps
/// to a printable character, or is common whitespace.
fn is_legacy_text_byte(byte: u8) -> bool {
    match byte {
        0x09 | 0x0A | 0x0D | 0x20..=0x7E | 0xA0..=0xFF => true,
        0x80..=0x9F => !WINDOWS_1252_UNDEFINED_BYTES.contains(&byte),
        _ => false,
    }
}

/// Heuristic check for legacy-encoded plain text, used only after the UTF-8 fast
/// path above has failed. A NUL byte rules out legacy text; otherwise the content is
/// accepted when at least [`LEGACY_TEXT_PRINTABLE_BYTE_RATIO`] of its bytes are printable
/// (see [`is_legacy_text_byte`]).
fn looks_like_legacy_encoded_text(content: &[u8]) -> bool {
    if content.is_empty() || content.contains(&0) {
        return false;
    }

    let printable_count = content.iter().filter(|&&byte| is_legacy_text_byte(byte)).count();
    (printable_count as f64 / content.len() as f64) >= LEGACY_TEXT_PRINTABLE_BYTE_RATIO
}

fn is_geojson(value: &serde_json::Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    match object.get("type").and_then(serde_json::Value::as_str) {
        Some("Feature") => object.contains_key("geometry") && object.contains_key("properties"),
        Some("FeatureCollection") => object.get("features").is_some_and(serde_json::Value::is_array),
        Some("GeometryCollection") => object.get("geometries").is_some_and(serde_json::Value::is_array),
        Some("Point" | "MultiPoint" | "LineString" | "MultiLineString" | "Polygon" | "MultiPolygon") => {
            object.get("coordinates").is_some_and(serde_json::Value::is_array)
        }
        _ => false,
    }
}

/// [`is_geojson`] for a JSON file too long for the sniffed prefix. The whole file is read, but of
/// its values only the outline that [`is_geojson`] looks at is kept.
fn file_is_geojson(file: &mut std::fs::File) -> bool {
    if file.seek(SeekFrom::Start(0)).is_err() {
        return false;
    }
    let mut deserializer = serde_json::Deserializer::from_reader(std::io::BufReader::new(file));
    serde::Deserializer::deserialize_any(&mut deserializer, GeoJsonOutline { top_level: true })
        .is_ok_and(|outline| deserializer.end().is_ok() && is_geojson(&outline))
}

/// Reads a JSON value into its outline: at the top level the members of an object, with `type` as
/// written; below it only whether a value is an array.
#[derive(Clone, Copy)]
struct GeoJsonOutline {
    top_level: bool,
}

impl<'de> serde::de::DeserializeSeed<'de> for GeoJsonOutline {
    type Value = serde_json::Value;

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> std::result::Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> serde::de::Visitor<'de> for GeoJsonOutline {
    type Value = serde_json::Value;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> std::result::Result<Self::Value, A::Error> {
        let mut members = serde_json::Map::new();
        while let Some(key) = map.next_key::<String>()? {
            let value = match key.as_str() {
                "type" if self.top_level => map.next_value()?,
                "geometry" | "properties" | "features" | "geometries" | "coordinates" if self.top_level => {
                    map.next_value_seed(GeoJsonOutline { top_level: false })?
                }
                _ => {
                    map.next_value::<serde::de::IgnoredAny>()?;
                    continue;
                }
            };
            members.insert(key, value);
        }
        Ok(serde_json::Value::Object(members))
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Self::Value, A::Error> {
        while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
        Ok(serde_json::Value::Array(Vec::new()))
    }

    fn visit_bool<E>(self, _: bool) -> std::result::Result<Self::Value, E> {
        Ok(serde_json::Value::Null)
    }

    fn visit_i64<E>(self, _: i64) -> std::result::Result<Self::Value, E> {
        Ok(serde_json::Value::Null)
    }

    fn visit_u64<E>(self, _: u64) -> std::result::Result<Self::Value, E> {
        Ok(serde_json::Value::Null)
    }

    fn visit_f64<E>(self, _: f64) -> std::result::Result<Self::Value, E> {
        Ok(serde_json::Value::Null)
    }

    fn visit_str<E>(self, _: &str) -> std::result::Result<Self::Value, E> {
        Ok(serde_json::Value::Null)
    }

    fn visit_unit<E>(self) -> std::result::Result<Self::Value, E> {
        Ok(serde_json::Value::Null)
    }
}

/// Detect Office Open XML format from ZIP content by scanning for marker files.
///
/// Office Open XML formats (DOCX, XLSX, PPTX) are ZIP archives containing specific
/// XML files that identify the format:
/// - DOCX: contains `word/document.xml`
/// - XLSX: contains `xl/workbook.xml`
/// - PPTX: contains `ppt/presentation.xml`
///
/// Apple iWork formats (2013+) also use ZIP with IWA files:
/// - Pages: contains `Index/Document.iwa`
/// - Numbers: contains `Index/CalculationEngine.iwa`
/// - Keynote: contains `Index/Presentation.iwa`
///
/// This function scans the ZIP's local file headers without fully parsing the archive,
/// making it efficient for MIME type detection.
fn detect_office_format_from_zip(
    content: &[u8],
    _package_inspection: PackageInspection,
    _limits: &SecurityLimits,
) -> Option<&'static str> {
    const DOCX_MARKER: &[u8] = b"word/document.xml";
    const XLSX_MARKER: &[u8] = b"xl/workbook.xml";
    const PPTX_MARKER: &[u8] = b"ppt/presentation.xml";
    const PAGES_MARKER: &[u8] = b"Index/Document.iwa";
    const NUMBERS_MARKER: &[u8] = b"Index/CalculationEngine.iwa";
    const KEYNOTE_MARKER: &[u8] = b"Index/Presentation.iwa";
    const KEYNOTE_SLIDE_MARKERS: &[&[u8]] = &[b"Index/Slide-", b"Index/Slide_"];

    #[cfg(feature = "hwpx")]
    const HWPX_MARKER: &[u8] = b"Contents/content.hpf";
    #[cfg(any(feature = "office", feature = "hwpx", feature = "iwork", feature = "archives"))]
    if _package_inspection == PackageInspection::FullArchive {
        return detect_zip_package(std::io::Cursor::new(content), _limits);
    }

    #[cfg(feature = "hwpx")]
    if contains_subsequence(content, HWPX_MARKER) {
        return Some(HWPX_MIME_TYPE);
    }

    // A Numbers package carries `Index/Document.iwa` as well, so the
    // discriminating parts are tested before it.
    if contains_subsequence(content, NUMBERS_MARKER) {
        return Some(IWORK_NUMBERS_MIME_TYPE);
    }
    // ~keep: Minimal Keynote packages may contain slide archives without a Presentation.iwa index.
    if contains_subsequence(content, KEYNOTE_MARKER)
        || KEYNOTE_SLIDE_MARKERS
            .iter()
            .any(|marker| contains_subsequence(content, marker))
    {
        return Some(IWORK_KEYNOTE_MIME_TYPE);
    }
    if contains_subsequence(content, PAGES_MARKER) {
        return Some(IWORK_PAGES_MIME_TYPE);
    }

    if contains_subsequence(content, DOCX_MARKER) {
        return Some(DOCX_MIME_TYPE);
    }
    if contains_subsequence(content, XLSX_MARKER) {
        return Some(EXCEL_MIME_TYPE);
    }
    if contains_subsequence(content, PPTX_MARKER) {
        return Some(POWER_POINT_MIME_TYPE);
    }
    None
}

/// Read the `mimetype` entry a ZIP-based document package declares.
///
/// OpenDocument and HWPX both store their own media type in an uncompressed
/// `mimetype` entry, which is the format's authoritative identifier. An HWPX
/// package that carries no `Contents/content.hpf` is still identified here.
/// A package with two `mimetype` entries is rejected rather than guessed at.
/// Identify a ZIP-based office format from the names in the archive directory.
///
/// `detect_office_format_from_zip` searches raw bytes, so it only sees the part
/// of the archive it was given. A caller that reads a fixed-size header misses
/// every part written after it.
#[cfg(any(feature = "office", feature = "hwpx", feature = "iwork", feature = "archives"))]
fn detect_office_format_from_archive<R: Read + Seek>(archive: &mut zip::ZipArchive<R>) -> Option<&'static str> {
    let has = |archive: &mut zip::ZipArchive<R>, name: &str| archive.index_for_name(name).is_some();
    #[cfg(feature = "hwpx")]
    if has(archive, "Contents/content.hpf") {
        return Some(HWPX_MIME_TYPE);
    }
    if has(archive, "word/document.xml") {
        return Some(DOCX_MIME_TYPE);
    }
    if has(archive, "xl/workbook.xml") {
        return Some(EXCEL_MIME_TYPE);
    }
    if has(archive, "ppt/presentation.xml") {
        return Some(POWER_POINT_MIME_TYPE);
    }
    // A Numbers package also carries `Index/Document.iwa`, so the discriminating
    // parts are tested first. Otherwise a spreadsheet is read as a Pages
    // document and yields no sheets at all.
    if has(archive, "Index/CalculationEngine.iwa") {
        return Some(IWORK_NUMBERS_MIME_TYPE);
    }
    if has(archive, "Index/Presentation.iwa")
        || archive
            .file_names()
            .any(|name| name.is_ok_and(|name| name.starts_with("Index/Slide-") || name.starts_with("Index/Slide_")))
    {
        return Some(IWORK_KEYNOTE_MIME_TYPE);
    }
    if has(archive, "Index/Document.iwa") {
        return Some(IWORK_PAGES_MIME_TYPE);
    }
    // Last, so an office package that happens to carry a stray `.kml` keeps its own type.
    // A bare ZIP is only a KMZ when every root-level entry is a `.kml` document (the KMZ
    // extractor's main document is a root `.kml`; overlays and icons live in directories).
    // A root `.kml` beside other root files is an ordinary archive and keeps its listing;
    // the `.kmz` extension still selects the KMZ type directly.
    #[cfg(all(feature = "xml", feature = "archives"))]
    {
        let mut root_kml = false;
        let mut root_other = false;
        for name in archive.file_names().filter_map(|name| name.ok()) {
            if name.ends_with('/') || name.contains('/') || name.contains('\\') {
                continue;
            }
            if name.to_ascii_lowercase().ends_with(".kml") {
                root_kml = true;
            } else {
                root_other = true;
            }
        }
        if root_kml && !root_other {
            return Some(KMZ_MIME_TYPE);
        }
    }
    // A shapefile bundle carries a root-level `.shp` and a same-named `.dbf`.
    #[cfg(feature = "office")]
    {
        let root_stems = |extension: &str| -> Vec<String> {
            archive
                .file_names()
                .filter_map(|name| name.ok())
                .filter(|name| !name.contains('/') && !name.contains('\\'))
                .filter_map(|name| {
                    name.rsplit_once('.')
                        .filter(|(_, found)| found.eq_ignore_ascii_case(extension))
                        .map(|(stem, _)| stem.to_ascii_lowercase())
                })
                .collect()
        };
        let dbf_stems = root_stems("dbf");
        if root_stems("shp").iter().any(|stem| dbf_stems.contains(stem)) {
            return Some(SHAPEFILE_ZIP_MIME_TYPE);
        }
    }
    None
}

/// Whether the input is an encrypted OOXML package: an MS-CFB compound file that holds the
/// `EncryptionInfo` and `EncryptedPackage` streams of MS-OFFCRYPTO.
///
/// `limits.max_archive_size` bounds the input this is attempted against.
#[cfg(any(
    feature = "office",
    feature = "excel",
    feature = "excel-wasm",
    feature = "hwp",
    feature = "email"
))]
fn is_encrypted_ooxml<R: Read + Seek>(mut reader: R, limits: &crate::security::SecurityLimits) -> bool {
    const OLE_SIGNATURE: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

    let Ok(length) = reader.seek(SeekFrom::End(0)) else {
        return false;
    };
    let mut signature = [0u8; OLE_SIGNATURE.len()];
    if length > limits.max_archive_size as u64
        || reader.seek(SeekFrom::Start(0)).is_err()
        || reader.read_exact(&mut signature).is_err()
        || signature != OLE_SIGNATURE
        || reader.seek(SeekFrom::Start(0)).is_err()
    {
        return false;
    }
    cfb::CompoundFile::open(reader)
        .is_ok_and(|file| file.is_stream("/EncryptionInfo") && file.is_stream("/EncryptedPackage"))
}

/// Fail with [`XbergError::Encrypted`] when the input is an encrypted OOXML package.
///
/// `mime_type` only names the format in the error. Builds without a compound-file reader accept
/// every input.
pub(crate) fn reject_encrypted_ooxml<R: Read + Seek>(
    reader: R,
    mime_type: &str,
    limits: &crate::security::SecurityLimits,
) -> Result<()> {
    #[cfg(any(
        feature = "office",
        feature = "excel",
        feature = "excel-wasm",
        feature = "hwp",
        feature = "email"
    ))]
    {
        if is_encrypted_ooxml(reader, limits) {
            let is_any = |names: [&str; 2]| names.iter().any(|name| mime_type.contains(name));
            let format = if is_any(["wordprocessingml", "ms-word"]) {
                "docx"
            } else if is_any(["spreadsheetml", "ms-excel"]) {
                "xlsx"
            } else if is_any(["presentationml", "ms-powerpoint"]) {
                "pptx"
            } else {
                "ooxml"
            };
            return Err(XbergError::encrypted(
                format,
                format!("encrypted {format} documents are not supported"),
            ));
        }
    }
    #[cfg(not(any(
        feature = "office",
        feature = "excel",
        feature = "excel-wasm",
        feature = "hwp",
        feature = "email"
    )))]
    let _ = (reader, mime_type, limits);
    Ok(())
}

/// Whether an OpenDocument package's manifest declares `content.xml` encrypted. At most
/// `max_manifest_size` bytes of the manifest are read.
#[cfg(any(feature = "office", feature = "excel", feature = "excel-wasm"))]
pub(crate) fn odf_content_is_encrypted<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    max_manifest_size: u64,
) -> bool {
    let Ok(file) = archive.by_name("META-INF/manifest.xml") else {
        return false;
    };
    let mut bytes = Vec::new();
    if file.take(max_manifest_size).read_to_end(&mut bytes).is_err() {
        return false;
    }
    let Ok(manifest_xml) = String::from_utf8(crate::utils::xml_utils::package_xml_to_utf8(bytes)) else {
        return false;
    };
    let Ok(manifest) = roxmltree::Document::parse(&manifest_xml) else {
        return false;
    };

    manifest.descendants().any(|entry| {
        entry.tag_name().name() == "file-entry"
            && entry
                .attribute(("urn:oasis:names:tc:opendocument:xmlns:manifest:1.0", "full-path"))
                .or_else(|| entry.attribute("manifest:full-path"))
                .is_some_and(|path| path.trim_start_matches('/') == "content.xml")
            && entry
                .descendants()
                .any(|child| child.tag_name().name() == "encryption-data")
    })
}

/// Identify a legacy MS-CFB compound document (.doc/.xls/.ppt) from its root
/// storage CLSID.
///
/// Mirrors the CLSID table `infer`'s `ole2()` matcher uses, but reads through
/// a `Read + Seek` source instead of a fixed byte slice. A compound file
/// cannot be typed from a truncated prefix: locating the root directory entry
/// means following the FAT sector chain, and a chain built from a partial
/// read references sectors the buffer does not contain (#1590).
/// `cfb::CompoundFile::open` seeks and reads only the header, FAT, and
/// directory sectors it needs, so this does not load the file into memory —
/// the same shape `detect_zip_package` uses for a ZIP-based package.
/// `limits.max_archive_size` still bounds the file this is attempted
/// against, mirroring the bound `zip_central_directory_within_limits` applies
/// before it opens a ZIP central directory.
#[cfg(any(feature = "office", feature = "hwp", feature = "email"))]
fn detect_ole2_package<R: Read + Seek>(mut reader: R, limits: &SecurityLimits) -> Option<String> {
    let length = reader.seek(SeekFrom::End(0)).ok()?;
    if length > limits.max_archive_size as u64 {
        return None;
    }
    reader.seek(SeekFrom::Start(0)).ok()?;
    let mut compound_file = cfb::CompoundFile::open(reader).ok()?;
    let mime_type = match compound_file.root_entry().clsid().to_string().as_str() {
        "00020810-0000-0000-c000-000000000046" | "00020820-0000-0000-c000-000000000046" => LEGACY_EXCEL_MIME_TYPE,
        "00020906-0000-0000-c000-000000000046" => LEGACY_WORD_MIME_TYPE,
        "64818d10-4f9b-11cf-86ea-00aa00b929e8" => LEGACY_POWERPOINT_MIME_TYPE,
        _ if is_works2000_compound(&mut compound_file) => LEGACY_WORKS_MIME_TYPE,
        _ => {
            #[cfg(feature = "office")]
            if crate::extractors::publisher::is_supported(compound_file) {
                return Some(PUBLISHER_MIME_TYPE.to_owned());
            }
            return None;
        }
    };
    Some(mime_type.to_string())
}

#[cfg(any(feature = "office", feature = "hwp", feature = "email"))]
fn is_works2000_compound<R: Read + Seek>(compound_file: &mut cfb::CompoundFile<R>) -> bool {
    let Ok(metadata) = compound_file.open_stream("\u{1}CompObj") else {
        return false;
    };
    let Ok(mut contents) = compound_file.open_stream("CONTENTS") else {
        return false;
    };
    let mut magic = [0; 7];
    contents.read_exact(&mut magic).is_ok() && &magic == b"CHNKINK" && !metadata.is_empty()
}

#[cfg(any(feature = "office", feature = "hwpx", feature = "iwork", feature = "archives"))]
fn detect_zip_package<R: Read + Seek>(mut reader: R, limits: &SecurityLimits) -> Option<&'static str> {
    if !zip_central_directory_within_limits(&mut reader, limits) {
        return None;
    }
    reader.seek(SeekFrom::Start(0)).ok()?;
    let mut archive = zip::ZipArchive::new(reader).ok()?;

    let declared = detect_zip_mimetype_entry(&mut archive);
    #[cfg(feature = "office")]
    let declared = declared
        .or_else(|| detect_ooxml_content_type(&mut archive))
        .or_else(|| crate::extractors::xps::sniff_package(&mut archive));
    declared.or_else(|| detect_office_format_from_archive(&mut archive))
}

#[cfg(feature = "office")]
fn detect_ooxml_content_type<R: Read + Seek>(archive: &mut zip::ZipArchive<R>) -> Option<&'static str> {
    const CONTENT_TYPES_PATH: &str = "[Content_Types].xml";
    const MAX_CONTENT_TYPES_LENGTH: u64 = 64 * 1024;

    let mut content_types_index = None;
    for index in 0..archive.len() {
        let entry = archive.by_index(index).ok()?;
        if entry.name().ok()?.as_ref() == CONTENT_TYPES_PATH && content_types_index.replace(index).is_some() {
            return None;
        }
    }

    let file = archive.by_index(content_types_index?).ok()?;
    if file.size() > MAX_CONTENT_TYPES_LENGTH {
        return None;
    }
    let xml = crate::utils::xml_utils::read_package_xml(file.take(MAX_CONTENT_TYPES_LENGTH + 1)).ok()?;
    let document = roxmltree::Document::parse(&xml).ok()?;
    let mut detected = None;
    for node in document.descendants().filter(|node| node.has_tag_name("Override")) {
        let part_name = node.attribute("PartName")?;
        let content_type = node.attribute("ContentType")?;
        if let Some(mime_type) = ooxml_package_mime(part_name, content_type)
            && detected.replace(mime_type).is_some()
        {
            return None;
        }
    }
    detected
}

#[cfg(feature = "office")]
fn ooxml_package_mime(part_name: &str, content_type: &str) -> Option<&'static str> {
    match part_name {
        "/word/document.xml" => wordprocessing_package_mime(content_type),
        "/ppt/presentation.xml" => presentation_package_mime(content_type),
        "/xl/workbook.xml" | "/xl/workbook.bin" => spreadsheet_package_mime(content_type),
        _ => None,
    }
}

#[cfg(feature = "office")]
fn wordprocessing_package_mime(content_type: &str) -> Option<&'static str> {
    match content_type {
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml" => Some(DOCX_MIME_TYPE),
        "application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml" => {
            Some("application/vnd.openxmlformats-officedocument.wordprocessingml.template")
        }
        "application/vnd.ms-word.document.macroEnabled.main+xml" => {
            Some("application/vnd.ms-word.document.macroEnabled.12")
        }
        "application/vnd.ms-word.template.macroEnabledTemplate.main+xml" => {
            Some("application/vnd.ms-word.template.macroEnabled.12")
        }
        _ => None,
    }
}

#[cfg(feature = "office")]
fn presentation_package_mime(content_type: &str) -> Option<&'static str> {
    match content_type {
        "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml" => {
            Some(POWER_POINT_MIME_TYPE)
        }
        "application/vnd.openxmlformats-officedocument.presentationml.slideshow.main+xml" => {
            Some("application/vnd.openxmlformats-officedocument.presentationml.slideshow")
        }
        "application/vnd.openxmlformats-officedocument.presentationml.template.main+xml" => {
            Some("application/vnd.openxmlformats-officedocument.presentationml.template")
        }
        "application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml" => {
            Some("application/vnd.ms-powerpoint.presentation.macroEnabled.12")
        }
        "application/vnd.ms-powerpoint.template.macroEnabled.main+xml" => {
            Some("application/vnd.ms-powerpoint.template.macroEnabled.12")
        }
        _ => None,
    }
}

#[cfg(feature = "office")]
fn spreadsheet_package_mime(content_type: &str) -> Option<&'static str> {
    match content_type {
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml" => Some(EXCEL_MIME_TYPE),
        "application/vnd.openxmlformats-officedocument.spreadsheetml.template.main+xml" => {
            Some("application/vnd.openxmlformats-officedocument.spreadsheetml.template")
        }
        "application/vnd.ms-excel.sheet.macroEnabled.main+xml" => {
            Some("application/vnd.ms-excel.sheet.macroEnabled.12")
        }
        "application/vnd.ms-excel.template.macroEnabled.main+xml" => {
            Some("application/vnd.ms-excel.template.macroEnabled.12")
        }
        "application/vnd.ms-excel.addin.macroEnabled.main+xml" => {
            Some("application/vnd.ms-excel.addin.macroEnabled.12")
        }
        "application/vnd.ms-excel.sheet.binary.macroEnabled.main" => {
            Some("application/vnd.ms-excel.sheet.binary.macroEnabled.12")
        }
        _ => None,
    }
}

/// Read the `mimetype` entry a ZIP-based document package declares.
#[cfg(any(feature = "office", feature = "hwpx", feature = "iwork", feature = "archives"))]
fn detect_zip_mimetype_entry<R: Read + Seek>(archive: &mut zip::ZipArchive<R>) -> Option<&'static str> {
    /// The value an HWPX package stores in its `mimetype` entry.
    #[cfg(feature = "hwpx")]
    const HWPX_PACKAGE_MIMETYPE: &[u8] = b"application/hwp+zip";
    const MAX_MIMETYPE_LENGTH: u64 = OTT_MIME_TYPE.len() as u64;

    let mut mimetype_index = None;
    for index in 0..archive.len() {
        if archive.by_index(index).ok()?.name().ok()?.as_ref() == "mimetype" && mimetype_index.replace(index).is_some()
        {
            return None;
        }
    }

    #[cfg(feature = "hwpx")]
    let has_hwpx_manifest = archive.index_for_name("Contents/content.hpf").is_some();

    let mimetype = archive.by_index(mimetype_index?).ok()?;
    if mimetype.size() > MAX_MIMETYPE_LENGTH {
        return None;
    }

    let mut value = Vec::with_capacity(mimetype.size() as usize);
    mimetype.take(MAX_MIMETYPE_LENGTH + 1).read_to_end(&mut value).ok()?;
    match value.as_slice() {
        value if value == ODT_MIME_TYPE.as_bytes() => Some(ODT_MIME_TYPE),
        value if value == ODP_MIME_TYPE.as_bytes() => Some(ODP_MIME_TYPE),
        value if value == ODS_MIME_TYPE.as_bytes() => Some(ODS_MIME_TYPE),
        value if value == ODG_MIME_TYPE.as_bytes() => Some(ODG_MIME_TYPE),
        value if value == OTT_MIME_TYPE.as_bytes() => Some(OTT_MIME_TYPE),
        // The HWPX reader needs the manifest, so a package without one keeps its
        // ZIP routing and its members stay readable. The entry is looked up in
        // the archive directory, because Hangul writes it near the end of the
        // file, past any header a caller may have truncated to.
        #[cfg(feature = "hwpx")]
        value if value == HWPX_PACKAGE_MIMETYPE && has_hwpx_manifest => Some(HWPX_MIME_TYPE),
        _ => None,
    }
}

#[cfg(any(feature = "office", feature = "hwpx", feature = "iwork", feature = "archives"))]
struct ZipCentralDirectory {
    offset: u64,
    size: usize,
    entries: u16,
}

#[cfg(any(feature = "office", feature = "hwpx", feature = "iwork", feature = "archives"))]
fn read_zip_central_directory<R: Read + Seek>(reader: &mut R, limits: &SecurityLimits) -> Option<ZipCentralDirectory> {
    const EOCD_SIGNATURE: &[u8; 4] = b"PK\x05\x06";
    const EOCD_MIN_LENGTH: u64 = 22;
    const MAX_ZIP_COMMENT_LENGTH: u64 = u16::MAX as u64;

    let archive_length = reader.seek(SeekFrom::End(0)).ok()?;
    if archive_length < EOCD_MIN_LENGTH || archive_length > limits.max_archive_size as u64 {
        return None;
    }

    let tail_length = archive_length.min(EOCD_MIN_LENGTH + MAX_ZIP_COMMENT_LENGTH);
    reader.seek(SeekFrom::End(-(tail_length as i64))).ok()?;
    let mut tail = vec![0; tail_length as usize];
    reader.read_exact(&mut tail).ok()?;

    let eocd_offset = tail
        .windows(EOCD_SIGNATURE.len())
        .rposition(|window| window == EOCD_SIGNATURE)?;
    let eocd = &tail[eocd_offset..];
    if eocd.len() < EOCD_MIN_LENGTH as usize {
        return None;
    }

    let disk_number = u16::from_le_bytes([eocd[4], eocd[5]]);
    let central_directory_disk = u16::from_le_bytes([eocd[6], eocd[7]]);
    let entries_on_disk = u16::from_le_bytes([eocd[8], eocd[9]]);
    let entries = u16::from_le_bytes([eocd[10], eocd[11]]);
    let size = u32::from_le_bytes([eocd[12], eocd[13], eocd[14], eocd[15]]) as usize;
    let offset = u32::from_le_bytes([eocd[16], eocd[17], eocd[18], eocd[19]]) as u64;
    let comment_length = u16::from_le_bytes([eocd[20], eocd[21]]) as usize;
    let is_valid = eocd.len() == EOCD_MIN_LENGTH as usize + comment_length
        && disk_number == 0
        && central_directory_disk == 0
        && entries_on_disk == entries
        && entries != u16::MAX
        && entries as usize <= limits.max_files_in_archive
        && size <= limits.max_content_size
        && offset.checked_add(size as u64).is_some_and(|end| end <= archive_length);
    is_valid.then_some(ZipCentralDirectory { offset, size, entries })
}

#[cfg(any(feature = "office", feature = "hwpx", feature = "iwork", feature = "archives"))]
fn read_central_directory_entry<R: Read + Seek>(reader: &mut R) -> Option<(Vec<u8>, usize)> {
    const HEADER_SIGNATURE: &[u8; 4] = b"PK\x01\x02";
    const HEADER_LENGTH: usize = 46;

    let mut header = [0; HEADER_LENGTH];
    reader.read_exact(&mut header).ok()?;
    (&header[..4] == HEADER_SIGNATURE).then_some(())?;

    let name_length = u16::from_le_bytes([header[28], header[29]]) as usize;
    let extra_length = u16::from_le_bytes([header[30], header[31]]) as usize;
    let comment_length = u16::from_le_bytes([header[32], header[33]]) as usize;
    let entry_length = HEADER_LENGTH
        .checked_add(name_length)?
        .checked_add(extra_length)?
        .checked_add(comment_length)?;

    let mut name = vec![0; name_length];
    reader.read_exact(&mut name).ok()?;
    reader
        .seek(SeekFrom::Current((extra_length + comment_length) as i64))
        .ok()?;
    Some((name, entry_length))
}

#[cfg(any(feature = "office", feature = "hwpx", feature = "iwork", feature = "archives"))]
fn central_directory_has_unique_mimetype<R: Read + Seek>(reader: &mut R, directory: &ZipCentralDirectory) -> bool {
    if reader.seek(SeekFrom::Start(directory.offset)).is_err() {
        return false;
    }

    let mut bytes_read = 0usize;
    let mut mimetype_entries = 0usize;
    for _ in 0..directory.entries {
        let Some((name, entry_length)) = read_central_directory_entry(reader) else {
            return false;
        };
        let Some(next_bytes_read) = bytes_read.checked_add(entry_length) else {
            return false;
        };
        if next_bytes_read > directory.size {
            return false;
        }
        if name == b"mimetype" {
            mimetype_entries += 1;
            if mimetype_entries > 1 {
                return false;
            }
        }
        bytes_read = next_bytes_read;
    }

    true
}

#[cfg(any(feature = "office", feature = "hwpx", feature = "iwork", feature = "archives"))]
fn zip_central_directory_within_limits<R: Read + Seek>(reader: &mut R, limits: &SecurityLimits) -> bool {
    read_zip_central_directory(reader, limits)
        .is_some_and(|directory| central_directory_has_unique_mimetype(reader, &directory))
}

/// Check if `haystack` contains `needle` as a subsequence.
#[inline]
fn contains_subsequence(haystack: &[u8], needle: &[u8]) -> bool {
    memchr::memmem::find(haystack, needle).is_some()
}

/// Get file extensions for a given MIME type.
///
/// Returns all known file extensions that map to the specified MIME type.
///
/// # Arguments
///
/// * `mime_type` - The MIME type to look up
///
/// # Returns
///
/// A vector of file extensions (without leading dot) for the MIME type.
///
/// # Example
///
/// ```
/// use xberg::core::mime::get_extensions_for_mime;
///
/// let extensions = get_extensions_for_mime("application/pdf").unwrap();
/// assert_eq!(extensions, vec!["pdf"]);
///
/// let doc_extensions = get_extensions_for_mime("application/vnd.openxmlformats-officedocument.wordprocessingml.document").unwrap();
/// assert!(doc_extensions.contains(&"docx".to_string()));
/// ```
pub fn get_extensions_for_mime(mime_type: &str) -> Result<Vec<String>> {
    let mut extensions = Vec::new();

    for entry in FORMATS {
        if entry.mime_type == mime_type || entry.aliases.contains(&mime_type) {
            extensions.extend(entry.extensions.iter().map(|extension| (*extension).to_string()));
        }
    }

    if !extensions.is_empty() {
        extensions.sort();
        extensions.dedup();
        return Ok(extensions);
    }

    let guessed = mime_guess::get_mime_extensions_str(mime_type);
    if let Some(exts) = guessed {
        return Ok(exts.iter().map(|s| s.to_string()).collect());
    }

    Err(XbergError::UnsupportedFormat(format!(
        "No known extensions for MIME type: {}",
        mime_type
    )))
}

/// List all supported document formats.
///
/// Returns every file extension Xberg recognizes together with its corresponding MIME type and
/// that type's aliases, derived from the central format registry. A type without a file
/// extension (such as source code, which is detected dynamically) has one entry with an empty
/// `extension`.
///
/// The static format registry lists every format the *codebase* knows how
/// to describe, regardless of which Cargo features were compiled in. Advertising
/// that registry directly would claim support for extractors that may not exist in
/// this build (see GH#1387). To keep the advertised catalogue honest, it
/// is intersected with the document extractor registry: a format is only
/// included if some registered extractor actually claims its MIME type in this
/// build. This can never drift from reality and automatically covers
/// third-party extractors registered at runtime.
///
/// The list is sorted by file extension, then MIME type.
///
/// # Returns
///
/// A vector of [`SupportedFormat`] entries sorted by extension, limited to
/// formats with a registered extractor in this build.
///
/// # Example
///
/// ```
/// use xberg::core::mime::list_supported_formats;
///
/// let formats = list_supported_formats();
/// assert!(!formats.is_empty());
/// ```
pub fn list_supported_formats() -> Vec<SupportedFormat> {
    if let Err(error) = crate::extractors::ensure_initialized() {
        tracing::warn!(%error, "failed to initialize document extractor registry before listing formats");
    }

    // The catalogue takes no configuration, so it describes the default plugin set.
    let registry = crate::plugins::set::default_plugin_set().extractors();
    let registry_guard = registry.read();

    let mut formats: Vec<SupportedFormat> = FORMATS
        .iter()
        .filter(|entry| registry_guard.get(entry.mime_type).is_ok())
        .flat_map(|entry| {
            let extensions: &[&str] = if entry.extensions.is_empty() {
                &[""]
            } else {
                entry.extensions
            };
            extensions.iter().map(|extension| SupportedFormat {
                extension: (*extension).to_string(),
                mime_type: entry.mime_type.to_string(),
                aliases: entry.aliases.iter().map(|alias| (*alias).to_string()).collect(),
            })
        })
        .collect();
    formats.sort_by(|a, b| (&a.extension, &a.mime_type).cmp(&(&b.extension, &b.mime_type)));
    formats
}

/// A DOCX whose first member is not one the magic-number matcher knows, so only package
/// inspection can tell it from a plain ZIP.
#[cfg(all(test, feature = "office"))]
pub(crate) fn docx_only_package_inspection_recognises() -> Vec<u8> {
    use std::io::Write;

    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, body) in [
        ("custom.txt", "first member"),
        (
            "word/document.xml",
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body/></w:document>"#,
        ),
    ] {
        writer.start_file(name, options).unwrap();
        writer.write_all(body.as_bytes()).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::{Cursor, Write};
    use tempfile::tempdir;
    use zip::write::SimpleFileOptions;

    #[cfg(all(
        any(feature = "office", feature = "excel"),
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    #[tokio::test]
    async fn an_encrypted_ooxml_package_is_encrypted_by_path_and_by_bytes() {
        let mut compound = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        for stream in ["/EncryptionInfo", "/EncryptedPackage"] {
            compound.create_stream(stream).unwrap().write_all(&[0; 16]).unwrap();
        }
        compound.flush().unwrap();
        let content = compound.into_inner().into_inner();
        let directory = tempdir().unwrap();
        let config = crate::ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };

        for (extension, mime_type) in [
            (
                "docx",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            ),
            (
                "xlsx",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ),
            (
                "pptx",
                "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            ),
        ] {
            let path = directory.path().join(format!("locked.{extension}"));
            std::fs::write(&path, &content).unwrap();
            let inputs = [
                crate::ExtractInput::from_uri(path.to_string_lossy().into_owned()),
                crate::ExtractInput::from_bytes(content.clone(), mime_type, None),
                crate::ExtractInput::from_bytes(
                    content.clone(),
                    "application/octet-stream",
                    Some(format!("locked.{extension}")),
                ),
            ];
            for input in inputs {
                let error = match crate::extract(input, &config).await {
                    Err(error) => error,
                    Ok(_) => panic!("{extension}: an encrypted package was read"),
                };

                assert_eq!(error.code(), 1019, "{extension}: {error}");
                assert!(
                    matches!(&error, XbergError::Encrypted { format, .. } if format == extension),
                    "{extension}: {error:?}"
                );
            }
        }

        let nameless = crate::ExtractInput::from_bytes(content, "application/octet-stream", None);
        let error = match crate::extract(nameless, &config).await {
            Err(error) => error,
            Ok(_) => panic!("an encrypted package without a name or type was read"),
        };
        assert_eq!(error.code(), 1019, "{error}");
    }

    fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, content) in entries {
            archive.start_file(*name, options).unwrap();
            archive.write_all(content).unwrap();
        }
        archive.finish().unwrap().into_inner()
    }

    #[cfg(all(feature = "xml", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    async fn assert_specialized_xml_routes_through_real_extractor(
        extension: &str,
        content: &str,
        expected_mime: &str,
        expected_text: &str,
    ) {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join(format!("routing.{extension}"));
        std::fs::write(&file_path, content).unwrap();

        let config = crate::core::config::ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };
        let result = crate::core::extractor::extract_file(&file_path, None, &config)
            .await
            .unwrap();

        assert_eq!(result.mime_type, expected_mime);
        assert!(
            result.content.contains(expected_text),
            "specialized extractor lost expected text: {}",
            result.content
        );
        assert!(
            !result.content.contains("<article") && !result.content.contains("<FictionBook"),
            "generic XML markup leaked into extracted content: {}",
            result.content
        );
    }

    #[cfg(all(feature = "office", feature = "xml", feature = "tokio-runtime"))]
    #[tokio::test]
    async fn should_route_fb2_extension_to_fictionbook_extractor() {
        let content = r#"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0">
  <description><title-info><book-title>Routing Test</book-title></title-info></description>
  <body><section><title><p>First Chapter</p></title><p>FictionBook semantic text.</p></section></body>
</FictionBook>"#;

        assert_specialized_xml_routes_through_real_extractor(
            "fb2",
            content,
            "application/x-fictionbook+xml",
            "FictionBook semantic text.",
        )
        .await;
    }

    #[cfg(feature = "hwpx")]
    #[test]
    fn should_detect_hwpx_without_a_content_hpf_from_its_mimetype_entry() {
        // Real Hangul packages carry `version.xml` and `Contents/section0.xml`
        // but no `Contents/content.hpf`, so only the `mimetype` entry names them.
        let mut buffer = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(std::io::Cursor::new(&mut buffer));
            let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            writer.start_file("mimetype", stored).unwrap();
            std::io::Write::write_all(&mut writer, b"application/hwp+zip").unwrap();
            writer
                .start_file("Contents/section0.xml", zip::write::SimpleFileOptions::default())
                .unwrap();
            std::io::Write::write_all(&mut writer, b"<hs:sec/>").unwrap();
            // Written last, as Hangul does, so a truncated header cannot see it.
            writer
                .start_file("Contents/content.hpf", zip::write::SimpleFileOptions::default())
                .unwrap();
            std::io::Write::write_all(&mut writer, b"<opf:package/>").unwrap();
            writer.finish().unwrap();
        }

        assert_eq!(
            detect_mime_type_from_bytes(&buffer).unwrap(),
            "application/haansofthwpx"
        );
    }

    #[test]
    fn should_detect_docbook_by_namespace_when_extension_is_plain_xml() {
        // Real DocBook ships as `.xml`, so only the namespace identifies it.
        let content = br#"<!DOCTYPE refentry [ <!ENTITY % mathent SYSTEM "math.ent"> %mathent; ]>
<refentry xmlns="http://docbook.org/ns/docbook" version="5.0" xml:id="exp">
  <refsect1><para>Text.</para></refsect1>
</refentry>"#;

        assert_eq!(detect_mime_type_from_bytes(content).unwrap(), "application/docbook+xml");
    }

    #[cfg(feature = "office")]
    #[test]
    fn should_detect_a_deck_whose_main_part_is_written_late_in_the_archive() {
        // A real 27-slide deck names `ppt/presentation.xml` 107 KB in, so a
        // detector that reads a fixed-size header sees a plain ZIP and the
        // presentation extracts as a list of archive members.
        let mut buffer = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(std::io::Cursor::new(&mut buffer));
            let options = zip::write::SimpleFileOptions::default();
            for index in 0..12 {
                writer
                    .start_file(format!("ppt/media/image{index}.bin"), options)
                    .unwrap();
                std::io::Write::write_all(&mut writer, &vec![index as u8; 8192]).unwrap();
            }
            writer.start_file("ppt/presentation.xml", options).unwrap();
            std::io::Write::write_all(&mut writer, b"<p:presentation/>").unwrap();
            writer.finish().unwrap();
        }
        // Name it `.zip` so the extension does not answer the question. That is
        // the path a real deck takes: the header search fails, and only the
        // archive directory can identify it.
        let path = std::env::temp_dir().join("xberg_late_part_test.zip");
        std::fs::write(&path, &buffer).unwrap();

        let detected = detect_or_validate(path.to_str(), None).unwrap();
        let _ = std::fs::remove_file(&path);

        assert_eq!(
            detected, "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            "the deck is identified by its parts, not by its name"
        );
    }

    #[cfg(feature = "hwpx")]
    #[test]
    fn should_keep_zip_routing_for_an_hwpx_package_without_its_manifest() {
        // `unhwp` needs `Contents/content.hpf`. Without it the HWPX extractor
        // fails outright, so the package stays on the ZIP route and its members
        // remain readable.
        let mut buffer = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(std::io::Cursor::new(&mut buffer));
            let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            writer.start_file("mimetype", stored).unwrap();
            std::io::Write::write_all(&mut writer, b"application/hwp+zip").unwrap();
            writer
                .start_file("Contents/section0.xml", zip::write::SimpleFileOptions::default())
                .unwrap();
            std::io::Write::write_all(&mut writer, b"<hs:sec/>").unwrap();
            writer.finish().unwrap();
        }

        assert_eq!(detect_mime_type_from_bytes(&buffer).unwrap(), "application/zip");
    }

    #[test]
    fn should_keep_generic_xml_for_a_stylesheet_that_only_names_docbook() {
        // A DocBook XSL customization layer binds the namespace on a foreign
        // root. It is not a DocBook document, and the DocBook extractor drops
        // every element it does not know.
        let content = br#"<?xml version="1.0"?>
<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:d="http://docbook.org/ns/docbook" version="1.0">
  <xsl:template match="d:para"><p><xsl:apply-templates/></p></xsl:template>
</xsl:stylesheet>"#;

        assert_eq!(detect_mime_type_from_bytes(content).unwrap(), "application/xml");
    }

    #[test]
    fn should_keep_generic_xml_for_a_catalog_that_has_a_doctype_and_names_the_docbook_dtd() {
        // The declaration ends at its own `>`. A `]` later in the body must not
        // stretch it over the public identifier that follows.
        let content = br#"<?xml version="1.0"?>
<!DOCTYPE catalog PUBLIC "-//OASIS//DTD Entity Resolution XML Catalog V1.0//EN" "catalog.dtd">
<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
  <public publicId="-//OASIS//DTD DocBook XML V4.5//EN" uri="docbookx.dtd"/>
  <note>index a[0] and b[1]</note>
</catalog>"#;

        assert_eq!(detect_mime_type_from_bytes(content).unwrap(), "application/xml");
    }

    #[test]
    fn should_detect_docbook_when_the_body_holds_a_bracket() {
        // A `]` in the body must not make the root element unreachable.
        let content = br#"<?xml version="1.0"?>
<!DOCTYPE book SYSTEM "docbook.dtd">
<book xmlns="http://docbook.org/ns/docbook" version="5.0">
  <chapter><para>The value a[0] is first.</para></chapter>
</book>"#;

        assert_eq!(detect_mime_type_from_bytes(content).unwrap(), "application/docbook+xml");
    }

    #[test]
    fn should_keep_generic_xml_for_a_catalog_that_lists_the_docbook_dtd() {
        let content = br#"<?xml version="1.0"?>
<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
  <public publicId="-//OASIS//DTD DocBook XML V4.5//EN" uri="docbookx.dtd"/>
</catalog>"#;

        assert_eq!(detect_mime_type_from_bytes(content).unwrap(), "application/xml");
    }

    #[test]
    fn should_detect_docbook_when_the_namespace_is_bound_to_a_prefix() {
        let content = br#"<?xml version="1.0"?>
<db:book xmlns:db="http://docbook.org/ns/docbook" version="5.0">
  <db:chapter><db:para>Text.</db:para></db:chapter>
</db:book>"#;

        assert_eq!(detect_mime_type_from_bytes(content).unwrap(), "application/docbook+xml");
    }

    #[test]
    fn should_detect_docbook_by_dtd_public_identifier() {
        let content = br#"<?xml version="1.0"?>
<!DOCTYPE article PUBLIC "-//OASIS//DTD DocBook XML V4.4//EN" "http://www.oasis-open.org/docbook/xml/4.4/docbookx.dtd">
<article><para>Text.</para></article>"#;

        assert_eq!(detect_mime_type_from_bytes(content).unwrap(), "application/docbook+xml");
    }

    #[test]
    fn should_detect_jats_by_dtd_public_identifier() {
        let content = br#"<?xml version="1.0"?>
<!DOCTYPE article PUBLIC "-//NLM//DTD JATS (Z39.96) Journal Archiving DTD v1.0 20120330//EN" "JATS-archivearticle1.dtd">
<article><body><p>Text.</p></body></article>"#;

        assert_eq!(detect_mime_type_from_bytes(content).unwrap(), "application/x-jats+xml");
    }

    #[test]
    fn should_keep_generic_xml_without_a_vocabulary_declaration() {
        let content = br#"<?xml version="1.0"?><catalog><item>Text.</item></catalog>"#;

        // `infer` returns the alias `text/xml` for a declaration.
        assert_eq!(detect_mime_type_from_bytes(content).unwrap(), "application/xml");
    }

    #[cfg(all(feature = "office", feature = "xml", feature = "tokio-runtime"))]
    #[tokio::test]
    async fn should_route_docbook_extensions_to_docbook_extractor() {
        let content = r#"<?xml version="1.0" encoding="utf-8"?>
<article xmlns="http://docbook.org/ns/docbook" version="5.0">
  <title>Routing Test</title><para>DocBook semantic text.</para>
</article>"#;

        for extension in ["docbook", "dbk"] {
            assert_specialized_xml_routes_through_real_extractor(
                extension,
                content,
                "application/docbook+xml",
                "DocBook semantic text.",
            )
            .await;
        }
    }

    #[cfg(all(feature = "xml", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn should_route_nxml_extension_to_jats_extractor() {
        let content = r#"<?xml version="1.0" encoding="utf-8"?>
<article>
<front><article-meta><title-group><article-title>Routing Test</article-title></title-group></article-meta></front>
<body><sec><title>Results</title><p>NXML semantic text.</p></sec></body></article>"#;

        assert_specialized_xml_routes_through_real_extractor(
            "nxml",
            content,
            "application/x-jats+xml",
            "NXML semantic text.",
        )
        .await;
    }

    #[cfg(all(feature = "xml", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn should_route_gpx_through_the_gpx_extractor() {
        let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<gpx version="1.1" creator="test" xmlns="http://www.topografix.com/GPX/1/1">
  <wpt lat="52.52" lon="13.405"><name>Berlin</name></wpt>
</gpx>"#;
        let directory = tempdir().unwrap();
        let path = directory.path().join("route.gpx");
        std::fs::write(&path, content).unwrap();
        let config = crate::core::config::ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };

        let result = crate::core::extractor::extract_file(&path, None, &config)
            .await
            .unwrap();

        assert_eq!(result.mime_type, GPX_MIME_TYPE);
        assert!(result.content.contains("Berlin"), "{}", result.content);
        assert!(result.content.contains("52.520000"), "{}", result.content);
    }

    #[cfg(all(
        feature = "xml",
        feature = "archives",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    #[tokio::test]
    async fn should_route_kmz_through_the_kmz_extractor() {
        let kml = r#"<kml xmlns="http://www.opengis.net/kml/2.2"><Placemark><name>Berlin</name></Placemark></kml>"#;
        let directory = tempdir().unwrap();
        let path = directory.path().join("places.kmz");
        std::fs::write(&path, build_zip(&[("doc.kml", kml.as_bytes())])).unwrap();
        let config = crate::core::config::ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };

        let result = crate::core::extractor::extract_file(&path, None, &config)
            .await
            .unwrap();

        assert_eq!(result.mime_type, KMZ_MIME_TYPE);
        assert!(result.content.contains("Berlin"), "{}", result.content);
    }

    #[test]
    #[cfg(all(feature = "xml", feature = "archives"))]
    fn should_detect_kmz_from_its_doc_kml_entry_only() {
        let kmz = build_zip(&[("doc.kml", b"<kml/>")]);
        assert_eq!(detect_mime_type_from_bytes(&kmz).unwrap(), KMZ_MIME_TYPE);

        let plain = build_zip(&[("notes/doc.kml", b"<kml/>")]);
        assert_eq!(detect_mime_type_from_bytes(&plain).unwrap(), ZIP_MIME_TYPE);
    }

    #[test]
    #[cfg(all(feature = "xml", feature = "archives"))]
    fn should_detect_kmz_whose_main_document_is_not_named_doc_kml() {
        let kmz = build_zip(&[("Tour.KML", b"<kml/>"), ("images/a.png", b"png")]);
        assert_eq!(detect_mime_type_from_bytes(&kmz).unwrap(), KMZ_MIME_TYPE);
    }

    #[test]
    #[cfg(all(feature = "xml", feature = "archives"))]
    fn should_keep_a_zip_with_a_root_kml_and_other_root_files_as_a_zip() {
        let archive = build_zip(&[
            ("route.kml", b"<kml/>"),
            ("notes.txt", b"Meeting notes"),
            ("data.csv", b"id,item\n1,ladder\n"),
        ]);
        assert_eq!(detect_mime_type_from_bytes(&archive).unwrap(), ZIP_MIME_TYPE);
    }

    #[test]
    #[cfg(all(feature = "xml", feature = "archives"))]
    fn should_detect_kmz_with_a_root_kml_and_nested_resources_only() {
        let kmz = build_zip(&[("doc.kml", b"<kml/>"), ("files/icon.png", b"png")]);
        assert_eq!(detect_mime_type_from_bytes(&kmz).unwrap(), KMZ_MIME_TYPE);
    }

    #[test]
    #[cfg(all(feature = "xml", feature = "archives"))]
    fn should_keep_the_office_type_of_a_package_with_a_stray_doc_kml() {
        let docx = build_zip(&[("word/document.xml", b"<w:document/>"), ("doc.kml", b"<kml/>")]);
        assert_eq!(detect_mime_type_from_bytes(&docx).unwrap(), DOCX_MIME_TYPE);
    }

    #[test]
    fn should_detect_gpx_from_the_root_namespace() {
        let gpx11 = br#"<?xml version="1.0"?><gpx version="1.1" xmlns="http://www.topografix.com/GPX/1/1"><wpt lat="1" lon="2"/></gpx>"#;
        assert_eq!(detect_mime_type_from_bytes(gpx11).unwrap(), GPX_MIME_TYPE);
        let gpx10 = br#"<?xml version="1.0"?><gpx version="1.0" xmlns="http://www.topografix.com/GPX/1/0"/>"#;
        assert_eq!(detect_mime_type_from_bytes(gpx10).unwrap(), GPX_MIME_TYPE);
        let decoy = br#"<?xml version="1.0"?><gpx xmlns="http://example.com/other"/>"#;
        assert_ne!(detect_mime_type_from_bytes(decoy).unwrap(), GPX_MIME_TYPE);
    }

    #[test]
    fn should_detect_gml_from_the_root_namespace() {
        for gml in [
            r#"<?xml version="1.0"?><gml:FeatureCollection xmlns:gml="http://www.opengis.net/gml"/>"#,
            r#"<gml:FeatureCollection xmlns:gml="http://www.opengis.net/gml/3.2" gml:id="a"/>"#,
            r#"<?xml version="1.0"?><Point xmlns="http://www.opengis.net/gml"/>"#,
            r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs" xmlns:gml="http://www.opengis.net/gml"/>"#,
        ] {
            assert_eq!(
                detect_mime_type_from_bytes(gml.as_bytes()).unwrap(),
                GML_MIME_TYPE,
                "{gml}"
            );
        }
    }

    #[test]
    fn should_not_route_other_xml_to_gml() {
        for xml in [
            r#"<?xml version="1.0"?><gpx version="1.1" xmlns="http://www.topografix.com/GPX/1/1"/>"#,
            r#"<?xml version="1.0"?><kml xmlns="http://www.opengis.net/kml/2.2"><Placemark/></kml>"#,
            r#"<?xml version="1.0"?><xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:gml="http://www.opengis.net/gml"/>"#,
            r#"<?xml version="1.0"?><root xmlns="http://example.com/other"><gml:Point xmlns:gml="http://www.opengis.net/gml"/></root>"#,
            r#"<?xml version="1.0"?><gml:Point xmlns:gml="http://example.com/not-gml"/>"#,
        ] {
            assert_ne!(
                detect_mime_type_from_bytes(xml.as_bytes()).unwrap(),
                GML_MIME_TYPE,
                "{xml}"
            );
        }
    }

    #[test]
    fn should_map_the_gml_extension() {
        assert_eq!(EXT_TO_MIME.get("gml"), Some(&GML_MIME_TYPE));
        assert!(SUPPORTED_MIME_TYPES.contains(GML_MIME_TYPE));
    }

    #[cfg(all(feature = "xml", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn should_route_gml_through_the_gml_extractor() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("roads.gml");
        std::fs::write(
            &path,
            r#"<gml:FeatureCollection xmlns:gml="http://www.opengis.net/gml" xmlns:a="urn:a"><gml:featureMember><a:Road><a:label>Elm Street</a:label></a:Road></gml:featureMember></gml:FeatureCollection>"#,
        )
        .unwrap();
        let config = crate::core::config::ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };

        let result = crate::core::extractor::extract_file(&path, None, &config)
            .await
            .unwrap();

        assert_eq!(result.mime_type, GML_MIME_TYPE);
        assert!(result.content.contains("Elm Street"), "{}", result.content);
    }

    const IFC_SAMPLE: &str = "ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION(('ViewDefinition'),'2;1');\nFILE_NAME('a.ifc','2026-01-01T00:00:00',('Ada'),('Org'),'pp','sys','auth');\nFILE_SCHEMA(('IFC4'));\nENDSEC;\nDATA;\nENDSEC;\nEND-ISO-10303-21;\n";
    const STEP_SAMPLE: &str = "ISO-10303-21;\nHEADER;\nFILE_SCHEMA(('AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }'));\nENDSEC;\nDATA;\nENDSEC;\nEND-ISO-10303-21;\n";

    #[test]
    fn should_detect_ifc_and_step_by_their_part_21_header() {
        assert_eq!(
            detect_mime_type_from_bytes(IFC_SAMPLE.as_bytes()).unwrap(),
            IFC_MIME_TYPE
        );
        assert_eq!(
            detect_mime_type_from_bytes(STEP_SAMPLE.as_bytes()).unwrap(),
            STEP_MIME_TYPE
        );
        let ifc2x3 = "/* exported */\n  ISO-10303-21;\nHEADER;\nFILE_SCHEMA(('ifc2x3'));\nENDSEC;\n";
        assert_eq!(detect_mime_type_from_bytes(ifc2x3.as_bytes()).unwrap(), IFC_MIME_TYPE);
        let mut with_bom = vec![0xEF, 0xBB, 0xBF];
        with_bom.extend_from_slice(IFC_SAMPLE.as_bytes());
        assert_eq!(detect_mime_type_from_bytes(&with_bom).unwrap(), IFC_MIME_TYPE);
        assert_eq!(
            detect_mime_type_from_bytes(b"ISO-10303-21;\nHEADER;\n").unwrap(),
            STEP_MIME_TYPE
        );
    }

    #[test]
    fn should_find_the_ifc_schema_past_a_long_header() {
        let padding = "/* ".to_string() + &"x".repeat(8000) + " */\n";
        let ifc = format!(
            "ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION(('{padding}'),'2;1');\nFILE_SCHEMA(('IFC4'));\nENDSEC;\n"
        );
        assert!(ifc.find("FILE_SCHEMA").unwrap() > 4096);
        assert_eq!(sniff_step_family(ifc.as_bytes()), Some(IFC_MIME_TYPE));
        let data_schema = "ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\n#1=X('FILE_SCHEMA(('IFC4'))');\n";
        assert_eq!(sniff_step_family(data_schema.as_bytes()), Some(STEP_MIME_TYPE));
    }

    #[test]
    fn should_not_detect_step_without_the_magic_start() {
        for text in [
            "HEADER;\nFILE_SCHEMA(('IFC4'));\n",
            "see ISO-10303-21; in the text",
            "/* unterminated ISO-10303-21;",
            "ISO-10303-2;",
        ] {
            assert_eq!(sniff_step_family(text.as_bytes()), None, "{text:?}");
        }
    }

    #[test]
    fn should_map_the_ifc_and_step_extensions() {
        assert_eq!(EXT_TO_MIME.get("ifc"), Some(&IFC_MIME_TYPE));
        assert_eq!(EXT_TO_MIME.get("stp"), Some(&STEP_MIME_TYPE));
        assert_eq!(EXT_TO_MIME.get("step"), Some(&STEP_MIME_TYPE));
        assert!(SUPPORTED_MIME_TYPES.contains(IFC_MIME_TYPE));
        assert!(SUPPORTED_MIME_TYPES.contains(STEP_MIME_TYPE));
    }

    #[cfg(all(feature = "office", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn should_route_ifc_and_step_through_the_ifc_extractor() {
        let directory = tempdir().unwrap();
        let config = crate::core::config::ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };
        for (name, content, expected) in [
            ("model.ifc", IFC_SAMPLE, IFC_MIME_TYPE),
            ("part.stp", STEP_SAMPLE, STEP_MIME_TYPE),
            ("part.step", STEP_SAMPLE, STEP_MIME_TYPE),
        ] {
            let path = directory.path().join(name);
            std::fs::write(&path, content).unwrap();
            let result = crate::core::extractor::extract_file(&path, None, &config)
                .await
                .unwrap();
            assert_eq!(result.mime_type, expected, "{name}");
        }
    }

    #[cfg(all(feature = "office", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    fn empty_dbf() -> Vec<u8> {
        let mut dbf = vec![0u8; 33];
        dbf[0] = 0x03;
        dbf[8..10].copy_from_slice(&33u16.to_le_bytes());
        dbf[10..12].copy_from_slice(&1u16.to_le_bytes());
        dbf[32] = 0x0D;
        dbf
    }

    fn minimal_shp_header() -> Vec<u8> {
        let mut header = vec![0_u8; 100];
        header[..4].copy_from_slice(&[0x00, 0x00, 0x27, 0x0A]);
        header[24..28].copy_from_slice(&50_u32.to_be_bytes());
        header[28..32].copy_from_slice(&1000_u32.to_le_bytes());
        header[32..36].copy_from_slice(&1_i32.to_le_bytes());
        header
    }

    #[test]
    fn should_detect_shp_from_its_file_code_and_version() {
        assert_eq!(
            detect_mime_type_from_bytes(&minimal_shp_header()).unwrap(),
            SHP_MIME_TYPE
        );

        let mut wrong_version = minimal_shp_header();
        wrong_version[28] = 0;
        assert_ne!(
            detect_mime_type_from_bytes(&wrong_version).ok().as_deref(),
            Some(SHP_MIME_TYPE)
        );

        let truncated = &minimal_shp_header()[..60];
        assert_ne!(
            detect_mime_type_from_bytes(truncated).ok().as_deref(),
            Some(SHP_MIME_TYPE)
        );
    }

    #[test]
    fn should_not_type_a_shx_index_as_a_shp() {
        let mut shx = minimal_shp_header();
        shx.extend_from_slice(&50_u32.to_be_bytes());
        shx.extend_from_slice(&10_u32.to_be_bytes());
        assert_ne!(detect_mime_type_from_bytes(&shx).ok().as_deref(), Some(SHP_MIME_TYPE));
    }

    #[test]
    #[cfg(feature = "office")]
    fn should_detect_a_shapefile_bundle_from_a_root_shp_and_matching_dbf() {
        let bundle = build_zip(&[("Roads.SHP", b"shp"), ("roads.dbf", b"dbf"), ("roads.shx", b"shx")]);
        assert_eq!(detect_mime_type_from_bytes(&bundle).unwrap(), SHAPEFILE_ZIP_MIME_TYPE);

        let no_dbf = build_zip(&[("roads.shp", b"shp")]);
        assert_eq!(detect_mime_type_from_bytes(&no_dbf).unwrap(), ZIP_MIME_TYPE);
        let other_stem = build_zip(&[("roads.shp", b"shp"), ("rivers.dbf", b"dbf")]);
        assert_eq!(detect_mime_type_from_bytes(&other_stem).unwrap(), ZIP_MIME_TYPE);
        let nested = build_zip(&[("data/roads.shp", b"shp"), ("data/roads.dbf", b"dbf")]);
        assert_eq!(detect_mime_type_from_bytes(&nested).unwrap(), ZIP_MIME_TYPE);
    }

    #[test]
    fn should_map_shp_and_shz_extensions() {
        assert_eq!(EXT_TO_MIME.get("shp"), Some(&SHP_MIME_TYPE));
        assert_eq!(EXT_TO_MIME.get("shz"), Some(&SHAPEFILE_ZIP_MIME_TYPE));
        assert!(SUPPORTED_MIME_TYPES.contains(SHP_MIME_TYPE));
        assert!(SUPPORTED_MIME_TYPES.contains(SHAPEFILE_ZIP_MIME_TYPE));
    }

    #[cfg(all(feature = "office", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn should_route_shp_and_zipped_shapefiles_through_the_shapefile_extractors() {
        let config = crate::core::config::ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };
        let directory = tempdir().unwrap();

        let shp_path = directory.path().join("points.shp");
        std::fs::write(&shp_path, minimal_shp_header()).unwrap();
        let result = crate::core::extractor::extract_file(&shp_path, None, &config)
            .await
            .unwrap();
        assert_eq!(result.mime_type, SHP_MIME_TYPE);
        assert!(result.content.contains("Point"), "{}", result.content);

        let shz_path = directory.path().join("points.shz");
        std::fs::write(
            &shz_path,
            build_zip(&[("points.shp", &minimal_shp_header()), ("points.dbf", &empty_dbf())]),
        )
        .unwrap();
        let result = crate::core::extractor::extract_file(&shz_path, None, &config)
            .await
            .unwrap();
        assert_eq!(result.mime_type, SHAPEFILE_ZIP_MIME_TYPE);
        assert!(result.content.contains("Point"), "{}", result.content);
    }

    #[test]
    fn should_detect_ascii_dxf_by_its_section_start_in_every_line_ending() {
        for text in [
            "0\nSECTION\n2\nHEADER\n",
            "0\r\nSECTION\r\n2\r\nHEADER\r\n",
            "0\rSECTION\r2\rHEADER\r",
            "  0\n  SECTION\n",
            "999\nwritten by a test\n0\nSECTION\n",
        ] {
            assert_eq!(
                detect_mime_type_from_bytes(text.as_bytes()).unwrap(),
                DXF_MIME_TYPE,
                "{text:?}"
            );
        }
        let mut with_bom = vec![0xEF, 0xBB, 0xBF];
        with_bom.extend_from_slice(b"0\nSECTION\n");
        assert_eq!(detect_mime_type_from_bytes(&with_bom).unwrap(), DXF_MIME_TYPE);

        for text in ["0\nHELLO\n", "SECTION\n0\n", "0\n", "2\nSECTION\n", "hello world\n"] {
            assert_ne!(
                detect_mime_type_from_bytes(text.as_bytes()).ok().as_deref(),
                Some(DXF_MIME_TYPE),
                "{text:?}"
            );
        }
    }

    #[test]
    fn should_detect_binary_dxf_by_its_sentinel() {
        let mut binary = BINARY_DXF_SENTINEL.to_vec();
        binary.extend_from_slice(&[0, 0, b'S', b'E', b'C', b'T', b'I', b'O', b'N', 0]);
        assert_eq!(detect_mime_type_from_bytes(&binary).unwrap(), DXF_MIME_TYPE);
        assert_ne!(
            detect_mime_type_from_bytes(b"AutoCAD Binary DXF").ok().as_deref(),
            Some(DXF_MIME_TYPE)
        );
    }

    fn iges_record(payload: &str, section: char, sequence: u32) -> String {
        format!("{payload:<72}{section}{sequence:>7}")
    }

    fn iges_sample() -> Vec<String> {
        vec![
            iges_record("a drawing", 'S', 1),
            iges_record("1H,,1H;,4HPART;", 'G', 1),
            iges_record("S0000001G0000001D0000000P0000000", 'T', 1),
        ]
    }

    #[test]
    fn should_detect_iges_by_its_section_column_in_every_line_ending() {
        let records = iges_sample();
        for newline in ["\n", "\r\n", "\r", ""] {
            let text = records.join(newline);
            assert_eq!(
                detect_mime_type_from_bytes(text.as_bytes()).unwrap(),
                IGES_MIME_TYPE,
                "{newline:?}"
            );
        }
    }

    #[test]
    fn should_not_detect_iges_without_both_ends() {
        let records = iges_sample();
        let no_terminate = records[..2].join("\n");
        let no_start = records[1..].join("\n");
        let wrong_sequence = format!("{}\n{}", iges_record("a drawing", 'S', 7), records[2]);
        let short_line = format!("S\n{}", records[2]);
        for text in [
            no_terminate,
            no_start,
            wrong_sequence,
            short_line,
            "hello world\n".to_string(),
        ] {
            assert_ne!(
                detect_mime_type_from_bytes(text.as_bytes()).ok().as_deref(),
                Some(IGES_MIME_TYPE),
                "{text:?}"
            );
        }
    }

    /// An IGES file of `pairs` directory pairs and as many parameter records, large enough to
    /// pass the sniff window, with the given free-text first start record.
    fn iges_large(first: &str, pairs: u32) -> Vec<String> {
        let mut records = vec![iges_record(first, 'S', 1), iges_record("1H,,1H;,4HPART;", 'G', 1)];
        records.extend((1..=pairs * 2).map(|sequence| iges_record("     110       1", 'D', sequence)));
        records.extend((1..=pairs).map(|sequence| iges_record("110,0.0,0.0,0.0,1.0,1.0,0.0;", 'P', sequence)));
        records.push(iges_record(
            &format!("S0000001G0000001D{:07}P{:07}", pairs * 2, pairs),
            'T',
            1,
        ));
        records
    }

    #[test]
    fn should_detect_iges_whose_first_record_starts_with_another_magic() {
        let records = {
            let mut records = iges_sample();
            records[0] = iges_record("BM part", 'S', 1);
            records
        };
        let content = records.join("\n");
        assert_eq!(
            infer::get(content.as_bytes()).map(|kind| kind.mime_type()),
            Some("image/bmp")
        );
        assert_eq!(detect_mime_type_from_bytes(content.as_bytes()).unwrap(), IGES_MIME_TYPE);

        let directory = tempdir().unwrap();
        let path = directory.path().join("part.bin");
        std::fs::write(&path, &content).unwrap();
        let mut file = File::open(&path).unwrap();
        assert_eq!(
            detect_or_validate_file(
                &path,
                &mut file,
                None,
                crate::core::config::MimeDetectionPolicy::ContentOnly,
                &SecurityLimits::default(),
            )
            .unwrap(),
            IGES_MIME_TYPE
        );
    }

    #[test]
    fn should_detect_a_large_iges_file_from_its_truncated_head_without_an_extension() {
        for newline in ["\n", "\r\n", ""] {
            let content = iges_large("BM part", 40).join(newline);
            assert!(content.len() > MIME_SNIFF_LENGTH * 2, "{newline:?}");
            let directory = tempdir().unwrap();
            let path = directory.path().join("model");
            std::fs::write(&path, &content).unwrap();

            let mut file = File::open(&path).unwrap();
            assert_eq!(
                detect_mime_type_from_file_content(
                    &mut file,
                    PackageInspection::FullArchive,
                    &SecurityLimits::default()
                )
                .as_deref(),
                Some(IGES_MIME_TYPE),
                "{newline:?}"
            );
            let mut file = File::open(&path).unwrap();
            assert_eq!(
                detect_or_validate_file(
                    &path,
                    &mut file,
                    None,
                    crate::core::config::MimeDetectionPolicy::ContentOnly,
                    &SecurityLimits::default(),
                )
                .unwrap(),
                IGES_MIME_TYPE,
                "{newline:?}"
            );
            assert_eq!(detect_mime_type_from_bytes(content.as_bytes()).unwrap(), IGES_MIME_TYPE);
        }
    }

    #[test]
    fn should_not_take_prose_with_an_s_in_column_73_for_an_iges_head() {
        let prose = |index: u32| {
            format!(
                "{:<72}",
                format!("Line {index} of ordinary prose that fills the record")
            )
        };
        let all_start: Vec<String> = (1..=60).map(|index| format!("{}S{index:>7}", prose(index))).collect();
        let only_first: Vec<String> = (1..=60)
            .map(|index| {
                if index == 1 {
                    format!("{}S{index:>7}", prose(index))
                } else {
                    prose(index)
                }
            })
            .collect();
        let mut gap = iges_large("a drawing", 40);
        gap[3] = iges_record("     110       1", 'D', 9);
        let mut out_of_order = iges_large("a drawing", 40);
        out_of_order.swap(1, 2);
        let mut no_global = iges_large("a drawing", 40);
        no_global.remove(1);
        for (name, records) in [
            ("all start", all_start),
            ("only first", only_first),
            ("sequence gap", gap),
            ("out of order", out_of_order),
            ("no global", no_global),
        ] {
            let content = records.join("\n");
            assert!(content.len() > MIME_SNIFF_LENGTH, "{name}");
            assert!(!looks_like_iges_head(content.as_bytes()), "{name}");
            let directory = tempdir().unwrap();
            let path = directory.path().join("notes");
            std::fs::write(&path, &content).unwrap();
            let mut file = File::open(&path).unwrap();
            assert_ne!(
                detect_mime_type_from_file_content(
                    &mut file,
                    PackageInspection::FullArchive,
                    &SecurityLimits::default()
                )
                .as_deref(),
                Some(IGES_MIME_TYPE),
                "{name}"
            );
        }
        assert!(!looks_like_iges_head(b""));
        assert!(!looks_like_iges_head(
            b"hello world\nhello world\nhello world\nhello world\n"
        ));
    }

    #[test]
    fn should_accept_an_iges_head_cut_inside_a_record() {
        let content = iges_large("a drawing", 40).join("\n");
        assert!(looks_like_iges_head(&content.as_bytes()[..MIME_SNIFF_LENGTH]));
        assert!(!looks_like_iges_head(&content.as_bytes()[..3 * 81]));
    }

    #[test]
    fn should_detect_iges_with_a_dos_end_of_file_byte_in_every_layout() {
        let records = iges_sample();
        for (newline, tail) in [
            ("\n", "\n\x1a"),
            ("\r\n", "\r\n\x1a"),
            ("", "\x1a"),
            ("", "\n"),
            ("\n", "\x1a"),
            ("\n", "\n\x1a\n"),
            ("\r\n", "\r\n\x1a\r\n"),
        ] {
            let text = format!("{}{tail}", records.join(newline));
            assert_eq!(
                detect_mime_type_from_bytes(text.as_bytes()).unwrap(),
                IGES_MIME_TYPE,
                "{newline:?} {tail:?}"
            );
        }
        assert_eq!(trim_iges_tail(b"abc \n\x1a \r\n"), b"abc");
        assert_eq!(trim_iges_tail(b"abc\x1a\x1a"), b"abc\x1a");
    }

    #[test]
    fn should_reject_iges_first_records_that_are_not_80_column_printable_text() {
        let valid = iges_sample();
        let mut overlong = iges_record("a drawing", 'S', 1).into_bytes();
        overlong.extend_from_slice(b"xxxx");
        let mut control = iges_record("a drawing", 'S', 1).into_bytes();
        control[10] = 0x01;
        let mut high = iges_record("a drawing", 'S', 1).into_bytes();
        high[20] = 0x80;
        let mut delete = iges_record("a drawing", 'S', 1).into_bytes();
        delete[30] = 0x7F;
        for (name, first) in [
            ("over 80 bytes", overlong),
            ("control byte", control),
            ("high byte", high),
            ("delete byte", delete),
            ("blank sequence", format!("{:<72}S       ", "a drawing").into_bytes()),
            ("sequence 2", iges_record("a drawing", 'S', 2).into_bytes()),
            ("signed sequence", format!("{:<72}S     +1", "a drawing").into_bytes()),
        ] {
            let raw = [first.as_slice(), b"\n", valid[1].as_bytes(), b"\n", valid[2].as_bytes()].concat();
            assert!(!looks_like_iges(&raw), "{name}");
            assert_ne!(
                detect_mime_type_from_bytes(&raw).ok().as_deref(),
                Some(IGES_MIME_TYPE),
                "{name}"
            );
        }
        let ok = [
            valid[0].as_bytes(),
            b"\n",
            valid[1].as_bytes(),
            b"\n",
            valid[2].as_bytes(),
        ]
        .concat();
        assert!(looks_like_iges(&ok));
    }

    #[test]
    fn should_detect_binary_dxf_only_with_the_whole_22_byte_sentinel() {
        for length in 18..BINARY_DXF_SENTINEL.len() {
            assert_ne!(
                detect_mime_type_from_bytes(&BINARY_DXF_SENTINEL[..length])
                    .ok()
                    .as_deref(),
                Some(DXF_MIME_TYPE),
                "{length}"
            );
        }
        assert_eq!(BINARY_DXF_SENTINEL.len(), 22);
        assert_eq!(detect_mime_type_from_bytes(BINARY_DXF_SENTINEL).unwrap(), DXF_MIME_TYPE);
    }

    #[test]
    fn should_map_the_iges_extensions() {
        assert_eq!(EXT_TO_MIME.get("igs"), Some(&IGES_MIME_TYPE));
        assert_eq!(EXT_TO_MIME.get("iges"), Some(&IGES_MIME_TYPE));
        assert!(SUPPORTED_MIME_TYPES.contains(IGES_MIME_TYPE));
    }

    #[test]
    fn should_map_the_dxf_extension() {
        assert_eq!(EXT_TO_MIME.get("dxf"), Some(&DXF_MIME_TYPE));
        assert!(SUPPORTED_MIME_TYPES.contains(DXF_MIME_TYPE));
    }

    #[cfg(all(feature = "office", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn should_route_dxf_through_the_dxf_extractor() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("plan.dxf");
        std::fs::write(
            &path,
            "0\nSECTION\n2\nENTITIES\n0\nTEXT\n8\n0\n1\nGround floor plan\n0\nENDSEC\n0\nEOF\n",
        )
        .unwrap();
        let config = crate::core::config::ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };

        let result = crate::core::extractor::extract_file(&path, None, &config)
            .await
            .unwrap();

        assert_eq!(result.mime_type, DXF_MIME_TYPE);
        assert!(result.content.contains("Ground floor plan"), "{}", result.content);
    }

    #[test]
    fn should_map_gpx_and_kmz_extensions() {
        assert_eq!(EXT_TO_MIME.get("gpx"), Some(&GPX_MIME_TYPE));
        assert_eq!(EXT_TO_MIME.get("kmz"), Some(&KMZ_MIME_TYPE));
        assert!(SUPPORTED_MIME_TYPES.contains(GPX_MIME_TYPE));
        assert!(SUPPORTED_MIME_TYPES.contains(KMZ_MIME_TYPE));
    }

    #[cfg(all(feature = "xml", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn should_route_kml_through_the_xml_extractor() {
        let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<kml xmlns="http://www.opengis.net/kml/2.2">
  <Placemark><name>Berlin</name></Placemark>
</kml>"#;
        let directory = tempdir().unwrap();
        let path = directory.path().join("placemark.kml");
        std::fs::write(&path, content).unwrap();
        let config = crate::core::config::ExtractionConfig {
            use_cache: false,
            output_format: crate::core::config::OutputFormat::Plain,
            ..Default::default()
        };

        let result = crate::core::extractor::extract_file(&path, None, &config)
            .await
            .unwrap();

        assert_eq!(result.mime_type, "application/vnd.google-earth.kml+xml");
        assert_eq!(result.content, "kml\n  Placemark\n    name\n    Berlin");
    }

    #[cfg(async_native)]
    #[tokio::test]
    async fn should_route_geojson_through_the_structured_extractor() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("point.geojson");
        std::fs::write(&path, br#"{"type":"Point","coordinates":[13.4,52.5]}"#).unwrap();
        let config = crate::core::config::ExtractionConfig {
            use_cache: false,
            geojson: Some(crate::core::config::GeoJsonExtractionConfig {
                include_full_coordinates: true,
            }),
            ..Default::default()
        };

        let result = crate::core::extractor::extract_file(&path, None, &config)
            .await
            .unwrap();

        assert_eq!(result.mime_type, "application/geo+json");
        assert_eq!(result.content, "type: Point\n\n# coordinates\n\n- 13.4\n- 52.5\n");
    }

    #[cfg(async_native)]
    #[tokio::test]
    async fn should_route_benchmark_text_extensions_to_plain_text_extractor() {
        let test_cases = [
            ("adoc", "text/asciidoc", "AsciiDoc short-extension routing text."),
            ("asciidoc", "text/asciidoc", "AsciiDoc routing text."),
            ("vtt", "text/vtt", "WebVTT routing text."),
        ];

        for (extension, expected_mime, expected_text) in test_cases {
            let dir = tempdir().unwrap();
            let file_path = dir.path().join(format!("routing.{extension}"));
            std::fs::write(&file_path, expected_text).unwrap();

            let config = crate::core::config::ExtractionConfig {
                use_cache: false,
                ..Default::default()
            };
            let result = crate::core::extractor::extract_file(&file_path, None, &config)
                .await
                .unwrap();

            assert_eq!(result.mime_type, expected_mime);
            assert!(result.content.contains(expected_text));
        }
    }

    #[test]
    fn should_resolve_registered_mime_alias_to_extensions() {
        assert_eq!(
            get_extensions_for_mime("text/x-asciidoc").unwrap(),
            vec!["adoc".to_string(), "asciidoc".to_string()]
        );
    }

    #[test]
    fn test_detect_mime_type_pdf() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.pdf");
        File::create(&file_path).unwrap();

        let mime = detect_mime_type(&file_path, true).unwrap();
        assert_eq!(mime, "application/pdf");
    }

    #[test]
    fn test_detect_mime_type_images() {
        let dir = tempdir().unwrap();

        let test_cases = vec![
            ("test.png", "image/png"),
            ("test.jpg", "image/jpeg"),
            ("test.jpeg", "image/jpeg"),
            ("test.gif", "image/gif"),
            ("test.bmp", "image/bmp"),
            ("test.webp", "image/webp"),
            ("test.tiff", "image/tiff"),
        ];

        for (filename, expected_mime) in test_cases {
            let file_path = dir.path().join(filename);
            File::create(&file_path).unwrap();
            let mime = detect_mime_type(&file_path, true).unwrap();
            assert_eq!(mime, expected_mime, "Failed for {}", filename);
        }
    }

    #[test]
    fn test_detect_mime_type_office() {
        let dir = tempdir().unwrap();

        let test_cases = vec![
            ("test.xlsx", EXCEL_MIME_TYPE),
            ("test.xls", "application/vnd.ms-excel"),
            ("test.wps", LEGACY_WORKS_MIME_TYPE),
            ("test.pptx", POWER_POINT_MIME_TYPE),
            (
                "test.ppsx",
                "application/vnd.openxmlformats-officedocument.presentationml.slideshow",
            ),
            (
                "test.pptm",
                "application/vnd.ms-powerpoint.presentation.macroEnabled.12",
            ),
            ("test.ppt", LEGACY_POWERPOINT_MIME_TYPE),
            ("test.docx", DOCX_MIME_TYPE),
            ("test.doc", LEGACY_WORD_MIME_TYPE),
        ];

        for (filename, expected_mime) in test_cases {
            let file_path = dir.path().join(filename);
            File::create(&file_path).unwrap();
            let mime = detect_mime_type(&file_path, true).unwrap();
            assert_eq!(mime, expected_mime, "Failed for {}", filename);
        }
    }

    #[test]
    fn test_detect_mime_type_data_formats() {
        let dir = tempdir().unwrap();

        let test_cases = vec![
            ("test.json", JSON_MIME_TYPE),
            ("test.yaml", "application/yaml"),
            ("test.toml", "application/toml"),
            ("test.xml", XML_MIME_TYPE),
            ("test.csv", "text/csv"),
        ];

        for (filename, expected_mime) in test_cases {
            let file_path = dir.path().join(filename);
            File::create(&file_path).unwrap();
            let mime = detect_mime_type(&file_path, true).unwrap();
            assert_eq!(mime, expected_mime, "Failed for {}", filename);
        }
    }

    #[test]
    fn test_detect_mime_type_text_formats() {
        let dir = tempdir().unwrap();

        let test_cases = vec![
            ("test.txt", PLAIN_TEXT_MIME_TYPE),
            ("test.md", "text/markdown"),
            ("test.qmd", "text/x-quarto"),
            ("test.Rmd", "text/x-r-markdown"),
            ("test.rmd", "text/x-r-markdown"),
            ("test.html", HTML_MIME_TYPE),
            ("test.htm", HTML_MIME_TYPE),
        ];

        for (filename, expected_mime) in test_cases {
            let file_path = dir.path().join(filename);
            File::create(&file_path).unwrap();
            let mime = detect_mime_type(&file_path, true).unwrap();
            assert_eq!(mime, expected_mime, "Failed for {}", filename);
        }
    }

    #[test]
    fn test_detect_mime_type_email() {
        let dir = tempdir().unwrap();

        let test_cases = vec![
            ("test.eml", "message/rfc822"),
            ("test.mbox", "application/mbox"),
            ("test.msg", "application/vnd.ms-outlook"),
            ("test.pst", PST_MIME_TYPE),
        ];

        for (filename, expected_mime) in test_cases {
            let file_path = dir.path().join(filename);
            File::create(&file_path).unwrap();
            let mime = detect_mime_type(&file_path, true).unwrap();
            assert_eq!(mime, expected_mime, "Failed for {}", filename);
        }
    }

    #[test]
    fn test_validate_mime_type_exact() {
        assert!(validate_mime_type("application/pdf").is_ok());
        assert!(validate_mime_type("text/plain").is_ok());
        assert!(validate_mime_type("text/html").is_ok());
    }

    #[test]
    fn test_validate_mime_type_images() {
        assert!(validate_mime_type("image/jpeg").is_ok());
        assert!(validate_mime_type("image/png").is_ok());
        assert!(validate_mime_type("image/gif").is_ok());
        assert!(validate_mime_type("image/webp").is_ok());
        assert!(validate_mime_type("image/custom-format").is_err());
    }

    #[test]
    fn should_validate_parameterized_mime_by_its_well_formed_essence() {
        assert_eq!(
            validate_mime_type("Application/JSON; Charset=UTF-8").unwrap(),
            "application/json"
        );
        assert_eq!(
            validate_mime_type(" application/geo+json; charset=utf-8 ").unwrap(),
            GEOJSON_MIME_TYPE
        );
    }

    #[test]
    fn should_reject_malformed_mime_syntax_before_registry_lookup() {
        for malformed in [
            "application//json",
            "application/json; charset",
            "application/json, text/plain",
            "application/json; charset=\"unterminated",
        ] {
            assert!(validate_mime_type(malformed).is_err(), "accepted {malformed:?}");
        }
    }

    #[test]
    fn test_validate_mime_type_unsupported() {
        assert!(validate_mime_type("application/unknown").is_err());
    }

    #[test]
    fn test_validate_mime_type_audio_video() {
        assert!(validate_mime_type("audio/mpeg").is_ok());
        assert!(validate_mime_type("audio/mp4").is_ok());
        assert!(validate_mime_type("audio/wav").is_ok());
        assert!(validate_mime_type("video/mp4").is_ok());
        for (mime_type, canonical) in [
            ("audio/ogg", "audio/ogg"),
            ("audio/opus", "audio/ogg"),
            ("application/ogg", "audio/ogg"),
            ("audio/webm", "audio/webm"),
            ("video/webm", "audio/webm"),
            ("video/mpeg", "video/mpeg"),
        ] {
            assert_eq!(validate_mime_type(mime_type).unwrap(), canonical, "{mime_type}");
        }
    }

    #[test]
    fn video_only_stream_extensions_are_unsupported() {
        for path in ["file.m1v", "file.M2V"] {
            assert!(
                matches!(detect_mime_type(path, false), Err(XbergError::UnsupportedFormat(_))),
                "{path} must be rejected"
            );
        }
    }

    fn ebml_file(doc_type: &str) -> Vec<u8> {
        let doc_type_len = u8::try_from(doc_type.len()).unwrap();
        let mut file = EBML_MAGIC.to_vec();
        file.push(0x80 | (7 + doc_type_len));
        // EBMLVersion 1, then DocType.
        file.extend_from_slice(&[0x42, 0x86, 0x81, 0x01, 0x42, 0x82, 0x80 | doc_type_len]);
        file.extend_from_slice(doc_type.as_bytes());
        file.extend_from_slice(&[0x18, 0x53, 0x80, 0x67, 0x80]);
        file
    }

    fn ogg_first_page(packet: &[u8]) -> Vec<u8> {
        let mut page = b"OggS\x00\x02".to_vec();
        page.extend_from_slice(&[0; 20]);
        page.push(1);
        page.push(u8::try_from(packet.len()).unwrap());
        page.extend_from_slice(packet);
        page
    }

    #[test]
    fn media_containers_are_detected_from_bytes() {
        assert_eq!(detect_mime_type_from_bytes(&ebml_file("webm")).unwrap(), "audio/webm");
        assert_eq!(
            detect_mime_type_from_bytes(&ebml_file("matroska")).unwrap(),
            "video/x-matroska"
        );
        assert_eq!(detect_mime_type("recording.mkv", false).unwrap(), "video/x-matroska");
        assert_eq!(
            detect_mime_type_from_bytes(&ogg_first_page(b"OpusHead")).unwrap(),
            "audio/ogg"
        );
        assert_eq!(
            detect_mime_type_from_bytes(&ogg_first_page(b"\x01vorbis")).unwrap(),
            "audio/ogg"
        );
        assert_eq!(
            detect_mime_type_from_bytes(&[0x00, 0x00, 0x01, 0xBA, 0x44, 0x00]).unwrap(),
            "video/mpeg"
        );
    }

    #[test]
    fn detects_quicktime_without_claiming_mp4() {
        let quicktime = b"\0\0\0\x14ftypqt  \0\0\0\0qt  ";
        let mp4 = b"\0\0\0\x14ftypisom\0\0\0\0isom";
        assert_eq!(detect_mime_type_from_bytes(quicktime).unwrap(), "video/quicktime");
        assert_eq!(detect_mime_type_from_bytes(mp4).unwrap(), "video/mp4");
        assert_eq!(detect_mime_type("recording.mov", false).unwrap(), "video/quicktime");

        for unbranded in [
            b"\0\0\0\x14moov\0\0\0\0\0\0\0\0\0\0\0\0",
            b"\0\0\0\x14mdat\0\0\0\0\0\0\0\0\0\0\0\0",
        ] {
            assert_ne!(
                detect_mime_type_from_bytes(unbranded).as_deref().ok(),
                Some("video/quicktime")
            );
        }
    }

    #[test]
    fn other_containers_are_not_claimed_as_audio() {
        let claimed = ["audio/ogg", "audio/opus", "audio/webm", "video/webm", "video/mpeg"];
        let theora_and_vorbis = [ogg_first_page(b"\x01vorbis"), ogg_first_page(b"\x80theora")].concat();
        let mut transport_stream = vec![0x47, 0x40, 0x00, 0x10];
        transport_stream.resize(188, 0xFF);
        let video_elementary_stream = [0x00, 0x00, 0x01, 0xB3, 0x20, 0x02, 0x00, 0xFF];

        for content in [
            ebml_file("matroska"),
            theora_and_vorbis,
            transport_stream,
            video_elementary_stream.to_vec(),
        ] {
            let detected = detect_mime_type_from_bytes(&content).ok();
            assert!(
                !detected.as_deref().is_some_and(|mime| claimed.contains(&mime)),
                "{content:02X?} detected as {detected:?}"
            );
        }
    }

    #[test]
    fn a_truncated_container_header_is_not_a_panic() {
        for content in [ebml_file("webm"), ogg_first_page(b"\x80theora")] {
            for end in 0..content.len() {
                let _ = sniff_media_container(&content[..end]);
            }
        }
    }

    #[test]
    fn audited_extensions_resolve_to_registered_canonical_mime_types() {
        let expected = [
            ("file.dj", "text/x-djot"),
            ("file.pps", LEGACY_POWERPOINT_MIME_TYPE),
            ("file.xltm", "application/vnd.ms-excel.template.macroEnabled.12"),
            ("file.xla", "application/vnd.ms-excel"),
            ("file.sqlite3", SQLITE_MIME_TYPE),
            ("file.gpkx", GEOPACKAGE_MIME_TYPE),
            ("file.xhtml", "application/xhtml+xml"),
            ("file.xht", "application/xhtml+xml"),
            ("file.heics", "image/heic-sequence"),
            ("file.heifs", "image/heif-sequence"),
            ("file.j2c", "image/j2c"),
            ("file.j2k", "image/j2c"),
            ("file.jpc", "image/j2c"),
            ("file.jpg2", "image/jp2"),
            ("file.hif", "image/heif"),
            ("file.ogg", "audio/ogg"),
            ("file.oga", "audio/ogg"),
            ("file.opus", "audio/ogg"),
            ("file.webm", "audio/webm"),
            ("file.mpeg", "video/mpeg"),
            ("file.mpg", "video/mpeg"),
            ("file.mpe", "video/mpeg"),
            ("file.mpg4", "video/mp4"),
            ("file.mp4v", "video/mp4"),
            ("file.m4v", "video/mp4"),
            ("file.typ", "text/vnd.typst"),
        ];

        for (path, mime_type) in expected {
            assert_eq!(detect_mime_type(path, false).unwrap(), mime_type, "failed for {path}");
        }
        let motion_jpeg_2000 = detect_mime_type("file.mj2", false).unwrap();
        assert!(validate_mime_type(&motion_jpeg_2000).is_err());
    }

    #[test]
    fn registered_mime_types_are_canonical_and_compatibility_names_are_aliases() {
        let expected = [
            "application/vnd.dbf",
            "application/yaml",
            "text/prs.fallenstein.rst",
            "text/org",
            "text/vnd.typst",
        ];
        for mime_type in expected {
            assert_eq!(validate_mime_type(mime_type).unwrap(), mime_type);
        }
        for (alias, canonical) in [
            ("application/vnd.geo+json", "application/geo+json"),
            ("application/hwp+zip", "application/haansofthwpx"),
        ] {
            assert_eq!(validate_mime_type(alias).unwrap(), canonical);
        }
        assert!(validate_mime_type("application/geopackage+vnd.sqlite3").is_err());
    }

    #[test]
    fn test_file_not_exists() {
        let result = detect_mime_type("/nonexistent/file.pdf", true);
        assert!(result.is_err());
    }

    #[test]
    fn test_file_no_extension() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("testfile");
        File::create(&file_path).unwrap();

        let _result = detect_mime_type(&file_path, true);
    }

    #[test]
    fn test_detect_or_validate_with_mime() {
        let result = detect_or_validate(None, Some("application/pdf"));
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "application/pdf");
    }

    #[test]
    fn test_detect_or_validate_with_path() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.pdf");
        File::create(&file_path).unwrap();

        let result = detect_or_validate(file_path.to_str(), None);
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "application/pdf");
    }

    #[test]
    fn should_detect_content_when_extension_is_unknown() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("document.unknown");
        std::fs::write(&file_path, b"%PDF-1.7\n").unwrap();

        assert_eq!(detect_or_validate(file_path.to_str(), None).unwrap(), PDF_MIME_TYPE);
    }

    #[test]
    fn should_detect_content_when_path_has_no_extension() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("document");
        std::fs::write(&file_path, b"%PDF-1.7\n").unwrap();

        assert_eq!(detect_or_validate(file_path.to_str(), None).unwrap(), PDF_MIME_TYPE);
    }

    #[test]
    fn should_preserve_unknown_extension_error_when_content_is_unrecognized() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("document.unknown");
        File::create(&file_path).unwrap();

        let error = detect_or_validate(file_path.to_str(), None).unwrap_err();
        assert!(matches!(
            error,
            XbergError::UnsupportedFormat(message) if message == "Unknown extension: .unknown"
        ));
    }

    #[test]
    fn should_preserve_path_error_when_extensionless_content_is_unrecognized() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("document");
        File::create(&file_path).unwrap();

        let error = detect_or_validate(file_path.to_str(), None).unwrap_err();
        assert!(matches!(
            error,
            XbergError::Validation { message, .. }
                if message == format!("Could not determine MIME type from file path: {}", file_path.display())
        ));
    }

    #[cfg(any(feature = "office", feature = "hwpx", feature = "iwork", feature = "archives"))]
    #[test]
    fn should_limit_unknown_zip_fallback_to_the_bounded_header() {
        const PADDING: &[u8] = &[b'x'; MIME_SNIFF_LENGTH + 1];
        let archive = build_zip(&[("padding.bin", PADDING), ("word/document.xml", b"<document/>")]);
        let directory = tempdir().unwrap();
        let file_path = directory.path().join("document.unknown");
        std::fs::write(&file_path, archive).unwrap();

        assert_eq!(detect_or_validate(file_path.to_str(), None).unwrap(), ZIP_MIME_TYPE);
    }

    /// Regression for #1223: a file whose content is a DOCX but whose extension
    /// says .pdf must route by content, matching the bytes entry point — the
    /// path detector previously trusted the extension and picked the PDF
    /// extractor.
    #[test]
    fn misnamed_file_routes_by_content_not_extension() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/office/merged_cells.docx");
        let Ok(docx_bytes) = std::fs::read(&fixture) else {
            eprintln!("skipping: fixture not present at {fixture:?}");
            return;
        };
        let dir = tempdir().unwrap();
        let misnamed = dir.path().join("report.pdf");
        std::fs::write(&misnamed, &docx_bytes).unwrap();

        let detected = detect_or_validate(misnamed.to_str(), None).unwrap();
        assert_eq!(
            detected, "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "DOCX content named .pdf must detect as DOCX, not PDF"
        );
    }

    #[test]
    fn specialized_json_extensions_are_not_overridden_by_generic_json_detection() {
        let dir = tempdir().unwrap();
        let cases = [
            ("document.json", br#"{"value":1}"#.as_slice(), JSON_MIME_TYPE),
            ("records.jsonl", br#"{"value":1}"#.as_slice(), "application/x-ndjson"),
            (
                "notebook.ipynb",
                br#"{"cells":[],"metadata":{},"nbformat":4,"nbformat_minor":5}"#.as_slice(),
                "application/x-ipynb+json",
            ),
        ];

        for (filename, content, expected_mime) in cases {
            let path = dir.path().join(filename);
            std::fs::write(&path, content).unwrap();
            assert_eq!(
                detect_or_validate(path.to_str(), None).unwrap(),
                expected_mime,
                "{filename} should retain its extension-specific JSON MIME type"
            );
        }
    }

    #[test]
    fn unsupported_specialized_xml_extension_does_not_override_supported_content() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("feed.atom");
        std::fs::write(&path, br#"<?xml version="1.0"?><feed/>"#).unwrap();

        assert_eq!(detect_or_validate(path.to_str(), None).unwrap(), "application/xml");
    }

    #[test]
    fn unsupported_specialized_json_extension_does_not_override_supported_content() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("model.gltf");
        std::fs::write(&path, br#"{"asset":{"version":"2.0"}}"#).unwrap();

        assert_eq!(detect_or_validate(path.to_str(), None).unwrap(), JSON_MIME_TYPE);
    }

    #[test]
    fn prefer_content_uses_plain_text_for_binary_filenames() {
        use crate::core::config::MimeDetectionPolicy;

        let dir = tempdir().unwrap();
        let limits = SecurityLimits::default();
        let table = b"Name\tSeats\nNorth\t40\nSouth\t25\nEast\t12\n";
        let prose = b"Notice\n\nThe meeting starts at nine in the north room.\n";
        for (name, content, expected) in [
            ("rooms.xls", table.as_slice(), PLAIN_TEXT_MIME_TYPE),
            ("notice.doc", prose.as_slice(), PLAIN_TEXT_MIME_TYPE),
            ("notice.docx", prose.as_slice(), PLAIN_TEXT_MIME_TYPE),
            ("notice.ppt", prose.as_slice(), PLAIN_TEXT_MIME_TYPE),
            ("notice.pptx", prose.as_slice(), PLAIN_TEXT_MIME_TYPE),
            ("rooms.xlsx", table.as_slice(), PLAIN_TEXT_MIME_TYPE),
            ("notice.odt", prose.as_slice(), PLAIN_TEXT_MIME_TYPE),
            ("notice.pdf", prose.as_slice(), PLAIN_TEXT_MIME_TYPE),
            ("notice.png", prose.as_slice(), PLAIN_TEXT_MIME_TYPE),
            ("notice.7z", prose.as_slice(), PLAIN_TEXT_MIME_TYPE),
            ("notice.dbf", prose.as_slice(), PLAIN_TEXT_MIME_TYPE),
            ("rooms.csv", table.as_slice(), "text/csv"),
            ("rooms.tsv", table.as_slice(), "text/tab-separated-values"),
            ("notice.md", prose.as_slice(), "text/markdown"),
            ("marked.md", b"<p>Inline markup</p>".as_slice(), "text/markdown"),
            (
                "page.pdf",
                b"<!doctype html><html><p>Notice</p></html>".as_slice(),
                HTML_MIME_TYPE,
            ),
            (
                "actual.rtf",
                br"{\rtf1\ansi Regional notice.}".as_slice(),
                "application/rtf",
            ),
            ("document.fodt", prose.as_slice(), FODT_MIME_TYPE),
            ("drawing.pbm", b"P1\n2 1\n0 1\n".as_slice(), "image/x-portable-bitmap"),
            #[cfg(feature = "image-encode")]
            ("notice.ppm", prose.as_slice(), PLAIN_TEXT_MIME_TYPE),
            #[cfg(feature = "image-encode")]
            (
                "notice.doc",
                b"P1 2 1\nRegional notice.\n".as_slice(),
                PLAIN_TEXT_MIME_TYPE,
            ),
            #[cfg(feature = "image-encode")]
            ("picture.doc", b"P4\n2 1\n\x40".as_slice(), "image/x-portable-bitmap"),
            ("actual.pdf", b"%PDF-1.7\n".as_slice(), PDF_MIME_TYPE),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, content).unwrap();
            let mut file = File::open(&path).unwrap();
            let by_path =
                detect_or_validate_file(&path, &mut file, None, MimeDetectionPolicy::PreferContent, &limits).unwrap();
            let by_bytes =
                detect_or_validate_bytes(content, Some(name), None, MimeDetectionPolicy::PreferContent, &limits)
                    .unwrap();
            assert_eq!(by_path, expected, "path with filename {name}");
            assert_eq!(by_bytes, expected, "bytes with filename {name}");
        }
    }

    #[test]
    fn prefer_content_keeps_a_pdf_with_a_late_header_and_object() {
        use crate::core::config::MimeDetectionPolicy;

        use std::fmt::Write as _;

        let dir = tempdir().unwrap();
        let path = dir.path().join("report.pdf");
        let limits = SecurityLimits::default();
        for padding in [1_400, MIME_SNIFF_LENGTH + 64, NAMED_MIME_SNIFF_LENGTH + 64] {
            let banner = format!("{:<padding$}", "Generated document preamble");
            let mut pdf = banner.clone();
            pdf.push_str("\n%PDF-1.7\n");
            let mut offsets = Vec::new();
            for object in [
                "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
                "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
                "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 72 72] >>\nendobj\n",
            ] {
                offsets.push(pdf.len());
                pdf.push_str(object);
            }
            let xref = pdf.len();
            pdf.push_str("xref\n0 4\n0000000000 65535 f \n");
            for offset in offsets {
                writeln!(pdf, "{offset:010} 00000 n ").unwrap();
            }
            writeln!(pdf, "trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF").unwrap();
            // Replace the newline with an equal-width blank after the delimiter so xref
            // offsets in the rest of the generated PDF stay unchanged.
            let compact = pdf.replacen("1 0 obj\n<<", "1 0 obj<< ", 1);
            let false_token = pdf.replacen("1 0 obj\n<<", "1 0 object<<", 1);
            let prose = format!("{banner}\n%PDF-1.7\nThe report cites this version.");
            let expected = if padding < NAMED_MIME_SNIFF_LENGTH {
                PDF_MIME_TYPE
            } else {
                PLAIN_TEXT_MIME_TYPE
            };
            for (case, content, want) in [
                ("document", pdf.as_bytes(), expected),
                ("compact document", compact.as_bytes(), expected),
                ("longer object token", false_token.as_bytes(), PLAIN_TEXT_MIME_TYPE),
                ("quoted header", prose.as_bytes(), PLAIN_TEXT_MIME_TYPE),
            ] {
                std::fs::write(&path, content).unwrap();
                let mut file = File::open(&path).unwrap();
                let policy = MimeDetectionPolicy::PreferContent;
                assert_eq!(
                    detect_or_validate_file(&path, &mut file, None, policy, &limits).unwrap(),
                    want,
                    "path {case} at padding {padding}"
                );
                assert_eq!(
                    detect_or_validate_bytes(content, Some("report.pdf"), None, policy, &limits).unwrap(),
                    want,
                    "bytes {case} at padding {padding}"
                );
            }
        }
    }

    #[cfg(feature = "image-encode")]
    #[test]
    fn prefer_content_validates_a_netpbm_header_continuation() {
        use crate::core::config::MimeDetectionPolicy;

        let dir = tempdir().unwrap();
        let path = dir.path().join("drawing.pbm");
        let limits = SecurityLimits::default();
        let preamble = [b"P1\n".as_slice(), &b"# metadata\n".repeat(500)].concat();
        for (tail, want) in [
            (b"2 1\n0 1\n".as_slice(), "image/x-portable-bitmap"),
            (b"2 1\n0 X\n".as_slice(), PLAIN_TEXT_MIME_TYPE),
            (b"Ordinary prose.\n".as_slice(), PLAIN_TEXT_MIME_TYPE),
        ] {
            let content = [preamble.as_slice(), tail].concat();
            std::fs::write(&path, &content).unwrap();
            let mut file = File::open(&path).unwrap();
            let policy = MimeDetectionPolicy::PreferContent;
            assert_eq!(
                detect_or_validate_file(&path, &mut file, None, policy, &limits).unwrap(),
                want
            );
            assert_eq!(
                detect_or_validate_bytes(&content, Some("drawing.pbm"), None, policy, &limits).unwrap(),
                want
            );
        }
    }

    #[cfg(feature = "image-encode")]
    #[test]
    fn netpbm_header_probe_leaves_the_raster_for_bounded_accounting() {
        let content = b"P5\n2 1\n255\nAB";
        let (color, header, raster_offset) = bounded_netpbm_header(content).expect("ordinary PGM header parses");

        assert_eq!(header.width(), 2);
        assert_eq!(header.height(), 1);
        assert_eq!(color, image::ColorType::L8);
        assert_eq!(content.get(raster_offset..), Some(b"AB".as_slice()));

        let incomplete = b"P7\nWIDTH 1\nHEIGHT 1\nDEPTH 1\nMAXVAL 255\nTUPLTYPE GRAYSCALE\n";
        assert!(bounded_netpbm_header(incomplete).is_none());
    }

    #[cfg(feature = "image-encode")]
    #[test]
    fn prefer_content_keeps_raw_netpbm_with_a_later_header_at_the_probe_edge() {
        use crate::core::config::MimeDetectionPolicy;

        let dir = tempdir().unwrap();
        let path = dir.path().join("drawing.pgm");
        let limits = SecurityLimits::default();
        for visible_header_bytes in [0, 1, 2, 5] {
            let frame_end = MIME_SNIFF_LENGTH - visible_header_bytes;
            let header = format!("P5\n{} 1\n255\n", frame_end - b"P5\n0000 1\n255\n".len());
            let mut first_frame = header.into_bytes();
            first_frame.resize(frame_end, b'X');
            let next_frame = b"P5\n1 1\n255\nX";
            let incomplete = &next_frame[..visible_header_bytes.max(1)];
            for (tail, want) in [
                (next_frame.as_slice(), "image/x-portable-graymap"),
                (incomplete, PLAIN_TEXT_MIME_TYPE),
                (b"D".as_slice(), PLAIN_TEXT_MIME_TYPE),
            ] {
                if visible_header_bytes == 0 && want == PLAIN_TEXT_MIME_TYPE {
                    continue;
                }
                let content = [first_frame.as_slice(), tail].concat();
                std::fs::write(&path, &content).unwrap();
                let mut file = File::open(&path).unwrap();
                let policy = MimeDetectionPolicy::PreferContent;
                assert_eq!(
                    detect_or_validate_file(&path, &mut file, None, policy, &limits).unwrap(),
                    want,
                    "path with {visible_header_bytes} later header bytes at the probe edge"
                );
                assert_eq!(
                    detect_or_validate_bytes(&content, Some("drawing.pgm"), None, policy, &limits).unwrap(),
                    want,
                    "bytes with {visible_header_bytes} later header bytes at the probe edge"
                );
            }
        }
    }

    #[cfg(feature = "image-encode")]
    #[test]
    fn prefer_content_requires_bounded_netpbm_raster_evidence() {
        use crate::core::config::MimeDetectionPolicy;

        let dir = tempdir().unwrap();
        let limits = SecurityLimits::default();
        let mut large_binary = b"P6\n40 40\n255\n".to_vec();
        large_binary.extend(vec![b'X'; 4_800]);
        let truncated_binary = &large_binary[..large_binary.len() - 600];
        let mut large_ascii = b"P2\n40 40\n255\n".to_vec();
        large_ascii.extend(b"100 ".repeat(1_600));
        let impossible_prefixes = [
            b"P1\n40000 1\n".as_slice(),
            b"P2\n40000 1\n255\n",
            b"P3\n40000 1\n255\n",
        ]
        .map(|header| [header, &vec![b' '; MIME_SNIFF_LENGTH], b"Regional notice.\n"].concat());
        let mut too_few_numeric_separators = b"P2\n4 1\n255\n".to_vec();
        too_few_numeric_separators.resize(MIME_SNIFF_LENGTH - 1, b' ');
        too_few_numeric_separators.extend(b"1 2 3");
        for (content, expected) in [
            (b"P6 40 30 255\nRegional notice.\n".as_slice(), PLAIN_TEXT_MIME_TYPE),
            (b"P1 2 1\n1 Regional notice.\n".as_slice(), PLAIN_TEXT_MIME_TYPE),
            (b"P2 2 1 255\n1 256\n".as_slice(), PLAIN_TEXT_MIME_TYPE),
            (b"P3 1 1 255\n1 2\n".as_slice(), PLAIN_TEXT_MIME_TYPE),
            (b"P1\n2 1\n01\n".as_slice(), "image/x-portable-bitmap"),
            (b"P2\n2 1\n255\n1 2".as_slice(), "image/x-portable-graymap"),
            (b"P3\n1 1\n255\n1 2 3\n".as_slice(), "image/x-portable-pixmap"),
            (b"P4\n2 1\n@".as_slice(), "image/x-portable-bitmap"),
            (b"P5\n1 1\n256\n\x00\xff".as_slice(), "image/x-portable-graymap"),
            (b"P6\n1 1\n255\nABC".as_slice(), "image/x-portable-pixmap"),
            (
                b"P7\nWIDTH 1\nHEIGHT 1\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\nABCD".as_slice(),
                "image/x-portable-anymap",
            ),
            (b"P6\n1 1\n255\nABCD".as_slice(), PLAIN_TEXT_MIME_TYPE),
            (b"P6\n1 1\n255\nABC\n".as_slice(), "image/x-portable-pixmap"),
            (
                b"P6\n1 1\n255\nABCP6\n1 1\n255\nDEFP6\n1 1\n255\nGHI".as_slice(),
                "image/x-portable-pixmap",
            ),
            (b"P6\n1 1\n255\nABCP6\n1 1\n255\nDE".as_slice(), PLAIN_TEXT_MIME_TYPE),
            (impossible_prefixes[0].as_slice(), PLAIN_TEXT_MIME_TYPE),
            (impossible_prefixes[1].as_slice(), PLAIN_TEXT_MIME_TYPE),
            (impossible_prefixes[2].as_slice(), PLAIN_TEXT_MIME_TYPE),
            (too_few_numeric_separators.as_slice(), PLAIN_TEXT_MIME_TYPE),
            (truncated_binary, PLAIN_TEXT_MIME_TYPE),
            (large_binary.as_slice(), "image/x-portable-pixmap"),
            (large_ascii.as_slice(), "image/x-portable-graymap"),
        ] {
            for name in ["notice.doc", "notice.txt", "notice.ppm"] {
                let path = dir.path().join(name);
                std::fs::write(&path, content).unwrap();
                for (declared, policy, want) in [
                    (None, MimeDetectionPolicy::PreferContent, expected),
                    (Some(PDF_MIME_TYPE), MimeDetectionPolicy::PreferContent, PDF_MIME_TYPE),
                    (Some(PDF_MIME_TYPE), MimeDetectionPolicy::TrustExtension, PDF_MIME_TYPE),
                ] {
                    let mut file = File::open(&path).unwrap();
                    assert_eq!(
                        detect_or_validate_file(&path, &mut file, declared, policy, &limits).unwrap(),
                        want,
                        "path {name} with expected content MIME {expected}"
                    );
                    assert_eq!(
                        detect_or_validate_bytes(content, Some(name), declared, policy, &limits).unwrap(),
                        want,
                        "bytes {name} with expected content MIME {expected}"
                    );
                }
            }
        }
    }

    #[test]
    fn valid_utf8_with_a_stray_nul_remains_plain_without_a_mime_hint() {
        use crate::core::config::MimeDetectionPolicy;

        let dir = tempdir().unwrap();
        let path = dir.path().join("notice.dbf");
        let text = b"alpha\0beta\n";
        let limits = SecurityLimits::default();
        std::fs::write(&path, text).unwrap();
        assert_eq!(detect_mime_type_from_bytes(text).unwrap(), PLAIN_TEXT_MIME_TYPE);
        for policy in [MimeDetectionPolicy::PreferContent, MimeDetectionPolicy::ContentOnly] {
            for name in [None, Some("notice.dbf")] {
                assert_eq!(
                    detect_or_validate_bytes(text, name, None, policy, &limits).unwrap(),
                    PLAIN_TEXT_MIME_TYPE
                );
            }
            let mut file = File::open(&path).unwrap();
            assert_eq!(
                detect_or_validate_file(&path, &mut file, None, policy, &limits).unwrap(),
                PLAIN_TEXT_MIME_TYPE
            );
        }
    }

    #[cfg(feature = "quality")]
    #[tokio::test]
    async fn detected_utf8_with_a_stray_nul_reaches_the_plain_text_decoder() {
        let config = crate::ExtractionConfig {
            mime_detection_policy: crate::core::config::MimeDetectionPolicy::ContentOnly,
            output_format: crate::OutputFormat::Plain,
            use_cache: false,
            ..Default::default()
        };
        let input = crate::ExtractInput::from_bytes(b"alpha\0beta\n".to_vec(), OCTET_STREAM_MIME_TYPE, None);
        let batch = crate::extract(input, &config).await.unwrap();
        assert!(batch.errors.is_empty());
        assert_eq!(batch.results.len(), 1);
        assert_eq!(batch.results[0].mime_type, PLAIN_TEXT_MIME_TYPE);
        assert_eq!(batch.results[0].content, "alphabeta");
    }

    #[cfg(all(feature = "office", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[test]
    fn prefer_content_keeps_a_dbf_with_a_utf8_compatible_binary_header() {
        use crate::core::config::MimeDetectionPolicy;

        let dir = tempdir().unwrap();
        let path = dir.path().join("table.dbf");
        let binary = empty_dbf();
        assert!(std::str::from_utf8(&binary).is_ok());
        std::fs::write(&path, &binary).unwrap();
        let mut file = File::open(&path).unwrap();
        let limits = SecurityLimits::default();
        let policy = MimeDetectionPolicy::PreferContent;

        assert_eq!(
            detect_or_validate_file(&path, &mut file, None, policy, &limits).unwrap(),
            "application/vnd.dbf"
        );
        assert_eq!(
            detect_or_validate_bytes(&binary, Some("table.dbf"), None, policy, &limits).unwrap(),
            "application/vnd.dbf"
        );
    }

    #[cfg(feature = "archives")]
    #[test]
    fn prefer_content_keeps_a_legacy_tar_with_a_valid_checksum() {
        use crate::core::config::MimeDetectionPolicy;

        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_old();
        let data = b"legacy archive text";
        header.set_mode(0o644);
        header.set_size(data.len() as u64);
        header.set_entry_type(tar::EntryType::Regular);
        builder.append_data(&mut header, "entry.txt", data.as_slice()).unwrap();
        let mut archive = builder.into_inner().unwrap();
        let checksum = tar::Header::from_byte_slice(&archive[..512]).cksum().unwrap();
        archive[148..156].copy_from_slice(format!("{checksum:>6o}\0 ").as_bytes());
        assert_eq!(&archive[257..263], &[0; 6]);

        let mut backend = tar::Archive::new(archive.as_slice());
        let mut entries = backend.entries().unwrap();
        let mut entry = entries.next().unwrap().unwrap();
        let mut extracted = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut extracted).unwrap();
        assert_eq!(extracted, data);

        let mut bad_checksum = archive.clone();
        bad_checksum[148..156].copy_from_slice(b"000000\0 ");
        let dir = tempdir().unwrap();
        let path = dir.path().join("old.tar");
        let limits = SecurityLimits::default();
        for (case, input, expected) in [
            ("old header", archive.as_slice(), "application/x-tar"),
            ("bad checksum", bad_checksum.as_slice(), PLAIN_TEXT_MIME_TYPE),
            ("short first member", &archive[..512], PLAIN_TEXT_MIME_TYPE),
            (
                "ordinary prose",
                b"Archive delivery notice.\n".as_slice(),
                PLAIN_TEXT_MIME_TYPE,
            ),
        ] {
            std::fs::write(&path, input).unwrap();
            let mut file = File::open(&path).unwrap();
            let policy = MimeDetectionPolicy::PreferContent;
            assert_eq!(
                detect_or_validate_file(&path, &mut file, None, policy, &limits).unwrap(),
                expected,
                "path: {case}"
            );
            assert_eq!(
                detect_or_validate_bytes(input, Some("old.tar"), None, policy, &limits).unwrap(),
                expected,
                "bytes: {case}"
            );
        }
    }

    #[cfg(all(feature = "office", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[test]
    fn prefer_content_keeps_parser_compatible_dbf_versions_and_padding() {
        use crate::core::config::MimeDetectionPolicy;

        let dir = tempdir().unwrap();
        let path = dir.path().join("row.dbf");
        let limits = SecurityLimits::default();
        let policy = MimeDetectionPolicy::PreferContent;
        for (version, padding) in [(0x04, 0), (0x03, 3), (0x04, 3)] {
            let first_record: u16 = 65 + padding;
            let mut dbf = vec![0u8; usize::from(first_record)];
            dbf[0] = version;
            dbf[1..4].copy_from_slice(&[126, 1, 1]);
            dbf[4..8].copy_from_slice(&1u32.to_le_bytes());
            dbf[8..10].copy_from_slice(&first_record.to_le_bytes());
            dbf[10..12].copy_from_slice(&4u16.to_le_bytes());
            dbf[32..36].copy_from_slice(b"Name");
            dbf[43] = b'C';
            dbf[48] = 3;
            dbf[64] = 0x0d;
            dbf.extend_from_slice(b" Ada");
            assert!(std::str::from_utf8(&dbf).is_ok());
            let mut reader = dbase::Reader::new(std::io::Cursor::new(dbf.as_slice())).unwrap();
            let records = reader.read().unwrap();
            assert_eq!(records.len(), 1);
            assert_eq!(
                records[0].get("Name"),
                Some(&dbase::FieldValue::Character(Some("Ada".into())))
            );

            let mut missing_terminator = dbf.clone();
            missing_terminator[64] = 0;
            for (input, expected) in [
                (dbf.as_slice(), DBF_MIME_TYPE),
                (missing_terminator.as_slice(), PLAIN_TEXT_MIME_TYPE),
                (&dbf[..dbf.len() - 1], PLAIN_TEXT_MIME_TYPE),
            ] {
                std::fs::write(&path, input).unwrap();
                let mut file = File::open(&path).unwrap();
                assert_eq!(
                    detect_or_validate_file(&path, &mut file, None, policy, &limits).unwrap(),
                    expected,
                    "path: version {version:#04x}, padding {padding}"
                );
                assert_eq!(
                    detect_or_validate_bytes(input, Some("row.dbf"), None, policy, &limits).unwrap(),
                    expected,
                    "bytes: version {version:#04x}, padding {padding}"
                );
            }
        }
    }

    #[test]
    fn plain_text_keeps_an_explicit_binary_mime_or_trusted_extension() {
        use crate::core::config::MimeDetectionPolicy;

        let dir = tempdir().unwrap();
        let limits = SecurityLimits::default();
        let path = dir.path().join("notice.pdf");
        let text = b"The meeting starts at nine.\n";
        std::fs::write(&path, text).unwrap();
        let mut file = File::open(&path).unwrap();

        for (declared, policy) in [
            (None, MimeDetectionPolicy::TrustExtension),
            (Some(PDF_MIME_TYPE), MimeDetectionPolicy::PreferContent),
        ] {
            assert_eq!(
                detect_or_validate_file(&path, &mut file, declared, policy, &limits).unwrap(),
                PDF_MIME_TYPE
            );
            assert_eq!(
                detect_or_validate_bytes(text, Some("notice.pdf"), declared, policy, &limits).unwrap(),
                PDF_MIME_TYPE
            );
        }
    }

    #[tokio::test]
    async fn extract_plain_text_with_a_binary_filename() {
        let dir = tempdir().unwrap();
        let config = crate::ExtractionConfig {
            output_format: crate::OutputFormat::Plain,
            use_cache: false,
            ..Default::default()
        };
        for (name, content) in [
            (
                "notice.doc",
                "Notice\n\nThe meeting starts at nine in the north room.\n",
            ),
            ("rooms.xls", "Name\tSeats\nNorth\t40\nSouth\t25\nEast\t12\n"),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, content).unwrap();
            let inputs = [
                crate::ExtractInput::from_uri(path.to_string_lossy()),
                crate::ExtractInput::from_bytes(
                    content.as_bytes().to_vec(),
                    "application/octet-stream",
                    Some(name.to_string()),
                ),
            ];
            for input in inputs {
                let result = crate::extract(input, &config).await.unwrap();
                assert_eq!(result.results.len(), 1);
                let result = &result.results[0];
                assert_eq!(result.mime_type, PLAIN_TEXT_MIME_TYPE, "{name}");
                assert_eq!(result.content, content.trim_end(), "{name}");
            }
        }
    }

    #[test]
    fn prefer_content_bytes_falls_back_from_unsupported_specialized_extension_to_plain_text() {
        let detected = detect_or_validate_bytes(
            b"ordinary prose without markup",
            Some("feed.atom"),
            None,
            crate::core::config::MimeDetectionPolicy::PreferContent,
            &SecurityLimits::default(),
        )
        .unwrap();

        assert_eq!(detected, PLAIN_TEXT_MIME_TYPE);
    }

    #[test]
    fn prefer_content_file_falls_back_from_unsupported_specialized_extension_to_plain_text() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("feed.atom");
        std::fs::write(&path, b"ordinary prose without markup").unwrap();
        let mut file = File::open(&path).unwrap();

        let detected = detect_or_validate_file(
            &path,
            &mut file,
            None,
            crate::core::config::MimeDetectionPolicy::PreferContent,
            &SecurityLimits::default(),
        )
        .unwrap();

        assert_eq!(detected, PLAIN_TEXT_MIME_TYPE);
    }

    #[test]
    fn named_eml_with_one_envelope_keeps_email_but_multiple_messages_keep_mbox() {
        use crate::core::config::MimeDetectionPolicy;

        let first = "From alice@example.org Sat Jan  1 00:00:00 2022\r\nFrom: Alice <alice@example.org>\r\nSubject: First\r\n\r\n";
        let second = "From bob@example.org Sun Jan  2 00:00:00 2022\r\nFrom: Bob <bob@example.org>\r\nSubject: Second\r\n\r\nSecond body\r\n";
        // Put the second envelope beyond the file sniff window.
        let single = format!("{first}{}\r\n>Ordinary quote\r\n", "x".repeat(MIME_SNIFF_LENGTH * 2));
        let quoted = format!("{single}>From quoted message\r\n");
        let multiple = format!("{single}{second}");
        let directory = tempdir().unwrap();
        let limits = SecurityLimits::default();
        for (name, content, policy, explicit, expected) in [
            (
                "single.eml",
                single.as_str(),
                MimeDetectionPolicy::PreferContent,
                None,
                "message/rfc822",
            ),
            (
                "quoted.eml",
                quoted.as_str(),
                MimeDetectionPolicy::PreferContent,
                None,
                "application/mbox",
            ),
            (
                "multiple.eml",
                multiple.as_str(),
                MimeDetectionPolicy::PreferContent,
                None,
                "application/mbox",
            ),
            (
                "single.mbox",
                single.as_str(),
                MimeDetectionPolicy::PreferContent,
                None,
                "application/mbox",
            ),
            (
                "single.eml",
                single.as_str(),
                MimeDetectionPolicy::ContentOnly,
                None,
                "application/mbox",
            ),
            (
                "multiple.eml",
                multiple.as_str(),
                MimeDetectionPolicy::TrustExtension,
                None,
                "message/rfc822",
            ),
            (
                "multiple.eml",
                multiple.as_str(),
                MimeDetectionPolicy::PreferContent,
                Some("message/rfc822"),
                "message/rfc822",
            ),
            (
                "single.eml",
                single.as_str(),
                MimeDetectionPolicy::PreferContent,
                Some("application/mbox"),
                "application/mbox",
            ),
        ] {
            let path = directory.path().join(name);
            std::fs::write(&path, content).unwrap();
            let mut file = File::open(&path).unwrap();
            assert_eq!(
                detect_or_validate_file(&path, &mut file, explicit, policy, &limits).unwrap(),
                expected
            );
            assert_eq!(
                detect_or_validate_bytes(content.as_bytes(), Some(name), explicit, policy, &limits).unwrap(),
                expected
            );
        }
    }

    #[cfg(all(feature = "email", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn named_eml_with_mboxrd_quoting_retains_mailbox_unescaping() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("quoted.eml");
        let content = b"From alice@example.org Sat Jan  1 00:00:00 2022\r\n\
From: Alice <alice@example.org>\r\n\
Subject: First\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
>From a quoted mailbox line\r\n";
        std::fs::write(&path, content).unwrap();
        let config = crate::core::config::ExtractionConfig {
            use_cache: false,
            output_format: crate::core::config::OutputFormat::Plain,
            ..Default::default()
        };
        let document = crate::core::extractor::extract_file(&path, None, &config)
            .await
            .unwrap();
        assert_eq!(document.mime_type, "application/mbox");
        assert!(document.content.contains("From a quoted mailbox line"));
        assert!(!document.content.contains(">From a quoted mailbox line"));
    }

    #[cfg(all(feature = "email", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn named_eml_with_a_unix_envelope_uses_the_email_extractor() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("message.eml");
        let content = b"From alice@example.org Sat Jan  1 00:00:00 2022\r\n\
From: Alice Example <alice@example.org>\r\n\
To: Bob <bob@example.org>\r\n\
Subject: First\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=part\r\n\
\r\n\
--part\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<h1>Sample heading</h1><p>Body marker</p>\r\n\
--part\r\n\
Content-Type: text/plain; name=notes.txt\r\n\
Content-Disposition: attachment; filename=notes.txt\r\n\
\r\n\
Attachment marker\r\n\
--part--\r\n";
        std::fs::write(&path, content).unwrap();
        let config = crate::core::config::ExtractionConfig {
            use_cache: false,
            max_archive_depth: 1,
            ..Default::default()
        };
        let document = crate::core::extractor::extract_file(&path, None, &config)
            .await
            .unwrap();
        assert_eq!(document.mime_type, "message/rfc822");
        assert!(document.content.contains("Sample heading"));
        assert!(document.content.contains("Body marker"));
        assert!(document.content.contains("Alice Example"));
        assert!(document.content.contains("alice@example.org"));
        assert!(document.content.contains("Attachments:"));
        assert!(document.content.contains("notes.txt"));
        assert!(document.content.contains("Attachment marker"));
        assert_eq!(document.metadata.subject.as_deref(), Some("First"));
        assert_eq!(document.metadata.authors, Some(vec!["Alice Example".to_string()]));
        let Some(crate::types::FormatMetadata::Email(email)) = document.metadata.format.as_ref() else {
            panic!("expected email metadata");
        };
        assert_eq!(email.from_name.as_deref(), Some("Alice Example"));
        assert_eq!(email.from_email.as_deref(), Some("alice@example.org"));
        assert_eq!(email.to_emails, vec!["bob@example.org"]);
        assert_eq!(email.attachments, vec!["notes.txt"]);
        let children = &document.children;
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].path, "notes.txt");
        assert!(children[0].result.content.contains("Attachment marker"));
    }

    #[test]
    fn named_eml_keeps_mbox_when_the_full_scan_exceeds_limits_or_is_ambiguous() {
        use crate::core::config::MimeDetectionPolicy;

        let head = "From alice@example.org Sat Jan  1 00:00:00 2022\nFrom: Alice\nSubject: First\n\n";
        let overlong_envelope = format!(
            "{head}From {} Sat Jan  1 00:00:00 2022\n",
            "x".repeat(MIME_SNIFF_LENGTH)
        );
        let oversized = format!("{head}{}", "x".repeat(MIME_SNIFF_LENGTH));
        let directory = tempdir().unwrap();
        for (content, limits) in [
            (overlong_envelope, SecurityLimits::default()),
            (
                oversized,
                SecurityLimits {
                    max_archive_size: MIME_SNIFF_LENGTH,
                    ..SecurityLimits::default()
                },
            ),
        ] {
            let path = directory.path().join("message.eml");
            std::fs::write(&path, &content).unwrap();
            let mut file = File::open(&path).unwrap();
            assert_eq!(
                detect_or_validate_file(&path, &mut file, None, MimeDetectionPolicy::PreferContent, &limits).unwrap(),
                "application/mbox"
            );
            assert_eq!(
                detect_or_validate_bytes(
                    content.as_bytes(),
                    Some("message.eml"),
                    None,
                    MimeDetectionPolicy::PreferContent,
                    &limits
                )
                .unwrap(),
                "application/mbox"
            );
        }
    }

    #[test]
    fn content_only_bytes_ignores_a_supported_filename_extension() {
        let detected = detect_or_validate_bytes(
            br#"{"kind":"content"}"#,
            Some("document.txt"),
            None,
            crate::core::config::MimeDetectionPolicy::ContentOnly,
            &SecurityLimits::default(),
        )
        .unwrap();

        assert_eq!(detected, JSON_MIME_TYPE);
    }

    #[test]
    fn content_only_file_ignores_a_supported_filename_extension() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("document.txt");
        std::fs::write(&path, br#"{"kind":"content"}"#).unwrap();
        let mut file = File::open(&path).unwrap();

        let detected = detect_or_validate_file(
            &path,
            &mut file,
            None,
            crate::core::config::MimeDetectionPolicy::ContentOnly,
            &SecurityLimits::default(),
        )
        .unwrap();

        assert_eq!(detected, JSON_MIME_TYPE);
    }

    /// Build an in-memory MS-CFB compound document with the given root storage
    /// CLSID, padded with a stream large enough to push the file past
    /// `MIME_SNIFF_LENGTH`. Mirrors `build_test_ppt_ole` in `extraction/ppt/mod.rs`.
    #[cfg(feature = "office")]
    fn build_test_ole2_document(clsid: &str, padding_len: usize) -> Vec<u8> {
        let cursor = Cursor::new(Vec::new());
        let mut compound_file = cfb::CompoundFile::create(cursor).expect("create in-memory OLE container");
        compound_file
            .set_storage_clsid("/", uuid::Uuid::parse_str(clsid).expect("valid CLSID literal"))
            .expect("set root storage CLSID");
        compound_file
            .create_stream("/Padding")
            .expect("create padding stream")
            .write_all(&vec![0_u8; padding_len])
            .expect("write padding stream");
        compound_file.into_inner().into_inner()
    }

    #[cfg(feature = "office")]
    fn build_test_works_document(marker: &[u8], with_metadata: bool) -> Vec<u8> {
        let mut compound_file = cfb::CompoundFile::create(Cursor::new(Vec::new())).expect("create Works container");
        compound_file
            .create_stream("/CONTENTS")
            .expect("create CONTENTS")
            .write_all(marker)
            .expect("write CONTENTS");
        if with_metadata {
            compound_file
                .create_stream("/\u{1}CompObj")
                .expect("create CompObj")
                .write_all(b"synthetic metadata")
                .expect("write CompObj");
        }
        compound_file.into_inner().into_inner()
    }

    #[cfg(feature = "office")]
    #[test]
    fn only_a_works_2000_compound_with_both_named_streams_is_detected_as_works() {
        let works = build_test_works_document(b"CHNKINK", true);
        assert_eq!(
            detect_mime_type_from_bytes_with_limits(&works, &SecurityLimits::default()).unwrap(),
            LEGACY_WORKS_MIME_TYPE
        );

        let other_version = build_test_works_document(b"CHNKWKS", true);
        assert_ne!(
            detect_mime_type_from_bytes_with_limits(&other_version, &SecurityLimits::default())
                .ok()
                .as_deref(),
            Some(LEGACY_WORKS_MIME_TYPE)
        );

        let missing_metadata = build_test_works_document(b"CHNKINK", false);
        assert_ne!(
            detect_mime_type_from_bytes_with_limits(&missing_metadata, &SecurityLimits::default())
                .ok()
                .as_deref(),
            Some(LEGACY_WORKS_MIME_TYPE)
        );
    }

    #[cfg(feature = "office")]
    #[test]
    fn content_only_bytes_and_file_agree_on_a_legacy_ole2_document_past_the_sniff_window() {
        // Before the fix: `detect_or_validate_bytes` (whole buffer) detected
        // these correctly via `infer`'s `ole2()` matcher, while
        // `detect_or_validate_file` (bounded MIME_SNIFF_LENGTH prefix) failed
        // outright with "Could not detect MIME type from file content" — a
        // compound file cannot be typed from a truncated prefix because the FAT
        // sector chain that locates the root directory entry references
        // sectors the prefix does not contain (#1590). Same bytes, different
        // answer; a real Word/Excel/PowerPoint document is essentially always
        // larger than the 4096-byte sniff window. ~keep
        use crate::core::config::MimeDetectionPolicy;

        let cases = [
            ("00020906-0000-0000-c000-000000000046", LEGACY_WORD_MIME_TYPE),
            ("00020810-0000-0000-c000-000000000046", LEGACY_EXCEL_MIME_TYPE),
            ("64818d10-4f9b-11cf-86ea-00aa00b929e8", LEGACY_POWERPOINT_MIME_TYPE),
        ];

        for (clsid, expected_mime) in cases {
            let content = build_test_ole2_document(clsid, MIME_SNIFF_LENGTH * 2);
            assert!(
                content.len() > MIME_SNIFF_LENGTH,
                "fixture for {clsid} must exceed the sniff window to exercise #1590"
            );

            let from_bytes = detect_or_validate_bytes(
                &content,
                None,
                None,
                MimeDetectionPolicy::ContentOnly,
                &SecurityLimits::default(),
            )
            .unwrap_or_else(|error| panic!("bytes API failed to detect {clsid}: {error}"));
            assert_eq!(from_bytes, expected_mime, "bytes API mismatch for {clsid}");

            let dir = tempdir().unwrap();
            let path = dir.path().join("legacy.bin");
            std::fs::write(&path, &content).unwrap();
            let mut file = File::open(&path).unwrap();
            let from_file = detect_or_validate_file(
                &path,
                &mut file,
                None,
                MimeDetectionPolicy::ContentOnly,
                &SecurityLimits::default(),
            )
            .unwrap_or_else(|error| panic!("path API failed to detect {clsid}: {error}"));
            assert_eq!(from_file, expected_mime, "path API mismatch for {clsid}");

            assert_eq!(
                from_bytes, from_file,
                "bytes and path APIs must agree on identical content for {clsid}"
            );
        }
    }

    #[test]
    fn octet_stream_file_hint_falls_back_to_each_detection_policy() {
        use crate::core::config::MimeDetectionPolicy;

        let dir = tempdir().unwrap();
        let path = dir.path().join("document.txt");
        std::fs::write(&path, br#"{"kind":"content"}"#).unwrap();

        for (policy, expected) in [
            (MimeDetectionPolicy::PreferContent, JSON_MIME_TYPE),
            (MimeDetectionPolicy::TrustExtension, PLAIN_TEXT_MIME_TYPE),
            (MimeDetectionPolicy::ContentOnly, JSON_MIME_TYPE),
        ] {
            let mut file = File::open(&path).unwrap();
            let detected = detect_or_validate_file(
                &path,
                &mut file,
                Some(OCTET_STREAM_MIME_TYPE),
                policy,
                &SecurityLimits::default(),
            )
            .unwrap();
            assert_eq!(detected, expected, "unexpected MIME for {policy:?}");
        }
    }

    #[test]
    fn content_detection_parses_complete_json_beyond_the_header() {
        use crate::core::config::MimeDetectionPolicy;

        let dir = tempdir().unwrap();
        let prefix = r#"{"payload":""#;
        let split_multibyte = format!("{}{}é\"}}", prefix, "x".repeat(MIME_SNIFF_LENGTH - prefix.len() - 1));
        let cases = [
            format!(r#"{{"payload":"{}"}}"#, "x".repeat(MIME_SNIFF_LENGTH)),
            format!(r#"["{}"]"#, "x".repeat(MIME_SNIFF_LENGTH * 2)),
            format!("{}{{\"payload\":true}}", " ".repeat(MIME_SNIFF_LENGTH + 1)),
            split_multibyte,
        ];

        for (index, content) in cases.iter().enumerate() {
            let path = dir.path().join(format!("document-{index}.txt"));
            std::fs::write(&path, content).unwrap();
            for policy in [MimeDetectionPolicy::PreferContent, MimeDetectionPolicy::ContentOnly] {
                let mut file = File::open(&path).unwrap();
                let detected =
                    detect_or_validate_file(&path, &mut file, None, policy, &SecurityLimits::default()).unwrap();
                assert_eq!(
                    detected, JSON_MIME_TYPE,
                    "unexpected MIME for case {index} with {policy:?}"
                );
            }
        }
    }

    #[test]
    fn content_detection_does_not_treat_large_array_like_text_as_json() {
        use crate::core::config::MimeDetectionPolicy;

        let dir = tempdir().unwrap();
        let cases = [
            ("styles.css", "[slot='header'] .logo { margin: 0; }\n".repeat(130)),
            ("settings.toml", "[database]\nserver = 'localhost'\n".repeat(150)),
        ];

        for (filename, content) in cases {
            assert!(content.len() > MIME_SNIFF_LENGTH);
            let path = dir.path().join(filename);
            std::fs::write(&path, content).unwrap();

            for policy in [MimeDetectionPolicy::PreferContent, MimeDetectionPolicy::ContentOnly] {
                let mut file = File::open(&path).unwrap();
                let detected =
                    detect_or_validate_file(&path, &mut file, None, policy, &SecurityLimits::default()).unwrap();
                assert_ne!(
                    detected, JSON_MIME_TYPE,
                    "unexpected JSON MIME for {filename} with {policy:?}"
                );
            }
        }
    }

    #[test]
    fn content_detection_does_not_treat_whitespace_prefixed_prose_as_json() {
        use crate::core::config::MimeDetectionPolicy;

        let dir = tempdir().unwrap();
        let path = dir.path().join("document.txt");
        let content = format!("{}ordinary prose", " ".repeat(MIME_SNIFF_LENGTH));
        std::fs::write(&path, content).unwrap();

        for policy in [MimeDetectionPolicy::PreferContent, MimeDetectionPolicy::ContentOnly] {
            let mut file = File::open(&path).unwrap();
            let detected = detect_or_validate_file(&path, &mut file, None, policy, &SecurityLimits::default()).unwrap();
            assert_eq!(detected, PLAIN_TEXT_MIME_TYPE, "unexpected MIME for {policy:?}");
        }
    }

    #[test]
    fn test_detect_or_validate_neither() {
        let result = detect_or_validate(None, None);
        assert!(result.is_err());
    }

    #[test]
    fn test_case_insensitive_extensions() {
        let dir = tempdir().unwrap();

        let file_path = dir.path().join("test.PDF");
        File::create(&file_path).unwrap();
        let mime = detect_mime_type(&file_path, true).unwrap();
        assert_eq!(mime, "application/pdf");

        let file_path2 = dir.path().join("test.XLSX");
        File::create(&file_path2).unwrap();
        let mime2 = detect_mime_type(&file_path2, true).unwrap();
        assert_eq!(mime2, EXCEL_MIME_TYPE);
    }

    #[cfg(feature = "office")]
    #[test]
    fn package_sniffing_follows_the_configured_limits() {
        use crate::core::config::MimeDetectionPolicy;

        let docx = docx_only_package_inspection_recognises();
        let one_file = SecurityLimits {
            max_files_in_archive: 1,
            ..Default::default()
        };
        let directory = tempdir().unwrap();
        let path = directory.path().join("package.bin");
        std::fs::write(&path, &docx).unwrap();

        for (limits, expected) in [(SecurityLimits::default(), DOCX_MIME_TYPE), (one_file, ZIP_MIME_TYPE)] {
            let policy = MimeDetectionPolicy::ContentOnly;
            let from_bytes = detect_or_validate_bytes(&docx, None, None, policy, &limits).unwrap();
            let mut file = File::open(&path).unwrap();
            let from_file = detect_or_validate_file(&path, &mut file, None, policy, &limits).unwrap();

            assert_eq!((from_bytes.as_str(), from_file.as_str()), (expected, expected));
        }
    }

    #[cfg(all(feature = "office", feature = "archives", feature = "tokio-runtime"))]
    #[tokio::test]
    async fn extraction_rejects_a_package_over_the_configured_file_limit() {
        use crate::core::config::{ExtractInput, ExtractionConfig, MimeDetectionPolicy};

        let docx = docx_only_package_inspection_recognises();
        let input = || ExtractInput::from_bytes(docx.clone(), OCTET_STREAM_MIME_TYPE, None);
        let config = ExtractionConfig {
            use_cache: false,
            mime_detection_policy: MimeDetectionPolicy::ContentOnly,
            ..Default::default()
        };

        let output = crate::extract(input(), &config).await.unwrap();
        assert_eq!(output.results[0].mime_type, DOCX_MIME_TYPE);

        let lowered = ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_files_in_archive: 1,
                ..Default::default()
            }),
            ..config
        };
        let result = crate::extract(input(), &lowered).await;
        assert!(result.is_err(), "the package is over its file limit: {result:?}");
    }

    #[test]
    fn test_detect_office_format_from_zip_bytes() {
        let docx_bytes = build_zip(&[("word/document.xml", b"document")]);
        let mime = detect_mime_type_from_bytes(&docx_bytes).unwrap();
        assert_eq!(
            mime, DOCX_MIME_TYPE,
            "Should detect DOCX from ZIP with word/document.xml"
        );

        let xlsx_bytes = build_zip(&[("xl/workbook.xml", b"workbook")]);
        let mime = detect_mime_type_from_bytes(&xlsx_bytes).unwrap();
        assert_eq!(
            mime, EXCEL_MIME_TYPE,
            "Should detect XLSX from ZIP with xl/workbook.xml"
        );

        let pptx_bytes = build_zip(&[("ppt/presentation.xml", b"presentation")]);
        let mime = detect_mime_type_from_bytes(&pptx_bytes).unwrap();
        assert_eq!(
            mime, POWER_POINT_MIME_TYPE,
            "Should detect PPTX from ZIP with ppt/presentation.xml"
        );

        #[cfg(any(feature = "office", feature = "hwpx", feature = "iwork", feature = "archives"))]
        {
            for expected_mime in [ODT_MIME_TYPE, ODP_MIME_TYPE, ODS_MIME_TYPE] {
                let open_document_bytes = build_zip(&[("mimetype", expected_mime.as_bytes())]);
                let mime = detect_mime_type_from_bytes(&open_document_bytes).unwrap();
                assert_eq!(mime, expected_mime, "Should detect exact OpenDocument mimetype entry");
            }
        }

        let plain_zip_bytes: &[u8] = &[
            0x50, 0x4b, 0x03, 0x04, 0x14, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, b't', b'e', b's', b't', b'.', b't',
            b'x', b't',
        ];
        let mime = detect_mime_type_from_bytes(plain_zip_bytes).unwrap();
        assert_eq!(mime, "application/zip", "Plain ZIP should remain as application/zip");
    }

    #[test]
    fn should_detect_jpeg_2000_codestream_magic_as_j2c() {
        let codestream = [0xFF, 0x4F, 0xFF, 0x51, 0x00, 0x2F, 0x00, 0x00];
        assert_eq!(detect_mime_type_from_bytes(&codestream).unwrap(), "image/j2c");
    }

    #[test]
    fn should_detect_specialized_formats_only_from_unambiguous_content() {
        let mut geopackage = vec![0_u8; 100];
        geopackage[..16].copy_from_slice(b"SQLite format 3\0");
        geopackage[68..72].copy_from_slice(b"GPKG");
        assert_eq!(detect_mime_type_from_bytes(&geopackage).unwrap(), GEOPACKAGE_MIME_TYPE);

        let kml = br#"<?xml version="1.0"?><kml xmlns="http://www.opengis.net/kml/2.2"><Placemark/></kml>"#;
        assert_eq!(detect_mime_type_from_bytes(kml).unwrap(), KML_MIME_TYPE);

        let xhtml = br#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><body/></html>"#;
        assert_eq!(detect_mime_type_from_bytes(xhtml).unwrap(), "application/xhtml+xml");
        let decoy_xhtml = br#"<?xml version="1.0"?><html notxmlns="http://www.w3.org/1999/xhtml"><body/></html>"#;
        assert_eq!(detect_mime_type_from_bytes(decoy_xhtml).unwrap(), "application/xml");

        let geojson = br#"{"type":"Point","coordinates":[13.4,52.5]}"#;
        assert_eq!(detect_mime_type_from_bytes(geojson).unwrap(), GEOJSON_MIME_TYPE);
        assert_eq!(
            detect_mime_type_from_bytes(br#"{"type":"Point"}"#).unwrap(),
            JSON_MIME_TYPE
        );
    }

    #[test]
    fn should_detect_large_geojson_feature_collection() {
        let padding = "x".repeat(MIME_SNIFF_LENGTH + 1);
        let content = format!(r#"{{"type":"FeatureCollection","features":[],"metadata":"{padding}"}}"#);

        assert_eq!(
            detect_mime_type_from_bytes(content.as_bytes()).unwrap(),
            GEOJSON_MIME_TYPE
        );
    }

    #[cfg(any(feature = "office", feature = "hwpx", feature = "iwork", feature = "archives"))]
    #[test]
    fn full_zip_inspection_does_not_treat_payload_text_as_an_office_part() {
        let archive = build_zip(&[("notes.txt", b"the string word/document.xml is not a part name")]);
        assert_eq!(detect_mime_type_from_bytes(&archive).unwrap(), ZIP_MIME_TYPE);
    }

    #[cfg(feature = "office")]
    #[test]
    fn ooxml_content_types_preserve_document_subtypes() {
        let cases = [
            (
                "/word/document.xml",
                "application/vnd.ms-word.document.macroEnabled.main+xml",
                "application/vnd.ms-word.document.macroEnabled.12",
            ),
            (
                "/word/document.xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.template",
            ),
            (
                "/ppt/presentation.xml",
                "application/vnd.openxmlformats-officedocument.presentationml.slideshow.main+xml",
                "application/vnd.openxmlformats-officedocument.presentationml.slideshow",
            ),
            (
                "/ppt/presentation.xml",
                "application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml",
                "application/vnd.ms-powerpoint.presentation.macroEnabled.12",
            ),
            (
                "/xl/workbook.xml",
                "application/vnd.ms-excel.template.macroEnabled.main+xml",
                "application/vnd.ms-excel.template.macroEnabled.12",
            ),
            (
                "/xl/workbook.bin",
                "application/vnd.ms-excel.sheet.binary.macroEnabled.main",
                "application/vnd.ms-excel.sheet.binary.macroEnabled.12",
            ),
        ];

        for (part_name, content_type, expected) in cases {
            let content_types = format!(
                r#"<?xml version="1.0"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Override PartName="{part_name}" ContentType="{content_type}"/>
</Types>"#
            );
            let archive = build_zip(&[
                ("[Content_Types].xml", content_types.as_bytes()),
                (part_name.trim_start_matches('/'), b"<main/>"),
            ]);
            assert_eq!(detect_mime_type_from_bytes(&archive).unwrap(), expected);
        }
    }

    #[cfg(feature = "office")]
    #[test]
    fn compatible_extension_preserves_ooxml_subtype_when_declaration_is_missing() {
        let archive = build_zip(&[("word/document.xml", b"<w:document/>")]);
        assert_eq!(
            detect_or_validate_bytes(
                &archive,
                Some("report.docm"),
                None,
                crate::core::config::MimeDetectionPolicy::PreferContent,
                &SecurityLimits::default(),
            )
            .unwrap(),
            "application/vnd.ms-word.document.macroEnabled.12"
        );
    }

    #[test]
    #[cfg(any(feature = "office", feature = "hwpx", feature = "iwork", feature = "archives"))]
    fn reordered_open_document_mimetype_routes_by_exact_entry() {
        const PADDING: &[u8] = &[b'x'; 5_000];
        let dir = tempdir().unwrap();

        for (extension, expected_mime) in [("odt", ODT_MIME_TYPE), ("odp", ODP_MIME_TYPE), ("ods", ODS_MIME_TYPE)] {
            let bytes = build_zip(&[("padding.bin", PADDING), ("mimetype", expected_mime.as_bytes())]);
            assert_eq!(detect_mime_type_from_bytes(&bytes).unwrap(), expected_mime);

            let path = dir.path().join(format!("reordered.{extension}"));
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(detect_or_validate(path.to_str(), None).unwrap(), expected_mime);
        }
    }

    #[test]
    #[cfg(any(feature = "office", feature = "hwpx", feature = "iwork", feature = "archives"))]
    fn odf_detection_rejects_decoys_and_invalid_mimetype_entries() {
        let generic_zip = build_zip(&[("decoy.txt", ODT_MIME_TYPE.as_bytes())]);
        assert_eq!(detect_mime_type_from_bytes(&generic_zip).unwrap(), ZIP_MIME_TYPE);

        let epub = build_zip(&[("mimetype", b"application/epub+zip")]);
        assert_eq!(detect_mime_type_from_bytes(&epub).unwrap(), "application/epub+zip");

        let mixed = build_zip(&[
            ("mimetype", ODT_MIME_TYPE.as_bytes()),
            ("decoy.txt", ODS_MIME_TYPE.as_bytes()),
        ]);
        assert_eq!(detect_mime_type_from_bytes(&mixed).unwrap(), ODT_MIME_TYPE);

        let oversized = build_zip(&[("mimetype", b"application/vnd.oasis.opendocument.text-extra")]);
        assert_eq!(detect_mime_type_from_bytes(&oversized).unwrap(), ZIP_MIME_TYPE);

        let mut duplicate = build_zip(&[
            ("mimetypa", ODT_MIME_TYPE.as_bytes()),
            ("mimetypb", ODP_MIME_TYPE.as_bytes()),
        ]);
        for offset in 0..duplicate.len().saturating_sub(b"mimetypa".len()) {
            let name = &duplicate[offset..offset + b"mimetypa".len()];
            if name == b"mimetypa" || name == b"mimetypb" {
                duplicate[offset..offset + b"mimetype".len()].copy_from_slice(b"mimetype");
            }
        }
        assert_eq!(detect_mime_type_from_bytes(&duplicate).unwrap(), ZIP_MIME_TYPE);

        let truncated = &mixed[..mixed.len() / 2];
        assert_eq!(detect_mime_type_from_bytes(truncated).unwrap(), ZIP_MIME_TYPE);
    }

    #[test]
    #[cfg(any(feature = "office", feature = "hwpx", feature = "iwork", feature = "archives"))]
    fn odf_zip_preflight_rejects_excessive_entry_count() {
        let archive = build_zip(&[("content.txt", b"content")]);
        let default_limits = SecurityLimits::default();
        assert!(zip_central_directory_within_limits(
            &mut Cursor::new(&archive),
            &default_limits
        ));

        let restricted_limits = SecurityLimits {
            max_files_in_archive: 0,
            ..default_limits
        };
        assert!(!zip_central_directory_within_limits(
            &mut Cursor::new(archive),
            &restricted_limits
        ));
    }

    #[test]
    #[cfg(any(feature = "office", feature = "hwpx", feature = "iwork", feature = "archives"))]
    fn odf_extension_does_not_override_generic_zip_content() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("not-an-open-document.odt");
        std::fs::write(&path, build_zip(&[("content.txt", b"plain archive")])).unwrap();

        assert_eq!(detect_or_validate(path.to_str(), None).unwrap(), ZIP_MIME_TYPE);
    }

    #[test]
    fn test_detect_pst_from_bytes() {
        let pst_bytes: &[u8] = &[0x21, 0x42, 0x44, 0x4E, 0x00, 0x00, 0x00, 0x00];
        let mime = detect_mime_type_from_bytes(pst_bytes).unwrap();
        assert_eq!(mime, PST_MIME_TYPE, "Should detect PST from magic bytes");
    }

    #[test]
    fn test_list_supported_formats_not_empty() {
        let formats = list_supported_formats();
        assert!(!formats.is_empty(), "Supported formats list should not be empty");
    }

    #[test]
    fn supported_counts_are_derived_from_the_registry() {
        let extensions: HashSet<&str> = FORMATS
            .iter()
            .flat_map(|entry| entry.extensions.iter().copied())
            .collect();

        assert_eq!(SUPPORTED_FORMAT_COUNT, FORMATS.len());
        assert_eq!(SUPPORTED_EXTENSION_COUNT, extensions.len());
    }

    #[test]
    fn test_list_supported_formats_sorted() {
        let formats = list_supported_formats();
        let extensions: Vec<&str> = formats.iter().map(|f| f.extension.as_str()).collect();
        let mut sorted = extensions.clone();
        sorted.sort();
        assert_eq!(extensions, sorted, "Formats should be sorted by extension");
    }

    #[test]
    fn test_list_supported_formats_includes_common_formats() {
        // `list_supported_formats` now filters against the registered extractor set
        // (#308), so assertions for extensions gated behind optional Cargo features
        // only hold when those features are compiled in.
        let formats = list_supported_formats();
        let extensions: Vec<&str> = formats.iter().map(|f| f.extension.as_str()).collect();

        #[cfg(feature = "pdf")]
        assert!(extensions.contains(&"pdf"), "Should include pdf");
        assert!(extensions.contains(&"md"), "Should include md");
        #[cfg(feature = "office")]
        assert!(extensions.contains(&"docx"), "Should include docx");
        #[cfg(feature = "html")]
        assert!(extensions.contains(&"html"), "Should include html");
        assert!(extensions.contains(&"txt"), "Should include txt");
        assert!(extensions.contains(&"csv"), "Should include csv");
        assert!(extensions.contains(&"json"), "Should include json");
        #[cfg(any(feature = "excel", feature = "excel-wasm"))]
        assert!(extensions.contains(&"xlsx"), "Should include xlsx");
    }

    #[test]
    fn test_list_supported_formats_has_valid_mime_types() {
        let formats = list_supported_formats();
        for format in &formats {
            assert!(!format.mime_type.is_empty(), "MIME type should not be empty");
            assert!(format.mime_type.contains('/'), "MIME type should contain '/'");
        }
    }

    #[test]
    fn should_list_types_without_an_extension_and_the_aliases_of_each_type() {
        let formats = list_supported_formats();
        let source = formats
            .iter()
            .find(|format| format.mime_type == SOURCE_CODE_MIME_TYPE)
            .expect("text/x-source-code must be listed");
        assert_eq!(source.extension, "");
        assert_eq!(source.aliases, ["application/x-sh", "text/x-sh", "text/x-shellscript"]);

        let markdown = formats
            .iter()
            .find(|format| format.extension == "md")
            .expect("md must be listed");
        assert_eq!(markdown.aliases, ["text/x-markdown"]);
    }

    #[test]
    fn should_publish_each_alias_with_its_canonical_type() {
        let aliases = mime_aliases();
        assert_eq!(
            aliases.len(),
            FORMATS.iter().map(|entry| entry.aliases.len()).sum::<usize>()
        );
        assert!(aliases.contains(&("text/xml", "application/xml")));
        for (alias, canonical) in aliases {
            assert_eq!(canonical_mime_type(alias), Some(*canonical), "{alias}");
        }
        assert_eq!(
            canonical_mime_type(" Text/XML; charset=utf-8 "),
            Some("application/xml")
        );
        assert_eq!(canonical_mime_type("application/x-unknown"), None);
        assert_eq!(canonical_mime_type("image/*"), None);
    }

    #[test]
    fn should_keep_the_web_archive_type_of_a_file_that_reads_as_mail() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("page.mht");
        std::fs::write(
            &path,
            "From: <Saved>\r\nSubject: Saved page\r\nMIME-Version: 1.0\r\n\
             Content-Type: multipart/related; boundary=\"page\"\r\n\r\n--page--\r\n",
        )
        .unwrap();
        assert_eq!(detect_mime_type(&path, true).unwrap(), "multipart/related");
    }

    #[test]
    fn test_formats_registry_consistency() {
        for (ext, mime) in EXT_TO_MIME.iter() {
            assert!(
                SUPPORTED_MIME_TYPES.contains(mime),
                "Extension '{}' maps to MIME '{}' which is not in SUPPORTED_MIME_TYPES",
                ext,
                mime
            );
        }
    }

    #[test]
    fn test_formats_registry_mdx() {
        assert_eq!(EXT_TO_MIME.get("mdx"), Some(&"text/mdx"));
        assert!(SUPPORTED_MIME_TYPES.contains("text/mdx"));
        assert!(SUPPORTED_MIME_TYPES.contains("text/x-mdx"));
    }

    #[test]
    fn geographic_formats_use_their_canonical_mime_types() {
        assert_eq!(EXT_TO_MIME.get("kml"), Some(&"application/vnd.google-earth.kml+xml"));
        assert_eq!(EXT_TO_MIME.get("geojson"), Some(&"application/geo+json"));
        assert!(SUPPORTED_MIME_TYPES.contains("application/vnd.google-earth.kml+xml"));
        assert!(SUPPORTED_MIME_TYPES.contains("application/geo+json"));
    }

    #[test]
    fn test_formats_registry_aliases() {
        assert!(
            SUPPORTED_MIME_TYPES.contains("text/x-markdown"),
            "text/x-markdown alias"
        );
        assert!(SUPPORTED_MIME_TYPES.contains("text/json"), "text/json alias");
        assert!(SUPPORTED_MIME_TYPES.contains("text/yaml"), "text/yaml alias");
        assert!(SUPPORTED_MIME_TYPES.contains("text/xml"), "text/xml alias");
        assert!(SUPPORTED_MIME_TYPES.contains("application/xhtml+xml"), "xhtml alias");
        assert!(SUPPORTED_MIME_TYPES.contains("image/pjpeg"), "pjpeg alias");
        assert!(SUPPORTED_MIME_TYPES.contains("image/x-bmp"), "x-bmp alias");
        assert!(
            SUPPORTED_MIME_TYPES.contains("application/x-zip-compressed"),
            "zip alias"
        );
        assert!(SUPPORTED_MIME_TYPES.contains("text/rtf"), "rtf alias");
        assert!(SUPPORTED_MIME_TYPES.contains("text/x-typst"), "typst alias");
        assert!(SUPPORTED_MIME_TYPES.contains("text/x-python"), "Python source alias");
        assert!(SUPPORTED_MIME_TYPES.contains("text/x-r-source"), "R source alias");
        assert!(SUPPORTED_MIME_TYPES.contains("text/x-julia"), "Julia source alias");
    }

    const SOURCE_LANGUAGE_MIME_TYPES: [&str; 5] = [
        "text/x-python",
        "text/x-r-source",
        "text/x-julia",
        "text/vnd.graphviz",
        "text/x-plantuml",
    ];

    /// An alias validates to its canonical type and reaches the same extractor, whether the
    /// registry is asked for the alias or the canonical type (#229, #289).
    ///
    /// Formats without an extractor in this build are skipped. ~keep
    #[test]
    fn every_declared_alias_resolves_to_the_same_extractor_as_its_canonical_mime() {
        crate::extractors::ensure_initialized().expect("failed to initialize default extractors");
        let registry = crate::plugins::registry::get_document_extractor_registry();
        let registry = registry.read();
        let mut checked = 0;
        for format in FORMATS {
            for alias in format.aliases {
                assert_eq!(validate_mime_type(alias).unwrap(), format.mime_type, "{alias}");
                let Ok(canonical) = registry.get(format.mime_type) else {
                    continue;
                };
                let aliased = registry
                    .get(alias)
                    .unwrap_or_else(|error| panic!("{alias} resolves to no extractor: {error}"));
                assert_eq!(aliased.name(), canonical.name(), "{alias}");
                checked += 1;
            }
        }
        assert!(checked > 0, "the alias matrix must not pass vacuously");
    }

    #[test]
    fn source_language_types_stay_their_own_canonical_type() {
        crate::extractors::ensure_initialized().expect("failed to initialize default extractors");
        let registry = crate::plugins::registry::get_document_extractor_registry();
        let registry = registry.read();
        for mime_type in SOURCE_LANGUAGE_MIME_TYPES {
            assert_eq!(validate_mime_type(mime_type).unwrap(), mime_type);
            assert_eq!(
                registry.get(mime_type).is_ok(),
                cfg!(feature = "tree-sitter"),
                "{mime_type} requires tree-sitter"
            );
        }
    }

    // #1625: a caller with no MIME type who sends legacy-encoded (non-UTF-8) text, such as a
    // Windows-1252 CSV export, must not be refused when xberg's extractors can read it.
    #[test]
    fn should_detect_windows1252_text_as_plain_text() {
        // "name;city\r\nJosé;München\r\n" encoded as Windows-1252 (0xE9 = 'é', 0xFC = 'ü').
        let windows_1252 = b"name;city\r\nJos\xe9;M\xfcnchen\r\n";

        assert_eq!(detect_mime_type_from_bytes(windows_1252).unwrap(), PLAIN_TEXT_MIME_TYPE);
    }

    #[test]
    fn should_still_detect_utf8_text_as_plain_text() {
        let utf8 = "name;city\r\nJosé;München\r\n".as_bytes();

        assert_eq!(detect_mime_type_from_bytes(utf8).unwrap(), PLAIN_TEXT_MIME_TYPE);
    }

    #[test]
    fn should_reject_non_utf8_binary_content_not_recognized_as_a_known_format() {
        // Bytes chosen to defeat both signals a too-eager fallback might rely on: an
        // encoding that maps every byte (so decoding alone "succeeds" without error)
        // and a low but nonzero share of ASCII, so the input still is not text.
        let binary: Vec<u8> = (0u8..=255).cycle().take(600).collect();
        assert!(std::str::from_utf8(&binary).is_err(), "fixture must not be valid UTF-8");

        let result = detect_mime_type_from_bytes(&binary);
        assert!(
            matches!(result, Err(XbergError::UnsupportedFormat(_))),
            "expected UnsupportedFormat, got {result:?}"
        );
    }

    // The fixture above carries NUL bytes, so it is rejected by the NUL guard before the byte
    // ratio is ever computed -- it cannot show that the ratio itself discriminates. This one
    // omits NUL so that the ratio is the only thing left to reject it. ~keep
    #[test]
    fn should_reject_nul_free_binary_content_on_the_printable_byte_ratio_alone() {
        let binary: Vec<u8> = (1u8..=255).cycle().take(600).collect();
        assert!(
            !binary.contains(&0),
            "fixture must exercise the ratio, not the NUL guard"
        );
        assert!(!looks_like_legacy_encoded_text(&binary));

        let result = detect_mime_type_from_bytes(&binary);
        assert!(
            matches!(result, Err(XbergError::UnsupportedFormat(_))),
            "expected UnsupportedFormat, got {result:?}"
        );
    }

    // #1625: curly quotes are the commonest sign that a file is Windows-1252 rather than
    // ISO-8859-1, and they live in `0x80..=0x9F`. A short sentence holding one pair of them
    // must still read as text. ~keep
    #[test]
    fn should_detect_windows1252_curly_quotes_as_plain_text() {
        let windows_1252 = b"He said \x93hello\x94 to Jos\xe9 and left.\r\n";

        assert_eq!(detect_mime_type_from_bytes(windows_1252).unwrap(), PLAIN_TEXT_MIME_TYPE);
    }

    /// A text format that opens with a tag or a comment keeps the type its extension names.
    #[test]
    fn a_leading_tag_or_comment_does_not_change_the_type_of_a_text_format() {
        let directory = tempdir().unwrap();
        let comment: &[u8] = b"<!-- lint off -->\n\n# Title\n";
        let tag: &[u8] = b"<p align=\"center\">\n\n# Title\n";
        for (name, content, expected) in [
            ("readme.md", comment, "text/markdown"),
            ("aligned.md", tag, "text/markdown"),
            ("page.mdx", comment, "text/mdx"),
            ("notes.rst", comment, "text/prs.fallenstein.rst"),
            ("notes.org", tag, "text/org"),
            ("drawing.svg", comment, "image/svg+xml"),
            ("data.xml", comment, XML_MIME_TYPE),
            ("page.html", comment, HTML_MIME_TYPE),
            ("page.txt", tag, HTML_MIME_TYPE),
            ("page.bin", tag, HTML_MIME_TYPE),
        ] {
            let path = directory.path().join(name);
            std::fs::write(&path, content).unwrap();
            let mut file = File::open(&path).unwrap();
            let policy = crate::core::config::MimeDetectionPolicy::PreferContent;
            let limits = SecurityLimits::default();

            let by_path = detect_or_validate_file(&path, &mut file, None, policy, &limits).unwrap();
            let by_bytes = detect_or_validate_bytes(content, Some(name), None, policy, &limits).unwrap();

            assert_eq!(by_path, expected, "{name} by path");
            assert_eq!(by_bytes, expected, "{name} by bytes");
        }
    }

    /// The sniffed prefix of a file may end inside a character; the file is still text.
    #[test]
    fn a_character_cut_by_the_sniffed_prefix_does_not_change_the_type() {
        let directory = tempdir().unwrap();
        for lead in ["", "a", "ab"] {
            let content = format!("{lead}{}", "\u{3042}".repeat(3000));
            let path = directory.path().join("extensionless");
            std::fs::write(&path, &content).unwrap();
            let mut file = File::open(&path).unwrap();
            let policy = crate::core::config::MimeDetectionPolicy::ContentOnly;

            let detected = detect_or_validate_file(&path, &mut file, None, policy, &SecurityLimits::default()).unwrap();

            assert_eq!(detected, PLAIN_TEXT_MIME_TYPE, "lead of {} bytes", lead.len());
        }
    }

    /// GeoJSON is told apart from JSON by the same rule whatever the file's length.
    #[test]
    fn a_long_geojson_file_is_typed_like_its_bytes() {
        let directory = tempdir().unwrap();
        let filler = "x".repeat(3 * MIME_SNIFF_LENGTH);
        for (content, expected) in [
            (
                format!(r#"{{"name":"{filler}","type":"FeatureCollection","features":[]}}"#),
                GEOJSON_MIME_TYPE,
            ),
            (
                format!(r#"{{"name":"{filler}","type":"FeatureCollection","features":{{}}}}"#),
                JSON_MIME_TYPE,
            ),
            (format!(r#"{{"name":"{filler}","items":[]}}"#), JSON_MIME_TYPE),
        ] {
            let path = directory.path().join("data.json");
            std::fs::write(&path, &content).unwrap();
            let mut file = File::open(&path).unwrap();
            let policy = crate::core::config::MimeDetectionPolicy::PreferContent;
            let limits = SecurityLimits::default();

            let by_path = detect_or_validate_file(&path, &mut file, None, policy, &limits).unwrap();
            let by_bytes =
                detect_or_validate_bytes(content.as_bytes(), Some("data.json"), None, policy, &limits).unwrap();

            assert_eq!(by_path, expected);
            assert_eq!(by_bytes, expected);
        }
    }

    #[cfg(any(feature = "archives", feature = "email", feature = "office"))]
    #[test]
    fn a_text_member_named_as_a_binary_format_stays_text() {
        let limits = SecurityLimits::default();
        let typed = ["export.xls", "data.csv", "data"].map(|name| member_mime_type(name, b"a,b\n1,2\n", None, &limits));

        assert_eq!(
            typed.each_ref().map(Option::as_deref),
            [Some(PLAIN_TEXT_MIME_TYPE), Some("text/csv"), Some(PLAIN_TEXT_MIME_TYPE)]
        );
    }

    #[cfg(any(feature = "archives", feature = "email", feature = "office"))]
    #[test]
    fn a_member_that_opens_with_a_comment_keeps_the_type_of_its_name() {
        let limits = SecurityLimits::default();
        let typed = ["readme.md", "drawing.svg", "page.bin"]
            .map(|name| member_mime_type(name, b"<!-- lint off -->\n\n# Title\n", None, &limits));

        assert_eq!(
            typed.each_ref().map(Option::as_deref),
            [Some("text/markdown"), Some("image/svg+xml"), Some(HTML_MIME_TYPE)]
        );
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "mime/declared_type_tests.rs"]
mod declared_type_tests;
