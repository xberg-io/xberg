//! Metadata extraction for LaTeX documents.
//!
//! This module handles extraction of document metadata like title, author, and date
//! from LaTeX preamble commands.

use std::borrow::Cow;

use super::LatexExtractor;
use super::utilities::{extract_braced_raw, find_marker};
use crate::types::Metadata;

/// The text of `\command{...}` on a line, with its LaTeX markup read; `None` when empty.
fn braced_metadata(line: &str, command: &str) -> Option<String> {
    extract_braced_raw(line, command)
        .map(|raw| LatexExtractor::metadata_text(&raw))
        .filter(|value| !value.is_empty())
}

/// Extracts metadata from a LaTeX line.
///
/// Looks for \title{}, \author{}, and \date{} commands and populates
/// the provided Metadata structure and additional fields.
fn extract_metadata_from_line(line: &str, metadata: &mut Metadata) {
    if line.starts_with("\\title{") {
        if let Some(title) = braced_metadata(line, "title")
            && metadata.title.is_none()
        {
            metadata.title = Some(title.clone());
            metadata
                .additional
                .insert(Cow::Borrowed("title"), serde_json::json!(title));
        }
    } else if line.starts_with("\\author{") {
        if let Some(author) = braced_metadata(line, "author")
            && metadata.created_by.is_none()
        {
            metadata.created_by = Some(author.clone());
            metadata
                .additional
                .insert(Cow::Borrowed("author"), serde_json::json!(author));
        }
    } else if line.starts_with("\\date{")
        && let Some(date) = braced_metadata(line, "date")
        && metadata.created_at.is_none()
    {
        metadata.created_at = Some(date.clone());
        metadata
            .additional
            .insert(Cow::Borrowed("date"), serde_json::json!(date));
    }
}

/// The metadata the preamble of `source` declares. Plain TeX has no preamble.
pub(crate) fn extract_metadata(source: &str) -> Metadata {
    let mut metadata = Metadata::default();
    if source.contains("\\bye") && !source.contains("\\begin{document}") {
        return metadata;
    }
    for line in source.lines() {
        let trimmed = line.trim();
        extract_metadata_from_line(trimmed, &mut metadata);
        if find_marker(trimmed, "\\begin{document}").is_some() || find_marker(trimmed, "\\end{document}").is_some() {
            break;
        }
    }
    metadata
}
