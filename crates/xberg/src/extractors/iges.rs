//! IGES (Initial Graphics Exchange Specification) extractor.
//!
//! An IGES file is fixed 80-column text. Columns 73 to 80 of every record name its section
//! (`S` start, `G` global, `D` directory, `P` parameter, `T` terminate) and its sequence number.
//! This reader keeps the start-section description, the global-section header (product ids,
//! author, units, system and dates), entity-type counts from the directory section, and the
//! strings of `General Note` (212) and `Property` form 15 `Name` (406) entities, whose parameter
//! data it follows through the directory's pointers. Geometry is ignored. A `Text Display
//! Template` (312) carries no string of its own and is only counted.
//!
//! The reader is bounded: input above `max_content_size` is rejected, directory entries past
//! `max_entities` are counted but not read, and the start, global and parameter sections, the
//! entity-type table and the listed text are capped. A Hollerith length is clamped to the data
//! that remains, so no declared length allocates. A malformed record is skipped with a warning.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::mime::{IGES_MIME_TYPE, has_iges_start_record, trim_iges_tail};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::ProcessingWarning;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata::{FormatMetadata, IgesMetadata, Metadata};
use async_trait::async_trait;
use std::borrow::Cow;
use std::collections::BTreeMap;

mod names;
use names::{GENERAL_NOTE_NAME, entity_name, units_name};

const WARNING_SOURCE: &str = "iges";
const RECORD_BYTES: usize = 80;
const PAYLOAD_BYTES: usize = 72;
const SECTION_COLUMN: usize = 72;
const PARAMETER_DATA_BYTES: usize = 64;
const FIELD_BYTES: usize = 8;
const MAX_ENTITIES: usize = 5_000_000;
const MAX_ENTITY_TYPES: usize = 1000;
const MAX_SECTION_BYTES: usize = 65_536;
const MAX_PARAMETER_RECORDS: usize = 1_000_000;
const MAX_TEXT_CANDIDATES: usize = 10_000;
const MAX_LISTED_TEXTS: usize = 1000;
const MAX_TEXT_BYTES: usize = 1024;
const MAX_PARAMETER_LINES_PER_ENTITY: usize = 64;
const MAX_STRINGS_PER_NOTE: usize = 64;
const MAX_FIELD_TEXT_BYTES: usize = 256;
const MAX_HOLLERITH_DIGITS: usize = 9;
const GLOBAL_PARAMETER_COUNT: usize = 26;
const NOTE_FIELDS_BEFORE_TEXT: usize = 11;
const GENERAL_NOTE: u32 = 212;
const PROPERTY: u32 = 406;
const PROPERTY_NAME_FORM: u32 = 15;
const PROPERTY_NAME_KIND: &str = "Property Name";

#[derive(Debug, Clone, Copy)]
struct IgesLimits {
    max_content_bytes: usize,
    max_entities: usize,
    max_listed_texts: usize,
    max_text_bytes: usize,
    max_text_candidates: usize,
    max_parameter_records: usize,
}

impl IgesLimits {
    fn with_content_limit(max_content_bytes: usize) -> Self {
        Self {
            max_content_bytes,
            max_entities: MAX_ENTITIES,
            max_listed_texts: MAX_LISTED_TEXTS,
            max_text_bytes: MAX_TEXT_BYTES,
            max_text_candidates: MAX_TEXT_CANDIDATES,
            max_parameter_records: MAX_PARAMETER_RECORDS,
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

/// Iterates 80-column records, split on line endings or, when the file has none, every 80 bytes.
struct Records<'a> {
    data: &'a [u8],
    position: usize,
    fixed: bool,
}

impl<'a> Records<'a> {
    fn new(data: &'a [u8]) -> Self {
        let fixed = crate::core::mime::iges_is_fixed_length(data);
        Self {
            data,
            position: 0,
            fixed,
        }
    }
}

impl<'a> Iterator for Records<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        let data: &'a [u8] = self.data;
        if self.fixed {
            if self.position >= data.len() {
                return None;
            }
            let end = (self.position + RECORD_BYTES).min(data.len());
            let record = &data[self.position..end];
            self.position = end;
            return Some(record);
        }
        while data
            .get(self.position)
            .is_some_and(|byte| *byte == b'\n' || *byte == b'\r')
        {
            self.position += 1;
        }
        if self.position >= data.len() {
            return None;
        }
        let rest = &data[self.position..];
        let length = rest
            .iter()
            .position(|byte| *byte == b'\n' || *byte == b'\r')
            .unwrap_or(rest.len());
        self.position += length;
        Some(&rest[..length])
    }
}

fn parse_uint(bytes: &[u8]) -> Option<u32> {
    let text = std::str::from_utf8(bytes).ok()?.trim();
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn directory_field(record: &[u8], index: usize) -> Option<u32> {
    parse_uint(record.get(index * FIELD_BYTES..(index + 1) * FIELD_BYTES)?)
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

fn decode_field(bytes: &[u8]) -> String {
    let mut text = String::from_utf8_lossy(bytes).trim().to_string();
    truncate_at_boundary(&mut text, MAX_FIELD_TEXT_BYTES);
    text
}

/// Reads delimiter-separated IGES parameters, where a Hollerith value `nHtext` may hold the
/// delimiters. An omitted parameter reads as an empty slice.
struct ParamReader<'a> {
    data: &'a [u8],
    position: usize,
    delimiter: u8,
    record: u8,
    done: bool,
}

impl<'a> ParamReader<'a> {
    fn new(data: &'a [u8], delimiter: u8, record: u8) -> Self {
        Self {
            data,
            position: 0,
            delimiter,
            record,
            done: false,
        }
    }

    fn skip_spaces(&mut self) {
        while self.data.get(self.position) == Some(&b' ') {
            self.position += 1;
        }
    }

    fn hollerith_length(&self) -> Option<(usize, usize)> {
        let rest = &self.data[self.position..];
        let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
        if digits == 0 || digits > MAX_HOLLERITH_DIGITS || rest.get(digits) != Some(&b'H') {
            return None;
        }
        let length = std::str::from_utf8(&rest[..digits]).ok()?.parse().ok()?;
        Some((length, digits + 1))
    }

    /// Consumes what follows a value up to and including the next delimiter.
    fn finish_value(&mut self) {
        self.skip_spaces();
        loop {
            match self.data.get(self.position) {
                None => {
                    self.done = true;
                    return;
                }
                Some(byte) if *byte == self.delimiter => {
                    self.position += 1;
                    return;
                }
                Some(byte) if *byte == self.record => {
                    self.position += 1;
                    self.done = true;
                    return;
                }
                Some(_) => self.position += 1,
            }
        }
    }

    fn next_param(&mut self) -> Option<&'a [u8]> {
        if self.done {
            return None;
        }
        let data: &'a [u8] = self.data;
        self.skip_spaces();
        if let Some((length, prefix)) = self.hollerith_length() {
            let start = self.position + prefix;
            let declared_end = start.saturating_add(length);
            // A length past the data cannot be honoured; the text then ends at the record delimiter.
            let end = if declared_end > data.len() {
                data[start..]
                    .iter()
                    .position(|byte| *byte == self.record)
                    .map_or(data.len(), |offset| start + offset)
            } else {
                declared_end
            };
            self.position = end;
            self.finish_value();
            return Some(&data[start.min(end)..end]);
        }
        let rest = &data[self.position..];
        let length = rest
            .iter()
            .position(|byte| *byte == self.delimiter || *byte == self.record)
            .unwrap_or(rest.len());
        let value = rest[..length].trim_ascii();
        self.position += length;
        self.finish_value();
        Some(value)
    }
}

struct Delimiters {
    parameter: u8,
    record: u8,
}

const DEFAULT_DELIMITERS: Delimiters = Delimiters {
    parameter: b',',
    record: b';',
};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct GlobalSection {
    fields: Vec<String>,
}

impl GlobalSection {
    fn field(&self, number: usize) -> Option<&str> {
        self.fields
            .get(number - 1)
            .map(String::as_str)
            .filter(|text| !text.is_empty())
    }
}

fn parse_global(data: &[u8]) -> (GlobalSection, Delimiters) {
    let parameter = if data.starts_with(b"1H") {
        data.get(2).copied().unwrap_or(b',')
    } else {
        b','
    };
    let mut reader = ParamReader::new(data, parameter, DEFAULT_DELIMITERS.record);
    let mut fields = Vec::new();
    let mut record = DEFAULT_DELIMITERS.record;
    while fields.len() < GLOBAL_PARAMETER_COUNT {
        let Some(value) = reader.next_param() else {
            break;
        };
        if fields.len() == 1
            && let [delimiter] = value
        {
            record = *delimiter;
            reader.record = record;
        }
        fields.push(decode_field(value));
    }
    (GlobalSection { fields }, Delimiters { parameter, record })
}

#[derive(Debug, Clone)]
struct DirectoryEntry {
    kind: u32,
    pointer: u32,
    lines: u32,
    label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TextRow {
    kind: String,
    label: String,
    text: String,
}

#[derive(Debug, Default)]
struct IgesSummary {
    start: Vec<String>,
    global: GlobalSection,
    entity_types: BTreeMap<u32, usize>,
    other_types: usize,
    entity_total: usize,
    entities_read: usize,
    texts: Vec<TextRow>,
    text_total: usize,
    warnings: Vec<String>,
}

#[derive(Default)]
struct SectionCounts {
    start: u32,
    global: u32,
    directory: u32,
    parameter: u32,
}

/// Parses the `S0000001G0000003D0000010P0000006` counts of the terminate record.
fn parse_terminate(payload: &[u8]) -> SectionCounts {
    let mut counts = SectionCounts::default();
    for chunk in payload.chunks(FIELD_BYTES) {
        let Some((&letter, digits)) = chunk.split_first() else {
            continue;
        };
        let Some(value) = parse_uint(digits) else {
            continue;
        };
        match letter {
            b'S' => counts.start = value,
            b'G' => counts.global = value,
            b'D' => counts.directory = value,
            b'P' => counts.parameter = value,
            _ => {}
        }
    }
    counts
}

struct ParameterLines<'a> {
    lines: Vec<(u32, &'a [u8])>,
    sorted: bool,
}

impl<'a> ParameterLines<'a> {
    /// Concatenates the data columns of `count` lines starting at sequence number `pointer`.
    fn data(&self, pointer: u32, count: u32) -> Option<Vec<u8>> {
        let first = self
            .lines
            .binary_search_by_key(&pointer, |(sequence, _)| *sequence)
            .ok()?;
        let count = (count as usize).clamp(1, MAX_PARAMETER_LINES_PER_ENTITY);
        let mut data = Vec::with_capacity(count * PARAMETER_DATA_BYTES);
        for (offset, (sequence, line)) in self.lines[first..].iter().take(count).enumerate() {
            if u64::from(*sequence) != u64::from(pointer) + offset as u64 {
                break;
            }
            data.extend_from_slice(line);
        }
        Some(data)
    }
}

fn read_text(entry: &DirectoryEntry, data: &[u8], delimiters: &Delimiters) -> Option<String> {
    let mut reader = ParamReader::new(data, delimiters.parameter, delimiters.record);
    reader.next_param()?;
    let count = parse_uint(reader.next_param()?)? as usize;
    if entry.kind == PROPERTY {
        let name = reader.next_param()?;
        return Some(String::from_utf8_lossy(name).trim().to_string());
    }
    let mut strings = Vec::new();
    'notes: for _ in 0..count.min(MAX_STRINGS_PER_NOTE) {
        for _ in 0..NOTE_FIELDS_BEFORE_TEXT {
            if reader.next_param().is_none() {
                break 'notes;
            }
        }
        let Some(text) = reader.next_param() else {
            break;
        };
        let text = String::from_utf8_lossy(text).trim().to_string();
        if !text.is_empty() {
            strings.push(text);
        }
    }
    Some(strings.join(" "))
}

struct Collected<'a> {
    summary: IgesSummary,
    global_bytes: Vec<u8>,
    candidates: Vec<DirectoryEntry>,
    candidate_total: usize,
    parameters: ParameterLines<'a>,
    section_bytes: usize,
    section_overflow: bool,
    parameter_overflow: usize,
    malformed: usize,
    unknown_sections: usize,
    truncated_frame: bool,
    oversized: usize,
    non_ascii_start: bool,
    counts: SectionCounts,
    terminate: Option<SectionCounts>,
    pending_directory: Option<(&'a [u8], u32)>,
}

impl<'a> Collected<'a> {
    fn new() -> Self {
        Self {
            summary: IgesSummary::default(),
            global_bytes: Vec::new(),
            candidates: Vec::new(),
            candidate_total: 0,
            parameters: ParameterLines {
                lines: Vec::new(),
                sorted: true,
            },
            section_bytes: 0,
            section_overflow: false,
            parameter_overflow: 0,
            malformed: 0,
            unknown_sections: 0,
            truncated_frame: false,
            oversized: 0,
            non_ascii_start: false,
            counts: SectionCounts::default(),
            terminate: None,
            pending_directory: None,
        }
    }

    fn add_directory_pair(&mut self, first: &[u8], second: &[u8], limits: &IgesLimits) {
        let Some(kind) = directory_field(first, 0) else {
            self.malformed += 1;
            return;
        };
        self.summary.entity_total += 1;
        if self.summary.entity_total > limits.max_entities {
            return;
        }
        self.summary.entities_read += 1;
        if self.summary.entity_types.contains_key(&kind) || self.summary.entity_types.len() < MAX_ENTITY_TYPES {
            *self.summary.entity_types.entry(kind).or_insert(0) += 1;
        } else {
            self.summary.other_types += 1;
        }
        let form = directory_field(second, 4).unwrap_or(0);
        if kind != GENERAL_NOTE && !(kind == PROPERTY && form == PROPERTY_NAME_FORM) {
            return;
        }
        self.candidate_total += 1;
        if self.candidates.len() >= limits.max_text_candidates {
            return;
        }
        let Some(pointer) = directory_field(first, 1) else {
            return;
        };
        self.candidates.push(DirectoryEntry {
            kind,
            pointer,
            lines: directory_field(second, 3).unwrap_or(1),
            label: decode_field(&second[7 * FIELD_BYTES..8 * FIELD_BYTES]),
        });
    }

    /// Directory entries are two records, an odd sequence number and the even one after it.
    fn add_directory_record(&mut self, record: &'a [u8], limits: &IgesLimits) {
        let Some(sequence) = parse_uint(record.get(SECTION_COLUMN + 1..).unwrap_or_default()) else {
            self.malformed += 1;
            return;
        };
        if let Some((first, first_sequence)) = self.pending_directory.take() {
            if first_sequence.checked_add(1) == Some(sequence) {
                if directory_field(first, 0) == directory_field(record, 0) {
                    self.add_directory_pair(first, record, limits);
                } else {
                    self.malformed += 1;
                }
                return;
            }
            self.malformed += 1;
        }
        if sequence % 2 == 1 {
            self.pending_directory = Some((record, sequence));
        } else {
            self.malformed += 1;
        }
    }

    fn add_record(&mut self, record: &'a [u8], limits: &IgesLimits) {
        if record.len() <= SECTION_COLUMN {
            self.malformed += 1;
            return;
        }
        if record.len() > RECORD_BYTES {
            self.oversized += 1;
        }
        let payload = &record[..PAYLOAD_BYTES];
        match record[SECTION_COLUMN] {
            b'S' => {
                self.counts.start += 1;
                self.non_ascii_start |= !payload.is_ascii();
                if self.section_bytes < MAX_SECTION_BYTES {
                    self.section_bytes += PAYLOAD_BYTES;
                    self.summary
                        .start
                        .push(String::from_utf8_lossy(payload).trim_end().to_string());
                } else {
                    self.section_overflow = true;
                }
            }
            b'G' => {
                self.counts.global += 1;
                if self.global_bytes.len() < MAX_SECTION_BYTES {
                    self.global_bytes.extend_from_slice(payload);
                } else {
                    self.section_overflow = true;
                }
            }
            b'D' => {
                self.counts.directory += 1;
                self.add_directory_record(record, limits);
            }
            b'P' => {
                self.counts.parameter += 1;
                let Some(sequence) = parse_uint(record.get(SECTION_COLUMN + 1..).unwrap_or_default()) else {
                    self.malformed += 1;
                    return;
                };
                if self.parameters.lines.len() >= limits.max_parameter_records {
                    self.parameter_overflow += 1;
                    return;
                }
                if self
                    .parameters
                    .lines
                    .last()
                    .is_some_and(|(previous, _)| sequence <= *previous)
                {
                    self.parameters.sorted = false;
                }
                self.parameters.lines.push((sequence, &record[..PARAMETER_DATA_BYTES]));
            }
            b'T' => self.terminate = Some(parse_terminate(payload)),
            _ => self.unknown_sections += 1,
        }
    }

    fn finish(mut self, limits: &IgesLimits) -> IgesSummary {
        if self.pending_directory.is_some() {
            self.malformed += 1;
        }
        let (global, delimiters) = parse_global(&self.global_bytes);
        self.summary.global = global;
        self.extract_texts(&delimiters, limits);
        self.collect_warnings(limits);
        self.summary
    }

    fn extract_texts(&mut self, delimiters: &Delimiters, limits: &IgesLimits) {
        if !self.parameters.sorted {
            return;
        }
        for entry in &self.candidates {
            let Some(data) = self.parameters.data(entry.pointer, entry.lines) else {
                continue;
            };
            let Some(mut text) = read_text(entry, &data, delimiters) else {
                continue;
            };
            truncate_at_boundary(&mut text, limits.max_text_bytes);
            if text.is_empty() {
                continue;
            }
            let kind = if entry.kind == PROPERTY {
                PROPERTY_NAME_KIND
            } else {
                GENERAL_NOTE_NAME
            };
            self.summary.text_total += 1;
            if self.summary.texts.len() < limits.max_listed_texts {
                self.summary.texts.push(TextRow {
                    kind: kind.to_string(),
                    label: entry.label.clone(),
                    text,
                });
            }
        }
    }

    fn collect_frame_warnings(&mut self) {
        let warnings = &mut self.summary.warnings;
        if self.terminate.is_none() {
            warnings.push("IGES has no Terminate record; the file may be truncated".to_string());
        }
        if self.truncated_frame {
            warnings.push(format!(
                "IGES data without line endings is not a whole number of {RECORD_BYTES}-byte records"
            ));
        }
        if self.oversized > 0 {
            warnings.push(format!(
                "{} IGES records are longer than {RECORD_BYTES} bytes; the excess was ignored",
                self.oversized
            ));
        }
        if self.non_ascii_start {
            warnings.push("IGES start section holds non-ASCII bytes; they were decoded lossily".to_string());
        }
    }

    fn collect_warnings(&mut self, limits: &IgesLimits) {
        self.collect_frame_warnings();
        let warnings = &mut self.summary.warnings;
        if let Some(expected) = &self.terminate {
            let seen = &self.counts;
            if expected.start != seen.start
                || expected.global != seen.global
                || expected.directory != seen.directory
                || expected.parameter != seen.parameter
            {
                warnings.push(format!(
                    "IGES Terminate record counts S{} G{} D{} P{} but the file holds S{} G{} D{} P{}",
                    expected.start,
                    expected.global,
                    expected.directory,
                    expected.parameter,
                    seen.start,
                    seen.global,
                    seen.directory,
                    seen.parameter
                ));
            }
        }
        if self.malformed > 0 {
            warnings.push(format!("{} malformed IGES records were skipped", self.malformed));
        }
        if self.unknown_sections > 0 {
            warnings.push(format!(
                "{} IGES records name an unknown section and were skipped",
                self.unknown_sections
            ));
        }
        if self.section_overflow {
            warnings.push(format!(
                "IGES start or global section exceeds {MAX_SECTION_BYTES} bytes; the rest was skipped"
            ));
        }
        if self.summary.entity_total > self.summary.entities_read {
            warnings.push(format!(
                "IGES holds {} directory entries; only the first {} were read",
                self.summary.entity_total, limits.max_entities
            ));
        }
        if self.summary.other_types > 0 {
            warnings.push(format!(
                "{} entities of further types are not tabulated after {MAX_ENTITY_TYPES} types",
                self.summary.other_types
            ));
        }
        if self.parameter_overflow > 0 {
            warnings.push(format!(
                "{} parameter records were not read after the limit of {}",
                self.parameter_overflow, limits.max_parameter_records
            ));
        }
        if !self.parameters.sorted && self.candidate_total > 0 {
            warnings.push("IGES parameter records are not in sequence order; note text was skipped".to_string());
        }
        if self.candidate_total > self.candidates.len() {
            warnings.push(format!(
                "IGES holds {} text entities; only the first {} were read",
                self.candidate_total,
                self.candidates.len()
            ));
        }
        if self.summary.text_total > self.summary.texts.len() {
            warnings.push(format!(
                "IGES holds {} text entities; only the first {} are listed",
                self.summary.text_total,
                self.summary.texts.len()
            ));
        }
    }
}

fn parse_iges(content: &[u8], limits: &IgesLimits) -> Result<IgesSummary> {
    if content.len() > limits.max_content_bytes {
        return Err(parse_error(format!(
            "IGES file is {} bytes, above the {} byte content limit",
            content.len(),
            limits.max_content_bytes
        )));
    }
    if !has_iges_start_record(content) {
        return Err(parse_error(
            "Not an IGES file: expected an `S` start record with the section letter in column 73",
        ));
    }
    let mut collected = Collected::new();
    let body = trim_iges_tail(content);
    let records = Records::new(body);
    collected.truncated_frame = records.fixed && !body.len().is_multiple_of(RECORD_BYTES);
    for record in records {
        collected.add_record(record, limits);
    }
    Ok(collected.finish(limits))
}

/// The units name for the flag in global field 14, or the name in field 15 when the flag is 3
/// (user-defined) or unknown.
fn resolved_units(global: &GlobalSection) -> Option<&str> {
    global
        .field(14)
        .and_then(|flag| flag.parse::<u32>().ok())
        .and_then(units_name)
        .or_else(|| global.field(15))
}

/// Reads an IGES date, `YYMMDD` or `YYYYMMDD`, optionally followed by `.HHNN` or `.HHNNSS`, as
/// `YYYY-MM-DD` or `YYYY-MM-DDTHH:MM:SS`. A two-digit year of 80 or more is 19xx.
fn iges_date(text: &str) -> Option<String> {
    let (date, time) = match text.split_once('.') {
        Some((date, time)) => (date, Some(time)),
        None => (text, None),
    };
    let all_digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if !all_digits(date) {
        return None;
    }
    let number = |part: &str| part.parse::<u32>().ok();
    let (year, rest) = match date.len() {
        8 => (number(&date[..4])?, &date[4..]),
        6 => {
            let year = number(&date[..2])?;
            (if year >= 80 { 1900 + year } else { 2000 + year }, &date[2..])
        }
        _ => return None,
    };
    let (month, day) = (number(&rest[..2])?, number(&rest[2..4])?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let month_days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    if !(1..=month_days).contains(&day) {
        return None;
    }
    let Some(time) = time.filter(|time| !time.is_empty()) else {
        return Some(format!("{year:04}-{month:02}-{day:02}"));
    };
    if !all_digits(time) || (time.len() != 4 && time.len() != 6) {
        return None;
    }
    let (hour, minute) = (number(&time[..2])?, number(&time[2..4])?);
    let second = if time.len() == 6 { number(&time[4..6])? } else { 0 };
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    Some(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}"
    ))
}

fn header_entries(summary: &IgesSummary) -> Vec<(String, String)> {
    let global = &summary.global;
    let mut entries = Vec::new();
    let mut push = |label: &str, value: Option<&str>| {
        if let Some(value) = value {
            entries.push((label.to_string(), value.to_string()));
        }
    };
    push("Product", global.field(3));
    push("File name", global.field(4));
    push("System", global.field(5));
    push("Preprocessor", global.field(6));
    push("Receiver product", global.field(12));
    push("Model scale", global.field(13));
    push("Units", resolved_units(global));
    push("Author", global.field(21));
    push("Organization", global.field(22));
    push("Specification version", global.field(23));
    push("Drafting standard", global.field(24));
    push("Created", global.field(18));
    push("Model date", global.field(25));
    push("Protocol", global.field(26));
    entries.push(("Entities".to_string(), summary.entity_total.to_string()));
    entries.push(("Text entities".to_string(), summary.text_total.to_string()));
    entries
}

fn entity_type_rows(summary: &IgesSummary) -> Vec<Vec<String>> {
    let mut rows = vec![["Type", "Name", "Count"].map(String::from).to_vec()];
    for (kind, count) in &summary.entity_types {
        let name = entity_name(*kind).map_or_else(|| format!("Entity {kind}"), str::to_string);
        rows.push(vec![kind.to_string(), name, count.to_string()]);
    }
    rows
}

fn build_document(summary: &IgesSummary) -> InternalDocument {
    let mut builder = InternalDocumentBuilder::new("iges");
    builder.push_title("IGES model", None, None);
    builder.push_metadata_block(&header_entries(summary), None);

    let description = summary.start.join("\n");
    let description = description.trim();
    if !description.is_empty() {
        builder.push_heading(2, "Description", None, None);
        builder.push_paragraph(description, Vec::new(), None, None);
    }
    if !summary.entity_types.is_empty() {
        builder.push_heading(2, "Entity types", None, None);
        builder.push_table_from_cells(&entity_type_rows(summary), None, None);
    }
    if !summary.texts.is_empty() {
        builder.push_heading(
            2,
            &format!("Text ({} of {})", summary.texts.len(), summary.text_total),
            None,
            None,
        );
        let mut rows = vec![["Type", "Label", "Text"].map(String::from).to_vec()];
        rows.extend(
            summary
                .texts
                .iter()
                .map(|row| vec![row.kind.clone(), row.label.clone(), row.text.replace(['\n', '\r'], " ")]),
        );
        builder.push_table_from_cells(&rows, None, None);
    }

    let entity_types: BTreeMap<String, u64> = summary
        .entity_types
        .iter()
        .map(|(kind, count)| {
            (
                entity_name(*kind).map_or_else(|| kind.to_string(), |name| format!("{kind} {name}")),
                *count as u64,
            )
        })
        .collect();
    let global = &summary.global;
    let text = |value: Option<&str>| value.map(str::to_string);
    let iges_metadata = IgesMetadata {
        product: text(global.field(3)),
        file_name: text(global.field(4)),
        system: text(global.field(5)),
        units: text(global.field(14)),
        units_name: text(resolved_units(global)),
        author: text(global.field(21)),
        organization: text(global.field(22)),
        entity_count: summary.entity_total as u64,
        entity_types,
        text_entity_count: summary.text_total as u64,
    };
    let mut metadata = Metadata {
        title: global.field(3).map(str::to_string),
        authors: global.field(21).map(|author| vec![author.to_string()]),
        format: Some(FormatMetadata::Iges(iges_metadata)),
        ..Default::default()
    };
    // The model date, else the file date; the raw text when neither reads as one. ~keep
    let created = global
        .field(25)
        .and_then(iges_date)
        .or_else(|| global.field(18).and_then(iges_date))
        .or_else(|| global.field(25).or_else(|| global.field(18)).map(str::to_string));
    metadata.record_created_at(created.as_deref());
    builder.set_metadata(metadata);
    for message in &summary.warnings {
        builder.add_warning(warn(message.clone()));
    }
    builder.build()
}

/// IGES extractor.
#[cfg_attr(alef, alef(skip))]
pub struct IgesExtractor;

impl IgesExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for IgesExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for IgesExtractor {
    fn name(&self) -> &str {
        "iges-extractor"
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
impl InternalDocumentExtractor for IgesExtractor {
    #[cfg_attr(alef, alef(skip))]
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let limits = config.security_limits.clone().unwrap_or_default();
        let summary = parse_iges(content, &IgesLimits::with_content_limit(limits.max_content_size))?;
        let mut doc = build_document(&summary);
        doc.mime_type = mime_type.to_string();
        Ok(doc)
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[IGES_MIME_TYPE]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
#[path = "iges_tests.rs"]
mod tests;
