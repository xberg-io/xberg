//! Metadata extraction from RTF documents.

use crate::extractors::rtf::encoding::parse_rtf_control_word;
use crate::types::metadata_keys;
use ahash::AHashMap;
use serde_json::Value;
use std::borrow::Cow;

/// Parse a `{\\creatim ...}` or `{\\revtim ...}` RTF info block into ISO 8601 format.
pub(crate) fn parse_rtf_datetime(segment: &str) -> Option<String> {
    let mut year: Option<i32> = None;
    let mut month: Option<i32> = None;
    let mut day: Option<i32> = None;
    let mut hour: Option<i32> = None;
    let mut minute: Option<i32> = None;

    let mut chars = segment.chars().peekable();
    while let Some(&ch) = chars.peek() {
        if ch != '\\' {
            chars.next();
            continue;
        }
        chars.next();
        let (word, value) = parse_rtf_control_word(&mut chars);
        if let Some(v) = value {
            match word.as_str() {
                "yr" => year = Some(v),
                "mo" => month = Some(v),
                "dy" => day = Some(v),
                "hr" => hour = Some(v),
                "min" => minute = Some(v),
                _ => {}
            }
        }
    }

    let year = year?;
    // A block without a month or a day states no date; inventing January 1st would.
    let Some(month) = month else {
        return Some(format!("{year:04}"));
    };
    let Some(day) = day else {
        return Some(format!("{year:04}-{month:02}"));
    };
    let hour = hour.unwrap_or(0).max(0) as u32;
    let minute = minute.unwrap_or(0).max(0) as u32;

    Some(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:00Z",
        year, month, day, hour, minute
    ))
}

/// Locate and slice the balanced `{\\info ...}` block, if present.
fn find_rtf_info_block(rtf_content: &str) -> Option<&str> {
    let start = rtf_content.find("{\\info")?;
    let slice = &rtf_content[start..];
    let mut depth = 0usize;
    let mut end_offset: Option<usize> = None;

    for (idx, ch) in slice.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
                if depth == 0 {
                    end_offset = Some(idx + 1);
                    break;
                }
            }
            _ => {}
        }
    }

    Some(end_offset.map(|end| &slice[..end]).unwrap_or(slice))
}

/// Split an `\\info` block into its depth-2 brace-delimited segments.
fn split_info_segments(info_block: &str) -> Vec<String> {
    let mut segments: Vec<String> = Vec::new();
    let mut seg_depth = 0usize;
    let mut current = String::new();
    let mut in_segment = false;

    for ch in info_block.chars() {
        if ch == '{' {
            seg_depth += 1;
            if seg_depth == 2 {
                in_segment = true;
                current.clear();
                continue;
            }
        } else if ch == '}' {
            if seg_depth == 2 && in_segment {
                segments.push(current.clone());
                in_segment = false;
            }
            seg_depth = seg_depth.saturating_sub(1);
            continue;
        }

        if in_segment {
            current.push(ch);
        }
    }

    segments
}

/// Parse a single `\\info` segment and, if recognized, insert its value into `metadata`.
fn apply_info_segment(metadata: &mut AHashMap<Cow<'static, str>, Value>, segment: &str) {
    if !segment.starts_with('\\') {
        return;
    }

    let cleaned_segment = if segment.starts_with("\\*\\") {
        segment.replacen("\\*\\", "\\", 1)
    } else {
        segment.to_string()
    };

    let mut chars = cleaned_segment.chars().peekable();
    chars.next();
    let (keyword, numeric) = parse_rtf_control_word(&mut chars);
    let remaining: String = chars.collect();
    let trimmed = remaining.trim();

    match keyword.as_str() {
        "author" if !trimmed.is_empty() => {
            let author = trimmed.to_string();
            metadata.insert(Cow::Borrowed(metadata_keys::CREATED_BY), Value::String(author.clone()));
            metadata.insert(
                Cow::Borrowed(metadata_keys::AUTHORS),
                Value::Array(vec![Value::String(author)]),
            );
        }
        "operator" if !trimmed.is_empty() => {
            metadata.insert(
                Cow::Borrowed(metadata_keys::MODIFIED_BY),
                Value::String(trimmed.to_string()),
            );
        }
        "title" if !trimmed.is_empty() => {
            metadata.insert(Cow::Borrowed(metadata_keys::TITLE), Value::String(trimmed.to_string()));
        }
        "subject" if !trimmed.is_empty() => {
            metadata.insert(
                Cow::Borrowed(metadata_keys::SUBJECT),
                Value::String(trimmed.to_string()),
            );
        }
        "generator" if !trimmed.is_empty() => {
            metadata.insert(
                Cow::Borrowed(metadata_keys::GENERATOR),
                Value::String(trimmed.to_string()),
            );
        }
        "creatim" => {
            if let Some(dt) = parse_rtf_datetime(trimmed) {
                metadata.insert(Cow::Borrowed(metadata_keys::CREATED_AT), Value::String(dt));
            }
        }
        "revtim" => {
            if let Some(dt) = parse_rtf_datetime(trimmed) {
                metadata.insert(Cow::Borrowed(metadata_keys::MODIFIED_AT), Value::String(dt));
            }
        }
        "version" => {
            if let Some(val) = numeric.or_else(|| trimmed.parse::<i32>().ok()) {
                metadata.insert(Cow::Borrowed(metadata_keys::REVISION), Value::String(val.to_string()));
            }
        }
        "nofpages" => {
            if let Some(val) = numeric.or_else(|| trimmed.parse::<i32>().ok()) {
                metadata.insert(Cow::Borrowed(metadata_keys::PAGE_COUNT), Value::Number(val.into()));
            }
        }
        "nofwords" => {
            if let Some(val) = numeric.or_else(|| trimmed.parse::<i32>().ok()) {
                metadata.insert(Cow::Borrowed(metadata_keys::WORD_COUNT), Value::Number(val.into()));
            }
        }
        "nofchars" => {
            if let Some(val) = numeric.or_else(|| trimmed.parse::<i32>().ok()) {
                metadata.insert(Cow::Borrowed(metadata_keys::CHARACTER_COUNT), Value::Number(val.into()));
            }
        }
        "lines" => {
            if let Some(val) = numeric.or_else(|| trimmed.parse::<i32>().ok()) {
                metadata.insert(Cow::Borrowed(metadata_keys::LINE_COUNT), Value::Number(val.into()));
            }
        }
        "paragraphs" => {
            if let Some(val) = numeric.or_else(|| trimmed.parse::<i32>().ok()) {
                metadata.insert(Cow::Borrowed(metadata_keys::PARAGRAPH_COUNT), Value::Number(val.into()));
            }
        }
        _ => {}
    }
}

/// Fill in word/character/line/paragraph counts derived from the extracted text, without
/// overwriting values already parsed from the `\\info` block.
fn apply_text_derived_metadata(metadata: &mut AHashMap<Cow<'static, str>, Value>, extracted_text: &str) {
    let cleaned_text = extracted_text.trim();
    if cleaned_text.is_empty() {
        return;
    }

    let word_count = cleaned_text.split_whitespace().count() as i64;
    metadata
        .entry(Cow::Borrowed(metadata_keys::WORD_COUNT))
        .or_insert(Value::Number(word_count.into()));

    let character_count = cleaned_text.chars().count() as i64;
    metadata
        .entry(Cow::Borrowed(metadata_keys::CHARACTER_COUNT))
        .or_insert(Value::Number(character_count.into()));

    let line_count = cleaned_text.lines().count() as i64;
    metadata
        .entry(Cow::Borrowed(metadata_keys::LINE_COUNT))
        .or_insert(Value::Number(line_count.into()));

    let paragraph_count = cleaned_text.split("\n\n").filter(|p| !p.trim().is_empty()).count() as i64;
    metadata
        .entry(Cow::Borrowed(metadata_keys::PARAGRAPH_COUNT))
        .or_insert(Value::Number(paragraph_count.into()));
}

/// Extract metadata from the RTF `\\info` block and augment with computed statistics.
pub(crate) fn extract_rtf_metadata(rtf_content: &str, extracted_text: &str) -> AHashMap<Cow<'static, str>, Value> {
    let mut metadata: AHashMap<Cow<'static, str>, Value> = AHashMap::new();

    if let Some(info_block) = find_rtf_info_block(rtf_content) {
        for segment in split_info_segments(info_block) {
            apply_info_segment(&mut metadata, &segment);
        }
    }

    apply_text_derived_metadata(&mut metadata, extracted_text);

    metadata
}
