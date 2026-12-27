//! ASCII and binary DXF (AutoCAD Drawing Exchange Format) extractor.
//!
//! An ASCII DXF file is a stream of group-code and value line pairs; a binary DXF file
//! carries the same pairs as typed binary values after a 22-byte sentinel. This reader keeps the text
//! a drawing carries (`TEXT`, `MTEXT`, `ATTRIB`, `ATTDEF` and `DIMENSION` override text),
//! the layer table, entity-type counts, `INSERT` block references and a few `HEADER`
//! variables, and ignores geometry. Block references are counted, never expanded, so a
//! block that inserts itself cannot amplify the output.
//!
//! The reader is bounded: input above `max_content_size` is rejected, entity records past
//! `MAX_ENTITIES` are counted but not read, and the layer, entity-type and block-name
//! tables and the listed text are capped. A malformed pair stops the read with a warning
//! and keeps what was read before it. A binary group code whose value width is unknown also
//! stops the read, and a string or chunk that runs past the end of the data is truncated input.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::mime::{DXF_MIME_TYPE, looks_like_ascii_dxf};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::ProcessingWarning;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata::{DxfMetadata, FormatMetadata, Metadata, finite_numbers};
use async_trait::async_trait;
use std::borrow::Cow;
use std::collections::BTreeMap;

mod binary;
use binary::{BINARY_DXF_PREAMBLE_BYTES, BinaryNext, BinaryReader};

const WARNING_SOURCE: &str = "dxf";
const BINARY_DXF_SENTINEL: &[u8] = b"AutoCAD Binary DXF";
const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";
const MAX_ENTITIES: usize = 5_000_000;
const MAX_LISTED_TEXTS: usize = 1000;
const MAX_TEXT_BYTES: usize = 1024;
const MAX_LAYERS: usize = 10_000;
const MAX_ENTITY_TYPES: usize = 1000;
const MAX_BLOCK_NAMES: usize = 10_000;
const MAX_RAW_TEXT_BYTES: usize = 65_536;
const MAX_NAME_BYTES: usize = 256;
const UTF8_VERSION_FLOOR: &str = "AC1021";
const DEFAULT_LAYER: &str = "0";
const DEFAULT_CODE_PAGE: &encoding_rs::Encoding = encoding_rs::WINDOWS_1252;
const UNSET_EXTENT_MAGNITUDE: f64 = 1e19;
const OTHER_BUCKET: &str = "(other)";

#[derive(Debug, Clone, Copy)]
struct DxfLimits {
    max_content_bytes: usize,
    max_entities: usize,
    max_listed_texts: usize,
    max_text_bytes: usize,
    max_layers: usize,
}

impl DxfLimits {
    fn with_content_limit(max_content_bytes: usize) -> Self {
        Self {
            max_content_bytes,
            max_entities: MAX_ENTITIES,
            max_listed_texts: MAX_LISTED_TEXTS,
            max_text_bytes: MAX_TEXT_BYTES,
            max_layers: MAX_LAYERS,
        }
    }
}

fn parse_error(message: impl Into<String>) -> crate::error::XbergError {
    crate::error::XbergError::parsing(message.into())
}

fn warn(message: String) -> ProcessingWarning {
    ProcessingWarning {
        source: Cow::Borrowed(WARNING_SOURCE),
        message: Cow::Owned(message),
    }
}

enum NextPair<'a> {
    Pair(i32, &'a [u8]),
    End,
    Dangling,
    BadCode,
}

struct PairReader<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> PairReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data: data.strip_prefix(UTF8_BOM).unwrap_or(data).trim_ascii_start(),
            position: 0,
        }
    }

    /// Splits on LF, CRLF and bare CR, the three line endings DXF writers produce.
    fn next_line(&mut self) -> Option<&'a [u8]> {
        if self.position >= self.data.len() {
            return None;
        }
        let rest = &self.data[self.position..];
        match rest.iter().position(|byte| *byte == b'\n' || *byte == b'\r') {
            Some(index) => {
                let mut advance = index + 1;
                if rest[index] == b'\r' && rest.get(index + 1) == Some(&b'\n') {
                    advance += 1;
                }
                self.position += advance;
                Some(&rest[..index])
            }
            None => {
                self.position = self.data.len();
                Some(rest)
            }
        }
    }

    fn next_pair(&mut self) -> NextPair<'a> {
        let Some(code_line) = self.next_line() else {
            return NextPair::End;
        };
        let code_text = std::str::from_utf8(code_line).map(str::trim).unwrap_or("");
        let Some(value) = self.next_line() else {
            if code_text.is_empty() {
                return NextPair::End;
            }
            return NextPair::Dangling;
        };
        match code_text.parse::<i32>() {
            Ok(code) => NextPair::Pair(code, value),
            Err(_) => NextPair::BadCode,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    None,
    Unnamed,
    Header,
    Tables,
    Blocks,
    Entities,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeaderVariable {
    AcadVer,
    CodePage,
    InsUnits,
    ExtMin,
    ExtMax,
    Ignored,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TextEntity {
    kind: String,
    layer: String,
    tag: Option<String>,
    block: Option<String>,
    text: String,
}

#[derive(Debug, Default)]
struct DxfSummary {
    version: Option<String>,
    code_page: Option<String>,
    units: Option<i32>,
    bounds: Option<[f64; 4]>,
    entity_types: BTreeMap<String, usize>,
    layers: BTreeMap<String, usize>,
    inserts: BTreeMap<String, usize>,
    texts: Vec<TextEntity>,
    text_total: usize,
    records_seen: usize,
    records_read: usize,
    warnings: Vec<String>,
}

#[derive(Default)]
struct Pending {
    kind: String,
    layer: Option<String>,
    text: String,
    text_truncated: bool,
    tag: Option<String>,
    name: Option<String>,
}

fn is_text_kind(kind: &str) -> bool {
    matches!(kind, "TEXT" | "MTEXT" | "ATTRIB" | "ATTDEF" | "DIMENSION")
}

fn truncate_at_boundary(text: &mut String, max_bytes: usize) -> bool {
    if text.len() <= max_bytes {
        return false;
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    true
}

fn append_capped(target: &mut String, addition: &str, max_bytes: usize) -> bool {
    let room = max_bytes.saturating_sub(target.len());
    if addition.len() <= room {
        target.push_str(addition);
        return false;
    }
    let mut end = room;
    while !addition.is_char_boundary(end) {
        end -= 1;
    }
    target.push_str(&addition[..end]);
    true
}

fn bump(map: &mut BTreeMap<String, usize>, key: &str, by: usize, cap: usize) -> bool {
    if let Some(count) = map.get_mut(key) {
        *count += by;
        return true;
    }
    if map.len() < cap {
        map.insert(key.to_string(), by);
        return true;
    }
    false
}

fn encoding_for_code_page(code_page: &str) -> &'static encoding_rs::Encoding {
    let label = match code_page.trim().to_ascii_uppercase().as_str() {
        "ANSI_1250" => "windows-1250",
        "ANSI_1251" => "windows-1251",
        "ANSI_1252" => "windows-1252",
        "ANSI_1253" => "windows-1253",
        "ANSI_1254" => "windows-1254",
        "ANSI_1255" => "windows-1255",
        "ANSI_1256" => "windows-1256",
        "ANSI_1257" => "windows-1257",
        "ANSI_1258" => "windows-1258",
        "ANSI_874" => "windows-874",
        "ANSI_932" => "shift_jis",
        "ANSI_936" => "gbk",
        "ANSI_949" => "euc-kr",
        "ANSI_950" => "big5",
        "DOS866" => "ibm866",
        "UTF-8" | "UTF8" => "utf-8",
        _ => return DEFAULT_CODE_PAGE,
    };
    encoding_rs::Encoding::for_label(label.as_bytes()).unwrap_or(DEFAULT_CODE_PAGE)
}

/// Reads up to the next `;` and returns the text and the index after it.
fn read_until_semicolon(characters: &[char], start: usize) -> (String, usize) {
    let end = characters[start.min(characters.len())..]
        .iter()
        .position(|character| *character == ';')
        .map_or(characters.len(), |offset| start + offset);
    (characters[start.min(end)..end].iter().collect(), end + 1)
}

/// Decodes the four hex digits of a `\U+XXXX` escape that start at `start`.
fn unicode_escape(characters: &[char], start: usize) -> Option<char> {
    let digits: String = characters.iter().skip(start).take(4).collect();
    if digits.chars().count() != 4 {
        return None;
    }
    u32::from_str_radix(&digits, 16).ok().and_then(char::from_u32)
}

/// Strips the inline formatting `MTEXT` carries and resolves the `%%` and `\U+` escapes.
fn clean_text(raw: &str) -> String {
    let characters: Vec<char> = raw.chars().collect();
    let mut output = String::with_capacity(raw.len());
    let mut index = 0;
    while index < characters.len() {
        let current = characters[index];
        match current {
            '{' | '}' => index += 1,
            '%' if characters.get(index + 1) == Some(&'%') => {
                let replacement = match characters.get(index + 2).map(char::to_ascii_lowercase) {
                    Some('d') => Some("\u{00B0}"),
                    Some('p') => Some("\u{00B1}"),
                    Some('c') => Some("\u{2300}"),
                    Some('u') | Some('o') | Some('k') => Some(""),
                    _ => None,
                };
                match replacement {
                    Some(text) => {
                        output.push_str(text);
                        index += 3;
                    }
                    None => {
                        output.push(current);
                        index += 1;
                    }
                }
            }
            '\\' => {
                let Some(&code) = characters.get(index + 1) else {
                    index += 1;
                    continue;
                };
                index += 2;
                match code {
                    'P' | 'X' => output.push('\n'),
                    '~' => output.push(' '),
                    '\\' | '{' | '}' => output.push(code),
                    'U' if characters.get(index) == Some(&'+') => match unicode_escape(&characters, index + 1) {
                        Some(decoded) => {
                            output.push(decoded);
                            index += 5;
                        }
                        None => output.push('U'),
                    },
                    'S' => {
                        let (body, next) = read_until_semicolon(&characters, index);
                        output.extend(
                            body.chars()
                                .map(|part| if part == '^' || part == '#' { '/' } else { part }),
                        );
                        index = next;
                    }
                    'f' | 'F' | 'H' | 'C' | 'c' | 'T' | 'Q' | 'W' | 'A' | 'p' => {
                        index = read_until_semicolon(&characters, index).1;
                    }
                    'L' | 'l' | 'O' | 'o' | 'K' | 'k' | 'N' => {}
                    other => output.push(other),
                }
            }
            _ => {
                output.push(current);
                index += 1;
            }
        }
    }
    output
}

struct Parser {
    limits: DxfLimits,
    summary: DxfSummary,
    section: Section,
    header_variable: Option<HeaderVariable>,
    extent_min: [Option<f64>; 2],
    extent_max: [Option<f64>; 2],
    pending: Option<Pending>,
    current_block: Option<String>,
    current_insert: Option<String>,
    layer_overflow: usize,
    type_overflow: usize,
    block_overflow: usize,
    truncated_texts: usize,
}

impl Parser {
    fn new(limits: DxfLimits) -> Self {
        Self {
            limits,
            summary: DxfSummary::default(),
            section: Section::None,
            header_variable: None,
            extent_min: [None; 2],
            extent_max: [None; 2],
            pending: None,
            current_block: None,
            current_insert: None,
            layer_overflow: 0,
            type_overflow: 0,
            block_overflow: 0,
            truncated_texts: 0,
        }
    }

    /// DXF written for R2007 and later is UTF-8; earlier files use the `$DWGCODEPAGE` code page.
    fn decode<'a>(&self, bytes: &'a [u8]) -> Cow<'a, str> {
        let utf8_version = self
            .summary
            .version
            .as_deref()
            .is_some_and(|version| version >= UTF8_VERSION_FLOOR);
        if utf8_version {
            return String::from_utf8_lossy(bytes);
        }
        let encoding = match self.summary.code_page.as_deref() {
            Some(code_page) => encoding_for_code_page(code_page),
            None => {
                if let Ok(text) = std::str::from_utf8(bytes) {
                    return Cow::Borrowed(text);
                }
                DEFAULT_CODE_PAGE
            }
        };
        encoding.decode_without_bom_handling(bytes).0
    }

    fn decode_name(&self, bytes: &[u8]) -> String {
        let mut name = self.decode(bytes).trim().to_string();
        truncate_at_boundary(&mut name, MAX_NAME_BYTES);
        name
    }

    fn add_layer(&mut self, name: &str, count: usize) {
        if !bump(&mut self.summary.layers, name, count, self.limits.max_layers) {
            self.layer_overflow += 1;
        }
    }

    fn handle_header_pair(&mut self, code: i32, value: &[u8]) {
        if code == 9 {
            self.header_variable = Some(match self.decode(value).trim() {
                "$ACADVER" => HeaderVariable::AcadVer,
                "$DWGCODEPAGE" => HeaderVariable::CodePage,
                "$INSUNITS" => HeaderVariable::InsUnits,
                "$EXTMIN" => HeaderVariable::ExtMin,
                "$EXTMAX" => HeaderVariable::ExtMax,
                _ => HeaderVariable::Ignored,
            });
            return;
        }
        let text = self.decode(value).trim().to_string();
        match (self.header_variable, code) {
            (Some(HeaderVariable::AcadVer), 1) => self.summary.version = Some(text),
            (Some(HeaderVariable::CodePage), 3) => self.summary.code_page = Some(text),
            (Some(HeaderVariable::InsUnits), 70) => self.summary.units = text.parse().ok(),
            (Some(HeaderVariable::ExtMin), 10 | 20) => {
                self.extent_min[usize::from(code == 20)] = text.parse().ok();
            }
            (Some(HeaderVariable::ExtMax), 10 | 20) => {
                self.extent_max[usize::from(code == 20)] = text.parse().ok();
            }
            _ => {}
        }
    }

    fn handle_entity_pair(&mut self, code: i32, value: &[u8]) {
        let Some(pending) = self.pending.as_ref() else {
            return;
        };
        let kind_is_mtext = pending.kind == "MTEXT";
        let text_kind = is_text_kind(&pending.kind);
        match code {
            8 => {
                let layer = self.decode_name(value);
                if let Some(pending) = self.pending.as_mut() {
                    pending.layer = Some(layer);
                }
            }
            2 => {
                let name = self.decode_name(value);
                if let Some(pending) = self.pending.as_mut() {
                    if pending.kind == "ATTRIB" || pending.kind == "ATTDEF" {
                        pending.tag = Some(name);
                    } else {
                        pending.name = Some(name);
                    }
                }
            }
            1 | 3 if text_kind && (code == 1 || kind_is_mtext) => {
                let decoded = self.decode(value).into_owned();
                if let Some(pending) = self.pending.as_mut() {
                    if !kind_is_mtext {
                        pending.text.clear();
                    }
                    if append_capped(&mut pending.text, &decoded, MAX_RAW_TEXT_BYTES) {
                        pending.text_truncated = true;
                    }
                }
            }
            _ => {}
        }
    }

    fn start_record(&mut self, kind: &str) {
        match self.section {
            Section::Tables => {}
            Section::Blocks | Section::Entities => {
                self.summary.records_seen += 1;
                if self.summary.records_seen > self.limits.max_entities {
                    return;
                }
                self.summary.records_read += 1;
            }
            _ => return,
        }
        let mut kind = kind.to_string();
        truncate_at_boundary(&mut kind, MAX_NAME_BYTES);
        self.pending = Some(Pending {
            kind,
            ..Pending::default()
        });
    }

    fn finish_record(&mut self) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        match self.section {
            Section::Tables => {
                if pending.kind == "LAYER"
                    && let Some(name) = pending.name.as_deref()
                {
                    self.add_layer(name, 0);
                }
            }
            Section::Blocks | Section::Entities => self.finish_entity(pending),
            _ => {}
        }
    }

    fn finish_entity(&mut self, pending: Pending) {
        match pending.kind.as_str() {
            "BLOCK" => {
                self.current_block = pending.name;
                self.current_insert = None;
                return;
            }
            "ENDBLK" => {
                self.current_block = None;
                self.current_insert = None;
                return;
            }
            "SEQEND" => {
                self.current_insert = None;
                return;
            }
            _ => {}
        }
        if !bump(&mut self.summary.entity_types, &pending.kind, 1, MAX_ENTITY_TYPES) {
            self.type_overflow += 1;
            bump(&mut self.summary.entity_types, OTHER_BUCKET, 1, usize::MAX);
        }
        let layer = pending.layer.clone().unwrap_or_else(|| DEFAULT_LAYER.to_string());
        self.add_layer(&layer, 1);

        let block = match pending.kind.as_str() {
            "ATTRIB" => self.current_insert.clone(),
            _ => self.current_block.clone(),
        };
        match pending.kind.as_str() {
            "INSERT" => {
                if let Some(name) = pending.name.as_deref()
                    && !bump(&mut self.summary.inserts, name, 1, MAX_BLOCK_NAMES)
                {
                    self.block_overflow += 1;
                }
                self.current_insert = pending.name.clone();
            }
            "ATTRIB" => {}
            _ => self.current_insert = None,
        }

        if !is_text_kind(&pending.kind) {
            return;
        }
        if pending.text_truncated {
            self.truncated_texts += 1;
        }
        let mut text = clean_text(&pending.text).trim().to_string();
        if (pending.kind == "DIMENSION" && text == "<>") || text.is_empty() {
            return;
        }
        if truncate_at_boundary(&mut text, self.limits.max_text_bytes) {
            self.truncated_texts += 1;
        }
        self.summary.text_total += 1;
        if self.summary.texts.len() < self.limits.max_listed_texts {
            self.summary.texts.push(TextEntity {
                kind: pending.kind,
                layer,
                tag: pending.tag,
                block,
                text,
            });
        }
    }

    fn handle_zero(&mut self, value: &[u8]) -> bool {
        self.finish_record();
        let word = self.decode(value).trim().to_string();
        match word.as_str() {
            "SECTION" => self.section = Section::Unnamed,
            "ENDSEC" => {
                self.section = Section::None;
                self.header_variable = None;
            }
            "EOF" => return true,
            _ => self.start_record(&word),
        }
        false
    }

    fn handle_group(&mut self, code: i32, value: &[u8]) -> bool {
        if code == 0 {
            return self.handle_zero(value);
        }
        self.handle_pair(code, value);
        false
    }

    fn handle_pair(&mut self, code: i32, value: &[u8]) {
        if self.section == Section::Unnamed {
            if code == 2 {
                self.section = match self.decode(value).trim().to_ascii_uppercase().as_str() {
                    "HEADER" => Section::Header,
                    "TABLES" => Section::Tables,
                    "BLOCKS" => Section::Blocks,
                    "ENTITIES" => Section::Entities,
                    _ => Section::Other,
                };
            }
            return;
        }
        if self.section == Section::Header {
            self.handle_header_pair(code, value);
        } else {
            self.handle_entity_pair(code, value);
        }
    }

    fn finish(mut self, reached_eof: bool) -> DxfSummary {
        if reached_eof || self.summary.warnings.is_empty() {
            self.finish_record();
        }
        if !reached_eof && self.summary.warnings.is_empty() {
            self.summary
                .warnings
                .push("DXF data ends without an EOF marker".to_string());
        }
        let limits = self.limits;
        let summary = &mut self.summary;
        if summary.records_seen > summary.records_read {
            summary.warnings.push(format!(
                "DXF holds {} entity records; only the first {} were read",
                summary.records_seen, limits.max_entities
            ));
        }
        if self.layer_overflow > 0 {
            summary.warnings.push(format!(
                "{} layer names were not tracked after the limit of {}",
                self.layer_overflow, limits.max_layers
            ));
        }
        if self.type_overflow > 0 {
            summary.warnings.push(format!(
                "{} entities of further types are counted as {OTHER_BUCKET} after {MAX_ENTITY_TYPES} types",
                self.type_overflow
            ));
        }
        if self.block_overflow > 0 {
            summary.warnings.push(format!(
                "{} block references were not tracked after {MAX_BLOCK_NAMES} block names",
                self.block_overflow
            ));
        }
        if summary.text_total > summary.texts.len() {
            summary.warnings.push(format!(
                "DXF holds {} text entities; only the first {} are listed",
                summary.text_total,
                summary.texts.len()
            ));
        }
        if self.truncated_texts > 0 {
            summary.warnings.push(format!(
                "{} text entities were cut at the text size limit",
                self.truncated_texts
            ));
        }
        let [Some(min_x), Some(min_y)] = self.extent_min else {
            return self.summary;
        };
        let [Some(max_x), Some(max_y)] = self.extent_max else {
            return self.summary;
        };
        let bounds = [min_x, min_y, max_x, max_y];
        if bounds
            .iter()
            .all(|value| value.is_finite() && value.abs() < UNSET_EXTENT_MAGNITUDE)
        {
            self.summary.bounds = Some(bounds);
        }
        self.summary
    }
}

fn parse_dxf(content: &[u8], limits: &DxfLimits) -> Result<DxfSummary> {
    if content.len() > limits.max_content_bytes {
        return Err(parse_error(format!(
            "DXF file is {} bytes, above the {} byte content limit",
            content.len(),
            limits.max_content_bytes
        )));
    }
    if content.starts_with(BINARY_DXF_SENTINEL) {
        return parse_binary_dxf(content, limits);
    }
    if !looks_like_ascii_dxf(content) {
        return Err(parse_error("Not a DXF file: expected a `0` / `SECTION` start"));
    }

    let mut parser = Parser::new(*limits);
    let mut reader = PairReader::new(content);
    let mut reached_eof = false;
    loop {
        match reader.next_pair() {
            NextPair::End => break,
            NextPair::Dangling => {
                parser.pending = None;
                parser
                    .summary
                    .warnings
                    .push("DXF data ends with a group code that has no value".to_string());
                break;
            }
            NextPair::BadCode => {
                parser.pending = None;
                parser
                    .summary
                    .warnings
                    .push("DXF data holds a group code that is not a number; reading stopped there".to_string());
                break;
            }
            NextPair::Pair(code, value) => {
                if parser.handle_group(code, value) {
                    reached_eof = true;
                    break;
                }
            }
        }
    }
    Ok(parser.finish(reached_eof))
}

fn parse_binary_dxf(content: &[u8], limits: &DxfLimits) -> Result<DxfSummary> {
    if content.len() < BINARY_DXF_PREAMBLE_BYTES {
        return Err(parse_error("Binary DXF data ends inside its sentinel"));
    }
    if !content.starts_with(b"AutoCAD Binary DXF\r\n\x1a\0") {
        return Err(parse_error("Not a binary DXF file: the sentinel is incomplete"));
    }
    let mut parser = Parser::new(*limits);
    let mut reader = BinaryReader::new(content);
    let mut reached_eof = false;
    loop {
        match reader.next_pair() {
            BinaryNext::End => break,
            BinaryNext::Truncated => {
                parser
                    .summary
                    .warnings
                    .push("Binary DXF data ends inside a group code or its value".to_string());
                break;
            }
            BinaryNext::UnknownCode(code) => {
                // The record before the unknown code is complete, unlike one cut inside a value.
                parser.finish_record();
                parser.pending = None;
                parser.summary.warnings.push(format!(
                    "Binary DXF holds group code {code}, whose value size is unknown; reading stopped there"
                ));
                break;
            }
            BinaryNext::Pair(code) => {
                if parser.handle_group(code, &reader.value) {
                    reached_eof = true;
                    break;
                }
            }
        }
    }
    Ok(parser.finish(reached_eof))
}

fn version_name(version: &str) -> Option<&'static str> {
    Some(match version {
        "AC1006" => "R10",
        "AC1009" => "R11/R12",
        "AC1012" => "R13",
        "AC1014" => "R14",
        "AC1015" => "AutoCAD 2000",
        "AC1018" => "AutoCAD 2004",
        "AC1021" => "AutoCAD 2007",
        "AC1024" => "AutoCAD 2010",
        "AC1027" => "AutoCAD 2013",
        "AC1032" => "AutoCAD 2018",
        _ => return None,
    })
}

fn units_name(units: i32) -> Option<&'static str> {
    Some(match units {
        0 => "unitless",
        1 => "inches",
        2 => "feet",
        3 => "miles",
        4 => "millimeters",
        5 => "centimeters",
        6 => "meters",
        7 => "kilometers",
        _ => return None,
    })
}

fn format_number(value: f64) -> String {
    format!("{value}")
}

fn count_rows(header: [&str; 2], counts: &BTreeMap<String, usize>) -> Vec<Vec<String>> {
    let mut rows = vec![header.map(String::from).to_vec()];
    rows.extend(counts.iter().map(|(name, count)| vec![name.clone(), count.to_string()]));
    rows
}

fn header_entries(summary: &DxfSummary, entity_count: usize) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    if let Some(version) = &summary.version {
        let label = version_name(version).map_or_else(|| version.clone(), |name| format!("{version} ({name})"));
        entries.push(("Version".to_string(), label));
    }
    if let Some(units) = summary.units {
        let label = units_name(units).map_or_else(|| units.to_string(), str::to_string);
        entries.push(("Units".to_string(), label));
    }
    if let Some([min_x, min_y, max_x, max_y]) = summary.bounds {
        entries.push((
            "Extents".to_string(),
            format!(
                "X {} to {}, Y {} to {}",
                format_number(min_x),
                format_number(max_x),
                format_number(min_y),
                format_number(max_y)
            ),
        ));
    }
    entries.push(("Layers".to_string(), summary.layers.len().to_string()));
    entries.push(("Entities".to_string(), entity_count.to_string()));
    entries.push(("Text entities".to_string(), summary.text_total.to_string()));
    entries
}

fn build_document(summary: &DxfSummary) -> InternalDocument {
    let entity_count: usize = summary.entity_types.values().sum();
    let mut builder = InternalDocumentBuilder::new("dxf");
    builder.push_title("DXF drawing", None, None);

    let entries = header_entries(summary, entity_count);
    builder.push_metadata_block(&entries, None);

    if !summary.layers.is_empty() {
        builder.push_heading(2, "Layers", None, None);
        builder.push_table_from_cells(&count_rows(["Layer", "Entities"], &summary.layers), None, None);
    }
    if !summary.entity_types.is_empty() {
        builder.push_heading(2, "Entity types", None, None);
        builder.push_table_from_cells(&count_rows(["Type", "Count"], &summary.entity_types), None, None);
    }
    if !summary.inserts.is_empty() {
        builder.push_heading(2, "Block references", None, None);
        builder.push_table_from_cells(&count_rows(["Block", "Inserts"], &summary.inserts), None, None);
    }
    if !summary.texts.is_empty() {
        builder.push_heading(
            2,
            &format!("Text ({} of {})", summary.texts.len(), summary.text_total),
            None,
            None,
        );
        let mut rows = vec![["Type", "Layer", "Tag", "Block", "Text"].map(String::from).to_vec()];
        for entity in &summary.texts {
            rows.push(vec![
                entity.kind.clone(),
                entity.layer.clone(),
                entity.tag.clone().unwrap_or_default(),
                entity.block.clone().unwrap_or_default(),
                entity.text.replace(['\n', '\r'], " "),
            ]);
        }
        builder.push_table_from_cells(&rows, None, None);
    }

    let counts = |counts: &BTreeMap<String, usize>| {
        counts
            .iter()
            .map(|(name, count)| (name.clone(), *count as u64))
            .collect()
    };
    let dxf_metadata = DxfMetadata {
        version: summary.version.clone(),
        code_page: summary.code_page.clone(),
        units: summary.units,
        bounds: summary.bounds.and_then(finite_numbers),
        entity_count: entity_count as u64,
        entity_types: counts(&summary.entity_types),
        layers: counts(&summary.layers),
        block_references: counts(&summary.inserts),
        text_entity_count: summary.text_total as u64,
    };
    builder.set_metadata(Metadata {
        format: Some(FormatMetadata::Dxf(dxf_metadata)),
        ..Default::default()
    });
    for message in &summary.warnings {
        builder.add_warning(warn(message.clone()));
    }
    builder.build()
}

/// ASCII and binary DXF extractor.
#[cfg_attr(alef, alef(skip))]
pub struct DxfExtractor;

impl DxfExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for DxfExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for DxfExtractor {
    fn name(&self) -> &str {
        "dxf-extractor"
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
impl InternalDocumentExtractor for DxfExtractor {
    #[cfg_attr(alef, alef(skip))]
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let limits = config.security_limits.clone().unwrap_or_default();
        let summary = parse_dxf(content, &DxfLimits::with_content_limit(limits.max_content_size))?;
        let mut doc = build_document(&summary);
        doc.mime_type = mime_type.to_string();
        Ok(doc)
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[DXF_MIME_TYPE]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
#[path = "dxf_tests.rs"]
mod tests;
