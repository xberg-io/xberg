//! IFC and STEP (ISO 10303-21 "Part 21" exchange file) extractor.
//!
//! Both formats share the Part 21 text encoding: a `HEADER` section of `FILE_DESCRIPTION`,
//! `FILE_NAME` and `FILE_SCHEMA` records and a `DATA` section of `#id = KEYWORD(...)`
//! instances. A bounded lexer and parameter parser read the instances; the extractor keeps
//! the header, entity-type counts and the text-bearing entities and ignores geometry:
//!
//! * IFC: the project, site, building, storey and space names, the names of the other
//!   building elements, units, and the `IFCPROPERTYSET` / `IFCPROPERTYSINGLEVALUE` pairs
//!   with the elements they are attached to.
//! * STEP: `PRODUCT` names and the assembly relations between products.
//!
//! The reader is bounded: input above `max_content_size` is rejected, instances past
//! `max_entities` are counted but not read, parameter lists nest to a fixed depth, each
//! instance holds a fixed number of values, and long strings are cut. A malformed instance is
//! skipped with a warning and a truncated file keeps what was read before it. No input
//! allocates or recurses in proportion to anything but its own size.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::mime::{IFC_MIME_TYPE, STEP_MIME_TYPE};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::ProcessingWarning;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata::{FormatMetadata, IfcMetadata, Metadata};
use async_trait::async_trait;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

const WARNING_SOURCE: &str = "ifc";
const MAX_ENTITIES: usize = 5_000_000;
const MAX_STORED_ENTITIES: usize = 500_000;
const MAX_STRING_BYTES: usize = 4096;
const MAX_NESTING: usize = 32;
const MAX_VALUES_PER_ENTITY: usize = 100_000;
const MAX_LISTED: usize = 1000;
const MAX_TEXT_BYTES: usize = 1024;
const MAX_ENTITY_TYPES: usize = 1000;
const MAX_UNITS: usize = 64;
const MAX_RELATED_PER_SET: usize = 10_000;
const MAX_ELEMENTS_NAMED_PER_ROW: usize = 3;
const MAX_KEYWORD_BYTES: usize = 256;
const MAX_NUMBER_BYTES: usize = 64;
const OTHER_BUCKET: &str = "(other)";
const GLOBAL_ID_BYTES: usize = 22;
const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

#[derive(Debug, Clone, Copy)]
struct IfcLimits {
    max_content_bytes: usize,
    max_entities: usize,
    max_stored_entities: usize,
    max_string_bytes: usize,
    max_nesting: usize,
    max_values_per_entity: usize,
}

impl IfcLimits {
    fn with_content_limit(max_content_bytes: usize) -> Self {
        Self {
            max_content_bytes,
            max_entities: MAX_ENTITIES,
            max_stored_entities: MAX_STORED_ENTITIES,
            max_string_bytes: MAX_STRING_BYTES,
            max_nesting: MAX_NESTING,
            max_values_per_entity: MAX_VALUES_PER_ENTITY,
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

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Ident(String),
    Ref(u64),
    Number(String),
    Str(String),
    Enum(String),
    Null,
    Derived,
    LParen,
    RParen,
    Comma,
    Semi,
    Eq,
    Unknown,
    Eof,
}

struct Lexer<'a> {
    data: &'a [u8],
    position: usize,
    max_string_bytes: usize,
    cut_strings: usize,
    peeked: Option<Token>,
}

impl<'a> Lexer<'a> {
    fn new(data: &'a [u8], max_string_bytes: usize) -> Self {
        Self {
            data: data.strip_prefix(UTF8_BOM).unwrap_or(data),
            position: 0,
            max_string_bytes,
            cut_strings: 0,
            peeked: None,
        }
    }

    fn byte(&self) -> Option<u8> {
        self.data.get(self.position).copied()
    }

    fn skip_trivia(&mut self) {
        loop {
            match self.byte() {
                Some(byte) if byte.is_ascii_whitespace() => self.position += 1,
                Some(b'/') if self.data.get(self.position + 1) == Some(&b'*') => {
                    let body = &self.data[self.position + 2..];
                    match body.windows(2).position(|pair| pair == b"*/") {
                        Some(end) => self.position += 2 + end + 2,
                        None => self.position = self.data.len(),
                    }
                }
                _ => break,
            }
        }
    }

    /// Reads bytes while `accept` holds, keeping at most `keep` of them.
    fn take_while(&mut self, keep: usize, accept: impl Fn(u8) -> bool) -> String {
        let start = self.position;
        while self.byte().is_some_and(&accept) {
            self.position += 1;
        }
        let end = self.position.min(start + keep);
        String::from_utf8_lossy(&self.data[start..end]).into_owned()
    }

    fn read_string(&mut self) -> Token {
        // The opening quote is already consumed. `''` is an escaped quote.
        let mut raw = Vec::new();
        let mut cut = false;
        while let Some(byte) = self.byte() {
            self.position += 1;
            if byte == b'\'' {
                if self.byte() == Some(b'\'') {
                    self.position += 1;
                } else {
                    break;
                }
            }
            if raw.len() < self.max_string_bytes {
                raw.push(byte);
            } else {
                cut = true;
            }
        }
        if cut {
            self.cut_strings += 1;
        }
        Token::Str(decode_step_escapes(&String::from_utf8_lossy(&raw)))
    }

    fn read_token(&mut self) -> Token {
        self.skip_trivia();
        let Some(byte) = self.byte() else {
            return Token::Eof;
        };
        match byte {
            b'(' => self.single(Token::LParen),
            b')' => self.single(Token::RParen),
            b',' => self.single(Token::Comma),
            b';' => self.single(Token::Semi),
            b'=' => self.single(Token::Eq),
            b'$' => self.single(Token::Null),
            b'*' => self.single(Token::Derived),
            b'\'' => {
                self.position += 1;
                self.read_string()
            }
            b'#' => {
                self.position += 1;
                let digits = self.take_while(MAX_NUMBER_BYTES, |byte| byte.is_ascii_digit());
                digits.parse::<u64>().map_or(Token::Unknown, Token::Ref)
            }
            b'.' => {
                self.position += 1;
                let name = self.take_while(MAX_KEYWORD_BYTES, |byte| byte.is_ascii_alphanumeric() || byte == b'_');
                if self.byte() == Some(b'.') {
                    self.position += 1;
                    Token::Enum(name)
                } else {
                    Token::Unknown
                }
            }
            b'0'..=b'9' | b'+' | b'-' => Token::Number(self.take_while(MAX_NUMBER_BYTES, |byte| {
                byte.is_ascii_digit() || matches!(byte, b'+' | b'-' | b'.' | b'e' | b'E')
            })),
            byte if byte.is_ascii_alphabetic() || byte == b'_' || byte == b'!' => {
                self.position += 1;
                let mut name = String::from(byte as char);
                name.push_str(&self.take_while(MAX_KEYWORD_BYTES, |byte| {
                    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
                }));
                name.make_ascii_uppercase();
                Token::Ident(name)
            }
            _ => self.single(Token::Unknown),
        }
    }

    fn single(&mut self, token: Token) -> Token {
        self.position += 1;
        token
    }

    fn next(&mut self) -> Token {
        self.peeked.take().unwrap_or_else(|| self.read_token())
    }

    fn peek(&mut self) -> &Token {
        let token = match self.peeked.take() {
            Some(token) => token,
            None => self.read_token(),
        };
        self.peeked.insert(token)
    }

    /// Consumes tokens up to and including the next `;`. Returns false at end of input.
    fn skip_statement(&mut self) -> bool {
        loop {
            match self.next() {
                Token::Semi => return true,
                Token::Eof => return false,
                _ => {}
            }
        }
    }
}

/// Decodes the Part 21 string escapes: `\\`, `\X\HH` (ISO 8859-1), `\X2\HHHH...\X0\` (UTF-16),
/// `\X4\HHHHHHHH...\X0\` (UTF-32) and `\S\c` (ISO 8859-1 high half). Other directives
/// (`\P?\` code-page selectors) are dropped.
fn decode_step_escapes(text: &str) -> String {
    if !text.contains('\\') {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        if chars[index] != '\\' {
            out.push(chars[index]);
            index += 1;
            continue;
        }
        let rest: String = chars[index + 1..].iter().take(3).collect();
        if rest.starts_with('\\') {
            out.push('\\');
            index += 2;
        } else if rest.starts_with("X2\\") || rest.starts_with("X4\\") {
            let width = if rest.starts_with("X2") { 4 } else { 8 };
            let body_start = index + 4;
            let body_end = chars[body_start.min(chars.len())..]
                .iter()
                .position(|character| *character == '\\')
                .map_or(chars.len(), |offset| body_start + offset);
            let hex: String = chars[body_start.min(chars.len())..body_end].iter().collect();
            if width == 4 {
                let units: Vec<u16> = hex
                    .as_bytes()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter_map(|quad| u16::from_str_radix(std::str::from_utf8(quad).ok()?, 16).ok())
                    .collect();
                out.extend(char::decode_utf16(units).map(|unit| unit.unwrap_or('\u{FFFD}')));
            } else {
                out.extend(hex.as_bytes().as_chunks::<8>().0.iter().map(|group| {
                    std::str::from_utf8(group)
                        .ok()
                        .and_then(|digits| u32::from_str_radix(digits, 16).ok())
                        .and_then(char::from_u32)
                        .unwrap_or('\u{FFFD}')
                }));
            }
            // Skip the closing `\X0\` when present.
            index = if chars.get(body_end + 1) == Some(&'X') && chars.get(body_end + 2) == Some(&'0') {
                body_end + 4
            } else {
                body_end + 1
            };
        } else if rest.starts_with("X\\") {
            let hex: String = chars.iter().skip(index + 3).take(2).collect();
            if let Some(character) = u8::from_str_radix(&hex, 16).ok().map(char::from) {
                out.push(character);
            }
            index += 5;
        } else if rest.starts_with("S\\") {
            if let Some(character) = chars.get(index + 3) {
                out.push(char::from((*character as u32 as u8) | 0x80));
            }
            index += 4;
        } else if rest.len() >= 3 && rest.as_bytes()[0] == b'P' && rest.as_bytes()[2] == b'\\' {
            index += 4;
        } else {
            out.push('\\');
            index += 1;
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
enum Value {
    Str(String),
    Ref(u64),
    Number(String),
    Enum(String),
    Null,
    List(Vec<Value>),
    Typed(String, Vec<Value>),
}

#[derive(Debug, PartialEq)]
enum Failure {
    Depth,
    Budget,
    Syntax,
}

struct Parser<'a> {
    lexer: Lexer<'a>,
    values_left: usize,
    max_nesting: usize,
}

impl Parser<'_> {
    /// Reads the values after an already consumed `(`, through the closing `)`.
    fn parse_list(&mut self, depth: usize) -> std::result::Result<Vec<Value>, Failure> {
        let mut values = Vec::new();
        loop {
            match self.lexer.peek() {
                Token::RParen => {
                    self.lexer.next();
                    return Ok(values);
                }
                Token::Comma => {
                    self.lexer.next();
                }
                Token::Semi | Token::Eof => return Err(Failure::Syntax),
                _ => values.push(self.parse_value(depth)?),
            }
        }
    }

    fn parse_value(&mut self, depth: usize) -> std::result::Result<Value, Failure> {
        if self.values_left == 0 {
            return Err(Failure::Budget);
        }
        self.values_left -= 1;
        match self.lexer.next() {
            Token::Str(text) => Ok(Value::Str(text)),
            Token::Ref(id) => Ok(Value::Ref(id)),
            Token::Number(text) => Ok(Value::Number(text)),
            Token::Enum(name) => Ok(Value::Enum(name)),
            Token::Null | Token::Derived => Ok(Value::Null),
            Token::LParen => {
                if depth >= self.max_nesting {
                    return Err(Failure::Depth);
                }
                Ok(Value::List(self.parse_list(depth + 1)?))
            }
            Token::Ident(keyword) => match self.lexer.peek() {
                Token::LParen => {
                    self.lexer.next();
                    if depth >= self.max_nesting {
                        return Err(Failure::Depth);
                    }
                    Ok(Value::Typed(keyword, self.parse_list(depth + 1)?))
                }
                _ => Err(Failure::Syntax),
            },
            _ => Err(Failure::Syntax),
        }
    }

    /// Reads `KEYWORD(...)` after the keyword token, through the `;`.
    fn parse_record(&mut self) -> std::result::Result<Vec<Value>, Failure> {
        if *self.lexer.peek() != Token::LParen {
            return Err(Failure::Syntax);
        }
        self.lexer.next();
        let params = self.parse_list(0)?;
        if *self.lexer.peek() != Token::Semi {
            return Err(Failure::Syntax);
        }
        self.lexer.next();
        Ok(params)
    }
}

fn clip(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.len() <= MAX_TEXT_BYTES {
        return trimmed.to_string();
    }
    let mut end = MAX_TEXT_BYTES;
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].to_string()
}

fn text_of(params: &[Value], index: usize) -> Option<String> {
    match params.get(index) {
        Some(Value::Str(text)) => Some(clip(text)).filter(|text| !text.is_empty()),
        _ => None,
    }
}

fn strings_of(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Str(text)) if !text.trim().is_empty() => vec![clip(text)],
        Some(Value::List(items)) => items.iter().flat_map(|item| strings_of(Some(item))).collect(),
        _ => Vec::new(),
    }
}

fn refs_of(value: Option<&Value>) -> Vec<u64> {
    match value {
        Some(Value::Ref(id)) => vec![*id],
        Some(Value::List(items)) => items
            .iter()
            .filter_map(|item| match item {
                Value::Ref(id) => Some(*id),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn value_text(value: &Value) -> Option<String> {
    match value {
        Value::Str(text) => Some(clip(text)).filter(|text| !text.is_empty()),
        Value::Number(text) => Some(text.clone()),
        Value::Enum(name) => Some(match name.as_str() {
            "T" => "true".to_string(),
            "F" => "false".to_string(),
            other => other.to_string(),
        }),
        Value::Typed(_, inner) => inner.iter().find_map(value_text),
        Value::List(items) => {
            let parts: Vec<String> = items.iter().filter_map(value_text).collect();
            (!parts.is_empty()).then(|| clip(&parts.join(", ")))
        }
        Value::Ref(_) | Value::Null => None,
    }
}

#[derive(Default)]
struct Header {
    descriptions: Vec<String>,
    file_name: Option<String>,
    time_stamp: Option<String>,
    authors: Vec<String>,
    organizations: Vec<String>,
    preprocessor: Option<String>,
    originating_system: Option<String>,
    schemas: Vec<String>,
}

impl Header {
    fn record(&mut self, keyword: &str, params: &[Value]) {
        match keyword {
            "FILE_DESCRIPTION" => self.descriptions = strings_of(params.first()),
            "FILE_NAME" => {
                self.file_name = text_of(params, 0);
                self.time_stamp = text_of(params, 1);
                self.authors = strings_of(params.get(2));
                self.organizations = strings_of(params.get(3));
                self.preprocessor = text_of(params, 4);
                self.originating_system = text_of(params, 5);
            }
            "FILE_SCHEMA" => self.schemas = strings_of(params.first()),
            _ => {}
        }
    }
}

struct Element {
    keyword: String,
    name: String,
    description: Option<String>,
}

#[derive(Default)]
struct Model {
    header: Header,
    entity_total: usize,
    entity_types: BTreeMap<String, usize>,
    spatial: Vec<Element>,
    spatial_total: usize,
    elements: Vec<Element>,
    element_total: usize,
    names: HashMap<u64, String>,
    property_sets: BTreeMap<u64, (String, Vec<u64>)>,
    properties: HashMap<u64, (String, String)>,
    pset_targets: HashMap<u64, Vec<u64>>,
    units: Vec<String>,
    products: Vec<(u64, String, Option<String>)>,
    product_total: usize,
    product_names: HashMap<u64, String>,
    formations: HashMap<u64, u64>,
    definitions: HashMap<u64, u64>,
    assemblies: Vec<(String, String, String)>,
    assembly_total: usize,
    stored: usize,
    store_overflow: usize,
    malformed: usize,
    entity_cap_reached: bool,
    cut_strings: usize,
    ended: bool,
}

const SPATIAL_KEYWORDS: &[&str] = &["IFCPROJECT", "IFCSITE", "IFCBUILDING", "IFCBUILDINGSTOREY", "IFCSPACE"];

fn is_ifc_root_entity(keyword: &str, params: &[Value]) -> bool {
    keyword.starts_with("IFC")
        && !keyword.starts_with("IFCREL")
        && !keyword.starts_with("IFCPROPERTY")
        && matches!(params.first(), Some(Value::Str(id)) if id.len() == GLOBAL_ID_BYTES)
        && params.len() >= 3
}

fn unit_label(keyword: &str, params: &[Value]) -> Option<String> {
    let enum_name = |index: usize| match params.get(index) {
        Some(Value::Enum(name)) => Some(name.clone()),
        _ => None,
    };
    match keyword {
        "IFCSIUNIT" => {
            let kind = enum_name(1)?;
            let name = enum_name(3)?;
            Some(format!("{kind}: {}{name}", enum_name(2).unwrap_or_default()))
        }
        "IFCCONVERSIONBASEDUNIT" => Some(format!("{}: {}", enum_name(1)?, text_of(params, 2)?)),
        _ => None,
    }
}

impl Model {
    fn bump_type(&mut self, keyword: &str) {
        if self.entity_types.contains_key(keyword) || self.entity_types.len() < MAX_ENTITY_TYPES {
            *self.entity_types.entry(keyword.to_string()).or_default() += 1;
        } else {
            *self.entity_types.entry(OTHER_BUCKET.to_string()).or_default() += 1;
        }
    }

    fn room_to_store(&mut self, limits: &IfcLimits) -> bool {
        if self.stored < limits.max_stored_entities {
            self.stored += 1;
            true
        } else {
            self.store_overflow += 1;
            false
        }
    }

    fn record_entity(&mut self, id: u64, keyword: &str, params: &[Value], limits: &IfcLimits) {
        self.entity_total += 1;
        self.bump_type(keyword);
        match keyword {
            "IFCPROPERTYSET" => {
                if let Some(name) = text_of(params, 2)
                    && self.room_to_store(limits)
                {
                    self.property_sets.insert(id, (name, refs_of(params.get(4))));
                }
            }
            "IFCPROPERTYSINGLEVALUE" | "IFCPROPERTYENUMERATEDVALUE" => {
                let value = params.get(2).and_then(value_text);
                if let (Some(name), Some(value)) = (text_of(params, 0), value)
                    && self.room_to_store(limits)
                {
                    self.properties.insert(id, (name, value));
                }
            }
            "IFCRELDEFINESBYPROPERTIES" => {
                let related = refs_of(params.get(4));
                for set in refs_of(params.get(5)) {
                    if !self.pset_targets.contains_key(&set) && !self.room_to_store(limits) {
                        continue;
                    }
                    let targets = self.pset_targets.entry(set).or_default();
                    let room = MAX_RELATED_PER_SET.saturating_sub(targets.len());
                    targets.extend(related.iter().take(room));
                }
            }
            "IFCSIUNIT" | "IFCCONVERSIONBASEDUNIT" => {
                if let Some(label) = unit_label(keyword, params)
                    && self.units.len() < MAX_UNITS
                    && !self.units.contains(&label)
                {
                    self.units.push(label);
                }
            }
            "PRODUCT" => self.record_product(id, params, limits),
            "PRODUCT_DEFINITION_FORMATION" | "PRODUCT_DEFINITION_FORMATION_WITH_SPECIFIED_SOURCE" => {
                if let Some(product) = refs_of(params.get(2)).first()
                    && self.room_to_store(limits)
                {
                    self.formations.insert(id, *product);
                }
            }
            "PRODUCT_DEFINITION" => {
                if let Some(formation) = refs_of(params.get(2)).first()
                    && self.room_to_store(limits)
                {
                    self.definitions.insert(id, *formation);
                }
            }
            "NEXT_ASSEMBLY_USAGE_OCCURRENCE" => {
                self.assembly_total += 1;
                if self.assemblies.len() < MAX_LISTED {
                    let relating = refs_of(params.get(3)).first().copied().unwrap_or(0);
                    let related = refs_of(params.get(4)).first().copied().unwrap_or(0);
                    self.assemblies.push((
                        text_of(params, 1).or_else(|| text_of(params, 0)).unwrap_or_default(),
                        relating.to_string(),
                        related.to_string(),
                    ));
                }
            }
            _ => {}
        }
        if is_ifc_root_entity(keyword, params) {
            self.record_root_entity(id, keyword, params, limits);
        }
    }

    fn record_product(&mut self, id: u64, params: &[Value], limits: &IfcLimits) {
        // PRODUCT(id, name, description, frame_of_reference): the name is the second attribute.
        let name = text_of(params, 1).or_else(|| text_of(params, 0));
        self.product_total += 1;
        let Some(name) = name else {
            return;
        };
        if self.room_to_store(limits) {
            self.product_names.insert(id, name.clone());
        }
        if self.products.len() < MAX_LISTED {
            self.products.push((id, name, text_of(params, 2)));
        }
    }

    fn record_root_entity(&mut self, id: u64, keyword: &str, params: &[Value], limits: &IfcLimits) {
        let Some(name) = text_of(params, 2) else {
            return;
        };
        if self.room_to_store(limits) {
            self.names.insert(id, name.clone());
        }
        let element = Element {
            keyword: keyword.to_string(),
            name,
            description: text_of(params, 3),
        };
        if SPATIAL_KEYWORDS.contains(&keyword) {
            self.spatial_total += 1;
            if self.spatial.len() < MAX_LISTED {
                self.spatial.push(element);
            }
        } else {
            self.element_total += 1;
            if self.elements.len() < MAX_LISTED {
                self.elements.push(element);
            }
        }
    }

    /// Resolves the products on both sides of an assembly relation. A relation names
    /// `PRODUCT_DEFINITION`s, whose formation names the product.
    fn assembly_rows(&self) -> Vec<Vec<String>> {
        let resolve = |definition: &str| -> String {
            definition
                .parse::<u64>()
                .ok()
                .and_then(|id| self.definitions.get(&id))
                .and_then(|formation| self.formations.get(formation))
                .and_then(|product| self.product_names.get(product))
                .cloned()
                .unwrap_or_default()
        };
        self.assemblies
            .iter()
            .map(|(name, relating, related)| vec![name.clone(), resolve(relating), resolve(related)])
            .collect()
    }
}

fn read_header(parser: &mut Parser<'_>, model: &mut Model) {
    loop {
        match parser.lexer.next() {
            Token::Ident(keyword) if keyword == "ENDSEC" => {
                parser.lexer.skip_statement();
                return;
            }
            Token::Ident(keyword) => {
                parser.values_left = MAX_VALUES_PER_ENTITY;
                match parser.parse_record() {
                    Ok(params) => model.header.record(&keyword, &params),
                    Err(_) => {
                        model.malformed += 1;
                        if !parser.lexer.skip_statement() {
                            return;
                        }
                    }
                }
            }
            Token::Eof => return,
            Token::Semi => {}
            _ => {
                model.malformed += 1;
                if !parser.lexer.skip_statement() {
                    return;
                }
            }
        }
    }
}

fn read_data(parser: &mut Parser<'_>, model: &mut Model, limits: &IfcLimits) {
    loop {
        match parser.lexer.next() {
            Token::Ident(keyword) if keyword == "ENDSEC" => {
                parser.lexer.skip_statement();
                return;
            }
            Token::Ref(id) => {
                if model.entity_total >= limits.max_entities {
                    model.entity_cap_reached = true;
                    model.entity_total += 1;
                    if !parser.lexer.skip_statement() {
                        return;
                    }
                    continue;
                }
                if !read_instance(parser, model, limits, id) {
                    return;
                }
            }
            Token::Eof => return,
            Token::Semi => {}
            _ => {
                model.malformed += 1;
                if !parser.lexer.skip_statement() {
                    return;
                }
            }
        }
    }
}

/// Reads one `= KEYWORD(...) ;` after its `#id`. Returns false at end of input.
fn read_instance(parser: &mut Parser<'_>, model: &mut Model, limits: &IfcLimits, id: u64) -> bool {
    // A `;` ends the statement and must not be consumed as part of the malformed one, or the
    // statement after it is skipped too.
    if *parser.lexer.peek() == Token::Semi {
        parser.lexer.next();
        model.malformed += 1;
        return true;
    }
    if parser.lexer.next() != Token::Eq {
        model.malformed += 1;
        return parser.lexer.skip_statement();
    }
    if *parser.lexer.peek() == Token::Semi {
        parser.lexer.next();
        model.malformed += 1;
        return true;
    }
    let Token::Ident(keyword) = parser.lexer.next() else {
        // A complex instance `#1 = (A() B());` has no single keyword to read. ~keep
        model.malformed += 1;
        return parser.lexer.skip_statement();
    };
    parser.values_left = limits.max_values_per_entity;
    match parser.parse_record() {
        Ok(params) => {
            model.record_entity(id, &keyword, &params, limits);
            true
        }
        Err(_) => {
            model.malformed += 1;
            parser.lexer.skip_statement()
        }
    }
}

fn parse_part21(content: &[u8], limits: &IfcLimits) -> Result<Model> {
    if content.len() > limits.max_content_bytes {
        return Err(parse_error(format!(
            "STEP/IFC file is {} bytes, above the {} byte content limit",
            content.len(),
            limits.max_content_bytes
        )));
    }
    let mut parser = Parser {
        lexer: Lexer::new(content, limits.max_string_bytes),
        values_left: limits.max_values_per_entity,
        max_nesting: limits.max_nesting,
    };
    if parser.lexer.next() != Token::Ident("ISO-10303-21".to_string()) || parser.lexer.next() != Token::Semi {
        return Err(parse_error(
            "Not an ISO 10303-21 file: expected an `ISO-10303-21;` start",
        ));
    }
    let mut model = Model::default();
    loop {
        match parser.lexer.next() {
            Token::Ident(section) if section == "HEADER" => {
                parser.lexer.skip_statement();
                read_header(&mut parser, &mut model);
            }
            Token::Ident(section) if section == "DATA" => {
                // Edition 3 files may parameterise the section: `DATA(...);`.
                parser.lexer.skip_statement();
                read_data(&mut parser, &mut model, limits);
            }
            Token::Ident(section) if section == "END-ISO-10303-21" => {
                model.ended = true;
                break;
            }
            Token::Eof => break,
            Token::Ident(_) => {
                // ANCHOR, REFERENCE and SIGNATURE sections hold nothing this reader keeps.
                loop {
                    match parser.lexer.next() {
                        Token::Ident(word) if word == "ENDSEC" => {
                            parser.lexer.skip_statement();
                            break;
                        }
                        Token::Eof => break,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    model.cut_strings = parser.lexer.cut_strings;
    Ok(model)
}

fn type_rows(counts: &BTreeMap<String, usize>) -> Vec<Vec<String>> {
    let mut sorted: Vec<(&String, &usize)> = counts.iter().collect();
    sorted.sort_by(|left, right| right.1.cmp(left.1).then_with(|| left.0.cmp(right.0)));
    let mut rows = vec![vec!["Type".to_string(), "Count".to_string()]];
    rows.extend(
        sorted
            .into_iter()
            .map(|(name, count)| vec![name.clone(), count.to_string()]),
    );
    rows
}

fn element_rows(elements: &[Element]) -> Vec<Vec<String>> {
    let mut rows = vec![["Type", "Name", "Description"].map(String::from).to_vec()];
    rows.extend(elements.iter().map(|element| {
        vec![
            element.keyword.clone(),
            element.name.clone(),
            element.description.clone().unwrap_or_default(),
        ]
    }));
    rows
}

/// One row per property: the elements its set is attached to, the set, the name and the value.
fn property_rows(model: &Model) -> (Vec<Vec<String>>, usize) {
    let mut rows = vec![
        ["Element", "Property set", "Property", "Value"]
            .map(String::from)
            .to_vec(),
    ];
    let mut total = 0;
    for (set_id, (set_name, property_ids)) in &model.property_sets {
        let targets = model.pset_targets.get(set_id);
        let element = targets.map_or_else(String::new, |ids| {
            let names: Vec<&str> = ids
                .iter()
                .filter_map(|id| model.names.get(id).map(String::as_str))
                .take(MAX_ELEMENTS_NAMED_PER_ROW)
                .collect();
            let more = ids.len().saturating_sub(names.len());
            let mut label = names.join(", ");
            if more > 0 && !names.is_empty() {
                label.push_str(&format!(" (+{more} more)"));
            }
            label
        });
        for property_id in property_ids {
            let Some((name, value)) = model.properties.get(property_id) else {
                continue;
            };
            total += 1;
            if rows.len() <= MAX_LISTED {
                rows.push(vec![element.clone(), set_name.clone(), name.clone(), value.clone()]);
            }
        }
    }
    (rows, total)
}

fn header_entries(header: &Header, model: &Model) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    let mut add = |label: &str, value: String| {
        if !value.is_empty() {
            entries.push((label.to_string(), value));
        }
    };
    add("Schema", header.schemas.join(", "));
    add("Description", header.descriptions.join("; "));
    add("File name", header.file_name.clone().unwrap_or_default());
    add("Time stamp", header.time_stamp.clone().unwrap_or_default());
    add("Authors", header.authors.join(", "));
    add("Organizations", header.organizations.join(", "));
    add("Preprocessor", header.preprocessor.clone().unwrap_or_default());
    add(
        "Originating system",
        header.originating_system.clone().unwrap_or_default(),
    );
    add("Entities", model.entity_total.to_string());
    entries
}

fn warnings_for(model: &Model, limits: &IfcLimits) -> Vec<String> {
    let mut warnings = Vec::new();
    if model.entity_cap_reached {
        warnings.push(format!(
            "The file holds {} instances; only the first {} were read",
            model.entity_total, limits.max_entities
        ));
    }
    if model.malformed > 0 {
        warnings.push(format!(
            "{} malformed instances or records were skipped",
            model.malformed
        ));
    }
    if model.cut_strings > 0 {
        warnings.push(format!(
            "{} strings longer than {} bytes were cut",
            model.cut_strings, limits.max_string_bytes
        ));
    }
    if model.store_overflow > 0 {
        warnings.push(format!(
            "Only the first {} names, property sets and properties were kept; {} were dropped",
            limits.max_stored_entities, model.store_overflow
        ));
    }
    if !model.ended {
        warnings.push("The file ends without `END-ISO-10303-21;`; it may be truncated".to_string());
    }
    for (kind, total, listed) in [
        ("spatial elements", model.spatial_total, model.spatial.len()),
        ("building elements", model.element_total, model.elements.len()),
        ("products", model.product_total, model.products.len()),
        ("assembly relations", model.assembly_total, model.assemblies.len()),
    ] {
        if total > listed && listed >= MAX_LISTED {
            warnings.push(format!("Only the first {listed} of {total} {kind} are listed"));
        }
    }
    warnings
}

fn push_table(builder: &mut InternalDocumentBuilder, heading: &str, rows: &[Vec<String>]) {
    if rows.len() > 1 {
        builder.push_heading(2, heading, None, None);
        builder.push_table_from_cells(rows, None, None);
    }
}

fn build_document(model: &Model, limits: &IfcLimits, mime_type: &str) -> InternalDocument {
    let is_ifc = mime_type == IFC_MIME_TYPE || model.header.schemas.iter().any(|schema| schema.starts_with("IFC"));
    let format_name = if is_ifc { "IFC" } else { "STEP" };
    let mut builder = InternalDocumentBuilder::new(if is_ifc { "ifc" } else { "step" });
    let project = model.spatial.iter().find(|element| element.keyword == "IFCPROJECT");
    let title = project
        .map(|element| element.name.clone())
        .or_else(|| model.header.file_name.clone());
    builder.push_title(title.as_deref().unwrap_or(&format!("{format_name} model")), None, None);
    builder.push_metadata_block(&header_entries(&model.header, model), None);

    if !model.units.is_empty() {
        builder.push_heading(2, "Units", None, None);
        builder.push_paragraph(&model.units.join("; "), Vec::new(), None, None);
    }
    push_table(&mut builder, "Spatial structure", &element_rows(&model.spatial));
    push_table(&mut builder, "Elements", &element_rows(&model.elements));
    let (properties, property_total) = property_rows(model);
    push_table(&mut builder, "Properties", &properties);
    let mut products = vec![["Id", "Name", "Description"].map(String::from).to_vec()];
    products.extend(
        model.products.iter().map(|(id, name, description)| {
            vec![format!("#{id}"), name.clone(), description.clone().unwrap_or_default()]
        }),
    );
    push_table(&mut builder, "Products", &products);
    let mut assemblies = vec![["Relation", "Parent", "Child"].map(String::from).to_vec()];
    assemblies.extend(model.assembly_rows());
    push_table(&mut builder, "Assemblies", &assemblies);
    push_table(&mut builder, "Entity types", &type_rows(&model.entity_types));

    let summary = IfcMetadata {
        schemas: model.header.schemas.clone(),
        entity_count: model.entity_total as u64,
        entity_types: model
            .entity_types
            .iter()
            .map(|(kind, count)| (kind.clone(), *count as u64))
            .collect(),
        units: model.units.clone(),
        spatial_element_count: model.spatial_total as u64,
        element_count: model.element_total as u64,
        property_count: property_total as u64,
        product_count: model.product_total as u64,
        assembly_count: model.assembly_total as u64,
    };
    let mut metadata = Metadata {
        title,
        authors: (!model.header.authors.is_empty()).then(|| model.header.authors.clone()),
        format: Some(if is_ifc {
            FormatMetadata::Ifc(summary)
        } else {
            FormatMetadata::Step(summary)
        }),
        ..Default::default()
    };
    metadata.record_created_at(model.header.time_stamp.as_deref());
    builder.set_metadata(metadata);
    for message in warnings_for(model, limits) {
        builder.add_warning(warn(message));
    }
    builder.build()
}

/// IFC and STEP extractor.
#[cfg_attr(alef, alef(skip))]
pub struct IfcExtractor;

impl IfcExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for IfcExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for IfcExtractor {
    fn name(&self) -> &str {
        "ifc-extractor"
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
impl InternalDocumentExtractor for IfcExtractor {
    #[cfg_attr(alef, alef(skip))]
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let max_content_size = config.security_limits.clone().unwrap_or_default().max_content_size;
        let limits = IfcLimits::with_content_limit(max_content_size);
        let model = parse_part21(content, &limits)?;
        let mut doc = build_document(&model, &limits, mime_type);
        doc.mime_type = mime_type.to_string();
        Ok(doc)
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[IFC_MIME_TYPE, STEP_MIME_TYPE]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
#[path = "ifc_tests.rs"]
mod tests;
