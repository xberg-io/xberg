//! SubRip (`.srt`) subtitle extractor.
//!
//! Each cue becomes one paragraph holding its text; the timings and the cue number are element
//! attributes, as in the WebVTT extractor. SubRip has no formal grammar, so nothing is dropped:
//! a block without a readable timing line is kept as text, joined to the cue before it.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::extraction::transform::normalize_line_endings;
use crate::extractors::security::SecurityBudget;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata::Metadata;
use crate::types::metadata_keys;
use ahash::AHashMap;
use async_trait::async_trait;
use std::borrow::Cow;

const SRT_MIME_TYPE: &str = "application/x-subrip";
const TIMING_ARROW: &str = "-->";
/// The markup names SubRip players accept; any other `<...>` is cue text.
const FORMATTING_TAGS: [&str; 5] = ["b", "i", "u", "s", "font"];

/// SubRip subtitle extractor.
#[cfg_attr(alef, alef(skip))]
pub struct SrtExtractor;

impl SrtExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for SrtExtractor {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, PartialEq)]
struct Cue {
    number: Option<String>,
    /// `None` for text that came with no readable timing line.
    timing: Option<(String, String)>,
    text: String,
}

/// `hh:mm:ss,mmm` (some writers use a period), returned as `hh:mm:ss.mmm`.
fn parse_timestamp(value: &str) -> Option<String> {
    let (clock, fraction) = value.split_once([',', '.'])?;
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let mut fields = clock.split(':');
    let (hours, minutes, seconds) = (fields.next()?, fields.next()?, fields.next()?);
    if fields.next().is_some() || ![hours, minutes, seconds, fraction].into_iter().all(digits) {
        return None;
    }
    Some(format!("{hours:0>2}:{minutes:0>2}:{seconds:0>2}.{fraction:0<3}"))
}

fn parse_timing_line(line: &str) -> Option<(String, String)> {
    let (start, rest) = line.split_once(TIMING_ARROW)?;
    let end = rest.split_whitespace().next()?;
    Some((parse_timestamp(start.trim())?, parse_timestamp(end)?))
}

/// Remove formatting tags and `{\...}` override blocks from a cue payload.
fn strip_markup(payload: &str) -> String {
    let mut out = String::with_capacity(payload.len());
    let mut rest = payload;
    while let Some(open) = rest.find(['<', '{']) {
        out.push_str(&rest[..open]);
        let candidate = &rest[open..];
        let is_angle = candidate.starts_with('<');
        let (opener, closer) = if is_angle { ('<', '>') } else { ('{', '}') };
        // A span ends at the next opener at the latest, so each byte is searched once. ~keep
        let close = candidate[1..]
            .find([opener, closer])
            .map(|found| found + 1)
            .filter(|&found| candidate[found..].starts_with(closer));
        let is_markup = close.is_some_and(|close| {
            let body = &candidate[1..close];
            if is_angle {
                let name = body
                    .trim_start_matches('/')
                    .split_whitespace()
                    .next()
                    .unwrap_or_default();
                FORMATTING_TAGS.iter().any(|tag| name.eq_ignore_ascii_case(tag))
            } else {
                body.starts_with('\\')
            }
        });
        match close {
            Some(close) if is_markup => rest = &candidate[close + 1..],
            _ => {
                out.push_str(&candidate[..1]);
                rest = &candidate[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn parse_cues(source: &str) -> Vec<Cue> {
    let mut cues: Vec<Cue> = Vec::new();
    let mut block: Vec<&str> = Vec::new();
    for line in source.lines().chain(std::iter::once("")) {
        if !line.trim().is_empty() {
            block.push(line);
            continue;
        }
        if block.is_empty() {
            continue;
        }
        push_block(&block, &mut cues);
        block.clear();
    }
    cues
}

fn push_block(block: &[&str], cues: &mut Vec<Cue>) {
    let timed = block
        .iter()
        .enumerate()
        .take(2)
        .find_map(|(position, line)| Some((position, parse_timing_line(line)?)));
    match timed {
        Some((position, timing)) => cues.push(Cue {
            number: (position == 1).then(|| block[0].trim().to_string()),
            timing: Some(timing),
            text: strip_markup(&block[position + 1..].join("\n")).trim().to_string(),
        }),
        None => {
            let text = strip_markup(&block.join("\n")).trim().to_string();
            match cues.last_mut() {
                Some(previous) => {
                    if !previous.text.is_empty() {
                        previous.text.push('\n');
                    }
                    previous.text.push_str(&text);
                }
                None => cues.push(Cue {
                    number: None,
                    timing: None,
                    text,
                }),
            }
        }
    }
}

impl Plugin for SrtExtractor {
    fn name(&self) -> &str {
        "srt-extractor"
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
impl InternalDocumentExtractor for SrtExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let mut budget = SecurityBudget::from_config(config);
        budget.account_text(content.len())?;

        let outcome = crate::utils::decode_with_provenance(content, None);
        let source = normalize_line_endings(crate::utils::strip_bom(&outcome.text));
        let cues = parse_cues(&source);

        let mut builder = InternalDocumentBuilder::new("srt");
        let mut body = String::new();
        for cue in cues.iter().filter(|cue| !cue.text.is_empty()) {
            let index = builder.push_paragraph(&cue.text, Vec::new(), None, None);
            let mut attributes = AHashMap::new();
            if let Some((start, end)) = &cue.timing {
                attributes.insert("start".to_string(), start.clone());
                attributes.insert("end".to_string(), end.clone());
            }
            if let Some(number) = &cue.number {
                attributes.insert("cue_id".to_string(), number.clone());
            }
            builder.set_attributes(index, attributes);
            if !body.is_empty() {
                body.push('\n');
            }
            body.push_str(&cue.text);
        }

        let mut metadata = Metadata::default();
        let timed = cues.iter().filter_map(|cue| cue.timing.as_ref());
        metadata.additional.insert(
            Cow::Borrowed(metadata_keys::CUE_COUNT),
            serde_json::json!(timed.clone().count()),
        );
        // Timestamps are zero-padded, but the hours field may grow past two digits. ~keep
        if let Some((_, end)) = timed.max_by(|left, right| (left.1.len(), &left.1).cmp(&(right.1.len(), &right.1))) {
            metadata
                .additional
                .insert(Cow::Borrowed(metadata_keys::DURATION), serde_json::json!(end));
        }
        metadata.format = Some(crate::types::FormatMetadata::Text(crate::types::TextMetadata {
            line_count: body.lines().count() as u32,
            word_count: body.split_whitespace().count() as u32,
            character_count: body.chars().count() as u32,
            headers: None,
            links: None,
            code_blocks: None,
        }));
        builder.set_metadata(metadata);

        let mut document = builder.build();
        document.mime_type = mime_type.to_string();
        if outcome.replaced_characters {
            crate::core::diagnostics::push_lossy_decode_warning(
                &mut document.processing_warnings,
                "srt",
                "SubRip source",
            );
        }
        Ok(document)
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[SRT_MIME_TYPE]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "1\r\n00:00:01,000 --> 00:00:04,000\r\n<i>Hello</i> {\\an8}world\r\n\r\n\
        2\r\n00:00:05,500 --> 00:00:07,250\r\nif a < b {then}\r\n\r\nafter a blank line\r\n";

    fn cue(number: &str, start: &str, end: &str, text: &str) -> Cue {
        Cue {
            number: Some(number.to_string()),
            timing: Some((start.to_string(), end.to_string())),
            text: text.to_string(),
        }
    }

    #[test]
    fn should_keep_cue_text_and_drop_only_formatting_markup() {
        assert_eq!(
            parse_cues(&normalize_line_endings(SAMPLE)),
            [
                cue("1", "00:00:01.000", "00:00:04.000", "Hello world"),
                cue(
                    "2",
                    "00:00:05.500",
                    "00:00:07.250",
                    "if a < b {then}\nafter a blank line"
                ),
            ]
        );
    }

    #[test]
    fn should_keep_a_long_run_of_unclosed_openers() {
        let text = format!("{}{}", "<".repeat(200_000), "{".repeat(200_000));

        assert_eq!(strip_markup(&format!("{text}x>}}<i>end</i>")), format!("{text}x>}}end"));
    }

    #[tokio::test]
    async fn should_extract_cue_text_and_duration() {
        let document = SrtExtractor::new()
            .extract_content(SAMPLE.as_bytes(), SRT_MIME_TYPE, &ExtractionConfig::default())
            .await
            .expect("SubRip extraction succeeds");

        assert_eq!(document.mime_type, SRT_MIME_TYPE);
        assert_eq!(document.elements.len(), 2);
        assert_eq!(document.elements[0].text, "Hello world");
        assert_eq!(
            document.metadata.additional.get(metadata_keys::CUE_COUNT),
            Some(&serde_json::json!(2))
        );
        assert_eq!(
            document.metadata.additional.get(metadata_keys::DURATION),
            Some(&serde_json::json!("00:00:07.250"))
        );
    }
}
