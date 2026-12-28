//! HTML to Markdown/Djot conversion functions.
//!
//! This module provides HTML to Markdown and Djot conversion using the `html-to-markdown-rs` library.
//! It supports inline image extraction and YAML frontmatter parsing for HTML metadata.
//!
//! # Features
//!
//! - **HTML to Markdown/Djot conversion**: Clean, readable Markdown or Djot output
//! - **Inline image extraction**: Extract base64 and data URI images
//! - **YAML frontmatter**: Parse YAML metadata from Markdown output
//! - **Customizable conversion**: Full access to `html-to-markdown-rs` options
//! - **Output format selection**: Choose between Markdown and Djot formats
//!
//! # Example
//!
//! ```rust
//! use xberg::extraction::html::convert_html_to_markdown;
//! use xberg::core::config::OutputFormat;
//!
//! # fn example() -> xberg::Result<()> {
//! let html = r#"<h1>Title</h1><p>This is <strong>bold</strong> text.</p>"#;
//!
//! // Convert to Markdown (default)
//! let markdown = convert_html_to_markdown(html, None, None)?;
//! assert!(markdown.contains("# Title"));
//! assert!(markdown.contains("**bold**"));
//!
//! // Convert to Djot
//! let djot = convert_html_to_markdown(html, None, Some(OutputFormat::Djot))?;
//! assert!(djot.contains("# Title"));
//! assert!(djot.contains("*bold*")); // Djot uses * for strong
//! # Ok(())
//! # }
//! ```

mod converter;
mod element_cap;
mod stack_management;
#[cfg(any(feature = "office", feature = "email"))]
pub(crate) mod structure;
mod types;

pub use converter::convert_html_to_markdown;
#[cfg(test)]
pub(crate) use converter::convert_html_to_markdown_with_tables;
#[cfg(feature = "email")]
pub(crate) use converter::convert_html_to_text;
#[cfg(feature = "office")]
pub(crate) use converter::convert_html_to_text_checking_images;
#[cfg(feature = "url-ingestion")]
pub(crate) use converter::extract_html_metadata_only;
pub(crate) use converter::push_conversion_warnings;
pub(crate) use converter::resolve_conversion_options;
pub(crate) use converter::{StructuredParts, convert_html_structured};
#[cfg(feature = "office")]
pub(crate) use element_cap::HtmlElementCap;
pub(crate) use element_cap::enforce_html_element_cap;
pub use types::{
    CodeBlockStyle, HeadingStyle, HighlightStyle, ListIndentType, NewlineStyle, PreprocessingOptions,
    PreprocessingPreset, WhitespaceMode,
};
pub use types::{ExtractedInlineImage, HtmlExtractionResult};

pub use html_to_markdown_rs::ConversionOptions;

/// Decodes the character references of an attribute value taken from the source, once.
///
/// Only a reference closed by `;` is decoded: HTML keeps `&copy=2` in an address as written.
pub(crate) fn decode_attribute(raw: &str) -> std::borrow::Cow<'_, str> {
    if !raw.contains('&') {
        return std::borrow::Cow::Borrowed(raw);
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        match character_reference(rest) {
            Some((decoded, length)) => {
                out.push_str(&decoded);
                rest = &rest[length..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

/// The character that the reference at the start of `text` stands for, and the reference's length.
fn character_reference(text: &str) -> Option<(std::borrow::Cow<'_, str>, usize)> {
    let body = text.strip_prefix('&')?;
    let end = body.find(|c: char| !(c.is_ascii_alphanumeric() || c == '#'))?;
    if !body[end..].starts_with(';') {
        return None;
    }
    let name = &body[..end];
    let reference = &text[..end + 2];
    let decoded = match name.strip_prefix('#') {
        Some(number) => {
            let value = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16),
                None => number.parse::<u32>(),
            };
            let character = value.ok().filter(|&value| value != 0).and_then(char::from_u32)?;
            std::borrow::Cow::Owned(character.to_string())
        }
        None => {
            let decoded = html_escape::decode_html_entities(reference);
            if decoded == reference {
                return None;
            }
            decoded
        }
    };
    Some((decoded, end + 2))
}

/// Whether `tag` names an element that has no content and no end tag.
pub(crate) fn is_void_element(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "source"
            | "track"
            | "wbr"
    )
}

/// The small set of named HTML entities these decoders recognize.
#[cfg(any(feature = "office", feature = "email"))]
fn named_entity_char(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "copy" => '\u{00A9}',
        "reg" => '\u{00AE}',
        "trade" => '\u{2122}',
        "mdash" => '\u{2014}',
        "ndash" => '\u{2013}',
        "laquo" => '\u{00AB}',
        "raquo" => '\u{00BB}',
        "hellip" => '\u{2026}',
        "eacute" => '\u{00E9}',
        "egrave" => '\u{00E8}',
        "ecirc" => '\u{00EA}',
        "euml" => '\u{00EB}',
        "aacute" => '\u{00E1}',
        "agrave" => '\u{00E0}',
        "acirc" => '\u{00E2}',
        "auml" => '\u{00E4}',
        "iacute" => '\u{00ED}',
        "ocirc" => '\u{00F4}',
        "ouml" => '\u{00F6}',
        "uuml" => '\u{00FC}',
        "ntilde" => '\u{00F1}',
        "ccedil" => '\u{00E7}',
        "ldquo" => '\u{201C}',
        "rdquo" => '\u{201D}',
        "lsquo" => '\u{2018}',
        "rsquo" => '\u{2019}',
        "bull" => '\u{2022}',
        "middot" => '\u{00B7}',
        "euro" => '\u{20AC}',
        "pound" => '\u{00A3}',
        "yen" => '\u{00A5}',
        "times" => '\u{00D7}',
        "divide" => '\u{00F7}',
        "plusmn" => '\u{00B1}',
        _ => return None,
    })
}

#[cfg(test)]
mod attribute_tests {
    use super::decode_attribute;

    #[test]
    fn should_decode_every_named_reference_in_an_attribute() {
        assert_eq!(
            decode_attribute("a&hearts;b&alpha;&nbsp;&apos;&#x41;&unknown;&copy=2"),
            "a\u{2665}b\u{3b1}\u{a0}'A&unknown;&copy=2"
        );
    }
}
