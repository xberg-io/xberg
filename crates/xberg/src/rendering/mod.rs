//! Unified rendering of document content to output formats.
//!
//! - `render_markdown` — GFM Markdown (via comrak)
//! - `render_html` — HTML5 (via comrak)
//! - `render_djot` — Djot markup
//! - `render_doctags` — Docling DocTags (tables as OTSL)
//! - `render_dot` — Graphviz DOT (diagrams recovered from vector sources)
//! - `render_docx` — Office Open XML package, built from rendered Markdown
//! - `render_pdf` — PDF document, laid out from rendered Markdown
//! - `render_plain` — Plain text (no formatting)

pub(crate) mod arxiv_stamp;
pub(crate) mod common;
mod comrak_bridge;
mod djot;
mod doctags;
#[cfg(feature = "office")]
mod docx;
mod dot;
mod html;
#[cfg(feature = "html")]
pub(crate) mod html_styled;
#[cfg(any(feature = "office", feature = "pdf", feature = "redaction"))]
mod inline_html;
mod json;
mod markdown;
pub(crate) mod paged;
#[cfg(feature = "pdf")]
mod pdf;
mod plain;
#[cfg(feature = "redaction")]
mod redaction_projection;
mod style;
#[cfg(test)]
mod style_tests;
pub(crate) mod table_math;
pub(crate) mod table_scripts;

#[cfg(any(feature = "office", feature = "html"))]
pub(crate) use comrak_bridge::inline_math_closes;
pub(crate) use djot::{has_djot_plain_body, render_djot, render_djot_paged};
pub(crate) use doctags::render_doctags;
#[cfg(feature = "office")]
pub(crate) use docx::render_docx;
pub(crate) use dot::render_dot;
pub(crate) use html::{render_html, render_html_checked, render_html_paged};
#[cfg(feature = "html")]
pub(crate) use html_styled::StyledHtmlRenderer;
#[cfg(feature = "redaction")]
pub(crate) use inline_html::standard_inline_html_ranges;
#[cfg(feature = "redaction")]
pub(crate) use inline_html::{Kind as PrivacyInlineKind, tag as privacy_inline_tag};
pub use json::render_json;
#[cfg(feature = "redaction")]
pub(crate) use markdown::comrak_options;
pub(crate) use markdown::{
    markdown_tag_exemptions_are_owned, render_markdown, render_markdown_observed, render_markdown_paged,
};
pub(crate) use paged::{PageSegments, page_content as page_slice_content};
#[cfg(feature = "pdf")]
pub(crate) use pdf::render_pdf;
pub(crate) use plain::{ElementSpans, render_plain, render_plain_with_spans};
#[cfg(feature = "redaction")]
pub(crate) use redaction_projection::VisibleMarkdown;

#[cfg(all(test, feature = "office", feature = "pdf"))]
mod inline_html_writer_tests;

#[cfg(test)]
mod math_tex_escape_tests;

/// Render a table as a GitHub-flavoured Markdown pipe table.
///
/// A pure function of the serialized [`crate::types::Table`] fields (`cells`, `has_header` and
/// `cell_annotations`), so it returns the same text before and after a JSON round trip. Every row
/// is padded to the widest row, and `|` and line breaks inside a cell are escaped. An empty grid
/// renders as the empty string.
///
/// A table with `cell_annotations` is written by the document renderer, which also escapes
/// Markdown punctuation in its cells, whatever `ExtractionConfig::escape_markdown` was.
/// Annotations of other kinds than the ones [`crate::types::Table::cell_annotations`] lists, and ranges that do
/// not fit their cell, are not applied.
pub fn table_to_markdown(table: &crate::types::Table) -> String {
    if table.cell_annotations.is_empty() {
        common::render_cells_markdown(&table.cells, table.has_header)
    } else {
        table_math::render_annotated_table(table)
    }
}
