//! DocBook document extractor supporting both 4.x and 5.x formats.
//!
//! This extractor handles DocBook XML documents in both traditional (4.x, no namespace)
//! and modern (5.x, with <http://docbook.org/ns/docbook> namespace) formats.
//!
//! Metadata is read in one traversal and the document elements in another:
//! - Document metadata (title, author, date, publisher, copyright)
//! - Section hierarchy and content
//! - Paragraphs and text content
//! - Lists (itemizedlist, orderedlist)
//! - Code blocks (programlisting, screen)
//! - Blockquotes
//! - Figures and mediaobjects
//! - Footnotes
//! - Tables
//! - Cross-references and links

use super::jats::push_collapsed;
use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::extractors::security::SecurityBudget;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::text::utf8_validation;
use crate::types::Metadata;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::uri::ExtractedUri;
use async_trait::async_trait;
use quick_xml::events::Event;

use crate::utils::xml_utils::EntityReader;
use std::collections::HashMap;
#[cfg(feature = "tokio-runtime")]
use std::path::Path;

/// `ProcessingWarning::source` for every warning this extractor emits (#171).
const DOCBOOK_WARNING_SOURCE: &str = "docbook";

/// DocBook elements that sit inside a line of text, so their text joins the text around them as
/// written. The text of any other element is set apart.
const INLINE_ELEMENTS: &[&str] = &[
    "abbrev",
    "acronym",
    "anchor",
    "application",
    "citerefentry",
    "citetitle",
    "classname",
    "code",
    "command",
    "computeroutput",
    "constant",
    "email",
    "emphasis",
    "envar",
    "errorcode",
    "filename",
    "firstterm",
    "foreignphrase",
    "function",
    "glossterm",
    "guibutton",
    "guilabel",
    "guimenu",
    "guimenuitem",
    "inlinecode",
    "interfacename",
    "keycap",
    "link",
    "literal",
    "manvolnum",
    "markup",
    "methodname",
    "option",
    "optional",
    "package",
    "parameter",
    "phrase",
    "productname",
    "prompt",
    "property",
    "quote",
    "refentrytitle",
    "replaceable",
    "returnvalue",
    "structfield",
    "structname",
    "subscript",
    "superscript",
    "symbol",
    "systemitem",
    "tag",
    "token",
    "trademark",
    "type",
    "ulink",
    "uri",
    "userinput",
    "varname",
    "wordasword",
    "xref",
];

/// Strip namespace prefix from XML tag names.
/// Converts "{http://docbook.org/ns/docbook}title" to "title"
/// and leaves non-namespaced "title" unchanged.
fn strip_namespace(tag: &str) -> &str {
    if tag.starts_with('{')
        && let Some(pos) = tag.find('}')
    {
        return &tag[pos + 1..];
    }
    // DocBook 5 may bind its namespace to a prefix (`<db:para>`) instead of
    // making it the default, so the prefix comes off here too.
    match tag.split_once(':') {
        Some((_, local)) => local,
        None => tag,
    }
}

#[cfg_attr(alef, alef(skip))]
/// DocBook document extractor.
///
/// Supports both DocBook 4.x (no namespace) and 5.x (with namespace) formats.
pub struct DocbookExtractor;

impl Default for DocbookExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl DocbookExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

/// Wrap DocBook content in a synthetic root element if it lacks one.
///
/// Some DocBook fragments (e.g. tables-only files) have multiple sibling
/// top-level elements without a single root. XML parsers require a single root,
/// so we wrap the content in `<_root>...</_root>` when needed.
fn ensure_root_element(content: &str) -> std::borrow::Cow<'_, str> {
    let trimmed = content.trim_start();
    let body = if trimmed.starts_with("<?xml") {
        trimmed
            .find("?>")
            .map(|pos| trimmed[pos + 2..].trim_start())
            .unwrap_or(trimmed)
    } else {
        trimmed
    };
    let body = if body.starts_with("<!DOCTYPE") {
        body.find('>').map(|pos| body[pos + 1..].trim_start()).unwrap_or(body)
    } else {
        body
    };
    // A prefixed root (`<db:book>`) names the same element, so compare on the
    // local name rather than on the raw text.
    let body = match body.strip_prefix('<') {
        Some(rest) => match rest.split_once(':') {
            Some((prefix, _)) if !prefix.is_empty() && prefix.chars().all(|c| c.is_ascii_alphanumeric()) => {
                &body[prefix.len() + 1..]
            }
            _ => body,
        },
        None => body,
    };
    let has_root = body.starts_with("<article")
        || body.starts_with("<book")
        || body.starts_with("<chapter")
        || body.starts_with("<section")
        || body.starts_with("<part")
        || body.starts_with("<set")
        || body.starts_with("<reference")
        || body.starts_with("<refentry")
        || body.starts_with("<preface")
        || body.starts_with("<appendix")
        || body.starts_with("<glossary")
        || body.starts_with("<bibliography")
        || body.starts_with("<index")
        || body.starts_with("<colophon")
        || body.starts_with("<dedication")
        || body.starts_with("<acknowledgements")
        || body.starts_with("<_root");
    if has_root {
        std::borrow::Cow::Borrowed(content)
    } else {
        std::borrow::Cow::Owned(format!("<_root>{}</_root>", content))
    }
}

/// Pre-scan DocBook content to build a map of element `id` (or `xml:id`) to the
/// title text of the nearest enclosing element that declares that id.
///
/// Used to resolve `<xref linkend="...">` and empty `<link linkend="...">`
/// elements to human-readable text: DocBook cross-references carry no text of
/// their own, so the reader is expected to see the target's title (or the
/// `xreflabel` override) substituted in at render time.
fn collect_id_titles(content: &str, budget: &mut SecurityBudget) -> Result<HashMap<String, String>> {
    let wrapped = ensure_root_element(content);
    let mut reader = EntityReader::from_str(&wrapped);
    let mut map = HashMap::new();
    let mut id_stack: Vec<Option<String>> = Vec::new();

    loop {
        budget.step()?;
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                budget.enter()?;
                let name = e.name();
                let tag_cow = crate::utils::xml_tag_name(name.as_ref());
                let tag = strip_namespace(&tag_cow).to_string();

                let mut id_attr = None;
                for attr in e.attributes().flatten() {
                    let key = std::borrow::Cow::Borrowed(attr.key.as_ref());
                    let val = std::borrow::Cow::Borrowed(attr.value.as_ref());
                    budget.check_attr(&key, &val)?;
                    if key == "id" || key == "xml:id" {
                        id_attr = Some(val.to_string());
                    }
                }

                if tag == "title" {
                    let text = extract_element_text(&mut reader, budget)?;
                    if !text.is_empty()
                        && let Some(id) = id_stack.iter().rev().flatten().next()
                    {
                        map.entry(id.clone()).or_insert(text);
                    }
                } else {
                    id_stack.push(id_attr);
                }
            }
            Ok(Event::Empty(e)) => {
                budget.enter()?;
                for attr in e.attributes().flatten() {
                    let key = std::borrow::Cow::Borrowed(attr.key.as_ref());
                    let val = std::borrow::Cow::Borrowed(attr.value.as_ref());
                    budget.check_attr(&key, &val)?;
                }
                budget.leave();
            }
            Ok(Event::End(_)) => {
                budget.leave();
                id_stack.pop();
            }
            Ok(Event::Text(t)) => {
                let s = std::borrow::Cow::Borrowed(t.as_ref());
                budget.check_entity(&s)?;
                budget.account_text(s.trim().len())?;
            }
            Ok(Event::CData(t)) => {
                let s = std::borrow::Cow::Borrowed(t.as_ref());
                budget.check_entity(&s)?;
                budget.account_text(s.trim().len())?;
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(crate::error::XbergError::parsing(format!("XML parsing error: {}", e)));
            }
            _ => {}
        }
    }

    Ok(map)
}

/// Resolve a `<xref>` / empty `<link>` cross-reference to display text.
///
/// Priority: an explicit `xreflabel` attribute wins, then the target
/// element's title (from `xref_titles`), then a `[linkend]` fallback so the
/// reference is never silently dropped.
fn resolve_xref_text(linkend: Option<&str>, xreflabel: Option<&str>, xref_titles: &HashMap<String, String>) -> String {
    if let Some(label) = xreflabel {
        return label.to_string();
    }
    if let Some(id) = linkend {
        if let Some(title) = xref_titles.get(id) {
            return title.clone();
        }
        return format!("[{}]", id);
    }
    String::new()
}

/// Elements whose text is metadata, markup for an index or an editor's note, not body text.
fn is_metadata_element(tag: &str) -> bool {
    tag.ends_with("info")
        || matches!(
            tag,
            "author"
                | "authorgroup"
                | "copyright"
                | "indexterm"
                | "keywordset"
                | "refmeta"
                | "remark"
                | "subjectset"
                | "titleabbrev"
        )
}

/// Push the text gathered outside the handled elements as a paragraph.
fn flush_loose_text(builder: &mut InternalDocumentBuilder, loose: &mut String) {
    let text = loose.trim();
    if !text.is_empty() {
        builder.push_paragraph(text, vec![], None, None);
    }
    loose.clear();
}

/// Build an `InternalDocument` from DocBook XML content.
fn build_docbook_internal_document(
    content: &str,
    inject_placeholders: bool,
    budget: &mut SecurityBudget,
) -> Result<InternalDocument> {
    let mut id_budget = budget.clone();
    let xref_titles = collect_id_titles(content, &mut id_budget)?;

    let wrapped = ensure_root_element(content);
    let mut reader = EntityReader::from_str(&wrapped);
    let mut builder = InternalDocumentBuilder::new("docbook");

    let mut title_extracted = false;
    let mut in_info = false;
    let mut in_table = false;
    let mut in_thead = false;
    let mut table_has_header = false;
    let mut in_tfoot = false;
    let mut in_row = false;
    let mut current_table: Vec<Vec<String>> = Vec::new();
    // A `tfoot` may stand before the body it closes, so its rows are appended last.
    let mut footer_rows: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut table_width: usize = 0;
    // Text that no handled element reads, and the number of metadata elements open around it.
    let mut loose = String::new();
    let mut metadata_depth: u32 = 0;
    let mut section_depth: u8 = 0;
    let mut title_depth: u8 = 0;
    let mut footnote_counter: u32 = 0;
    let mut in_list = false;
    let mut list_ordered = false;
    let mut in_variablelist = false;

    loop {
        budget.step()?;
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                budget.enter()?;
                let name = e.name();
                let tag_cow = crate::utils::xml_tag_name(name.as_ref());
                let tag = strip_namespace(&tag_cow);

                let mut language_attr: Option<String> = None;
                for attr in e.attributes().flatten() {
                    let key = std::borrow::Cow::Borrowed(attr.key.as_ref());
                    let val = std::borrow::Cow::Borrowed(attr.value.as_ref());
                    budget.check_attr(&key, &val)?;
                    if key == "language" {
                        language_attr = Some(val.to_string());
                    }
                }

                if !is_inline(tag) {
                    flush_loose_text(&mut builder, &mut loose);
                }
                if is_metadata_element(tag) {
                    metadata_depth += 1;
                }
                if tag == "manvolnum" && metadata_depth == 0 {
                    loose.push('(');
                }

                match tag {
                    "info" | "articleinfo" | "bookinfo" | "chapterinfo" => {
                        in_info = true;
                    }
                    "chapter" | "sect1" | "sect2" | "sect3" | "sect4" | "sect5" | "section" => {
                        section_depth = section_depth.saturating_add(1);
                    }
                    "title" if !title_extracted && in_info => {
                        let text = extract_element_text(&mut reader, budget)?;
                        if !text.is_empty() {
                            builder.push_heading(1, &text, None, None);
                            title_depth = section_depth;
                            title_extracted = true;
                        }
                    }
                    "title" if !title_extracted => {
                        let text = extract_element_text(&mut reader, budget)?;
                        if !text.is_empty() {
                            builder.push_heading(1, &text, None, None);
                            title_depth = section_depth;
                            title_extracted = true;
                        }
                    }
                    "title" if title_extracted => {
                        let text = extract_element_text(&mut reader, budget)?;
                        if !text.is_empty() {
                            let relative = section_depth.saturating_sub(title_depth);
                            let level = std::cmp::min(relative.saturating_add(1), 6);
                            builder.push_heading(level, &text, None, None);
                        }
                    }
                    "para" | "simpara" => {
                        let (text, annotations, formulas) =
                            extract_para_with_annotations(&mut reader, budget, &xref_titles)?;
                        for latex in &formulas {
                            builder.push_formula(latex, None, None);
                        }
                        if !text.is_empty() {
                            for ann in &annotations {
                                if let crate::types::document_structure::AnnotationKind::Link { url, .. } = &ann.kind
                                    && !url.is_empty()
                                {
                                    let label = text.get(ann.start as usize..ann.end as usize).map(|s| s.to_string());
                                    builder.push_uri(ExtractedUri::hyperlink(url, label));
                                }
                            }
                            builder.push_paragraph(&text, annotations, None, None);
                        }
                    }
                    "equation" | "informalequation" | "inlineequation" => {
                        // DocBook writes an equation as MathML, as verbatim TeX
                        // in `alt`, or as plain text. An `<equation>` also takes
                        // a `<title>`, which is a caption rather than an
                        // equation number, so it stays out of the LaTeX.
                        let latex = crate::extraction::formula_xml::extract_formula_latex(
                            &mut reader,
                            budget,
                            &crate::extraction::formula_xml::FormulaElements {
                                tex: "alt",
                                label: None,
                            },
                        )?;
                        if !latex.trim().is_empty() {
                            builder.push_formula(latex.trim(), None, None);
                        }
                    }
                    "programlisting" | "screen" | "literallayout" | "synopsis" => {
                        let text = extract_verbatim_text(&mut reader, budget)?;
                        if !text.is_empty() {
                            builder.push_code(&text, language_attr.as_deref(), None, None);
                        }
                    }
                    "itemizedlist" => {
                        in_list = true;
                        list_ordered = false;
                        builder.push_list(false);
                    }
                    "orderedlist" => {
                        in_list = true;
                        list_ordered = true;
                        builder.push_list(true);
                    }
                    "listitem" if in_list => {
                        let text = extract_element_text(&mut reader, budget)?;
                        if !text.is_empty() {
                            builder.push_list_item(&text, list_ordered, vec![], None, None);
                        }
                    }
                    "variablelist" => {
                        in_variablelist = true;
                    }
                    "term" if in_variablelist => {
                        let text = extract_element_text(&mut reader, budget)?;
                        if !text.is_empty() {
                            builder.push_definition_term(&text, None);
                        }
                    }
                    "listitem" if in_variablelist => {
                        let text = extract_element_text(&mut reader, budget)?;
                        if !text.is_empty() {
                            builder.push_definition_description(&text, None);
                        }
                    }
                    "blockquote" => {
                        let text = extract_element_text(&mut reader, budget)?;
                        if !text.is_empty() {
                            builder.push_quote_start();
                            builder.push_paragraph(&text, vec![], None, None);
                            builder.push_quote_end();
                        }
                    }
                    "note" | "warning" | "tip" | "caution" | "important" => {
                        let (title, admonition_text) = extract_text_and_title(&mut reader, budget)?;
                        if !admonition_text.is_empty() || !title.is_empty() {
                            // The body is the admonition's own text, as in the other extractors;
                            // a paragraph after it rendered outside the callout, under the kind. ~keep
                            let title = (!title.is_empty()).then_some(title.as_str());
                            let idx = builder.push_admonition(tag, title, None);
                            builder.set_admonition_body(idx, &admonition_text);
                            if admonition_text.is_empty() {
                                // `push_admonition` stored the title as the text; with no body the
                                // renderers would print it a second time as one. ~keep
                                builder.set_text(idx, "");
                            }
                        }
                    }
                    "figure" => {
                        let caption = read_figure(&mut reader, budget, TextMode::Collapsed)?.into_string();
                        if inject_placeholders {
                            if !caption.is_empty() {
                                builder.push_paragraph(&format!("[Figure: {}]", caption), vec![], None, None);
                            } else {
                                builder.push_paragraph("[Figure]", vec![], None, None);
                            }
                        }
                    }
                    "footnote" => {
                        let text = extract_element_text(&mut reader, budget)?;
                        if !text.is_empty() {
                            footnote_counter += 1;
                            let key = format!("fn-{}", footnote_counter);
                            builder.push_footnote_definition(&text, &key, None);
                        }
                    }
                    "table" | "informaltable" => {
                        in_table = true;
                        table_has_header = false;
                        table_width = 0;
                        current_table.clear();
                        footer_rows.clear();
                    }
                    "thead" if in_table => {
                        in_thead = true;
                        table_has_header = true;
                    }
                    "tfoot" if in_table => {
                        in_tfoot = true;
                    }
                    // CALS `row` / `entry` and HTML `tr` / `td` / `th` ~keep
                    "row" | "tr" if in_table => {
                        in_row = true;
                        current_row.clear();
                    }
                    "entry" | "td" | "th" if in_row => {
                        table_has_header |= tag == "th" && current_table.is_empty() && !in_tfoot;
                        budget.add_cells(1)?;
                        let text = extract_element_text(&mut reader, budget)?;
                        current_row.push(text);
                    }
                    _ => {}
                }
            }
            // A self-closed cell (`<entry/>`) is an empty cell and still holds its column ~keep
            Ok(Event::Empty(e)) if in_row && strip_namespace(e.name().as_ref()) == "entry" => {
                budget.add_cells(1)?;
                current_row.push(String::new());
            }
            Ok(Event::End(e)) => {
                budget.leave();
                let name = e.name();
                let tag_cow = crate::utils::xml_tag_name(name.as_ref());
                let tag = strip_namespace(&tag_cow);

                if !is_inline(tag) {
                    flush_loose_text(&mut builder, &mut loose);
                }
                if tag == "manvolnum" && metadata_depth == 0 {
                    loose.push(')');
                }
                if is_metadata_element(tag) {
                    metadata_depth = metadata_depth.saturating_sub(1);
                }

                match tag {
                    "info" | "articleinfo" | "bookinfo" | "chapterinfo" => {
                        in_info = false;
                    }
                    "chapter" | "sect1" | "sect2" | "sect3" | "sect4" | "sect5" | "section" => {
                        section_depth = section_depth.saturating_sub(1);
                    }
                    "itemizedlist" | "orderedlist" if in_list => {
                        builder.end_list();
                        in_list = false;
                    }
                    "variablelist" if in_variablelist => {
                        in_variablelist = false;
                    }
                    "table" | "informaltable" if in_table => {
                        current_table.append(&mut footer_rows);
                        if !current_table.is_empty() {
                            builder.push_table_from_cells_with_header(
                                &current_table,
                                table_has_header,
                                None,
                                None,
                                None,
                            );
                            current_table.clear();
                        }
                        in_table = false;
                    }
                    "thead" if in_thead => {
                        in_thead = false;
                    }
                    "tfoot" if in_tfoot => {
                        in_tfoot = false;
                    }
                    "row" | "tr" if in_row => {
                        if !current_row.is_empty() {
                            // Charge the implicit cells of a rectangular grid as its width grows.
                            let width = table_width.max(current_row.len());
                            let previous_rows = current_table.len().saturating_add(footer_rows.len());
                            let padding = (width - table_width)
                                .saturating_mul(previous_rows)
                                .saturating_add(width - current_row.len());
                            budget.add_cells(padding)?;
                            table_width = width;
                            let rows = if in_tfoot { &mut footer_rows } else { &mut current_table };
                            rows.push(std::mem::take(&mut current_row));
                        }
                        in_row = false;
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                let name = e.name();
                if !is_inline_name(name.as_ref()) {
                    flush_loose_text(&mut builder, &mut loose);
                }
            }
            Ok(Event::Text(t)) => {
                let s = std::borrow::Cow::Borrowed(t.as_ref());
                budget.check_entity(&s)?;
                budget.account_text(s.trim().len())?;
                if metadata_depth == 0 {
                    push_collapsed(&mut loose, &s);
                }
            }
            Ok(Event::CData(t)) => {
                let s = std::borrow::Cow::Borrowed(t.as_ref());
                budget.check_entity(&s)?;
                budget.account_text(s.trim().len())?;
                if metadata_depth == 0 {
                    push_collapsed(&mut loose, &s);
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(crate::error::XbergError::parsing(format!("XML parsing error: {}", e)));
            }
            _ => {}
        }
    }

    flush_loose_text(&mut builder, &mut loose);
    Ok(builder.build())
}

/// The document-level metadata of a DocBook source.
#[derive(Default)]
struct DocBookMetadata {
    title: String,
    author: Option<String>,
    date: Option<String>,
    publisher: Option<String>,
    copyright: Option<String>,
}

/// Read the metadata alone. Elements whose text belongs to the body are read past, so a title or
/// author nested in them is not taken for the document's own.
fn parse_docbook_metadata(content: &str, budget: &mut SecurityBudget) -> Result<DocBookMetadata> {
    let wrapped = ensure_root_element(content);
    let mut reader = EntityReader::from_str(&wrapped);
    let mut metadata = DocBookMetadata::default();
    let mut title_extracted = false;
    let mut in_info = false;
    let mut in_table = false;
    let mut in_list = false;
    let mut in_variablelist = false;

    loop {
        budget.step()?;
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                budget.enter()?;
                let name = e.name();
                let tag_cow = crate::utils::xml_tag_name(name.as_ref());
                let tag = strip_namespace(&tag_cow);

                for attr in e.attributes().flatten() {
                    let key = std::borrow::Cow::Borrowed(attr.key.as_ref());
                    let val = std::borrow::Cow::Borrowed(attr.value.as_ref());
                    budget.check_attr(&key, &val)?;
                }

                let non_empty = |text: String| (!text.is_empty()).then_some(text);
                match tag {
                    "info" | "articleinfo" | "bookinfo" | "chapterinfo" => in_info = true,
                    "itemizedlist" | "orderedlist" => in_list = true,
                    "variablelist" => in_variablelist = true,
                    "table" | "informaltable" => in_table = true,
                    "title" if !title_extracted => {
                        metadata.title = extract_element_text(&mut reader, budget)?;
                        title_extracted = true;
                    }
                    "author" | "personname" if in_info && metadata.author.is_none() => {
                        metadata.author = Some(extract_element_text(&mut reader, budget)?);
                    }
                    "date" if in_info && metadata.date.is_none() => {
                        metadata.date = non_empty(extract_element_text(&mut reader, budget)?);
                    }
                    "publishername" | "publisher" if in_info && metadata.publisher.is_none() => {
                        metadata.publisher = non_empty(extract_element_text(&mut reader, budget)?);
                    }
                    "copyright" if in_info && metadata.copyright.is_none() => {
                        metadata.copyright = non_empty(extract_element_text(&mut reader, budget)?);
                    }
                    "title" | "para" | "simpara" | "programlisting" | "screen" | "literallayout" | "synopsis"
                    | "blockquote" | "note" | "warning" | "tip" | "caution" | "important" | "footnote" => {
                        extract_text_parts(&mut reader, budget, TextMode::Discard)?;
                    }
                    "figure" => {
                        read_figure(&mut reader, budget, TextMode::Discard)?;
                    }
                    "listitem" if in_list || in_variablelist => {
                        extract_text_parts(&mut reader, budget, TextMode::Discard)?;
                    }
                    "term" if in_variablelist => {
                        extract_text_parts(&mut reader, budget, TextMode::Discard)?;
                    }
                    "entry" | "td" | "th" if in_table => {
                        extract_text_parts(&mut reader, budget, TextMode::Discard)?;
                    }
                    _ => {}
                }
            }
            Ok(Event::End(e)) => {
                budget.leave();
                let name = e.name();
                let tag_cow = crate::utils::xml_tag_name(name.as_ref());
                match strip_namespace(&tag_cow) {
                    "info" | "articleinfo" | "bookinfo" | "chapterinfo" => in_info = false,
                    "itemizedlist" | "orderedlist" => in_list = false,
                    "variablelist" => in_variablelist = false,
                    "table" | "informaltable" => in_table = false,
                    _ => {}
                }
            }
            Ok(Event::Text(t)) => {
                let s = std::borrow::Cow::Borrowed(t.as_ref());
                budget.check_entity(&s)?;
                budget.account_text(s.trim().len())?;
            }
            Ok(Event::CData(t)) => {
                let s = std::borrow::Cow::Borrowed(t.as_ref());
                budget.check_entity(&s)?;
                budget.account_text(s.trim().len())?;
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(crate::error::XbergError::parsing(format!("XML parsing error: {}", e)));
            }
            _ => {}
        }
    }

    Ok(metadata)
}

/// Read a figure, using its direct `<title>` as the caption.
fn read_figure(reader: &mut EntityReader<'_>, budget: &mut SecurityBudget, mode: TextMode) -> Result<TextBuffer> {
    let mut caption = TextBuffer::new(mode);
    let mut depth = 0;

    loop {
        budget.step()?;
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                budget.enter()?;
                let name = e.name();
                let tag_cow = crate::utils::xml_tag_name(name.as_ref());
                let tag = strip_namespace(&tag_cow);

                for attr in e.attributes().flatten() {
                    let key = std::borrow::Cow::Borrowed(attr.key.as_ref());
                    let val = std::borrow::Cow::Borrowed(attr.value.as_ref());
                    budget.check_attr(&key, &val)?;
                }

                if tag == "title" && depth == 0 {
                    caption = extract_text_parts(reader, budget, mode)?.1;
                } else {
                    depth += 1;
                }
            }
            Ok(Event::End(e)) => {
                budget.leave();
                let name = e.name();
                let tag_cow = crate::utils::xml_tag_name(name.as_ref());
                let tag = strip_namespace(&tag_cow);

                if tag == "figure" && depth == 0 {
                    break;
                }
                if depth > 0 {
                    depth -= 1;
                }
            }
            Ok(Event::Text(t)) if caption.is_empty() => {
                let decoded = std::borrow::Cow::Borrowed(t.as_ref());
                budget.check_entity(&decoded)?;
                let trimmed = decoded.trim();
                if !trimmed.is_empty() {
                    budget.account_text(trimmed.len())?;
                    caption.push(trimmed, true);
                }
            }
            Ok(Event::Text(t)) => {
                let decoded = std::borrow::Cow::Borrowed(t.as_ref());
                budget.check_entity(&decoded)?;
                budget.account_text(decoded.trim().len())?;
            }
            Ok(Event::CData(t)) => {
                let decoded = std::borrow::Cow::Borrowed(t.as_ref());
                budget.check_entity(&decoded)?;
                budget.account_text(decoded.trim().len())?;
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(crate::error::XbergError::parsing(format!("XML parsing error: {}", e)));
            }
            _ => {}
        }
    }

    Ok(caption)
}

/// Extract text and inline annotations from a DocBook `<para>` element.
///
/// Recognizes:
/// - `<emphasis>` → italic (or bold if `role="bold"` / `role="strong"`)
/// - `<literal>` / `<command>` → code
/// - `<link>` / `<ulink>` with href → link
/// - `<subscript>` → subscript
/// - `<superscript>` → superscript
fn extract_para_with_annotations(
    reader: &mut EntityReader<'_>,
    budget: &mut SecurityBudget,
    xref_titles: &HashMap<String, String>,
) -> Result<(
    String,
    Vec<crate::types::document_structure::TextAnnotation>,
    Vec<String>,
)> {
    use crate::types::builder;

    let mut text = String::new();
    let mut annotations = Vec::new();
    let mut formulas: Vec<String> = Vec::new();
    let mut depth: u32 = 0;

    let mut inline_stack: Vec<(&'static str, u32, u32, Option<String>)> = Vec::new();

    loop {
        budget.step()?;
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                budget.enter()?;
                depth += 1;

                let name = e.name();
                let tag_cow = crate::utils::xml_tag_name(name.as_ref());
                let tag = strip_namespace(&tag_cow);
                // A nested block (a list in the paragraph) is set apart from the text before it ~keep
                if !is_inline(tag) {
                    push_collapsed(&mut text, " ");
                }
                if tag == "manvolnum" {
                    text.push('(');
                }

                match tag {
                    // A paragraph carries its equations inline. The formula
                    // belongs in the formula list, so it is captured here rather
                    // than flattened into the sentence.
                    "equation" | "informalequation" | "inlineequation" => {
                        let latex = crate::extraction::formula_xml::extract_formula_latex(
                            reader,
                            budget,
                            &crate::extraction::formula_xml::FormulaElements {
                                tex: "alt",
                                label: None,
                            },
                        )?;
                        // `extract_formula_latex` already emits the `leave` that
                        // balances the `enter` for this start tag.
                        depth = depth.saturating_sub(1);
                        if !latex.trim().is_empty() {
                            formulas.push(latex.trim().to_string());
                        }
                    }
                    "emphasis" => {
                        let mut role = String::new();
                        for attr in e.attributes().flatten() {
                            let key = std::borrow::Cow::Borrowed(attr.key.as_ref());
                            let val = std::borrow::Cow::Borrowed(attr.value.as_ref());
                            budget.check_attr(&key, &val)?;
                            if key == "role" {
                                role = val.to_string();
                            }
                        }
                        let kind = if role == "bold" || role == "strong" {
                            "bold"
                        } else {
                            "italic"
                        };
                        inline_stack.push((kind, depth, text.len() as u32, None));
                    }
                    "literal" | "command" => {
                        for attr in e.attributes().flatten() {
                            let key = std::borrow::Cow::Borrowed(attr.key.as_ref());
                            let val = std::borrow::Cow::Borrowed(attr.value.as_ref());
                            budget.check_attr(&key, &val)?;
                        }
                        inline_stack.push(("code", depth, text.len() as u32, None));
                    }
                    "link" | "ulink" => {
                        let mut href = None;
                        for attr in e.attributes().flatten() {
                            let key = std::borrow::Cow::Borrowed(attr.key.as_ref());
                            let val = std::borrow::Cow::Borrowed(attr.value.as_ref());
                            budget.check_attr(&key, &val)?;
                            if key == "url" || key == "href" || key.ends_with(":href") || key == "linkend" {
                                href = Some(val.to_string());
                            }
                        }
                        inline_stack.push(("link", depth, text.len() as u32, href));
                    }
                    "subscript" => {
                        for attr in e.attributes().flatten() {
                            let key = std::borrow::Cow::Borrowed(attr.key.as_ref());
                            let val = std::borrow::Cow::Borrowed(attr.value.as_ref());
                            budget.check_attr(&key, &val)?;
                        }
                        inline_stack.push(("subscript", depth, text.len() as u32, None));
                    }
                    "superscript" => {
                        for attr in e.attributes().flatten() {
                            let key = std::borrow::Cow::Borrowed(attr.key.as_ref());
                            let val = std::borrow::Cow::Borrowed(attr.value.as_ref());
                            budget.check_attr(&key, &val)?;
                        }
                        inline_stack.push(("superscript", depth, text.len() as u32, None));
                    }
                    _ => {
                        for attr in e.attributes().flatten() {
                            let key = std::borrow::Cow::Borrowed(attr.key.as_ref());
                            let val = std::borrow::Cow::Borrowed(attr.value.as_ref());
                            budget.check_attr(&key, &val)?;
                        }
                    }
                }
            }
            Ok(Event::End(e)) => {
                // The caller entered the element this end tag closes.
                budget.leave();
                if depth == 0 {
                    break;
                }
                if !is_inline_name(e.name().as_ref()) {
                    push_collapsed(&mut text, " ");
                }
                if is_manual_volume(e.name().as_ref()) {
                    text.push(')');
                }

                if let Some(&(kind, open_depth, start, ref href)) = inline_stack.last()
                    && open_depth == depth
                {
                    let text_end = text.len() as u32;
                    // The span without the whitespace around it ~keep
                    let (actual_start, end) = if (start as usize) < text.len() {
                        let span = &text[start as usize..text_end as usize];
                        let leading = (span.len() - span.trim_start().len()) as u32;
                        let trailing = (span.len() - span.trim_end().len()) as u32;
                        (start + leading, text_end.saturating_sub(trailing).max(start + leading))
                    } else {
                        (start, text_end)
                    };
                    if end > actual_start {
                        let href_clone = href.clone();
                        let annotation = match kind {
                            "bold" => builder::bold(actual_start, end),
                            "italic" => builder::italic(actual_start, end),
                            "code" => builder::code(actual_start, end),
                            "subscript" => builder::subscript(actual_start, end),
                            "superscript" => builder::superscript(actual_start, end),
                            "link" => {
                                let url = href_clone.as_deref().unwrap_or("");
                                builder::link(actual_start, end, url, None)
                            }
                            // `inline_stack` is only ever pushed to with "bold"/"italic" (from
                            // "emphasis"), "code" (from "literal"/"command"), "link" (from
                            // "link"/"ulink"), "subscript", or "superscript" — every one of
                            // those six kinds is handled above, so no other value can appear.
                            _ => unreachable!("inline_stack only ever holds the six kinds handled above"),
                        };
                        annotations.push(annotation);
                    }
                    inline_stack.pop();
                }

                depth -= 1;
            }
            Ok(Event::Empty(e)) => {
                budget.enter()?;
                let name = e.name();
                let tag_cow = crate::utils::xml_tag_name(name.as_ref());
                let tag = strip_namespace(&tag_cow);

                let mut linkend: Option<String> = None;
                let mut xreflabel: Option<String> = None;
                for attr in e.attributes().flatten() {
                    let key = std::borrow::Cow::Borrowed(attr.key.as_ref());
                    let val = std::borrow::Cow::Borrowed(attr.value.as_ref());
                    budget.check_attr(&key, &val)?;
                    if key == "linkend" {
                        linkend = Some(val.to_string());
                    } else if key == "xreflabel" {
                        xreflabel = Some(val.to_string());
                    }
                }

                if tag == "xref" || tag == "link" {
                    let resolved = resolve_xref_text(linkend.as_deref(), xreflabel.as_deref(), xref_titles);
                    if !resolved.is_empty() {
                        budget.account_text(resolved.len())?;
                        let start = text.len() as u32;
                        text.push_str(&resolved);
                        let end = text.len() as u32;
                        if tag == "link" {
                            let url = linkend.clone().unwrap_or_default();
                            annotations.push(builder::link(start, end, &url, None));
                        }
                    }
                }
                if !is_inline(tag) {
                    push_collapsed(&mut text, " ");
                }
                budget.leave();
            }
            Ok(Event::Text(t)) => {
                let decoded = std::borrow::Cow::Borrowed(t.as_ref());
                budget.check_entity(&decoded)?;
                budget.account_text(decoded.trim().len())?;
                push_collapsed(&mut text, &decoded);
            }
            Ok(Event::CData(t)) => {
                let decoded_str = t.as_ref();
                budget.check_entity(decoded_str)?;
                budget.account_text(decoded_str.trim().len())?;
                push_collapsed(&mut text, decoded_str);
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(crate::error::XbergError::parsing(format!("XML parsing error: {}", e)));
            }
            _ => {}
        }
    }

    Ok((text.trim().to_string(), annotations, formulas))
}

/// Extract text content from a DocBook element and its children.
/// Used for extracting nested content within elements.
fn extract_element_text(reader: &mut EntityReader<'_>, budget: &mut SecurityBudget) -> Result<String> {
    extract_text_parts(reader, budget, TextMode::Collapsed).map(|(_, text)| text.into_string())
}

/// Like [`extract_element_text`], for preformatted text, whose white space is kept.
fn extract_verbatim_text(reader: &mut EntityReader<'_>, budget: &mut SecurityBudget) -> Result<String> {
    extract_text_parts(reader, budget, TextMode::Verbatim).map(|(_, text)| text.into_string())
}

fn is_inline(tag: &str) -> bool {
    INLINE_ELEMENTS.contains(&tag)
}

/// Whether the element is the section number of a manual page, which prints in brackets: `ls(1)`.
fn is_manual_volume(name: &str) -> bool {
    strip_namespace(&crate::utils::xml_tag_name(name)) == "manvolnum"
}

/// [`is_inline`] of a tag name as written, with its namespace prefix.
fn is_inline_name(name: &str) -> bool {
    is_inline(strip_namespace(&crate::utils::xml_tag_name(name)))
}

/// Like [`extract_element_text`], but the text of a `<title>` child is returned apart, as
/// `(title, text)`: an admonition's title is not part of its body.
fn extract_text_and_title(reader: &mut EntityReader<'_>, budget: &mut SecurityBudget) -> Result<(String, String)> {
    extract_text_parts(reader, budget, TextMode::SplitTitle)
        .map(|(title, text)| (title.into_string(), text.into_string()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextMode {
    Collapsed,
    Verbatim,
    SplitTitle,
    Discard,
}

/// Track emptiness even in the metadata pass. A figure with an empty caption
/// treats its next nonempty text event as fallback; keep that same budget path
/// without constructing the ignored caption.
enum TextBuffer {
    Capture(String),
    Discard { has_text: bool },
}

impl TextBuffer {
    fn new(mode: TextMode) -> Self {
        if mode == TextMode::Discard {
            Self::Discard { has_text: false }
        } else {
            Self::Capture(String::new())
        }
    }

    fn is_empty(&self) -> bool {
        match self {
            Self::Capture(text) => text.is_empty(),
            Self::Discard { has_text } => !has_text,
        }
    }

    fn push(&mut self, fragment: &str, verbatim: bool) {
        match self {
            Self::Capture(text) if verbatim => text.push_str(fragment),
            Self::Capture(text) => push_collapsed(text, fragment),
            Self::Discard { has_text } => *has_text |= !fragment.trim().is_empty(),
        }
    }

    fn trimmed(self) -> Self {
        match self {
            Self::Capture(text) => Self::Capture(text.trim().to_owned()),
            discarded => discarded,
        }
    }

    fn into_string(self) -> String {
        match self {
            Self::Capture(text) => text,
            Self::Discard { .. } => String::new(),
        }
    }
}

fn extract_text_parts(
    reader: &mut EntityReader<'_>,
    budget: &mut SecurityBudget,
    mode: TextMode,
) -> Result<(TextBuffer, TextBuffer)> {
    let verbatim = mode == TextMode::Verbatim;
    let mut text = TextBuffer::new(mode);
    let mut title = TextBuffer::new(mode);
    let mut in_title = false;
    let mut depth = 0;

    loop {
        budget.step()?;
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                budget.enter()?;
                for attr in e.attributes().flatten() {
                    let key = std::borrow::Cow::Borrowed(attr.key.as_ref());
                    let val = std::borrow::Cow::Borrowed(attr.value.as_ref());
                    budget.check_attr(&key, &val)?;
                }
                if mode == TextMode::SplitTitle && depth == 0 {
                    let name = e.name();
                    in_title = strip_namespace(&crate::utils::xml_tag_name(name.as_ref())) == "title";
                }
                depth += 1;
                if !verbatim && !is_inline_name(e.name().as_ref()) {
                    (if in_title { &mut title } else { &mut text }).push(" ", false);
                }
                if is_manual_volume(e.name().as_ref()) {
                    (if in_title { &mut title } else { &mut text }).push("(", true);
                }
            }
            Ok(Event::Empty(e)) if !verbatim && !is_inline_name(e.name().as_ref()) => {
                (if in_title { &mut title } else { &mut text }).push(" ", false);
            }
            Ok(Event::End(e)) => {
                // The caller entered the element this end tag closes.
                budget.leave();
                if depth == 0 {
                    break;
                }
                if !verbatim && !is_inline_name(e.name().as_ref()) {
                    (if in_title { &mut title } else { &mut text }).push(" ", false);
                }
                if is_manual_volume(e.name().as_ref()) {
                    (if in_title { &mut title } else { &mut text }).push(")", true);
                }
                depth -= 1;
                if depth == 0 {
                    in_title = false;
                }
            }
            Ok(Event::Text(t)) => {
                let decoded = std::borrow::Cow::Borrowed(t.as_ref());
                budget.check_entity(&decoded)?;
                budget.account_text(decoded.trim().len())?;
                let text = if in_title { &mut title } else { &mut text };
                text.push(&decoded, verbatim);
            }
            Ok(Event::CData(t)) => {
                let decoded_str = t.as_ref();
                budget.check_entity(decoded_str)?;
                let trimmed = decoded_str.trim();
                if !trimmed.is_empty() {
                    budget.account_text(trimmed.len())?;
                    let text = if in_title { &mut title } else { &mut text };
                    text.push(decoded_str, verbatim);
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(crate::error::XbergError::parsing(format!("XML parsing error: {}", e)));
            }
            _ => {}
        }
    }

    Ok((title.trimmed(), text.trimmed()))
}

impl Plugin for DocbookExtractor {
    fn name(&self) -> &str {
        "docbook-extractor"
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
impl InternalDocumentExtractor for DocbookExtractor {
    #[cfg_attr(
        feature = "otel",
        tracing::instrument(
            skip(self, content, config),
            fields(
                { crate::telemetry::conventions::EXTRACTOR_NAME } = self.name(),
                { crate::telemetry::conventions::DOCUMENT_SIZE_BYTES } = content.len(),
            )
        )
    )]
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        // Track the fallback: a non-UTF-8 source is decoded lossily and every byte the
        // decoder could not read is already U+FFFD before parsing starts (#171).
        let (docbook_content, decoded_lossily) = match utf8_validation::from_utf8(content) {
            Ok(valid) => (valid.to_string(), false),
            Err(_) => (String::from_utf8_lossy(content).into_owned(), true),
        };

        let mut budget = SecurityBudget::from_config(config);
        // Both traversals read the same source, so each gets the whole budget rather than the
        // second paying for the first. ~keep
        let DocBookMetadata {
            title,
            author,
            date,
            publisher,
            copyright,
        } = parse_docbook_metadata(&docbook_content, &mut budget.clone())?;

        let mut metadata = Metadata::default();
        let mut subject_parts = Vec::new();

        if !title.is_empty() {
            metadata.title = Some(title.clone());
            subject_parts.push(format!("Title: {}", title));
        }
        if let Some(ref author) = author {
            metadata.authors = Some(vec![author.clone()]);
            subject_parts.push(format!("Author: {}", author));
        }

        if !subject_parts.is_empty() {
            metadata.subject = Some(subject_parts.join("; "));
        }

        if let Some(date_val) = date {
            crate::extractors::frontmatter_utils::set_created_date(&mut metadata, &date_val);
        }

        if let Some(pub_val) = publisher {
            metadata.additional.insert(
                std::borrow::Cow::Borrowed(crate::types::metadata_keys::PUBLISHER),
                serde_json::json!(pub_val),
            );
        }

        if let Some(cr_val) = copyright {
            metadata.additional.insert(
                std::borrow::Cow::Borrowed(crate::types::metadata_keys::COPYRIGHT),
                serde_json::json!(cr_val),
            );
        }

        let inject_placeholders = config
            .images
            .as_ref()
            .map(|img| img.inject_placeholders)
            .unwrap_or(true);
        let mut doc = build_docbook_internal_document(&docbook_content, inject_placeholders, &mut budget)?;
        doc.mime_type = mime_type.to_string();
        doc.metadata = metadata;

        if decoded_lossily {
            crate::core::diagnostics::push_lossy_decode_warning(
                &mut doc.processing_warnings,
                DOCBOOK_WARNING_SOURCE,
                "DocBook source",
            );
        }

        Ok(doc)
    }

    #[cfg(feature = "tokio-runtime")]
    #[cfg_attr(
        feature = "otel",
        tracing::instrument(
            skip(self, path, config),
            fields(
                { crate::telemetry::conventions::EXTRACTOR_NAME } = self.name(),
            )
        )
    )]
    async fn extract_path(&self, path: &Path, mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
        crate::core::path_resolver::extract_file_with_image_resolution(self, path, mime_type, config).await
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["application/docbook+xml"]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_charge_rectangular_table_cells_before_emitting_rows() {
        use crate::extractors::security::SecurityLimits;

        let source = "<article><table><thead><row><entry>A</entry><entry>B</entry></row></thead>\
            <tfoot><row><entry>Foot</entry></row></tfoot>\
            <tbody><row><entry>C</entry><entry>D</entry><entry/></row></tbody></table></article>";
        let budget = |max_table_cells| {
            SecurityBudget::from_limits(&SecurityLimits {
                max_table_cells,
                ..SecurityLimits::default()
            })
        };
        let doc = build_docbook_internal_document(source, false, &mut budget(9)).unwrap();
        assert_eq!(doc.tables.len(), 1);
        assert!(doc.tables[0].has_header);
        assert_eq!(
            doc.tables[0].cells,
            vec![vec!["A", "B"], vec!["C", "D", ""], vec!["Foot"],]
        );
        let error = build_docbook_internal_document(source, false, &mut budget(8)).unwrap_err();
        assert!(matches!(error, crate::XbergError::Security { .. }), "{error}");
    }

    #[test]
    fn should_charge_discarded_body_and_figure_text_during_metadata_extraction() {
        use crate::extractors::security::SecurityLimits;

        let source = "<article><para>body</para><figure><title>cap</title></figure><title>Book</title></article>";
        let limits = SecurityLimits {
            max_iterations: 14,
            max_content_size: 11,
            ..Default::default()
        };
        let mut budget = SecurityBudget::from_limits(&limits);
        assert_eq!(parse_docbook_metadata(source, &mut budget).unwrap().title, "Book");

        for limits in [
            SecurityLimits {
                max_iterations: 13,
                ..limits.clone()
            },
            SecurityLimits {
                max_content_size: 10,
                ..limits
            },
        ] {
            let error = parse_docbook_metadata(source, &mut SecurityBudget::from_limits(&limits))
                .err()
                .expect("discarded text still consumes the original limits");
            assert!(matches!(error, crate::XbergError::Security { .. }), "{error}");
        }
    }

    #[test]
    fn test_docbook_extractor_plugin_interface() {
        let extractor = DocbookExtractor::new();
        assert_eq!(extractor.name(), "docbook-extractor");
        assert!(extractor.initialize().is_ok());
        assert!(extractor.shutdown().is_ok());
    }

    #[test]
    fn test_docbook_extractor_supported_mime_types() {
        let extractor = DocbookExtractor::new();
        assert_eq!(extractor.supported_mime_types(), &["application/docbook+xml"]);
    }

    #[test]
    fn test_docbook_extractor_priority() {
        let extractor = DocbookExtractor::new();
        assert_eq!(extractor.priority(), 50);
    }

    #[test]
    fn should_not_count_sibling_elements_as_nesting() {
        const ELEMENTS: usize = 1100;
        assert!(ELEMENTS > crate::extractors::security::SecurityLimits::default().max_nesting_depth);

        for (element, prefix) in [("para", "Paragraph"), ("title", "Title")] {
            let mut docbook = String::from("<article>");
            for index in 0..ELEMENTS {
                docbook.push_str(&format!("<{element}>{prefix} {index}</{element}>"));
            }
            docbook.push_str("</article>");

            let mut budget = SecurityBudget::with_defaults();
            let document = build_docbook_internal_document(&docbook, false, &mut budget)
                .unwrap_or_else(|error| panic!("{ELEMENTS} sibling <{element}> elements: {error}"));

            let texts: Vec<&str> = document.elements.iter().map(|e| e.text.as_str()).collect();
            let expected: Vec<String> = (0..ELEMENTS).map(|index| format!("{prefix} {index}")).collect();
            assert_eq!(texts, expected, "<{element}>");
        }
    }

    #[tokio::test]
    async fn should_report_the_info_date_as_rfc3339() {
        let docbook = "<article><info><date>2024-03-05</date></info><para>a</para></article>";

        let document = DocbookExtractor::new()
            .extract_content(
                docbook.as_bytes(),
                "application/docbook+xml",
                &ExtractionConfig::default(),
            )
            .await
            .expect("extraction should succeed");

        assert_eq!(document.metadata.created_at.as_deref(), Some("2024-03-05T00:00:00Z"));
    }

    fn docbook_markdown(docbook: &str, inject_placeholders: bool) -> String {
        let mut budget = SecurityBudget::with_defaults();
        let doc = build_docbook_internal_document(docbook, inject_placeholders, &mut budget).expect("Parse failed");
        crate::rendering::render_markdown(&doc)
    }

    #[test]
    fn should_report_a_header_row_only_for_tables_with_a_thead() {
        let docbook = "<article>\
            <table><tgroup cols=\"1\"><thead><row><entry>a</entry></row></thead>\
            <tbody><row><entry>1</entry></row></tbody></tgroup></table>\
            <informaltable><tgroup cols=\"1\"><tbody><row><entry>b</entry></row></tbody></tgroup></informaltable>\
            </article>";
        let mut budget = SecurityBudget::with_defaults();
        let document = build_docbook_internal_document(docbook, false, &mut budget).expect("Parse failed");

        let headers: Vec<bool> = document.tables.iter().map(|table| table.has_header).collect();

        assert_eq!(headers, [true, false]);
    }

    #[test]
    fn should_not_take_a_title_from_a_note_as_the_document_title() {
        let docbook = r#"<article><note><title>Aside</title><para>a</para></note><title>Real</title></article>"#;
        let mut budget = SecurityBudget::with_defaults();
        let metadata = parse_docbook_metadata(docbook, &mut budget).expect("Parse failed");
        assert_eq!(metadata.title, "Real");
    }

    #[test]
    fn test_parse_simple_docbook() {
        let docbook = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE article PUBLIC "-//OASIS//DTD DocBook XML V4.4//EN"
"http://www.oasis-open.org/docbook/xml/4.4/docbookx.dtd">
<article>
  <title>Test Article</title>
  <para>Test content.</para>
</article>"#;

        let mut budget = SecurityBudget::with_defaults();
        let metadata = parse_docbook_metadata(docbook, &mut budget).expect("Parse failed");
        assert_eq!(metadata.title, "Test Article");
        assert!(docbook_markdown(docbook, false).contains("Test content."));
    }

    #[test]
    fn test_extract_docbook_tables_basic() {
        let docbook = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <table>
    <tgroup cols="2">
      <thead>
        <row>
          <entry>Col1</entry>
          <entry>Col2</entry>
        </row>
      </thead>
      <tbody>
        <row>
          <entry>Data1</entry>
          <entry>Data2</entry>
        </row>
      </tbody>
    </tgroup>
  </table>
</article>"#;

        let mut budget = SecurityBudget::with_defaults();
        let doc = build_docbook_internal_document(docbook, false, &mut budget).expect("Table extraction failed");
        assert_eq!(doc.tables.len(), 1);
        assert_eq!(doc.tables[0].cells, vec![vec!["Col1", "Col2"], vec!["Data1", "Data2"]]);
    }

    #[test]
    fn should_keep_the_column_of_a_self_closed_entry() {
        for prefix in ["", "db:"] {
            let docbook = r#"<article><informaltable><tgroup cols="3"><thead><row><entry/><entry>B</entry><entry>C</entry></row></thead><tbody><row><entry>1</entry><entry/><entry>3</entry></row><row><entry></entry><entry>5</entry><entry align="left"/></row></tbody></tgroup></informaltable></article>"#
                .replace("<entry", &format!("<{prefix}entry"))
                .replace("</entry", &format!("</{prefix}entry"));
            let expected = [["", "B", "C"], ["1", "", "3"], ["", "5", ""]];

            let mut budget = SecurityBudget::with_defaults();
            let doc = build_docbook_internal_document(&docbook, false, &mut budget).expect("parse");
            assert_eq!(doc.tables[0].cells, expected);
        }
    }

    #[test]
    fn test_docbook_inline_formatting() {
        let docbook = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <title>Test</title>
  <para>This has <emphasis>italic</emphasis> and <emphasis role="bold">bold</emphasis> text.</para>
  <para>Use <literal>code_here</literal> and <command>ls -la</command> commands.</para>
</article>"#;

        let markdown = docbook_markdown(docbook, false);
        assert!(markdown.contains("*italic*"), "expected italic markup, got: {markdown}");
        assert!(markdown.contains("**bold**"), "expected bold markup, got: {markdown}");
        assert!(
            markdown.contains("`code_here`"),
            "expected code markup, got: {markdown}"
        );
        assert!(
            markdown.contains("`ls -la`"),
            "expected command markup, got: {markdown}"
        );
    }

    #[test]
    fn test_docbook_admonitions() {
        let docbook = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <title>Test</title>
  <note><para>This is a note.</para></note>
  <warning><para>This is a warning.</para></warning>
  <tip><para>This is a tip.</para></tip>
</article>"#;

        let markdown = docbook_markdown(docbook, false);
        for (kind, body) in [
            ("NOTE", "This is a note."),
            ("WARNING", "This is a warning."),
            ("TIP", "This is a tip."),
        ] {
            let expected = format!("> [!{kind}]\n> {body}");
            assert!(markdown.contains(&expected), "expected {expected:?}, got: {markdown}");
        }
    }

    #[test]
    fn should_keep_an_admonition_body_inside_the_admonition() {
        use crate::types::internal::ElementKind;
        let docbook = r#"<?xml version="1.0" encoding="UTF-8"?>
<article><title>Test</title><note><para>Careful.</para></note><para>After.</para></article>"#;

        let mut budget = SecurityBudget::with_defaults();
        let doc = build_docbook_internal_document(docbook, false, &mut budget).expect("Parse failed");
        let elements: Vec<(String, &str)> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::Admonition | ElementKind::Paragraph))
            .map(|e| (format!("{:?}", e.kind), e.text.as_str()))
            .collect();

        assert_eq!(
            elements,
            [
                ("Admonition".to_string(), "Careful."),
                ("Paragraph".to_string(), "After.")
            ]
        );
        let markdown = crate::rendering::render_markdown(&doc);
        assert!(markdown.contains("> [!NOTE]\n> Careful."), "got: {markdown}");
    }

    #[test]
    fn test_docbook_publisher_copyright() {
        let docbook = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <info>
    <title>Test Article</title>
    <author><personname>John Doe</personname></author>
    <publishername>O'Reilly Media</publishername>
    <copyright><year>2024</year><holder>John Doe</holder></copyright>
  </info>
  <para>Content.</para>
</article>"#;

        let mut budget = SecurityBudget::with_defaults();
        let metadata = parse_docbook_metadata(docbook, &mut budget).expect("Parse failed");
        assert_eq!(metadata.title, "Test Article");
        assert_eq!(metadata.author, Some("John Doe".to_string()));
        assert_eq!(metadata.publisher, Some("O'Reilly Media".to_string()));
        assert_eq!(metadata.copyright, Some("2024 John Doe".to_string()));
    }

    #[test]
    fn test_docbook_figure_caption() {
        let docbook = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <title>Test</title>
  <figure>
    <title>Architecture Diagram</title>
    <mediaobject><imageobject><imagedata fileref="arch.png"/></imageobject></mediaobject>
  </figure>
</article>"#;

        let markdown = docbook_markdown(docbook, true);
        assert!(
            markdown.contains("Architecture Diagram"),
            "expected figure caption, got: {markdown}"
        );
    }

    /// Collect the LaTeX of every formula element, in document order.
    #[cfg(test)]
    fn docbook_formulas(docbook: &str) -> Vec<String> {
        use crate::types::internal::ElementKind;
        let mut budget = SecurityBudget::with_defaults();
        let doc = build_docbook_internal_document(docbook, false, &mut budget).expect("parse failed");
        doc.elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::Formula))
            .map(|e| e.text.clone())
            .collect()
    }

    #[test]
    fn test_docbook_equation_mathml_becomes_a_formula() {
        let docbook = r#"<?xml version="1.0" encoding="UTF-8"?>
<article xmlns:mml="http://www.w3.org/1998/Math/MathML">
  <title>Test</title>
  <equation>
    <title>Mass energy equivalence</title>
    <mml:math><mml:mrow><mml:mi>E</mml:mi><mml:mo>=</mml:mo><mml:mi>m</mml:mi>
    <mml:msup><mml:mi>c</mml:mi><mml:mn>2</mml:mn></mml:msup></mml:mrow></mml:math>
  </equation>
</article>"#;

        assert_eq!(docbook_formulas(docbook), vec!["E=mc^{2}"]);
    }

    #[test]
    fn test_docbook_informal_and_inline_equations_become_formulas() {
        let docbook = r#"<?xml version="1.0" encoding="UTF-8"?>
<article xmlns:mml="http://www.w3.org/1998/Math/MathML">
  <title>Test</title>
  <informalequation>
    <mml:math><mml:mrow><mml:mi>a</mml:mi><mml:mo>+</mml:mo><mml:mi>b</mml:mi></mml:mrow></mml:math>
  </informalequation>
  <inlineequation>
    <mml:math><mml:mi>x</mml:mi></mml:math>
  </inlineequation>
</article>"#;

        assert_eq!(docbook_formulas(docbook), vec!["a+b", "x"]);
    }

    /// Real DocBook puts an inline equation inside the sentence that refers to
    /// it, so the paragraph reader has to capture it (Khronos OpenGL refpages).
    /// DocBook 5 may bind its namespace to a prefix, and the extractor has to
    /// read those tags as the elements they name.
    #[test]
    fn test_docbook_reads_prefix_qualified_elements() {
        let docbook = r#"<?xml version="1.0" encoding="UTF-8"?>
<db:book xmlns:db="http://docbook.org/ns/docbook" version="5.0">
  <db:chapter><db:title>Chapter</db:title>
    <db:para>Prefixed text.</db:para>
  </db:chapter>
</db:book>"#;

        let mut budget = SecurityBudget::with_defaults();
        let internal = build_docbook_internal_document(docbook, false, &mut budget).expect("prefixed DocBook parses");

        assert!(
            internal
                .elements
                .iter()
                .any(|element| element.text.contains("Prefixed text.")),
            "prefixed elements must reach the extracted elements: {:?}",
            internal.elements
        );
    }

    #[test]
    fn test_docbook_inline_equation_inside_a_paragraph_becomes_a_formula() {
        let docbook = r#"<?xml version="1.0" encoding="UTF-8"?>
<refentry xmlns="http://docbook.org/ns/docbook" version="5.0" xml:id="exp">
  <refsect1><title>Description</title>
    <para>
      <function>exp</function> returns the natural exponentiation, i.e.
      <inlineequation><mml:math xmlns:mml="http://www.w3.org/1998/Math/MathML"><mml:msup><mml:mi>e</mml:mi><mml:mi>x</mml:mi></mml:msup></mml:math></inlineequation>.
    </para>
  </refsect1>
</refentry>"#;

        assert_eq!(docbook_formulas(docbook), vec!["e^{x}"]);
    }

    /// An `alt` child holds verbatim TeX, which beats reconstructing the MathML.
    #[test]
    fn test_docbook_alt_tex_wins_over_mathml() {
        let docbook = r#"<?xml version="1.0" encoding="UTF-8"?>
<article xmlns:mml="http://www.w3.org/1998/Math/MathML">
  <title>Test</title>
  <equation>
    <alt role="tex">\int_0^1 x\,dx = \frac{1}{2}</alt>
    <mml:math><mml:mi>wrong</mml:mi></mml:math>
  </equation>
</article>"#;

        assert_eq!(docbook_formulas(docbook), vec!["\\int_0^1 x\\,dx = \\frac{1}{2}"]);
    }

    /// An equation with neither MathML nor TeX keeps its text rather than
    /// vanishing.
    #[test]
    fn test_docbook_text_only_equation_keeps_its_text() {
        let docbook = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <title>Test</title>
  <informalequation>E = mc^2</informalequation>
</article>"#;

        assert_eq!(docbook_formulas(docbook), vec!["E = mc^2"]);
    }

    #[test]
    fn test_docbook_links() {
        let docbook = r#"<?xml version="1.0" encoding="UTF-8"?>
<article>
  <title>Test</title>
  <para>Visit <ulink url="http://example.com">the site</ulink> for details.</para>
</article>"#;

        let markdown = docbook_markdown(docbook, false);
        assert!(
            markdown.contains("[the site](http://example.com)"),
            "expected link markup, got: {markdown}"
        );
    }

    #[test]
    fn test_docbook_inject_placeholders_true() {
        let docbook = r#"<article>
  <figure>
    <title>Architecture Diagram</title>
    <mediaobject><imageobject><imagedata fileref="arch.png"/></imageobject></mediaobject>
  </figure>
</article>"#;
        let mut budget = SecurityBudget::with_defaults();
        let doc = build_docbook_internal_document(docbook, true, &mut budget).expect("parse failed");
        let has_figure = doc.elements.iter().any(|e| e.text.contains("[Figure"));
        assert!(has_figure, "expected figure placeholder with inject_placeholders=true");
    }

    #[test]
    fn test_docbook_inject_placeholders_false() {
        let docbook = r#"<article>
  <figure>
    <title>Architecture Diagram</title>
    <mediaobject><imageobject><imagedata fileref="arch.png"/></imageobject></mediaobject>
  </figure>
</article>"#;
        let mut budget = SecurityBudget::with_defaults();
        let doc = build_docbook_internal_document(docbook, false, &mut budget).expect("parse failed");
        let has_figure = doc.elements.iter().any(|e| e.text.contains("[Figure"));
        assert!(
            !has_figure,
            "expected no figure placeholder with inject_placeholders=false"
        );
    }

    #[test]
    fn should_not_put_spaces_around_inline_elements() {
        let docbook = "<article><para>H<subscript>2</subscript>O is <emphasis>un</emphasis>wet \
                       (<literal>x</literal>).</para><itemizedlist><listitem><para>a<literal>b</literal></para>\
                       <para>c</para></listitem></itemizedlist></article>";
        let mut budget = SecurityBudget::with_defaults();
        let document = build_docbook_internal_document(docbook, true, &mut budget).expect("parse");
        let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        let texts: Vec<&str> = texts.into_iter().filter(|text| !text.is_empty()).collect();
        assert_eq!(texts, ["H2O is unwet (x).", "ab c"]);
        let subscript = &document.elements[0].annotations[0];
        assert_eq!((subscript.start, subscript.end), (1, 2));
    }

    #[test]
    fn should_print_the_volume_of_a_manual_page_in_brackets() {
        let page = "<citerefentry><refentrytitle>nix.conf</refentrytitle><manvolnum>5</manvolnum></citerefentry>";
        let docbook = format!(
            "<article><title>About {page}</title><para>See {page}.</para><screen>{page}</screen>\
            <refnamediv><refpurpose>like {page}</refpurpose></refnamediv></article>"
        );
        let mut budget = SecurityBudget::with_defaults();
        let document = build_docbook_internal_document(&docbook, true, &mut budget).expect("parse");
        let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "About nix.conf(5)",
                "See nix.conf(5).",
                "nix.conf(5)",
                "like nix.conf(5)"
            ]
        );
    }

    #[test]
    fn should_print_character_data_like_the_text_it_stands_for() {
        let page = "nix.conf<manvolnum><![CDATA[5]]></manvolnum>";
        let docbook = format!("<article><title>{page}</title><para>See {page} and <![CDATA[a < b]]>.</para></article>");
        let mut budget = SecurityBudget::with_defaults();
        let document = build_docbook_internal_document(&docbook, true, &mut budget).expect("parse");
        let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(texts, ["nix.conf(5)", "See nix.conf(5) and a < b."]);
    }

    #[test]
    fn should_keep_the_text_of_elements_without_a_handler() {
        let docbook = "<article><articleinfo><subtitle>meta</subtitle></articleinfo>\
            <literallayout>line one\nline two</literallayout>\
            <simplelist><member>Alpha</member><member><emphasis>Be</emphasis>ta</member></simplelist>\
            <refentry><refmeta><refentrytitle>ls</refentrytitle></refmeta><refnamediv><refname>ls</refname>\
            <refpurpose>list <command>files</command></refpurpose></refnamediv></refentry>\
            <glossentry><glossterm>Term</glossterm><glossdef><para>Meaning</para></glossdef></glossentry>\
            <informaltable><tr><th>H</th></tr><tr><td>1</td></tr></informaltable>\
            <table><tgroup cols=\"1\"><tfoot><row><entry>foot</entry></row></tfoot>\
            <tbody><row><entry>body</entry></row></tbody></tgroup></table></article>";
        let mut budget = SecurityBudget::with_defaults();
        let document = build_docbook_internal_document(docbook, true, &mut budget).expect("parse");
        let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        let texts: Vec<&str> = texts.into_iter().filter(|text| !text.is_empty()).collect();
        assert_eq!(
            texts,
            [
                "line one\nline two",
                "Alpha",
                "Beta",
                "ls",
                "list files",
                "Term",
                "Meaning"
            ]
        );
        assert_eq!(document.tables[0].cells, [["H"], ["1"]]);
        assert!(document.tables[0].has_header);
        assert_eq!(document.tables[1].cells, [["body"], ["foot"]]);
    }
}
