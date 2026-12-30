//! iCalendar (`.ics`, RFC 5545) and vCard (`.vcf`, RFC 6350) extractor.
//!
//! Both formats are lists of `NAME;PARAM=value:VALUE` content lines grouped by
//! `BEGIN:`/`END:`. Each component becomes a heading, named by its summary or full name,
//! and each property a paragraph. Inline binary values such as photos are not decoded.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::extraction::transform::normalize_line_endings;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::security::SecurityBudget;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata::Metadata;
use async_trait::async_trait;

const CALENDAR_MIME_TYPE: &str = "text/calendar";
const VCARD_MIME_TYPE: &str = "text/vcard";
const BINARY_PLACEHOLDER: &str = "[binary data omitted]";
const MAX_HEADING_LEVEL: usize = 6;
/// Properties whose value is a `;`-separated list of parts.
const STRUCTURED_PROPERTIES: [&str; 3] = ["N", "ADR", "ORG"];

/// iCalendar and vCard extractor.
#[cfg_attr(alef, alef(skip))]
pub struct IcalVcardExtractor;

impl IcalVcardExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for IcalVcardExtractor {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, PartialEq)]
struct Property {
    name: String,
    /// The parameters worth showing: the types of a number or address and the name of a person.
    qualifiers: Vec<String>,
    value: String,
}

/// Split at `separator` outside double quotes.
fn split_unquoted(text: &str, separator: char) -> impl Iterator<Item = &str> {
    let mut quoted = false;
    text.split(move |character: char| {
        if character == '"' {
            quoted = !quoted;
        }
        character == separator && !quoted
    })
}

/// Whether the name and parameters before the first `:` announce quoted-printable.
fn is_quoted_printable(line: &str) -> bool {
    let head = line.split(':').next().unwrap_or_default();
    head.to_ascii_uppercase().contains("QUOTED-PRINTABLE")
}

/// Undo line folding and quoted-printable soft breaks.
fn logical_lines(source: &str, budget: &mut SecurityBudget) -> Result<Vec<String>> {
    let mut lines: Vec<String> = Vec::new();
    // Whether the last line is quoted-printable and stopped at a soft break. ~keep
    let mut soft_break = false;
    // Decided when the logical line starts and again at its first `:`, never per soft break. ~keep
    let (mut quoted_printable, mut has_colon) = (false, false);
    for raw in source.lines() {
        budget.step()?;
        let appended = match lines.last_mut() {
            Some(previous) if soft_break => {
                previous.push_str(raw);
                raw
            }
            Some(previous) if raw.starts_with([' ', '\t']) => {
                previous.push_str(&raw[1..]);
                &raw[1..]
            }
            _ if raw.trim().is_empty() => continue,
            _ => {
                lines.push(raw.to_string());
                quoted_printable = is_quoted_printable(raw);
                has_colon = false;
                raw
            }
        };
        soft_break = false;
        if let Some(last) = lines.last_mut() {
            if !has_colon && appended.contains(':') {
                has_colon = true;
                quoted_printable = is_quoted_printable(last);
            }
            if quoted_printable && last.ends_with('=') {
                last.pop();
                soft_break = true;
            }
        }
    }
    Ok(lines)
}

fn decode_quoted_printable(value: &str, charset: Option<&str>) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut position = 0;
    while position < bytes.len() {
        let escaped = (bytes[position] == b'=')
            .then(|| value.get(position + 1..position + 3))
            .flatten()
            .filter(|hex| hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escaped {
            Some(byte) => {
                decoded.push(byte);
                position += 3;
            }
            None => {
                decoded.push(bytes[position]);
                position += 1;
            }
        }
    }
    crate::utils::decode_with_provenance(&decoded, charset).text
}

/// Resolve the text escapes; with `split`, an unescaped `;` separates the parts of the value.
fn unescape(value: &str, split: bool) -> String {
    let mut parts = vec![String::new()];
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        let part = parts.last_mut().expect("parts is never empty");
        match character {
            '\\' => match characters.next() {
                Some('n' | 'N') => part.push('\n'),
                Some(escaped @ (',' | ';' | '\\')) => part.push(escaped),
                Some(other) => part.extend(['\\', other]),
                None => part.push('\\'),
            },
            ';' if split => parts.push(String::new()),
            other => part.push(other),
        }
    }
    parts.retain(|part| !part.is_empty());
    parts.join(", ")
}

fn parse_property(line: &str) -> Property {
    let Some(head) = split_unquoted(line, ':').next().filter(|head| head.len() < line.len()) else {
        return Property {
            name: String::new(),
            qualifiers: Vec::new(),
            value: line.to_string(),
        };
    };
    let raw_value = &line[head.len() + 1..];
    let mut fields = split_unquoted(head, ';');
    let name = fields.next().unwrap_or_default();
    let name = name.rsplit('.').next().unwrap_or(name).to_ascii_uppercase();

    let (mut quoted_printable, mut base64, mut charset) = (false, false, None);
    let mut qualifiers = Vec::new();
    for field in fields {
        let (key, value) = field.split_once('=').unwrap_or(("TYPE", field));
        let value = value.trim_matches('"');
        let is = |expected: &str| value.eq_ignore_ascii_case(expected);
        if is("QUOTED-PRINTABLE") {
            quoted_printable = true;
        } else if is("BASE64") || (key.eq_ignore_ascii_case("ENCODING") && is("B")) {
            base64 = true;
        } else if key.eq_ignore_ascii_case("CHARSET") {
            charset = Some(value);
        } else if key.eq_ignore_ascii_case("TYPE") || key.eq_ignore_ascii_case("CN") {
            qualifiers.push(value.to_string());
        }
    }

    let value = if base64 || (raw_value.starts_with("data:") && raw_value.contains(";base64,")) {
        BINARY_PLACEHOLDER.to_string()
    } else {
        let decoded = if quoted_printable {
            decode_quoted_printable(raw_value, charset)
        } else {
            raw_value.to_string()
        };
        unescape(&decoded, STRUCTURED_PROPERTIES.contains(&name.as_str()))
    };
    Property {
        name,
        qualifiers,
        value,
    }
}

/// The summary or full name of the component that starts before `properties`.
fn component_title(properties: &[Property]) -> Option<&str> {
    properties
        .iter()
        .take_while(|property| property.name != "BEGIN" && property.name != "END")
        .find(|property| property.name == "SUMMARY" || property.name == "FN")
        .map(|property| property.value.as_str())
        .filter(|title| !title.trim().is_empty())
}

/// The calendar's name, or the full name on the only card of a file.
fn document_title(properties: &[Property]) -> Option<String> {
    let first = |name: &str| properties.iter().find(|property| property.name == name);
    let cards = properties
        .iter()
        .filter(|property| property.name == "BEGIN" && property.value.eq_ignore_ascii_case("VCARD"))
        .count();
    first("X-WR-CALNAME")
        .or_else(|| if cards == 1 { first("FN") } else { None })
        .map(|property| property.value.clone())
}

fn property_line(property: &Property) -> String {
    if property.name.is_empty() {
        property.value.clone()
    } else if property.qualifiers.is_empty() {
        format!("{}: {}", property.name, property.value)
    } else {
        format!(
            "{} ({}): {}",
            property.name,
            property.qualifiers.join(", "),
            property.value
        )
    }
}

impl Plugin for IcalVcardExtractor {
    fn name(&self) -> &str {
        "ical-vcard-extractor"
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
impl InternalDocumentExtractor for IcalVcardExtractor {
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
        let properties: Vec<Property> = logical_lines(&source, &mut budget)?
            .iter()
            .map(|line| parse_property(line))
            .collect();

        let mut builder = InternalDocumentBuilder::new("ical-vcard");
        let mut depth = 0usize;
        for (position, property) in properties.iter().enumerate() {
            match property.name.as_str() {
                "BEGIN" => {
                    depth += 1;
                    let title = component_title(&properties[position + 1..]).unwrap_or(&property.value);
                    let level = depth.min(MAX_HEADING_LEVEL) as u8;
                    builder.push_heading(level, &title.replace('\n', " "), None, None);
                }
                "END" => depth = depth.saturating_sub(1),
                "VERSION" => {}
                _ if property.value.is_empty() => {}
                _ => {
                    builder.push_paragraph(&property_line(property), Vec::new(), None, None);
                }
            }
        }
        builder.set_metadata(Metadata {
            title: document_title(&properties),
            ..Default::default()
        });

        let mut document = builder.build();
        document.mime_type = mime_type.to_string();
        if outcome.replaced_characters {
            crate::core::diagnostics::push_lossy_decode_warning(
                &mut document.processing_warnings,
                "ical-vcard",
                "calendar or contact source",
            );
        }
        Ok(document)
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[CALENDAR_MIME_TYPE, VCARD_MIME_TYPE]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARD: &str = "BEGIN:VCARD\r\nVERSION:2.1\r\nFN;ENCODING=QUOTED-PRINTABLE;CHARSET=UTF-8:J=C3=B6rg =\r\n\
        Example\r\nN:Example;J\\;org;;;\r\nitem1.TEL;TYPE=CELL:+1 555 0100\r\nNOTE:first\\nsecond\\, then more \r\n \
        text\r\nPHOTO;ENCODING=b:AAAA\r\nEND:VCARD\r\n";

    async fn extract(source: &str, mime_type: &str) -> InternalDocument {
        IcalVcardExtractor::new()
            .extract_content(source.as_bytes(), mime_type, &ExtractionConfig::default())
            .await
            .expect("content-line extraction succeeds")
    }

    fn texts(document: &InternalDocument) -> Vec<&str> {
        document.elements.iter().map(|element| element.text.as_str()).collect()
    }

    #[tokio::test]
    async fn should_decode_folded_escaped_and_quoted_printable_card_values() {
        let document = extract(CARD, VCARD_MIME_TYPE).await;

        assert_eq!(
            texts(&document),
            [
                "Jörg Example",
                "FN: Jörg Example",
                "N: Example, J;org",
                "TEL (CELL): +1 555 0100",
                "NOTE: first\nsecond, then more text",
                "PHOTO: [binary data omitted]",
            ]
        );
        assert_eq!(document.metadata.title.as_deref(), Some("Jörg Example"));
    }

    #[tokio::test]
    async fn folded_contacts_charge_each_physical_line_to_the_iteration_limit() {
        let source = b"BEGIN:VCARD\r\nFN:Robin Example\r\nNOTE:office \r\n hours\r\nEND:VCARD\r\n";
        let config = |max_iterations| ExtractionConfig {
            security_limits: Some(crate::security::SecurityLimits {
                max_iterations,
                ..Default::default()
            }),
            ..Default::default()
        };
        let extractor = IcalVcardExtractor::new();

        let document = extractor
            .extract_content(source, VCARD_MIME_TYPE, &config(5))
            .await
            .expect("all five physical lines fit");
        assert_eq!(
            texts(&document),
            ["Robin Example", "FN: Robin Example", "NOTE: office hours"]
        );

        let error = extractor
            .extract_content(source, VCARD_MIME_TYPE, &config(4))
            .await
            .expect_err("the fold is a physical line");
        let crate::XbergError::Security {
            source: Some(cause), ..
        } = error
        else {
            panic!("expected an iteration limit error, got {error}");
        };
        assert!(matches!(
            cause.downcast_ref::<crate::security::SecurityError>(),
            Some(crate::security::SecurityError::TooManyIterations { count: 5, max: 4 })
        ));
    }

    #[test]
    fn should_join_a_long_run_of_soft_breaks_before_and_after_the_colon() {
        let soft = "a=\n".repeat(100_000);
        let joined = "a".repeat(100_000);

        for head in ["NOTE;QUOTED-PRINTABLE", "NOTE;QUOTED-PRINTABLE:"] {
            let source = format!("{head}=\n{soft}b\n");
            let mut budget = SecurityBudget::from_config(&ExtractionConfig::default());
            assert_eq!(
                logical_lines(&source, &mut budget).unwrap(),
                [format!("{head}{joined}b")]
            );
        }
    }

    #[tokio::test]
    async fn should_head_each_calendar_component_with_its_summary() {
        let source = "BEGIN:VCALENDAR\nX-WR-CALNAME:Team\nBEGIN:VEVENT\nSUMMARY:Standup\n\
            ATTENDEE;CN=\"Doe; J\":mailto:j@example.com\nEND:VEVENT\nEND:VCALENDAR\n";

        let document = extract(source, CALENDAR_MIME_TYPE).await;

        assert_eq!(
            texts(&document),
            [
                "VCALENDAR",
                "X-WR-CALNAME: Team",
                "Standup",
                "SUMMARY: Standup",
                "ATTENDEE (Doe; J): mailto:j@example.com",
            ]
        );
        assert_eq!(document.metadata.title.as_deref(), Some("Team"));
    }
}
