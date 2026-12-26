//! Djot markup format extractor and utilities.
//!
//! This module provides:
//! - Djot parsing using the jotdown crate
//! - YAML frontmatter metadata extraction (same as Markdown)
//! - Table extraction as structured data
//! - Heading structure preservation
//! - Code block and link extraction
//! - Conversion of an extracted document to djot markup
//!
//! Djot is a modern markup language with simpler parsing rules than CommonMark.
//! See <https://djot.net> for the specification.
//!
//! Requires the `djot` feature.

pub mod conversion;
pub mod extractor;

pub use conversion::extraction_result_to_djot;
pub use extractor::DjotExtractor;
