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
#[cfg(feature = "office")]
pub(crate) use converter::convert_html_to_markdown_text;
#[cfg(feature = "office")]
pub(crate) use converter::convert_html_to_markdown_with_metadata;
#[cfg(test)]
pub(crate) use converter::convert_html_to_markdown_with_tables;
#[cfg(feature = "email")]
pub(crate) use converter::convert_html_to_text;
#[cfg(feature = "office")]
pub(crate) use converter::extract_html_inline_images;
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
