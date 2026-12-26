//! Render an `InternalDocument` to HTML5 via comrak.

use std::cell::Cell;
use std::fmt::{self, Write};
use std::rc::Rc;

use comrak::Arena;
use comrak::html::{ChildRendering, Context, format_document_with_formatter, format_node_default};
use comrak::nodes::{AstNode, NodeTableRow, NodeValue};
use comrak::options::Plugins;

use crate::types::annotations::PdfAnnotation;
use crate::types::internal::InternalDocument;

use super::common::{annotation_display_text, annotation_type_label, escape_html_text};
use super::comrak_bridge::build_html_comrak_ast;
use super::markdown::comrak_options;

/// Render an `InternalDocument` to HTML5.
pub(crate) fn render_html(doc: &InternalDocument) -> String {
    render_html_checked(doc, None).0
}

pub(crate) fn render_html_checked(doc: &InternalDocument, plain: Option<&str>) -> (String, bool) {
    let (output, verified, _) = render_html_inner(doc, plain, None);
    (output, verified)
}

/// Render HTML once and split it into per-page byte ranges for page-tagged documents.
pub(crate) fn render_html_paged(
    doc: &InternalDocument,
    page_of_element: &[Option<u32>],
) -> (String, Option<super::paged::PageSegments>) {
    let (output, _, pages) = render_html_inner(doc, None, Some(page_of_element));
    (output, pages)
}

fn render_html_inner(
    doc: &InternalDocument,
    plain: Option<&str>,
    page_of_element: Option<&[Option<u32>]>,
) -> (String, bool, Option<super::paged::PageSegments>) {
    let arena = Arena::new();
    let root = build_html_comrak_ast(doc, &arena);
    #[cfg(debug_assertions)]
    root.validate().expect("comrak HTML AST should be valid");

    let record_pages = page_of_element.is_some()
        && !super::comrak_bridge::had_merged_paragraphs()
        && !doc
            .elements
            .iter()
            .any(|element| matches!(element.kind, crate::types::internal::ElementKind::RawBlock));
    let options = html_options();

    let mut marked = String::new();
    let mut segments = None;
    if record_pages {
        let len = Rc::new(Cell::new(0usize));
        let recorder = HtmlPageRecorder {
            len: Rc::clone(&len),
            starts: vec![None; doc.elements.len()],
        };
        let mut writer = CountingWriter {
            out: String::new(),
            len,
        };
        let recorder = format_document_with_formatter(
            root,
            &options,
            &mut writer,
            &Plugins::default(),
            format_html_node_recording,
            recorder,
        )
        .expect("comrak HTML formatting should not fail");
        let body_end = writer.out.len();
        marked = writer.out;
        let starts = recorder.starts;
        if let Some(page_of_element) = page_of_element {
            let mut entries: Vec<(usize, Option<u32>)> = starts
                .into_iter()
                .enumerate()
                .filter_map(|(index, start)| start.map(|start| (start, page_of_element.get(index).copied().flatten())))
                .collect();
            entries.sort_by_key(|&(start, _)| start);
            let mut runs: Vec<(usize, Option<u32>)> = Vec::new();
            for (start, page) in entries {
                if let Some(last) = runs.last_mut()
                    && last.1 == page
                {
                    continue;
                }
                runs.push((start, page));
            }
            let mut ranges: std::collections::BTreeMap<u32, Vec<(usize, usize)>> = std::collections::BTreeMap::new();
            for (position, &(start, page)) in runs.iter().enumerate() {
                let end = runs.get(position + 1).map_or(body_end, |&(next, _)| next);
                if let Some(page) = page
                    && end > start
                {
                    ranges.entry(page).or_default().push((start, end));
                }
            }
            if !ranges.is_empty() {
                segments = Some(super::paged::PageSegments { ranges });
            }
        }
    } else {
        format_document_with_formatter(root, &options, &mut marked, &Plugins::default(), format_html_node, ())
            .expect("comrak HTML formatting should not fail");
    }

    let (output, verified) = finish_body(doc, root, marked, plain);
    (output, verified, segments)
}

pub(super) fn html_options<'a>() -> comrak::Options<'a> {
    let mut options = comrak_options();
    options.render.r#unsafe = true;
    options.render.github_pre_lang = true;
    options.render.full_info_string = true;
    options
}

/// Append the document annotations and check whether the visible text of the body is `plain`.
pub(super) fn finish_body<'a>(
    doc: &InternalDocument,
    root: &'a AstNode<'a>,
    mut body: String,
    plain: Option<&str>,
) -> (String, bool) {
    if let Some(annotations) = doc.annotations.as_deref() {
        body.push_str(&render_annotations_html(annotations));
    }
    let verified =
        plain.is_some_and(|plain| doc.annotations.as_ref().is_none_or(Vec::is_empty) && html_body_matches(root, plain));
    (body, verified)
}

pub(super) struct CountingWriter {
    pub(super) out: String,
    pub(super) len: Rc<Cell<usize>>,
}

impl Write for CountingWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.out.push_str(s);
        self.len.set(self.out.len());
        Ok(())
    }
}

struct HtmlPageRecorder {
    len: Rc<Cell<usize>>,
    starts: Vec<Option<usize>>,
}

fn format_html_node_recording<'a>(
    context: &mut Context<'_, '_, HtmlPageRecorder>,
    node: &'a AstNode<'a>,
    entering: bool,
) -> Result<ChildRendering, fmt::Error> {
    if entering {
        let line = node.data().sourcepos.start.line;
        if line > 0 {
            let index = line - 1;
            if let Some(slot) = context.user.starts.get_mut(index)
                && slot.is_none()
            {
                *slot = Some(context.user.len.get());
            }
        }
    }
    format_html_node(context, node, entering)
}

fn html_body_matches<'a>(root: &'a AstNode<'a>, plain: &str) -> bool {
    let Some(mut text) = HtmlBody::new(plain) else {
        return false;
    };
    for node in root.descendants() {
        let value = &node.data.borrow().value;
        let piece = match value {
            NodeValue::Document
            | NodeValue::Emph(..)
            | NodeValue::Strong(..)
            | NodeValue::Underline
            | NodeValue::Strikethrough(..)
            | NodeValue::Subscript
            | NodeValue::Superscript
            | NodeValue::Highlight
            | NodeValue::Link(_) => "",
            NodeValue::Paragraph | NodeValue::Heading(_) | NodeValue::SoftBreak | NodeValue::LineBreak => " ",
            NodeValue::Text(text) => text.as_ref(),
            NodeValue::Code(code) => code.literal.as_str(),
            // A literal underscore written as a character reference; the reader decodes it.
            NodeValue::Raw(raw) if raw == "&#95;" => "_",
            _ => return false,
        };
        if !text.append(piece) {
            return false;
        }
    }
    text.complete()
}

pub(super) struct HtmlBody<'a> {
    plain: &'a str,
    started: bool,
    separator: bool,
    remaining: usize,
}

fn html_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

impl<'a> HtmlBody<'a> {
    pub(super) fn new(plain: &'a str) -> Option<Self> {
        let remaining = crate::extractors::security::SecurityLimits::default()
            .max_iterations
            .checked_sub(plain.len())?;
        Some(Self {
            plain: plain.trim_matches(html_space),
            started: false,
            separator: false,
            remaining,
        })
    }

    pub(super) fn append(&mut self, text: &str) -> bool {
        let Some(remaining) = self.remaining.checked_sub(text.len().saturating_add(1)) else {
            return false;
        };
        self.remaining = remaining;
        for ch in text.chars() {
            if html_space(ch) {
                self.separator |= self.started;
                continue;
            }
            if self.separator {
                let trimmed = self.plain.trim_start_matches(html_space);
                if trimmed.len() == self.plain.len() {
                    return false;
                }
                self.plain = trimmed;
            }
            let Some(rest) = self.plain.strip_prefix(ch).filter(|_| ch != '\0') else {
                return false;
            };
            self.plain = rest;
            self.started = true;
            self.separator = false;
        }
        true
    }

    pub(super) fn complete(&self) -> bool {
        self.plain.is_empty()
    }
}

pub(super) fn format_html_node<'a, T>(
    context: &mut Context<'_, '_, T>,
    node: &'a AstNode<'a>,
    entering: bool,
) -> Result<ChildRendering, fmt::Error> {
    let headerless_table = matches!(node.data.borrow().value, NodeValue::Table(_))
        && node.first_child().is_some_and(|row| {
            matches!(
                row.data.borrow().value,
                NodeValue::TableRow(NodeTableRow { header: false, .. })
            )
        });
    if !headerless_table {
        return format_node_default(context, node, entering);
    }
    // Comrak opens tbody only after a header, but closes it based on row count.
    // Headerless tables need one balanced body even when they have a single row. ~keep
    if entering {
        format_node_default(context, node, true)?;
        context.write_str("<tbody>")?;
    } else {
        context.cr()?;
        context.write_str("</tbody>")?;
        context.lf()?;
        context.write_str("</table>")?;
    }
    context.lf()?;
    Ok(ChildRendering::HTML)
}

/// Render the document-level PDF annotations (issue #63) as an HTML section:
/// an `<h2>` heading followed by a `<ul>` list, one `<li>` per annotation.
///
/// Returns an empty string when `annotations` is empty.
fn render_annotations_html(annotations: &[PdfAnnotation]) -> String {
    if annotations.is_empty() {
        return String::new();
    }

    let mut out = String::from("<h2>Annotations</h2>\n<ul>\n");
    for annotation in annotations {
        out.push_str("<li><strong>");
        out.push_str(annotation_type_label(annotation.annotation_type));
        out.push_str("</strong> (page ");
        out.push_str(&annotation.page_number.to_string());
        out.push(')');

        if let Some(author) = annotation.author.as_deref().filter(|s| !s.is_empty()) {
            out.push_str(" by ");
            out.push_str(&escape_html_text(author));
        }

        if let Some(text) = annotation_display_text(annotation) {
            out.push_str(": ");
            out.push_str(&escape_html_text(text));
        }

        out.push_str("</li>\n");
    }
    out.push_str("</ul>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::internal_builder::InternalDocumentBuilder;

    /// A literal underscore is written as a character reference in the AST; verification must
    /// read it as the underscore the plain text holds, or an HTML redaction of the page fails.
    #[test]
    fn a_literal_underscore_keeps_html_body_verifiable() {
        let mut builder = InternalDocumentBuilder::new("html");
        builder.push_paragraph("_x_ and __init__", vec![], None, None);
        let doc = builder.build();
        let (_, verified) = render_html_checked(&doc, Some("_x_ and __init__"));
        assert!(verified);
    }

    fn raw_blocks(blocks: &[(&str, &str)]) -> InternalDocument {
        let mut builder = InternalDocumentBuilder::new("test");
        for (format, content) in blocks {
            builder.push_raw_block(format, content, None);
        }
        builder.build()
    }

    #[cfg(feature = "tokio-runtime")]
    async fn pipeline_html(doc: InternalDocument, allow_raw_html: bool) -> String {
        let config = crate::core::config::ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Html,
            allow_raw_html,
            ..Default::default()
        };
        crate::core::pipeline::run_pipeline(doc, &config).await.unwrap().content
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn html_output_escapes_source_markup_by_default() {
        for format in ["html", "jsx", "orgmode", "odp-speaker-notes", "odp-master-page"] {
            let doc = raw_blocks(&[(format, "<b>x</b>")]);
            assert_eq!(
                render_html(&doc),
                "<pre><code>&lt;b&gt;x&lt;/b&gt;\n</code></pre>\n",
                "{format}"
            );
            let output = pipeline_html(doc, false).await;
            assert!(
                output.contains("&lt;b&gt;x&lt;/b&gt;") && !output.contains("<b>"),
                "{format}: {output}"
            );
        }
    }

    #[test]
    fn consecutive_escaped_raw_blocks_share_one_code_block() {
        let doc = raw_blocks(&[("html", "<div>"), ("html", "</div>")]);
        assert_eq!(
            render_html(&doc),
            "<pre><code>&lt;div&gt;\n&lt;/div&gt;\n</code></pre>\n"
        );
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn allowed_raw_html_keeps_only_html_blocks_verbatim() {
        let doc = raw_blocks(&[("html", "<b>x</b>"), ("jsx", "<i>y</i>")]);
        let output = pipeline_html(doc, true).await;
        assert!(output.contains("<b>x</b>"), "{output}");
        assert!(
            output.contains("&lt;i&gt;y&lt;/i&gt;") && !output.contains("<i>"),
            "{output}"
        );
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn page_markers_stay_verbatim_in_html_output() {
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_paragraph("Text.", vec![], Some(1), None);
        let config = crate::core::config::ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Html,
            pages: Some(crate::core::config::PageConfig {
                insert_page_markers: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let output = crate::core::pipeline::run_pipeline(builder.build(), &config)
            .await
            .unwrap()
            .content;
        assert!(output.contains("<!-- PAGE 1 -->"), "{output}");
    }
}
