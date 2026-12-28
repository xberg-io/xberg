//! Advanced SubStation Alpha subtitle extraction.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::extractors::security::{SecurityBudget, SecurityError};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::{FormatMetadata, Metadata, TextMetadata, metadata_keys};
use ahash::AHashMap;
use async_trait::async_trait;
use std::borrow::Cow;

use super::vtt::format_timestamp;

const MIME_TYPE: &str = "text/x-ass";

#[cfg_attr(alef, alef(skip))]
pub(crate) struct AssExtractor;

#[derive(Clone, Copy)]
struct EventFormat {
    start: usize,
    end: usize,
    speaker: Option<usize>,
    columns: usize,
}

impl EventFormat {
    const STANDARD: Self = Self {
        start: 1,
        end: 2,
        speaker: Some(4),
        columns: 10,
    };

    fn parse(value: &str, budget: &mut SecurityBudget) -> std::result::Result<Option<Self>, SecurityError> {
        let (mut start, mut end, mut speaker, mut columns) = (None, None, None, 0);
        let mut last_is_text = false;
        for (index, field) in value.split(',').map(str::trim).enumerate() {
            budget.step()?;
            if field.eq_ignore_ascii_case("Start") {
                start = Some(index);
            } else if field.eq_ignore_ascii_case("End") {
                end = Some(index);
            } else if field.eq_ignore_ascii_case("Name") || field.eq_ignore_ascii_case("Actor") {
                speaker = Some(index);
            }
            last_is_text = field.eq_ignore_ascii_case("Text");
            columns = index + 1;
        }
        // ASS requires Text last so literal commas in the dialogue remain unambiguous.
        Ok(match (start, end) {
            (Some(start), Some(end)) if last_is_text => Some(Self {
                start,
                end,
                speaker,
                columns,
            }),
            _ => None,
        })
    }

    fn cue<'a>(
        self,
        value: &'a str,
        wrap_style: u8,
        budget: &mut SecurityBudget,
    ) -> std::result::Result<Option<Cue<'a>>, SecurityError> {
        let mut start = None;
        let mut end = None;
        let mut speaker = None;
        let mut text = None;
        for (index, field) in value.splitn(self.columns, ',').enumerate() {
            budget.step()?;
            if index == self.start {
                start = timestamp(field.trim());
            } else if index == self.end {
                end = timestamp(field.trim());
            } else if Some(index) == self.speaker {
                speaker = Some(field.trim()).filter(|name| !name.is_empty());
            } else if index == self.columns - 1 {
                text = Some(strip_overrides(field.trim(), wrap_style, budget)?);
            }
        }
        Ok(match (start, end, text) {
            (Some(start), Some(end), Some(text)) if start <= end => Some(Cue {
                start,
                end,
                speaker,
                text,
            }),
            _ => None,
        })
    }
}

struct Cue<'a> {
    start: u64,
    end: u64,
    speaker: Option<&'a str>,
    text: String,
}

fn timestamp(value: &str) -> Option<u64> {
    let (time, centiseconds) = value.split_once('.')?;
    let (hours, time) = time.split_once(':')?;
    let (minutes, seconds) = time.split_once(':')?;
    if ![hours, minutes, seconds, centiseconds]
        .into_iter()
        .all(|field| !field.is_empty() && field.bytes().all(|byte| byte.is_ascii_digit()))
        || centiseconds.len() != 2
    {
        return None;
    }
    let hours: u64 = hours.parse().ok()?;
    let minutes: u64 = minutes.parse().ok()?;
    let seconds: u64 = seconds.parse().ok()?;
    let fraction: u64 = centiseconds.parse().ok()?;
    if minutes >= 60 || seconds >= 60 {
        return None;
    }
    hours
        .checked_mul(3_600_000)?
        .checked_add(minutes * 60_000 + seconds * 1_000 + fraction * 10)
}

fn strip_overrides(
    mut source: &str,
    wrap_style: u8,
    budget: &mut SecurityBudget,
) -> std::result::Result<String, SecurityError> {
    let mut text = String::new();
    let mut drawing = false;
    let mut soft_break = wrap_style == 2;
    while let Some(index) = source.find(['{', '\\']) {
        budget.step()?;
        if !drawing {
            text.push_str(&source[..index]);
        }
        source = &source[index..];
        if let Some(after_open) = source.strip_prefix('{') {
            if let Some(end) = after_open.find(['{', '}'])
                && after_open.as_bytes()[end] == b'}'
            {
                for tag in after_open[..end].split('\\').skip(1) {
                    budget.step()?;
                    if let Some(mode) = tag.strip_prefix('p').and_then(|mode| mode.trim().parse::<i32>().ok()) {
                        drawing = mode > 0;
                    } else if let Some(style) = tag.strip_prefix('q').and_then(|style| style.trim().parse::<u8>().ok())
                        && style <= 3
                    {
                        soft_break = style == 2;
                    }
                }
                source = &after_open[end + 1..];
                continue;
            }
        } else if let Some(escape) = source.as_bytes().get(1) {
            let replacement = match escape {
                b'N' => Some('\n'),
                b'n' => Some(if soft_break { '\n' } else { ' ' }),
                b'h' => Some('\u{a0}'),
                _ => None,
            };
            if let Some(replacement) = replacement {
                if !drawing {
                    text.push(replacement);
                }
                source = &source[2..];
                continue;
            }
        }
        if !drawing {
            text.push_str(&source[..1]);
        }
        source = &source[1..];
    }
    if !drawing {
        text.push_str(source);
    }
    Ok(text.trim().to_owned())
}

#[cfg(feature = "quality")]
fn decode_ass(content: &[u8], config: &ExtractionConfig) -> Result<crate::utils::DecodeOutcome> {
    use crate::extractors::security::{SecurityLimits, StringGrowthValidator};

    let max = config.security_limits.as_ref().map_or_else(
        || SecurityLimits::default().max_content_size,
        |limits| limits.max_content_size,
    );
    let cancel = config.runtime.cancel_token.as_ref();
    crate::utils::string_utils::safe_decode_with_check(content, None, |encoding| {
        // Count each decoder candidate's UTF-8 bytes before it allocates. The decoder
        // selects the charset (including a BOM) exactly as the regular decode does.
        let mut growth = StringGrowthValidator::new(max);
        let mut decoder = encoding.new_decoder();
        let mut remaining = content;
        let mut scratch = [0; 4096];
        loop {
            crate::cancellation::check_cancelled(cancel)?;
            let (result, read, written, _) = decoder.decode_to_utf8(remaining, &mut scratch, true);
            growth.check_append(written)?;
            if result == encoding_rs::CoderResult::InputEmpty {
                return Ok(());
            }
            remaining = &remaining[read..];
        }
    })
}

#[cfg(not(feature = "quality"))]
fn decoded_size_bound(content: &[u8]) -> usize {
    content.utf8_chunks().fold(0usize, |size, chunk| {
        size.saturating_add(chunk.valid().len())
            .saturating_add(usize::from(!chunk.invalid().is_empty()) * char::REPLACEMENT_CHARACTER.len_utf8())
    })
}

impl Plugin for AssExtractor {
    fn name(&self) -> &str {
        "ass-extractor"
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
impl InternalDocumentExtractor for AssExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let mut budget = SecurityBudget::from_config(config);
        budget.account_text(content.len())?;
        #[cfg(not(feature = "quality"))]
        let decoded = {
            // Charge only the additional UTF-8 bytes before the decoder allocates.
            budget.account_text(decoded_size_bound(content).saturating_sub(content.len()))?;
            crate::utils::decode_with_provenance(content, None)
        };
        #[cfg(feature = "quality")]
        let decoded = decode_ass(content, config)?;
        let source = crate::utils::strip_bom(&decoded.text);

        let mut builder = InternalDocumentBuilder::new("ass");
        let mut metadata = Metadata::default();
        let mut in_events = false;
        let mut in_script_info = false;
        let mut wrap_style = 0;
        let mut format = Some(EventFormat::STANDARD);
        let (mut count, mut skipped) = (0, 0);
        let mut duration = None;
        let (mut line_count, mut word_count, mut character_count) = (0, 0, 0);

        for line in source.lines() {
            budget.step()?;
            let line = line.trim();
            if let Some(section) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) {
                in_events = section.eq_ignore_ascii_case("Events");
                in_script_info = section.eq_ignore_ascii_case("Script Info");
                if in_events {
                    format = Some(EventFormat::STANDARD);
                }
                continue;
            }
            let Some((kind, value)) = line.split_once(':') else {
                continue;
            };
            let kind = kind.trim_end();
            if in_script_info && kind.eq_ignore_ascii_case("Title") && !value.trim().is_empty() {
                metadata.title = Some(value.trim().to_owned());
            } else if in_script_info && kind.eq_ignore_ascii_case("WrapStyle") {
                wrap_style = value.trim().parse().unwrap_or(0);
            } else if in_events && kind.eq_ignore_ascii_case("Format") {
                format = EventFormat::parse(value, &mut budget)?;
            } else if in_events && kind.eq_ignore_ascii_case("Dialogue") {
                let cue = match format {
                    Some(format) => format.cue(value, wrap_style, &mut budget)?,
                    None => None,
                };
                let Some(cue) = cue else {
                    skipped += 1;
                    continue;
                };
                if cue.text.is_empty() {
                    continue;
                }
                count += 1;
                duration = duration.max(Some(cue.end));
                character_count += cue.text.chars().count() + usize::from(line_count != 0);
                line_count += cue.text.lines().count();
                word_count += cue.text.split_whitespace().count();

                let index = builder.push_paragraph(&cue.text, Vec::new(), None, None);
                let mut attributes = AHashMap::from_iter([
                    ("start".to_owned(), format_timestamp(cue.start)),
                    ("end".to_owned(), format_timestamp(cue.end)),
                ]);
                if let Some(speaker) = cue.speaker {
                    attributes.insert("speaker".to_owned(), speaker.to_owned());
                }
                builder.set_attributes(index, attributes);
            }
        }

        metadata
            .additional
            .insert(Cow::Borrowed(metadata_keys::CUE_COUNT), serde_json::json!(count));
        if let Some(duration) = duration {
            metadata.additional.insert(
                Cow::Borrowed(metadata_keys::DURATION),
                serde_json::json!(format_timestamp(duration)),
            );
        }
        metadata.format = Some(FormatMetadata::Text(TextMetadata {
            line_count: line_count as u32,
            word_count: word_count as u32,
            character_count: character_count as u32,
            headers: None,
            links: None,
            code_blocks: None,
        }));
        builder.set_metadata(metadata);

        let mut document = builder.build();
        document.mime_type = mime_type.to_owned();
        if skipped != 0 {
            crate::core::diagnostics::push_warning(
                &mut document.processing_warnings,
                "ass",
                format!("Skipped {skipped} malformed ASS dialogue events"),
            );
        }
        if decoded.replaced_characters {
            crate::core::diagnostics::push_lossy_decode_warning(&mut document.processing_warnings, "ass", "ASS source");
        }
        Ok(document)
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[MIME_TYPE]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::mime::get_extensions_for_mime;
    use crate::extractors::security::SecurityLimits;

    fn budget() -> SecurityBudget {
        SecurityBudget::from_config(&ExtractionConfig::default())
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    const SYNTHETIC_ASS: &str = include_str!("../../tests/fixtures/subtitles/synthetic.ass");

    #[test]
    fn ass_accepts_reordered_event_fields_and_preserves_commas() {
        let format = EventFormat::parse("End, Name, Start, Text", &mut budget())
            .unwrap()
            .unwrap();
        let cue = format
            .cue(
                r"0:01:04.25,Guide,0:01:02.30,First, second\Nthird\hword",
                0,
                &mut budget(),
            )
            .unwrap()
            .unwrap();
        assert_eq!((cue.start, cue.end, cue.speaker), (62_300, 64_250, Some("Guide")));
        assert_eq!(cue.text, "First, second\nthird\u{a0}word");
        assert!(
            format
                .cue("0:01:01.00,Guide,0:01:02.00,Invalid times", 0, &mut budget())
                .unwrap()
                .is_none()
        );
        assert!(
            EventFormat::parse("End, Name, Text, Start", &mut budget())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn ass_strips_drawings_and_override_tags() {
        assert_eq!(
            strip_overrides(
                r"{\pos(1,2)\i1}Up{\i0}\nnow{\p1}m 0 0 l 1 1{\p0}, please.",
                0,
                &mut budget()
            )
            .unwrap(),
            "Up now, please."
        );
        assert_eq!(
            strip_overrides(r"An unfinished {cue", 0, &mut budget()).unwrap(),
            "An unfinished {cue"
        );
        assert_eq!(strip_overrides(r"No\nwrap", 2, &mut budget()).unwrap(), "No\nwrap");
        assert_eq!(
            strip_overrides(r"{\q2}No\nwrap{\q0} now\nplease", 0, &mut budget()).unwrap(),
            "No\nwrap now please"
        );
    }

    #[test]
    fn ass_bounds_format_fields_and_override_steps() {
        let limits = SecurityLimits {
            max_iterations: 2,
            ..Default::default()
        };
        let mut budget = SecurityBudget::from_limits(&limits);
        assert!(matches!(
            EventFormat::parse("Start, End, Text", &mut budget),
            Err(SecurityError::TooManyIterations { .. })
        ));
        let mut budget = SecurityBudget::from_limits(&limits);
        assert!(matches!(
            strip_overrides(r"{\i1}One{\i0}", 0, &mut budget),
            Err(SecurityError::TooManyIterations { .. })
        ));
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn ass_admits_utf8_at_the_limit_and_rejects_decode_expansion() {
        let valid = "[Script Info]\nTitle: Café";
        let config_for_size = |max_content_size| ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_content_size,
                ..Default::default()
            }),
            ..Default::default()
        };
        let result = AssExtractor
            .extract_content(valid.as_bytes(), MIME_TYPE, &config_for_size(valid.len()))
            .await
            .unwrap();
        assert_eq!(result.metadata.title.as_deref(), Some("Café"));

        let legacy = b"[Script Info]\nTitle: Caf\xe9";
        let result = AssExtractor
            .extract_content(legacy, MIME_TYPE, &config_for_size(legacy.len()))
            .await;
        assert!(matches!(result, Err(crate::XbergError::Security { .. })));

        let result = AssExtractor
            .extract_content(legacy, MIME_TYPE, &ExtractionConfig::default())
            .await
            .unwrap();
        assert!(
            result
                .metadata
                .title
                .as_deref()
                .is_some_and(|title| title.starts_with("Caf"))
        );
    }

    #[cfg(feature = "quality")]
    #[test]
    fn ass_admits_utf16_at_the_input_limit() {
        let title = "[Script Info]\nTitle: Café";
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(title.encode_utf16().flat_map(u16::to_le_bytes));
        let config = ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_content_size: bytes.len(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let decoded = decode_ass(&bytes, &config).unwrap();
        assert_eq!(decoded.text, title);
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn ass_enforces_line_budget_and_hard_cancellation() {
        let mut config = ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_iterations: 1,
                ..Default::default()
            }),
            ..Default::default()
        };
        let source = b"[Script Info]\nTitle: Observatory";
        let result = AssExtractor.extract_content(source, MIME_TYPE, &config).await;
        assert!(matches!(result, Err(crate::XbergError::Security { .. })));

        let token = crate::cancellation::CancellationToken::new();
        token.cancel();
        config.runtime.cancel_token = Some(token);
        let result = AssExtractor.extract_content(source, MIME_TYPE, &config).await;
        assert!(matches!(result, Err(crate::XbergError::Cancelled)));
    }

    #[test]
    fn ass_mime_resolves_suffix_and_shared_mime_alias() {
        assert_eq!(get_extensions_for_mime("text/x-ssa").unwrap(), ["ass".to_owned()]);
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn ass_extract_file_routes_visible_dialogue_and_timing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("observatory.ass");
        std::fs::write(&path, SYNTHETIC_ASS).unwrap();
        let result = crate::core::extractor::extract_file(&path, None, &ExtractionConfig::default())
            .await
            .unwrap();
        assert_eq!(result.mime_type, MIME_TYPE);
        assert!(result.content.contains("Look up, please."));
        assert!(result.content.contains("The dome is open."));
        assert!(!result.content.contains("production note"));
        assert!(!result.content.contains("m 0 0"));
        assert_eq!(result.metadata.title.as_deref(), Some("An Observatory Visit"));
        assert_eq!(
            result.metadata.additional[metadata_keys::CUE_COUNT],
            serde_json::json!(1)
        );
        assert_eq!(result.metadata.additional[metadata_keys::DURATION], "00:00:04.250");
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn ass_extractor_records_timing_and_speaker_attributes() {
        let result = AssExtractor
            .extract_content(SYNTHETIC_ASS.as_bytes(), MIME_TYPE, &ExtractionConfig::default())
            .await
            .unwrap();
        let attributes = result.elements[0].attributes.as_ref().unwrap();
        assert_eq!(attributes["start"], "00:00:02.300");
        assert_eq!(attributes["end"], "00:00:04.250");
        assert_eq!(attributes["speaker"], "Guide");
    }
}
