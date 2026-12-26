//! The string values of a JSON rendering, and its inline annotations after redaction.
//!
//! The matchers do not read JSON escapes, so each string value is redacted as the text it
//! encodes. The `start` and `end` offsets listed beside a rewritten string still point into the
//! original text, so those annotations are removed.

use std::ops::Range;

use serde_json::value::RawValue;
use serde_json::{Map, Value};

/// More than the renderer can nest: a section for each of 255 heading levels, two levels each,
/// then its lists, quotes and tables. The default limit of `serde_json` is lower, and the walks
/// over a parsed rendering recurse, so some limit has to stay. ~keep
const MAX_NESTING: usize = 768;

/// A string value of a JSON rendering.
pub(super) struct StringValue {
    /// The bytes of the literal in the rendering, both quotes included.
    pub(super) literal: Range<usize>,
    /// The text the literal encodes.
    pub(super) decoded: String,
    /// The value names the kind of a node or annotation.
    pub(super) is_tag: bool,
    /// The bytes of the rendering that `decoded` was read from.
    content: Range<usize>,
    /// The escape sequences of the literal, in order, as ranges of the rendering and of `decoded`.
    escapes: Vec<(Range<usize>, Range<usize>)>,
}

impl StringValue {
    /// The part of `decoded` that the bytes `raw` of the rendering touch. An end that falls
    /// inside an escape sequence moves past the character the sequence stands for. ~keep
    pub(super) fn decoded_span(&self, raw: &Range<usize>) -> Option<Range<usize>> {
        let content = &self.content;
        let position = |at: usize| {
            let before = self.escapes.partition_point(|(escape, _)| escape.start < at);
            match before.checked_sub(1).map(|index| &self.escapes[index]) {
                Some((escape, decoded)) => decoded.end + at.saturating_sub(escape.end),
                None => at - content.start,
            }
        };
        let start = raw.start.max(content.start);
        let end = raw.end.min(content.end);
        if start >= end {
            return None;
        }
        let span = position(start)..position(end);
        (!span.is_empty()).then_some(span)
    }

    /// The byte of the rendering that byte `at` of `decoded`, a character boundary, starts at.
    pub(super) fn raw_position(&self, at: usize) -> usize {
        let before = self.escapes.partition_point(|(_, decoded)| decoded.start < at);
        match before.checked_sub(1).map(|index| &self.escapes[index]) {
            Some((escape, decoded)) => escape.end + (at - decoded.end),
            None => self.content.start + at,
        }
    }
}

/// The string values of `text` in the order it writes them, or `None` when `text` is not a JSON
/// rendering. Object keys are not values.
pub(super) fn string_values(text: &str) -> Option<Vec<StringValue>> {
    parse_rendering(text)?;
    let bytes = text.as_bytes();
    let mut values = Vec::new();
    let mut at = 0;
    let mut tag_follows = false;
    while at < bytes.len() {
        if bytes[at] != b'"' {
            at += 1;
            continue;
        }
        let mut value = read_literal(text, at)?;
        at = value.literal.end;
        if text[at..].trim_start().starts_with(':') {
            tag_follows = matches!(value.decoded.as_str(), "type" | "annotation_type");
        } else {
            value.is_tag = std::mem::take(&mut tag_follows);
            values.push(value);
        }
    }
    Some(values)
}

/// The literal whose opening quote is at byte `start` of the valid JSON `text`.
fn read_literal(text: &str, start: usize) -> Option<StringValue> {
    let mut decoded = String::new();
    let mut escapes = Vec::new();
    let mut at = start + 1;
    loop {
        let stop = at + text.get(at..)?.find(['"', '\\'])?;
        decoded.push_str(&text[at..stop]);
        if text.as_bytes()[stop] == b'"' {
            return Some(StringValue {
                literal: start..stop + 1,
                decoded,
                is_tag: false,
                content: start + 1..stop,
                escapes,
            });
        }
        let length = escape_length(text, stop)?;
        let character = read_escape(text, stop, length)?;
        let decoded_start = decoded.len();
        decoded.push_str(&character);
        escapes.push((stop..stop + length, decoded_start..decoded.len()));
        at = stop + length;
    }
}

/// The length of the escape sequence whose backslash is at byte `at` of `text`.
fn escape_length(text: &str, at: usize) -> Option<usize> {
    Some(match text.as_bytes().get(at + 1)? {
        // A high surrogate is written with the low surrogate that follows it.
        b'u' if matches!(
            u32::from_str_radix(text.get(at + 2..at + 6)?, 16).ok()?,
            0xD800..=0xDBFF
        ) =>
        {
            12
        }
        b'u' => 6,
        _ => 2,
    })
}

fn read_escape(text: &str, at: usize, length: usize) -> Option<String> {
    serde_json::from_str(&format!("\"{}\"", text.get(at..at + length)?)).ok()
}

/// How many bytes at the start of `fragment`, cut from `rendering` at byte `start`, finish an
/// escape sequence that begins before it. Zero when `fragment` is not found there.
pub(super) fn escape_tail(rendering: &str, start: usize, fragment: &str) -> usize {
    if !rendering.get(start..).is_some_and(|rest| rest.starts_with(fragment)) {
        return 0;
    }
    let bytes = rendering.as_bytes();
    let escapes_at = |at: usize| {
        let preceding = bytes[..at].iter().rev().take_while(|&&byte| byte == b'\\').count();
        bytes[at] == b'\\' && preceding % 2 == 0
    };
    // The longest sequence is a surrogate pair, 12 bytes. ~keep
    (start.saturating_sub(11)..start)
        .rev()
        .find(|&at| escapes_at(at))
        .and_then(|at| (at + escape_length(rendering, at)?).checked_sub(start))
        .map_or(0, |tail| tail.min(fragment.len()))
}

/// The text of `fragment`, a piece of a JSON rendering, from byte `from` on. The piece may be
/// cut inside a string value or an escape sequence: a sequence that cannot be read stays as
/// written.
pub(super) fn decode_fragment(fragment: &str, from: usize) -> StringValue {
    let mut decoded = String::new();
    let mut escapes = Vec::new();
    let mut at = from;
    while let Some(stop) = fragment[at..].find('\\').map(|offset| at + offset) {
        decoded.push_str(&fragment[at..stop]);
        let read =
            escape_length(fragment, stop).and_then(|length| Some((length, read_escape(fragment, stop, length)?)));
        let Some((length, character)) = read else {
            decoded.push('\\');
            at = stop + 1;
            continue;
        };
        let decoded_start = decoded.len();
        decoded.push_str(&character);
        escapes.push((stop..stop + length, decoded_start..decoded.len()));
        at = stop + length;
    }
    decoded.push_str(&fragment[at..]);
    StringValue {
        literal: from..fragment.len(),
        decoded,
        is_tag: false,
        content: from..fragment.len(),
        escapes,
    }
}

/// Remove from `redacted`, the redacted form of the JSON rendering `original`, the inline
/// annotations of every string that redaction changed. The document-level `annotations` are PDF
/// annotations, which hold no offsets, and stay. Text that is not a JSON rendering is returned
/// as it is.
pub(super) fn drop_stale_annotations(original: &str, redacted: String) -> String {
    if original == redacted {
        return redacted;
    }
    let Some(before) = parse_rendering(original) else {
        return redacted;
    };
    let Some(mut after) = parse_json(&redacted) else {
        return redacted;
    };
    let Some(document) = after.as_object_mut() else {
        return redacted;
    };
    let mut removed = before.get("title") != document.get("title") && remove_key(document, "title_annotations");
    removed |= drop_in_nodes(before.get("body"), document.get_mut("body"));
    if !removed {
        return redacted;
    }
    let written = if original.starts_with("{\n") {
        serde_json::to_string_pretty(&after)
    } else {
        serde_json::to_string(&after)
    };
    written.unwrap_or(redacted)
}

/// `text` as a value, if it has the shape that [`crate::rendering::render_json`] writes.
fn parse_rendering(text: &str) -> Option<Value> {
    if !text.starts_with('{') {
        return None;
    }
    let value = parse_json(text)?;
    let document = value.as_object()?;
    let rendering = document
        .keys()
        .all(|key| matches!(key.as_str(), "title" | "title_annotations" | "body" | "annotations"))
        && document
            .get("body")?
            .as_array()?
            .iter()
            .all(|node| node.get("type").is_some_and(Value::is_string))
        && document.iter().all(|(key, value)| is_rendering_field(key, value));
    rendering.then_some(value)
}

/// A list or object whose closing bracket has not been read.
enum Open {
    Array(Vec<Value>),
    Object(Map<String, Value>, Option<String>),
}

/// `text` as a value, nested at most [`MAX_NESTING`] deep.
fn parse_json(text: &str) -> Option<Value> {
    // Checks the syntax without recursion, so the walk below reads only valid JSON. ~keep
    serde_json::from_str::<&RawValue>(text).ok()?;
    let mut open = Vec::new();
    let mut at = 0;
    while let Some(&byte) = text.as_bytes().get(at) {
        let value = match byte {
            b'{' | b'[' => {
                if open.len() == MAX_NESTING {
                    return None;
                }
                open.push(if byte == b'{' {
                    Open::Object(Map::new(), None)
                } else {
                    Open::Array(Vec::new())
                });
                at += 1;
                continue;
            }
            b'}' | b']' => {
                at += 1;
                match open.pop()? {
                    Open::Array(items) => Value::Array(items),
                    Open::Object(object, _) => Value::Object(object),
                }
            }
            b'"' => {
                let string = read_literal(text, at)?;
                at = string.literal.end;
                if let Some(Open::Object(_, key @ None)) = open.last_mut() {
                    *key = Some(string.decoded);
                    continue;
                }
                Value::String(string.decoded)
            }
            b',' | b':' | b' ' | b'\t' | b'\n' | b'\r' => {
                at += 1;
                continue;
            }
            _ => {
                let end = text[at..]
                    .find([',', '}', ']', ' ', '\t', '\n', '\r'])
                    .map_or(text.len(), |length| at + length);
                let scalar = serde_json::from_str(&text[at..end]).ok()?;
                at = end;
                scalar
            }
        };
        match open.last_mut() {
            Some(Open::Array(items)) => items.push(value),
            Some(Open::Object(object, key)) => {
                object.insert(key.take()?, value);
            }
            None => return Some(value),
        }
    }
    None
}

/// Whether [`crate::rendering::render_json`] can write `value` under `key`. JSON with another
/// key or type is not a rendering: it can hold document text or numbers there, so it is redacted
/// as text. ~keep
fn is_rendering_field(key: &str, value: &Value) -> bool {
    match key {
        "alt" | "annotation_type" | "author" | "color" | "content" | "format" | "heading" | "id" | "key"
        | "language" | "marked_text" | "modified" | "name" | "origin" | "scale_ratio" | "src" | "subject"
        | "subtype" | "text" | "title" | "type" | "url" | "value" => value.is_string(),
        "kind" => value.is_string() || is_rendering_object(value),
        "annotation" | "bounding_box" | "measure" => is_rendering_object(value),
        "annotations" | "body" | "cell_annotations" | "entries" | "items" | "quad_points" | "title_annotations"
        | "vertices" => is_array_of(value, is_rendering_object),
        "headers" => is_array_of(value, Value::is_string),
        "rows" => is_array_of(value, |row| is_array_of(row, Value::is_string)),
        "ink_list" => is_array_of(value, |stroke| is_array_of(stroke, is_rendering_object)),
        "ordered" => value.is_boolean(),
        "level" => value.as_u64().is_some_and(|number| u8::try_from(number).is_ok()),
        "col" | "end" | "number" | "page" | "page_number" | "row" | "start" => {
            value.as_u64().is_some_and(|number| u32::try_from(number).is_ok())
        }
        "x0" | "x1" | "y0" | "y1" => is_coordinate(value),
        "x" | "y" => is_coordinate(value) || is_array_of(value, is_coordinate),
        "angle" | "area" | "distance" | "slope" => is_array_of(value, is_coordinate),
        _ => false,
    }
}

fn is_rendering_object(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|object| object.iter().all(|(key, value)| is_rendering_field(key, value)))
}

fn is_array_of(value: &Value, item: impl Fn(&Value) -> bool) -> bool {
    value.as_array().is_some_and(|items| items.iter().all(item))
}

/// A float of the renderer, which writes a value that is not finite as `null`.
fn is_coordinate(value: &Value) -> bool {
    value.is_number() || value.is_null()
}

fn drop_in_nodes(before: Option<&Value>, after: Option<&mut Value>) -> bool {
    let (Some(Value::Array(before)), Some(Value::Array(after))) = (before, after) else {
        return false;
    };
    let mut removed = false;
    for (before, after) in before.iter().zip(after) {
        removed |= drop_in_node(before, after);
    }
    removed
}

/// A node or list item. Its `annotations` index the first of `text`, `heading` and `title` that
/// it writes. A metadata block with parsed entries writes none: its offsets index the text the
/// entries were read from. ~keep
fn drop_in_node(before: &Value, after: &mut Value) -> bool {
    let Some(node) = after.as_object_mut() else {
        return false;
    };
    let indexed = ["text", "heading", "title"]
        .into_iter()
        .find(|key| node.contains_key(*key))
        .unwrap_or("entries");
    let changed = before.get(indexed) != node.get(indexed);
    let mut removed = changed && remove_key(node, "annotations");
    removed |= drop_in_cells(before, node);
    for key in ["body", "items"] {
        removed |= drop_in_nodes(before.get(key), node.get_mut(key));
    }
    removed
}

fn drop_in_cells(before: &Value, table: &mut Map<String, Value>) -> bool {
    let (Some(before), Some(Value::Array(records))) = (before.as_object(), table.get("cell_annotations")) else {
        return false;
    };
    let kept: Vec<Value> = records
        .iter()
        .filter(|record| cell(before, record) == cell(table, record))
        .cloned()
        .collect();
    if kept.len() == records.len() {
        return false;
    }
    if kept.is_empty() {
        remove_key(table, "cell_annotations");
    } else {
        table.insert("cell_annotations".to_string(), Value::Array(kept));
    }
    true
}

/// The cell a record of `cell_annotations` names. A non-empty `headers` is row 0.
fn cell<'a>(table: &'a Map<String, Value>, record: &Value) -> Option<&'a Value> {
    let mut row = usize::try_from(record.get("row")?.as_u64()?).ok()?;
    let col = usize::try_from(record.get("col")?.as_u64()?).ok()?;
    if let Some(headers) = table.get("headers")?.as_array().filter(|headers| !headers.is_empty()) {
        match row.checked_sub(1) {
            Some(body_row) => row = body_row,
            None => return headers.get(col),
        }
    }
    table.get("rows")?.get(row)?.get(col)
}

/// Remove `key`, keeping the order of the other keys.
fn remove_key(object: &mut Map<String, Value>, key: &str) -> bool {
    let present = object.contains_key(key);
    if present {
        object.retain(|name, _| name != key);
    }
    present
}

#[cfg(test)]
mod tests {
    use crate::core::config::redaction::{ExternalRedactionFinding, RedactionConfig, RedactionPattern, RedactionTerm};
    use crate::text::redaction::redact_with_entities;
    use crate::types::entity::{Entity, EntityCategory};
    use crate::types::redaction::RedactionStrategy;
    use crate::types::translation::Translation;
    use crate::types::{Chunk, ExtractedDocument, PageContent, Table};

    fn redact_with(content: &str, config: &RedactionConfig) -> ExtractedDocument {
        let mut doc = ExtractedDocument {
            content: content.to_string(),
            ..Default::default()
        };
        redact_with_entities(&mut doc, config, &[]).expect("redaction must succeed");
        doc
    }

    fn term(label: &str, value: &str) -> RedactionConfig {
        RedactionConfig {
            custom_terms: vec![RedactionTerm::labeled(label, value)],
            strategy: RedactionStrategy::Mask,
            ..Default::default()
        }
    }

    fn finding_spans(doc: &ExtractedDocument) -> Vec<(u32, u32)> {
        let report = doc.redaction_report.as_ref().expect("report");
        report.findings.iter().map(|f| (f.start, f.end)).collect()
    }

    #[test]
    fn should_redact_json_output_by_string_value() {
        let source = concat!(
            r#"{"body":[{"type":"paragraph","text":"Met Jane \"JD\" Doe","#,
            r#""annotations":[{"start":0,"end":3,"kind":{"annotation_type":"bold"}}]},"#,
            r#"{"type":"paragraph","text":"a \"quote\"\n\u0001","#,
            r#""annotations":[{"start":0,"end":1,"kind":{"annotation_type":"bold"}}]}]}"#,
        );

        let doc = redact_with(source, &term("name", r#"Jane "JD" Doe"#));

        assert_eq!(
            doc.content,
            concat!(
                r#"{"body":[{"type":"paragraph","text":"Met [REDACTED]"},"#,
                r#"{"type":"paragraph","text":"a \"quote\"\n\u0001","#,
                r#""annotations":[{"start":0,"end":1,"kind":{"annotation_type":"bold"}}]}]}"#,
            )
        );
        let start = source.find("Jane").expect("present") as u32;
        let end = source.find(" Doe").expect("present") as u32 + 4;
        assert_eq!(finding_spans(&doc), [(start, end)]);
    }

    #[test]
    fn should_redact_a_json_string_value_that_follows_an_escaped_line_break() {
        let source = r#"{"body":[{"type":"paragraph","text":"\ud83d\ude00\nZarnak"}]}"#;

        let doc = redact_with(source, &term("name", "Zarnak"));

        assert_eq!(
            doc.content,
            r#"{"body":[{"type":"paragraph","text":"😀\n[REDACTED]"}]}"#
        );
        let start = source.find("Zarnak").expect("present") as u32;
        assert_eq!(finding_spans(&doc), [(start, start + 6)]);
    }

    #[test]
    fn should_redact_a_term_written_in_its_escaped_form() {
        let source = r#"{"body":[{"type":"paragraph","text":"Met Jane \"JD\" Doe"}]}"#;

        let doc = redact_with(source, &term("name", r#"Jane \"JD\" Doe"#));

        assert_eq!(
            doc.content,
            r#"{"body":[{"type":"paragraph","text":"Met [REDACTED]"}]}"#
        );
        assert_eq!(finding_spans(&doc).len(), 1);
    }

    #[test]
    fn should_escape_a_replacement_written_into_json_output() {
        let config = RedactionConfig {
            strategy: RedactionStrategy::TokenReplace,
            ..term(r#"a"b"#, "Zarnak")
        };
        let source =
            "{\n  \"body\": [\n    {\n      \"type\": \"paragraph\",\n      \"text\": \"Zarnak\"\n    }\n  ]\n}";

        let doc = redact_with(source, &config);

        assert_eq!(
            doc.content,
            "{\n  \"body\": [\n    {\n      \"type\": \"paragraph\",\n      \"text\": \"[A\\\"B_1]\"\n    }\n  ]\n}"
        );
    }

    #[test]
    fn should_keep_json_output_parseable_for_a_match_across_two_values() {
        let config = RedactionConfig {
            custom_patterns: vec![RedactionPattern {
                label: "span".to_string(),
                pattern: "alpha.*omega".to_string(),
                case_sensitive: true,
            }],
            strategy: RedactionStrategy::Mask,
            ..Default::default()
        };
        let source = concat!(
            r#"{"body":[{"type":"paragraph","text":"see alpha"},"#,
            r#"{"type":"paragraph","text":"omega end"}]}"#,
        );

        let doc = redact_with(source, &config);

        assert_eq!(
            doc.content,
            concat!(
                r#"{"body":[{"type":"paragraph","text":"see [REDACTED]"},"#,
                r#"{"type":"paragraph","text":"[REDACTED] end"}]}"#,
            )
        );
    }

    /// A document whose content is a JSON rendering of a name that JSON escapes, with the same
    /// name in a page and a table cell.
    fn document_with_escaped_name() -> ExtractedDocument {
        ExtractedDocument {
            content: r#"{"body":[{"type":"paragraph","text":"Met Jane \"JD\" Doe"}]}"#.to_string(),
            pages: Some(vec![PageContent {
                page_number: 1,
                content: r#"Met Jane "JD" Doe"#.to_string(),
                tables: Vec::new(),
                image_indices: Vec::new(),
                image_preprocessing: None,
                hierarchy: None,
                is_blank: None,
                layout_regions: Vec::new(),
                speaker_notes: None,
                section_name: None,
                sheet_name: None,
                ocr_confidence: None,
                native_content: None,
                geometry: None,
                viewports: Vec::new(),
            }]),
            tables: vec![std::sync::Arc::new(Table {
                cells: vec![vec![r#"Jane "JD" Doe"#.to_string()]],
                ..Default::default()
            })],
            ..Default::default()
        }
    }

    fn assert_escaped_name_redacted(doc: &ExtractedDocument) {
        assert_eq!(
            doc.content,
            r#"{"body":[{"type":"paragraph","text":"Met [REDACTED]"}]}"#
        );
        assert_eq!(doc.pages.as_ref().expect("pages")[0].content, "Met [REDACTED]");
        assert_eq!(doc.tables[0].cells[0], ["[REDACTED]"]);
        assert_eq!(finding_spans(doc).len(), 3);
    }

    #[test]
    fn should_redact_other_fields_for_a_mention_read_from_json_output() {
        let mut doc = document_with_escaped_name();
        let entities = [Entity {
            category: EntityCategory::Person,
            text: r#"Jane \"JD\" Doe"#.to_string(),
            start: 0,
            end: 0,
            confidence: None,
        }];

        redact_with_entities(&mut doc, &RedactionConfig::default(), &entities).expect("redaction must succeed");

        assert_escaped_name_redacted(&doc);
    }

    #[test]
    fn should_redact_other_fields_for_a_finding_that_points_into_json_output() {
        let mut doc = document_with_escaped_name();
        let start = doc.content.find("Jane").expect("present") as u32;
        let end = doc.content.find(" Doe").expect("present") as u32 + 4;
        let config = RedactionConfig {
            findings: vec![ExternalRedactionFinding {
                label: "name".to_string(),
                start: Some(start),
                end: Some(end),
                ..Default::default()
            }],
            strategy: RedactionStrategy::Mask,
            ..Default::default()
        };

        redact_with_entities(&mut doc, &config, &[]).expect("redaction must succeed");

        assert_escaped_name_redacted(&doc);
    }

    fn chunk(content: &str, byte_start: usize) -> Chunk {
        serde_json::from_value(serde_json::json!({
            "content": content,
            "metadata": {
                "byte_start": byte_start,
                "byte_end": byte_start + content.len(),
                "chunk_index": 0,
                "total_chunks": 1,
            },
        }))
        .expect("a chunk")
    }

    fn person(text: &str) -> Entity {
        Entity {
            category: EntityCategory::Person,
            text: text.to_string(),
            start: 0,
            end: 0,
            confidence: None,
        }
    }

    #[test]
    fn should_redact_chunks_of_json_output_by_decoded_text() {
        let rendering = r#"{"body":[{"type":"paragraph","text":"Met Jane \"JD\" Doe\nZarnak"}]}"#;
        let start = rendering.find("Met").expect("present");
        let mut doc = ExtractedDocument {
            content: rendering.to_string(),
            chunks: Some(vec![chunk(&rendering[start..], start)]),
            ..Default::default()
        };
        let config = RedactionConfig {
            strategy: RedactionStrategy::Mask,
            ..Default::default()
        };

        redact_with_entities(&mut doc, &config, &[person(r#"Jane "JD" Doe"#), person("Zarnak")])
            .expect("redaction must succeed");

        assert_eq!(
            doc.chunks.expect("chunks")[0].content,
            r#"Met [REDACTED]\n[REDACTED]"}]}"#
        );
    }

    #[test]
    fn should_redact_a_chunk_that_starts_inside_an_escape_sequence() {
        let rendering = r#"{"body":[{"type":"paragraph","text":"a\nZarnak"}]}"#;
        let start = rendering.find("nZarnak").expect("present");
        let mut doc = ExtractedDocument {
            content: rendering.to_string(),
            chunks: Some(vec![chunk(&rendering[start..], start)]),
            ..Default::default()
        };
        let config = RedactionConfig {
            strategy: RedactionStrategy::Mask,
            ..Default::default()
        };

        redact_with_entities(&mut doc, &config, &[person("Zarnak")]).expect("redaction must succeed");

        assert_eq!(doc.chunks.expect("chunks")[0].content, r#"n[REDACTED]"}]}"#);
    }

    #[test]
    fn should_escape_a_replacement_written_into_a_chunk_of_json_output() {
        let rendering = r#"{"body":[{"type":"paragraph","text":"\tZarnak"}]}"#;
        let start = rendering.find(r"\t").expect("present");
        let end = rendering.len() - 4;
        let mut doc = ExtractedDocument {
            content: rendering.to_string(),
            chunks: Some(vec![chunk(&rendering[start..end], start)]),
            ..Default::default()
        };
        let config = RedactionConfig {
            strategy: RedactionStrategy::TokenReplace,
            ..term(r#"a"b"#, "Zarnak")
        };

        redact_with_entities(&mut doc, &config, &[]).expect("redaction must succeed");

        assert_eq!(doc.chunks.expect("chunks")[0].content, r#"\t[A\"B_1]"#);
    }

    #[test]
    fn should_redact_translated_json_output_by_string_value() {
        let rendering = r#"{"body":[{"type":"paragraph","text":"Met Jane \"JD\" Doe"}]}"#;
        let mut doc = ExtractedDocument {
            translation: Some(Translation {
                target_lang: "de".to_string(),
                source_lang: None,
                content: rendering.to_string(),
                formatted_content: Some(rendering.to_string()),
            }),
            ..Default::default()
        };

        redact_with_entities(&mut doc, &term("name", r#"Jane "JD" Doe"#), &[]).expect("redaction must succeed");

        let translation = doc.translation.expect("translation");
        let redacted = r#"{"body":[{"type":"paragraph","text":"Met [REDACTED]"}]}"#;
        assert_eq!(translation.content, redacted);
        assert_eq!(translation.formatted_content.as_deref(), Some(redacted));
    }

    #[test]
    fn should_redact_unparseable_json_output_as_text() {
        let mut doc = ExtractedDocument {
            content: r#"{"body":[{"type":"paragraph","text":"Zarnak"#.to_string(),
            ..Default::default()
        };
        doc.metadata.output_format = Some("json".to_string());

        redact_with_entities(&mut doc, &term("name", "Zarnak"), &[]).expect("redaction must succeed");

        assert_eq!(doc.content, r#"{"body":[{"type":"paragraph","text":"[REDACTED]"#);
    }

    const RENDERING: &str = concat!(
        r#"{"title":"Zarnak Quorlim notes","#,
        r#""title_annotations":[{"start":15,"end":20,"kind":{"annotation_type":"bold"}}],"#,
        r#""body":[{"type":"section","heading":"Intro","level":1,"body":["#,
        r#"{"type":"paragraph","text":"Zarnak Quorlim signed here","#,
        r#""annotations":[{"start":15,"end":21,"kind":{"annotation_type":"bold"}}]},"#,
        r#"{"type":"paragraph","text":"Signed by Zarnak Quorlim","#,
        r#""annotations":[{"start":10,"end":24,"kind":{"annotation_type":"italic"}}]},"#,
        r#"{"type":"paragraph","text":"untouched","#,
        r#""annotations":[{"start":0,"end":9,"kind":{"annotation_type":"bold"}}]},"#,
        r#"{"type":"list","ordered":false,"items":[{"text":"Zarnak Quorlim signed","#,
        r#""annotations":[{"start":15,"end":21,"kind":{"annotation_type":"bold"}}]}]},"#,
        r#"{"type":"table","headers":["Name","Note"],"rows":[["Zarnak Quorlim","ok"]],"cell_annotations":["#,
        r#"{"row":1,"col":0,"annotation":{"start":0,"end":6,"kind":{"annotation_type":"bold"}}},"#,
        r#"{"row":1,"col":1,"annotation":{"start":0,"end":2,"kind":{"annotation_type":"bold"}}}]}],"#,
        r#""annotations":[{"start":0,"end":5,"kind":{"annotation_type":"italic"}}]}],"#,
        r#""annotations":[{"annotation_type":"text","content":"note","page_number":1}]}"#,
    );

    const REDACTED: &str = concat!(
        r#"{"title":"[REDACTED] notes","#,
        r#""body":[{"type":"section","heading":"Intro","level":1,"body":["#,
        r#"{"type":"paragraph","text":"[REDACTED] signed here"},"#,
        r#"{"type":"paragraph","text":"Signed by [REDACTED]"},"#,
        r#"{"type":"paragraph","text":"untouched","#,
        r#""annotations":[{"start":0,"end":9,"kind":{"annotation_type":"bold"}}]},"#,
        r#"{"type":"list","ordered":false,"items":[{"text":"[REDACTED] signed"}]},"#,
        r#"{"type":"table","headers":["Name","Note"],"rows":[["[REDACTED]","ok"]],"cell_annotations":["#,
        r#"{"row":1,"col":1,"annotation":{"start":0,"end":2,"kind":{"annotation_type":"bold"}}}]}],"#,
        r#""annotations":[{"start":0,"end":5,"kind":{"annotation_type":"italic"}}]}],"#,
        r#""annotations":[{"annotation_type":"text","content":"note","page_number":1}]}"#,
    );

    fn redact(doc: &mut ExtractedDocument) {
        let entities = vec![Entity {
            category: EntityCategory::Person,
            text: "Zarnak Quorlim".to_string(),
            start: 0,
            end: 14,
            confidence: None,
        }];
        redact_with_entities(doc, &RedactionConfig::default(), &entities).expect("redaction must succeed");
    }

    #[test]
    fn should_drop_the_annotations_of_rewritten_strings_in_a_json_rendering() {
        let mut doc = ExtractedDocument {
            content: RENDERING.to_string(),
            formatted_content: Some(RENDERING.to_string()),
            ..Default::default()
        };

        redact(&mut doc);

        assert_eq!(doc.content, REDACTED);
        assert_eq!(doc.formatted_content.as_deref(), Some(REDACTED));
    }

    #[test]
    fn should_keep_annotations_when_only_an_unindexed_title_changes() {
        let source = concat!(
            r#"{"body":[{"type":"admonition","kind":"note","title":"Zarnak","text":"read this","#,
            r#""annotations":[{"start":0,"end":4,"kind":{"annotation_type":"bold"}}]}]}"#,
        );

        let doc = redact_with(source, &term("name", "Zarnak"));

        assert_eq!(
            doc.content,
            concat!(
                r#"{"body":[{"type":"admonition","kind":"note","title":"[REDACTED]","text":"read this","#,
                r#""annotations":[{"start":0,"end":4,"kind":{"annotation_type":"bold"}}]}]}"#,
            )
        );
    }

    #[test]
    fn should_redact_a_deeply_nested_json_rendering_by_string_value() {
        let open: String = (1..=255)
            .map(|level| format!(r#"{{"type":"section","heading":"h","level":{level},"body":["#))
            .collect();
        let close = "]}".repeat(255);
        let annotation = r#""annotations":[{"start":0,"end":3,"kind":{"annotation_type":"bold"}}]"#;
        let source =
            format!(r#"{{"body":[{open}{{"type":"paragraph","text":"Met Jane \"JD\" Doe",{annotation}}}{close}]}}"#);

        let doc = redact_with(&source, &term("name", r#"Jane "JD" Doe"#));

        assert_eq!(
            doc.content,
            format!(r#"{{"body":[{open}{{"type":"paragraph","text":"Met [REDACTED]"}}{close}]}}"#)
        );
    }

    #[test]
    fn should_parse_json_as_serde_json_does() {
        let source = " {\"a\" : [1, -2.5e3, true, false, null, {}, [], \"\\u00e9\\n\"], \"b\":{\"c\":\"d\"}} ";

        let parsed = super::parse_json(source).expect("parses");

        assert_eq!(
            parsed,
            serde_json::from_str::<serde_json::Value>(source).expect("valid")
        );
        assert_eq!(super::parse_json("{\"a\":1"), None);
        assert_eq!(super::parse_json("{} {}"), None);
    }

    #[test]
    fn should_redact_a_number_under_a_text_key_as_text() {
        let source = r#"{"body":[{"type":"paragraph","value":90817263}]}"#;

        let doc = redact_with(source, &term("name", "90817263"));

        assert_eq!(doc.content, r#"{"body":[{"type":"paragraph","value":[REDACTED]}]}"#);
        let start = source.find("90817263").expect("present") as u32;
        assert_eq!(finding_spans(&doc), [(start, start + 8)]);
    }

    #[test]
    fn should_redact_a_number_too_large_for_its_key_as_text() {
        let source = r#"{"body":[{"type":"footnote_ref","number":9081726354}]}"#;

        let doc = redact_with(source, &term("name", "9081726354"));

        assert_eq!(doc.content, r#"{"body":[{"type":"footnote_ref","number":[REDACTED]}]}"#);
    }

    #[test]
    fn should_read_every_value_type_of_a_rendering() {
        let source = concat!(
            r#"{"title":"t","title_annotations":[],"body":["#,
            r#"{"type":"section","heading":"h","level":1,"body":[{"type":"list","ordered":true,"items":[{"text":"i"}]}]},"#,
            r#"{"type":"table","headers":["a"],"rows":[["b"]],"cell_annotations":["#,
            r#"{"row":0,"col":0,"annotation":{"start":0,"end":1,"kind":{"annotation_type":"link","url":"u"}}}]},"#,
            r#"{"type":"admonition","kind":"note","text":"x"},"#,
            r#"{"type":"slide","number":2},{"type":"page_break","page":3},"#,
            r#"{"type":"metadata_block","entries":[{"key":"k","value":"v"}]}],"#,
            r#""annotations":[{"annotation_type":"line","page_number":1,"#,
            r#""bounding_box":{"x0":0.5,"y0":null,"x1":2.0,"y1":3.0},"quad_points":[],"#,
            r#""vertices":[{"x":1.0,"y":2.0}],"ink_list":[[{"x":1.0,"y":2.0}]],"#,
            r#""measure":{"subtype":"RL","x":[1.0],"y":[],"distance":[2.0],"area":[],"angle":[],"slope":[]}}]}"#,
        );

        let values = super::string_values(source).expect("a rendering");

        assert_eq!(values.len(), 20);
    }

    #[test]
    fn should_leave_other_json_text_annotations_alone() {
        let source = r#"{"name":"Zarnak Quorlim","body":[{"type":"x","text":"Zarnak Quorlim","annotations":[1]}]}"#;
        let mut doc = ExtractedDocument {
            content: source.to_string(),
            ..Default::default()
        };

        redact(&mut doc);

        assert_eq!(
            doc.content,
            r#"{"name":"[REDACTED]","body":[{"type":"x","text":"[REDACTED]","annotations":[1]}]}"#
        );
    }
}
