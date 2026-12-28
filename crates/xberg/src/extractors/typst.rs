//! Native Rust Typst document extractor.
//!
//! This extractor provides Typst document parsing and text extraction.
//! It uses a hybrid approach combining regex patterns and character-level parsing
//! to extract text while preserving document structure.
//!
//! Features:
//! - Metadata extraction: title, author, date, subject, keywords from `#set document()`
//! - Section hierarchy: `=`, `==`, `===`, etc. heading levels
//! - Inline formatting: `*bold*`, `_italic_`, `` `code` ``
//! - Lists: extraction of list content (both `+` and `-` markers)
//! - Links: extraction of URLs and link text from `#link("url")[text]` syntax
//! - Math: inline (`$...$`) and display math preservation
//! - Code blocks: triple-backtick code blocks with language specifiers
//! - Tables: extraction of `#table()` function content
//! - Complex formatting: handling of nested and combined formatting
//!
//! Requires the `office` feature.

#[cfg(feature = "office")]
use crate::Result;
#[cfg(feature = "office")]
use crate::core::config::ExtractionConfig;
#[cfg(feature = "office")]
use crate::extraction::typst_math::{convert_typst_math_to_latex, parse_escape};
#[cfg(feature = "office")]
use crate::extractors::security::SecurityBudget;
#[cfg(feature = "office")]
use crate::plugins::{InternalDocumentExtractor, Plugin};
#[cfg(feature = "office")]
use crate::types::builder;
#[cfg(feature = "office")]
use crate::types::document_structure::TextAnnotation;
#[cfg(feature = "office")]
use crate::types::internal::InternalDocument;
#[cfg(feature = "office")]
use crate::types::internal_builder::InternalDocumentBuilder;
#[cfg(feature = "office")]
use crate::types::uri::ExtractedUri;
#[cfg(feature = "office")]
use crate::types::{Metadata, Table};
#[cfg(feature = "office")]
use async_trait::async_trait;
#[cfg(feature = "office")]
use regex::Regex;
#[cfg(feature = "office")]
use std::sync::LazyLock;

#[cfg(feature = "office")]
static IMAGE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"#?image\("([^"]*)""#).unwrap());
#[cfg(feature = "office")]
static COLUMNS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"columns:\s*(\d+)").unwrap());
#[cfg(feature = "office")]
static LINK_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^#link\("([^"]*)"\)\[([^\]]*)\]"#).unwrap());
#[cfg(feature = "office")]
static CITE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"#cite\(<([^>]+)>\)").unwrap());
#[cfg(feature = "office")]
static AT_CITE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[\s(])@([A-Za-z][A-Za-z0-9_:.-]*)").unwrap());

static TITLE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"title:\s*"([^"]*)""#).unwrap());
static AUTHOR_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"author:\s*"([^"]*)""#).unwrap());
static DATE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"date:\s*"([^"]*)""#).unwrap());
static SUBJECT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"subject:\s*"([^"]*)""#).unwrap());

static KEYWORDS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"keywords:\s*(?:"([^"]*)"|(\([^)]*\)))"#).unwrap());

static QUOTED_ITEM_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""([^"]*)""#).unwrap());

/// `ProcessingWarning::source` for every warning this extractor emits (#171).
#[cfg(feature = "office")]
const TYPST_WARNING_SOURCE: &str = "typst";

/// Typst document extractor
#[cfg_attr(alef, alef(skip))]
#[cfg(feature = "office")]
pub struct TypstExtractor;

#[cfg(feature = "office")]
impl TypstExtractor {
    /// Create a new Typst extractor.
    pub(crate) fn new() -> Self {
        Self
    }

    /// Read the `#set document(...)` metadata of Typst source text.
    fn extract_metadata(content: &str) -> Metadata {
        let mut parser = TypstParser::new(content);
        parser.extract_metadata();
        parser.metadata
    }

    /// Build an `InternalDocument` from Typst source text.
    ///
    /// Extracts headings, code blocks, tables, footnotes, images, and paragraphs
    /// with inline annotations.
    fn build_internal_document(content: &str, budget: &mut SecurityBudget) -> Result<InternalDocument> {
        let mut builder = InternalDocumentBuilder::new("typst");
        let mut in_code_block = false;
        let mut code_text = String::new();
        let mut code_lang: Option<String> = None;
        let mut in_set_document = false;
        let mut paren_depth: i32 = 0;
        let mut paragraph_buf = String::new();
        let mut in_table = false;
        let mut table_buf = String::new();
        let mut table_paren_depth: i32 = 0;
        let mut table_bracket_depth: i32 = 0;
        let mut footnote_counter: u32 = 0;
        let mut active_list: Option<bool> = None;
        let mut in_display_math = false;
        let mut math_buf = String::new();

        let content = Self::strip_comments(content);
        let lines: Vec<&str> = content.lines().collect();
        let mut line_idx = 0;

        while line_idx < lines.len() {
            budget.step()?;
            let trimmed = lines[line_idx].trim();
            line_idx += 1;

            if in_table {
                table_buf.push('\n');
                table_buf.push_str(trimmed);
                for ch in trimmed.chars() {
                    match ch {
                        '(' => table_paren_depth += 1,
                        ')' => table_paren_depth -= 1,
                        '[' => table_bracket_depth += 1,
                        ']' => table_bracket_depth -= 1,
                        _ => {}
                    }
                }
                if table_paren_depth <= 0 && table_bracket_depth <= 0 {
                    in_table = false;
                    Self::emit_table_internal(&table_buf, &mut builder);
                    table_buf.clear();
                }
                continue;
            }

            if in_set_document {
                for ch in trimmed.chars() {
                    match ch {
                        '(' => paren_depth += 1,
                        ')' => paren_depth -= 1,
                        _ => {}
                    }
                }
                if paren_depth <= 0 {
                    in_set_document = false;
                    paren_depth = 0;
                }
                continue;
            }

            if in_display_math {
                if let Some(close_idx) = trimmed.find('$') {
                    let before_close = trimmed[..close_idx].trim();
                    if !before_close.is_empty() {
                        if !math_buf.is_empty() {
                            math_buf.push('\n');
                        }
                        math_buf.push_str(before_close);
                    }
                    in_display_math = false;
                    let math_text = math_buf.trim().to_string();
                    math_buf.clear();
                    if !math_text.is_empty() {
                        builder.push_formula(&convert_typst_math_to_latex(&math_text), None, None);
                    }
                } else {
                    if !math_buf.is_empty() {
                        math_buf.push('\n');
                    }
                    math_buf.push_str(trimmed);
                }
                continue;
            }

            if trimmed.starts_with("```") {
                if in_code_block {
                    if trimmed == "```" {
                        in_code_block = false;
                        let text = code_text.trim_end().to_string();
                        if !text.is_empty() {
                            builder.push_code(&text, code_lang.as_deref(), None, None);
                        }
                        code_text.clear();
                        code_lang = None;
                        continue;
                    }
                } else {
                    Self::flush_paragraph_internal(&mut paragraph_buf, &mut builder);
                    in_code_block = true;
                    code_text.clear();
                    code_lang = trimmed.strip_prefix("```").and_then(|l| {
                        let l = l.trim();
                        if l.is_empty() { None } else { Some(l.to_string()) }
                    });
                    continue;
                }
            }

            if in_code_block {
                code_text.push_str(lines[line_idx - 1]);
                code_text.push('\n');
                continue;
            }

            if trimmed.starts_with("#set document(") {
                Self::flush_paragraph_internal(&mut paragraph_buf, &mut builder);
                paren_depth = 0;
                for ch in trimmed.chars() {
                    match ch {
                        '(' => paren_depth += 1,
                        ')' => paren_depth -= 1,
                        _ => {}
                    }
                }
                if paren_depth > 0 {
                    in_set_document = true;
                }
                continue;
            }

            // `#include "path"` inlines another file's rendered content at this
            // point; unlike `#import` (which only brings names into scope and
            // renders nothing itself), skipping it always drops real content
            // this single-file, line-based parser has no way to read (#171).
            if let Some(target) = trimmed.strip_prefix("#include ") {
                builder.add_warning(crate::core::diagnostics::warning(
                    TYPST_WARNING_SOURCE,
                    format!(
                        "#include {} references an external file that was not read; \
                         its content is missing from the extracted text",
                        target.trim()
                    ),
                ));
                continue;
            }

            if trimmed.starts_with("#set ")
                || trimmed.starts_with("#let ")
                || trimmed.starts_with("#import ")
                || trimmed.starts_with("#pagebreak")
                || trimmed.starts_with("#colbreak")
                || trimmed.starts_with("#v(")
                || trimmed.starts_with("#h(")
                || trimmed.starts_with("#bibliography(")
            {
                continue;
            }

            if let Some(after_marker) = trimmed.strip_prefix("/ ") {
                Self::flush_paragraph_internal(&mut paragraph_buf, &mut builder);
                let rest = after_marker.trim();
                if let Some(colon_idx) = rest.find(':') {
                    let term = rest[..colon_idx].trim();
                    let definition = rest[colon_idx + 1..].trim();
                    if !term.is_empty() {
                        builder.push_definition_term(term, None);
                        builder.push_definition_description(definition, None);
                    }
                }
                continue;
            }

            if (trimmed.starts_with('+') || trimmed.starts_with('-'))
                && trimmed.len() > 1
                && trimmed.chars().nth(1).is_some_and(|c| !c.is_alphanumeric())
            {
                Self::flush_paragraph_internal(&mut paragraph_buf, &mut builder);
                let ordered = trimmed.starts_with('+');
                match active_list {
                    Some(prev_ordered) if prev_ordered == ordered => {}
                    _ => {
                        if active_list.is_some() {
                            builder.end_list();
                        }
                        builder.push_list(ordered);
                        active_list = Some(ordered);
                    }
                }
                let item_text = Self::decode_math_escapes_in_text(trimmed[1..].trim());
                builder.push_list_item(&item_text, ordered, vec![], None, None);
                continue;
            }

            if active_list.is_some() {
                builder.end_list();
                active_list = None;
            }

            if trimmed.starts_with('=') {
                let heading_level = trimmed.chars().take_while(|&c| c == '=').count();
                let heading_text = trimmed[heading_level..].trim();
                if !heading_text.is_empty() {
                    Self::flush_paragraph_internal(&mut paragraph_buf, &mut builder);
                    let heading_text = Self::decode_math_escapes_in_text(heading_text);
                    builder.push_heading(heading_level as u8, &heading_text, None, None);
                }
                continue;
            }

            if trimmed == "$" {
                Self::flush_paragraph_internal(&mut paragraph_buf, &mut builder);
                in_display_math = true;
                math_buf.clear();
                continue;
            }

            if let Some(rest) = trimmed.strip_prefix('$')
                && !rest.is_empty()
            {
                Self::flush_paragraph_internal(&mut paragraph_buf, &mut builder);
                match rest.find('$') {
                    // The line closes its own math. Anything after the closing
                    // `$` is ordinary text: a trailing comma inside a table
                    // call, a code span, or prose. Treating the line as the
                    // start of a block swallowed all of it up to the next `$`
                    // somewhere further down the document.
                    Some(close) => {
                        let math = rest[..close].trim();
                        if !math.is_empty() {
                            builder.push_formula(&convert_typst_math_to_latex(math), None, None);
                        }
                        let after = rest[close + 1..].trim();
                        if !after.is_empty() {
                            paragraph_buf.push_str(after);
                            paragraph_buf.push(' ');
                        }
                    }
                    None => {
                        in_display_math = true;
                        math_buf.clear();
                        let opening_content = rest.trim();
                        if !opening_content.is_empty() {
                            math_buf.push_str(opening_content);
                        }
                    }
                }
                continue;
            }

            if trimmed.is_empty() {
                Self::flush_paragraph_internal(&mut paragraph_buf, &mut builder);
                continue;
            }

            if trimmed.starts_with("#table(") {
                Self::flush_paragraph_internal(&mut paragraph_buf, &mut builder);
                table_buf.clear();
                table_buf.push_str(trimmed);
                table_paren_depth = 0;
                table_bracket_depth = 0;
                for ch in trimmed.chars() {
                    match ch {
                        '(' => table_paren_depth += 1,
                        ')' => table_paren_depth -= 1,
                        '[' => table_bracket_depth += 1,
                        ']' => table_bracket_depth -= 1,
                        _ => {}
                    }
                }
                if table_paren_depth > 0 || table_bracket_depth > 0 {
                    in_table = true;
                } else {
                    Self::emit_table_internal(&table_buf, &mut builder);
                    table_buf.clear();
                }
                continue;
            }

            if trimmed.starts_with("#quote[") {
                Self::flush_paragraph_internal(&mut paragraph_buf, &mut builder);
                if let Some(text) = Self::extract_bracket_content(trimmed, "#quote[") {
                    builder.push_quote_start();
                    builder.push_paragraph(&text, vec![], None, None);
                    builder.push_quote_end();
                }
                continue;
            }

            if trimmed.starts_with("#figure(") {
                Self::flush_paragraph_internal(&mut paragraph_buf, &mut builder);
                let mut figure_buf = trimmed.to_string();
                let mut figure_paren_depth: i32 = trimmed.chars().fold(0, |acc, ch| match ch {
                    '(' => acc + 1,
                    ')' => acc - 1,
                    _ => acc,
                });
                while figure_paren_depth > 0 && line_idx < lines.len() {
                    budget.step()?;
                    let next_line = lines[line_idx].trim();
                    line_idx += 1;
                    figure_buf.push('\n');
                    figure_buf.push_str(next_line);
                    for ch in next_line.chars() {
                        match ch {
                            '(' => figure_paren_depth += 1,
                            ')' => figure_paren_depth -= 1,
                            _ => {}
                        }
                    }
                }

                if let Some(table_start) = figure_buf.find("#table") {
                    let function_start = table_start + 1;
                    let bytes = figure_buf.as_bytes();
                    if let Some(open) = Self::function_call_open_at(bytes, function_start, b"table")
                        && let Some(close) = Self::find_matching_typst_parenthesis(bytes, open)
                    {
                        Self::emit_table_internal(&figure_buf[function_start..=close], &mut builder);
                    }
                }

                let image_path = IMAGE_RE
                    .captures(&figure_buf)
                    .and_then(|c| c.get(1))
                    .map(|m| m.as_str().to_string());
                let caption = Self::extract_figure_caption(&figure_buf);

                if let Some(path) = &image_path {
                    builder.push_uri(ExtractedUri::image(path, caption.clone()));
                    builder.push_paragraph(&format!("[Image: {}]", path), vec![], None, None);
                }
                if let Some(cap) = &caption {
                    builder.push_paragraph(cap, vec![], None, None);
                }
                continue;
            }

            if trimmed.starts_with("#footnote[") {
                Self::flush_paragraph_internal(&mut paragraph_buf, &mut builder);
                if let Some(text) = Self::extract_bracket_content(trimmed, "#footnote[") {
                    footnote_counter += 1;
                    let key = format!("fn-{}", footnote_counter);
                    builder.push_footnote_definition(&text, &key, None);
                }
                continue;
            }

            if trimmed.starts_with("#image(") {
                Self::flush_paragraph_internal(&mut paragraph_buf, &mut builder);
                let image_path = IMAGE_RE.captures(trimmed).and_then(|c| c.get(1)).map(|m| m.as_str());
                if let Some(path) = image_path {
                    builder.push_uri(ExtractedUri::image(path, None));
                }
                let description = image_path.map(|p| format!("[Image: {}]", p));
                let desc_text = description.unwrap_or_else(|| "[Image]".to_string());
                builder.push_paragraph(&desc_text, vec![], None, None);
                continue;
            }

            if !paragraph_buf.is_empty() {
                paragraph_buf.push(' ');
            }
            paragraph_buf.push_str(trimmed);
        }

        if in_display_math {
            let math_text = math_buf.trim().to_string();
            if !math_text.is_empty() {
                builder.push_formula(&convert_typst_math_to_latex(&math_text), None, None);
            }
        }

        if active_list.is_some() {
            builder.end_list();
        }
        Self::flush_paragraph_internal(&mut paragraph_buf, &mut builder);
        Ok(builder.build())
    }

    /// Flush accumulated paragraph text into the internal builder,
    /// parsing inline annotations (bold, italic, code, links) and citations
    /// (`#cite(<key>)` and `@key`).
    ///
    /// Citations are emitted as dedicated `Citation` elements immediately after
    /// the paragraph they were found in, so the paragraph text (with citation
    /// markers normalized to `[key]`) is preserved alongside the structured
    /// citation reference.
    fn flush_paragraph_internal(buf: &mut String, builder: &mut InternalDocumentBuilder) {
        if !buf.is_empty() {
            let (with_citations_resolved, citation_keys) = Self::extract_citations(buf.trim());
            let (text, annotations) = Self::parse_inline_annotations(&with_citations_resolved);
            for ann in &annotations {
                if let crate::types::document_structure::AnnotationKind::Link { url, .. } = &ann.kind
                    && !url.is_empty()
                {
                    let label = text.get(ann.start as usize..ann.end as usize).map(|s| s.to_string());
                    builder.push_uri(ExtractedUri::hyperlink(url, label));
                }
            }
            builder.push_paragraph(&text, annotations, None, None);
            for key in &citation_keys {
                builder.push_citation(key, key, None);
            }
            buf.clear();
        }
    }

    /// Recognize `#cite(<key>)` and `@key` citation references, returning the
    /// text with each raw Typst citation form replaced by a readable `[key]`
    /// marker, plus the ordered list of citation keys found.
    fn extract_citations(raw: &str) -> (String, Vec<String>) {
        let mut keys: Vec<String> = Vec::new();

        let after_cite = CITE_RE.replace_all(raw, |caps: &regex::Captures| {
            let key = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            keys.push(key.to_string());
            format!("[{}]", key)
        });
        let after_at = AT_CITE_RE.replace_all(&after_cite, |caps: &regex::Captures| {
            let prefix = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            let key = caps.get(2).map(|m| m.as_str()).unwrap_or("");
            keys.push(key.to_string());
            format!("{}[{}]", prefix, key)
        });

        (after_at.into_owned(), keys)
    }

    /// Extract the `caption: [...]` argument content from a `#figure(...)` call,
    /// respecting nested brackets inside the caption body.
    fn extract_figure_caption(figure_source: &str) -> Option<String> {
        let idx = figure_source.find("caption:")?;
        let after = &figure_source[idx + "caption:".len()..];
        let start = after.find('[')?;

        let mut depth: i32 = 0;
        for (index, ch) in after.char_indices().skip(start) {
            match ch {
                '[' => depth += 1,
                ']' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(after[start + 1..index].trim().to_string());
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Parse a `#table(...)` block and emit it as a table element in the internal builder.
    fn emit_table_internal(table_str: &str, builder: &mut InternalDocumentBuilder) {
        let num_cols = COLUMNS_RE
            .captures(table_str)
            .and_then(|caps| caps.get(1))
            .and_then(|m| m.as_str().parse::<usize>().ok())
            .unwrap_or(0);

        let mut cells: Vec<(String, usize)> = Vec::new();
        let mut in_bracket = false;
        let mut cell = String::new();
        let mut cell_start = 0;
        for (index, ch) in table_str.char_indices() {
            match ch {
                '[' => {
                    in_bracket = true;
                    cell_start = index;
                    cell.clear();
                }
                ']' if in_bracket => {
                    cells.push((Self::decode_math_escapes_in_text(cell.trim()), cell_start));
                    in_bracket = false;
                    cell.clear();
                }
                _ if in_bracket => {
                    cell.push(ch);
                }
                _ => {}
            }
        }

        if cells.is_empty() {
            return;
        }

        let effective_cols = if num_cols > 0 { num_cols } else { cells.len() };
        let header_range = Self::explicit_table_header_range(table_str);
        let header_row_index = header_range.and_then(|range| {
            cells
                .chunks(effective_cols)
                .position(|row| row.len() == effective_cols && row.iter().all(|(_, offset)| range.contains(offset)))
        });
        let mut rows: Vec<Vec<String>> = cells
            .chunks(effective_cols)
            .map(|chunk| chunk.iter().map(|(cell, _)| cell.clone()).collect())
            .collect();
        let columns = header_row_index.map(|index| {
            let header = rows.remove(index);
            rows.insert(0, header.clone());
            header
        });
        let has_header = columns.is_some();
        let table = Table {
            cells: rows,
            columns,
            has_header,
            ..Default::default()
        };
        builder.push_table(table, None, None);
    }

    /// Locate the arguments of `table.header(...)` or its imported `header(...)`
    /// alias outside cell content, strings, and comments.
    fn explicit_table_header_range(table_str: &str) -> Option<std::ops::Range<usize>> {
        let bytes = table_str.as_bytes();
        let mut bracket_depth = 0_u32;
        let mut in_string = false;
        let mut escaped = false;
        let mut index = 0;

        while index < bytes.len() {
            let byte = bytes[index];
            if in_string {
                if escaped {
                    escaped = false;
                } else if byte == b'\\' {
                    escaped = true;
                } else if byte == b'"' {
                    in_string = false;
                }
                index += 1;
                continue;
            }

            if bracket_depth == 0
                && let Some(next_index) = Self::skip_typst_comment(bytes, index)
            {
                index = next_index;
                continue;
            }

            match byte {
                b'"' => in_string = true,
                b'[' => bracket_depth += 1,
                b']' => bracket_depth = bracket_depth.saturating_sub(1),
                _ if bracket_depth == 0 => {
                    if let Some(open) = Self::table_header_call_open(bytes, index)
                        && let Some(close) = Self::find_matching_typst_parenthesis(bytes, open)
                    {
                        return Some(open + 1..close);
                    }
                }
                _ => {}
            }
            index += 1;
        }

        None
    }

    /// Remove Typst comment tokens while preserving literals and code/markup boundaries.
    fn strip_comments(content: &str) -> String {
        let root = typst_syntax::parse(content);
        let mut stack = vec![(root.children(), 0_usize)];
        let mut out = CommentFreeText::with_capacity(content.len());
        let mut copied = 0;
        // Syntax nodes cover source bytes, including recovered input; visit each once in order. ~keep
        while let Some((children, offset)) = stack.last_mut() {
            let Some(node) = children.next() else {
                stack.pop();
                continue;
            };
            let start = *offset;
            *offset += node.len();
            if matches!(
                node.kind(),
                typst_syntax::SyntaxKind::LineComment | typst_syntax::SyntaxKind::BlockComment
            ) {
                out.push(&content[copied..start]);
                let mut end = start + node.len();
                let skip_carriage_return =
                    node.kind() == typst_syntax::SyntaxKind::LineComment && content[end..].starts_with("\r\n");
                let skip_duplicate_space = node.kind() == typst_syntax::SyntaxKind::BlockComment
                    && out.text.ends_with(' ')
                    && content.as_bytes().get(end) == Some(&b' ');
                if skip_carriage_return || skip_duplicate_space {
                    end += 1;
                }
                copied = out.drop_comment_line(content, end);
            } else if node.children().len() > 0 {
                stack.push((node.children(), start));
            }
        }
        out.push(&content[copied..]);
        out.text
    }

    /// Skip a Typst line or nested block comment starting at `index`.
    fn skip_typst_comment(bytes: &[u8], index: usize) -> Option<usize> {
        if bytes[index..].starts_with(b"//") {
            return Some(
                bytes[index + 2..]
                    .iter()
                    .position(|byte| *byte == b'\n')
                    .map_or(bytes.len(), |offset| index + offset + 3),
            );
        }
        if !bytes[index..].starts_with(b"/*") {
            return None;
        }

        let mut depth = 1_u32;
        let mut cursor = index + 2;
        while cursor < bytes.len() && depth > 0 {
            if bytes[cursor..].starts_with(b"/*") {
                depth += 1;
                cursor += 2;
            } else if bytes[cursor..].starts_with(b"*/") {
                depth -= 1;
                cursor += 2;
            } else {
                cursor += 1;
            }
        }
        Some(cursor)
    }

    /// Match a header function call with Typst identifier boundaries.
    fn table_header_call_open(bytes: &[u8], index: usize) -> Option<usize> {
        Self::function_call_open_at(bytes, index, b"table.header")
            .or_else(|| Self::function_call_open_at(bytes, index, b"header"))
    }

    fn function_call_open_at(bytes: &[u8], index: usize, function_name: &[u8]) -> Option<usize> {
        if !bytes[index..].starts_with(function_name) || index > 0 && Self::is_identifier_byte(bytes[index - 1]) {
            return None;
        }

        let mut next = index + function_name.len();
        if bytes.get(next).is_some_and(|byte| Self::is_identifier_byte(*byte)) {
            return None;
        }
        while next < bytes.len() && bytes[next].is_ascii_whitespace() {
            next += 1;
        }
        (bytes.get(next) == Some(&b'(')).then_some(next)
    }

    fn find_matching_typst_parenthesis(bytes: &[u8], open: usize) -> Option<usize> {
        let mut parenthesis_depth = 1_u32;
        let mut bracket_depth = 0_u32;
        let mut in_string = false;
        let mut escaped = false;
        let mut index = open + 1;

        while index < bytes.len() {
            let byte = bytes[index];
            if in_string {
                if escaped {
                    escaped = false;
                } else if byte == b'\\' {
                    escaped = true;
                } else if byte == b'"' {
                    in_string = false;
                }
                index += 1;
                continue;
            }
            if let Some(next_index) = Self::skip_typst_comment(bytes, index) {
                index = next_index;
                continue;
            }

            match byte {
                b'"' => in_string = true,
                b'[' => bracket_depth += 1,
                b']' => bracket_depth = bracket_depth.saturating_sub(1),
                b'(' if bracket_depth == 0 => parenthesis_depth += 1,
                b')' if bracket_depth == 0 => {
                    parenthesis_depth -= 1;
                    if parenthesis_depth == 0 {
                        return Some(index);
                    }
                }
                _ => {}
            }
            index += 1;
        }

        None
    }

    fn is_identifier_byte(byte: u8) -> bool {
        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.') || !byte.is_ascii()
    }

    /// Parse inline formatting markers in paragraph text, producing stripped text
    /// and annotations for bold (`*...*`), italic (`_..._`), code (`` `...` ``),
    /// and links (`#link("url")[text]`).
    fn parse_inline_annotations(raw: &str) -> (String, Vec<TextAnnotation>) {
        let mut text = String::with_capacity(raw.len());
        let mut annotations = Vec::new();
        let mut byte_pos = 0;
        // With no closing marker after one position there is none after a later one, so each
        // marker is searched to the end of the text only once.
        let mut without_close = [false; 128];

        while byte_pos < raw.len() {
            // A bare URL is a link token of its own, in which `_` and `*` are literal ~keep
            if let Some(len) = Self::url_len(&raw[byte_pos..]) {
                text.push_str(&raw[byte_pos..byte_pos + len]);
                byte_pos += len;
                continue;
            }
            if raw.as_bytes()[byte_pos] == b'#'
                && raw[byte_pos..].starts_with("#link(\"")
                && let Some((url, display, consumed)) = Self::parse_link_at(&raw[byte_pos..])
            {
                let start = text.len() as u32;
                text.push_str(&display);
                let end = text.len() as u32;
                annotations.push(builder::link(start, end, &url, None));
                byte_pos += consumed;
                continue;
            }

            let ch = &raw[byte_pos..];
            let c = ch.chars().next().unwrap();
            let c_len = c.len_utf8();

            match c {
                // `\#`, `\*` and the like are the character itself; `\u{1F600}` names one ~keep
                '\\' if let Some((escaped, consumed)) = parse_escape(&raw[byte_pos..]) => {
                    text.push(escaped);
                    byte_pos += consumed;
                }
                '*' | '_' | '`' | '$' => {
                    let marker = c as u8;
                    let opens = c == '`' || c == '$' || !Self::is_inside_word(raw, byte_pos);
                    let close = if opens && !without_close[usize::from(marker)] {
                        let close = Self::find_closing_marker_byte(raw, byte_pos + c_len, marker);
                        without_close[usize::from(marker)] = close.is_none();
                        close
                    } else {
                        None
                    };
                    let Some(close_byte) = close else {
                        text.push(c);
                        byte_pos += c_len;
                        continue;
                    };
                    // Math stays as written, except a `\u{...}` escape it names. ~keep
                    if c == '$' {
                        text.push('$');
                        text.push_str(&Self::decode_math_unicode_escapes(&raw[byte_pos + c_len..close_byte]));
                        text.push('$');
                    } else {
                        let start = text.len() as u32;
                        let inner = &raw[byte_pos + c_len..close_byte];
                        if c == '`' {
                            text.push_str(inner);
                        } else {
                            text.push_str(&Self::decode_math_escapes_in_text(inner));
                        }
                        let end = text.len() as u32;
                        if end > start {
                            annotations.push(match c {
                                '*' => builder::bold(start, end),
                                '_' => builder::italic(start, end),
                                _ => builder::code(start, end),
                            });
                        }
                    }
                    byte_pos = close_byte + 1;
                }
                _ => {
                    text.push(c);
                    byte_pos += c_len;
                }
            }
        }

        (text, annotations)
    }

    /// Decode `\u{...}` escapes in inline math in `raw`, leaving other Typst escapes and
    /// code spans as written.
    fn decode_math_escapes_in_text(raw: &str) -> String {
        let mut out = String::with_capacity(raw.len());
        let mut byte_pos = 0;
        while byte_pos < raw.len() {
            let rest = &raw[byte_pos..];
            let ch = rest.chars().next().expect("valid char boundary");
            if ch == '`' {
                if let Some(close) = Self::find_closing_marker_byte(raw, byte_pos + 1, b'`') {
                    out.push_str(&raw[byte_pos..=close]);
                    byte_pos = close + 1;
                    continue;
                }
            } else if ch == '$'
                && let Some(close) = Self::find_closing_marker_byte(raw, byte_pos + 1, b'$')
            {
                out.push('$');
                out.push_str(&Self::decode_math_unicode_escapes(&raw[byte_pos + 1..close]));
                out.push('$');
                byte_pos = close + 1;
                continue;
            }
            out.push(ch);
            byte_pos += ch.len_utf8();
        }
        out
    }

    /// Decode only the `\u{...}` escapes of inline math; other backslashes stay as typed.
    fn decode_math_unicode_escapes(raw: &str) -> String {
        let mut out = String::with_capacity(raw.len());
        let mut byte_pos = 0;
        while byte_pos < raw.len() {
            if raw.as_bytes()[byte_pos] == b'\\'
                && let Some((escaped, consumed)) = parse_escape(&raw[byte_pos..])
            {
                if raw[byte_pos..].starts_with("\\u{") {
                    out.push(escaped);
                } else {
                    out.push_str(&raw[byte_pos..byte_pos + consumed]);
                }
                byte_pos += consumed;
            } else {
                let ch = raw[byte_pos..].chars().next().expect("valid char boundary");
                out.push(ch);
                byte_pos += ch.len_utf8();
            }
        }
        out
    }

    /// Find the byte index of a closing ASCII marker character starting from byte position `start`.
    /// Code and math end at their next marker; `*` and `_` skip escapes, URLs and word insides.
    fn find_closing_marker_byte(raw: &str, start: usize, marker: u8) -> Option<usize> {
        let bytes = raw.as_bytes();
        let mut index = start;
        while index < bytes.len() {
            let byte = bytes[index];
            if matches!(marker, b'*' | b'_') {
                if byte == b'\\' {
                    index += 2;
                    continue;
                }
                if byte == b'h'
                    && let Some(len) = Self::url_len(&raw[index..])
                {
                    index += len;
                    continue;
                }
                if byte == marker && !Self::is_inside_word(raw, index) {
                    return Some(index);
                }
            } else if byte == marker {
                return Some(index);
            }
            index += 1;
        }
        None
    }

    /// Whether the ASCII character at `index` has a letter or digit on both sides, where Typst
    /// reads `*` and `_` as themselves. Scripts written without spaces do not count.
    fn is_inside_word(raw: &str, index: usize) -> bool {
        let wordy = |c: char| {
            c.is_alphanumeric()
                && !matches!(c, '\u{3040}'..='\u{30FF}' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{AC00}'..='\u{D7AF}')
        };
        raw[..index].chars().next_back().is_some_and(wordy) && raw[index + 1..].chars().next().is_some_and(wordy)
    }

    /// The length of the `http` or `https` URL at the start of `text`, without the punctuation
    /// or closing markers that end it.
    fn url_len(text: &str) -> Option<usize> {
        let rest = text.strip_prefix("http://").or_else(|| text.strip_prefix("https://"))?;
        let end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '[' | ']' | '<' | '>' | '"' | '`'))
            .unwrap_or(rest.len());
        let target = rest[..end].trim_end_matches(['.', ',', ':', ';', '!', '?', '\'', '*', '_', ')']);
        Some(text.len() - rest.len() + target.len())
    }

    /// Parse a `#link("url")[text]` pattern at the beginning of a string slice.
    /// Returns `(url, display_text, byte_count_consumed)` on success.
    fn parse_link_at(s: &str) -> Option<(String, String, usize)> {
        let caps = LINK_RE.captures(s)?;
        let url = caps.get(1)?.as_str().to_string();
        let display = caps.get(2)?.as_str().to_string();
        let consumed = caps.get(0)?.end();
        Some((url, display, consumed))
    }

    /// Extract content between the first `[` after the prefix and the matching `]`.
    fn extract_bracket_content(s: &str, prefix: &str) -> Option<String> {
        let after = s.strip_prefix(prefix)?;
        let end = after.find(']')?;
        Some(after[..end].to_string())
    }
}

/// Comment-free source as it is assembled, with whether its current line holds anything but
/// whitespace, kept up to date as text is appended so no line is ever scanned twice.
#[cfg(feature = "office")]
struct CommentFreeText {
    text: String,
    line_blank: bool,
}

#[cfg(feature = "office")]
impl CommentFreeText {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            text: String::with_capacity(capacity),
            line_blank: true,
        }
    }

    fn push(&mut self, segment: &str) {
        match segment.rfind('\n') {
            Some(newline) => self.line_blank = segment[newline + 1..].trim().is_empty(),
            None => self.line_blank &= segment.trim().is_empty(),
        }
        self.text.push_str(segment);
    }

    /// After a comment that ends at `index`: when the comment had its line to itself, drop
    /// the rest of that line and its line break, and return where the source continues. A
    /// comment is not a blank line, so it must not end the paragraph around it.
    fn drop_comment_line(&mut self, content: &str, index: usize) -> usize {
        let rest = &content[index..];
        let trailing = rest.len() - rest.trim_start_matches([' ', '\t']).len();
        if !self.line_blank || !rest[trailing..].starts_with('\n') {
            return index;
        }
        // The line holds only whitespace, which goes with it ~keep
        let line_start = self.text.trim_end_matches([' ', '\t']).len();
        self.text.truncate(line_start);
        index + trailing + 1
    }
}

#[cfg(feature = "office")]
impl Default for TypstExtractor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "office")]
impl Plugin for TypstExtractor {
    fn name(&self) -> &str {
        "typst-extractor"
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

#[cfg(feature = "office")]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for TypstExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let decoded = crate::utils::decode_markup_source(content);
        let decoded_lossily = decoded.replaced_characters;
        let typst_str = decoded.text;
        let metadata = Self::extract_metadata(&typst_str);

        let mut doc = Self::build_internal_document(&typst_str, &mut SecurityBudget::from_config(config))?;
        doc.mime_type = mime_type.to_string();
        doc.metadata = metadata;
        if decoded_lossily {
            crate::core::diagnostics::push_lossy_decode_warning(
                &mut doc.processing_warnings,
                TYPST_WARNING_SOURCE,
                "Typst source",
            );
        }

        Ok(doc)
    }

    async fn extract_path(
        &self,
        path: &std::path::Path,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        crate::core::path_resolver::extract_file_with_image_resolution(self, path, mime_type, config).await
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["text/vnd.typst"]
    }

    fn priority(&self) -> i32 {
        50
    }
}

/// Internal Typst parser
#[cfg(feature = "office")]
struct TypstParser {
    content: String,
    metadata: Metadata,
}

#[cfg(feature = "office")]
impl TypstParser {
    fn new(content: &str) -> Self {
        Self {
            content: content.to_string(),
            metadata: Metadata::default(),
        }
    }

    fn extract_metadata(&mut self) {
        if let Some(title) = self.extract_quoted_value(&TITLE_RE) {
            self.metadata.title = Some(title);
        }

        if let Some(author) = self.extract_quoted_value(&AUTHOR_RE) {
            self.metadata.authors = Some(vec![author]);
        }

        if let Some(date) = self.extract_quoted_value(&DATE_RE) {
            crate::extractors::frontmatter_utils::set_created_date(&mut self.metadata, &date);
        }

        if let Some(subject) = self.extract_quoted_value(&SUBJECT_RE) {
            self.metadata.subject = Some(subject);
        }

        if let Some(keywords) = self.extract_keywords() {
            self.metadata.keywords = Some(keywords);
        }
    }

    fn extract_quoted_value(&self, re: &Regex) -> Option<String> {
        re.captures(&self.content)?.get(1).map(|m| m.as_str().to_string())
    }

    fn extract_keywords(&self) -> Option<Vec<String>> {
        if let Some(caps) = KEYWORDS_RE.captures(&self.content) {
            if let Some(m) = caps.get(1) {
                let keywords: Vec<String> = m
                    .as_str()
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                if !keywords.is_empty() {
                    return Some(keywords);
                }
            }
            if let Some(m) = caps.get(2) {
                let array_str = m.as_str();
                let mut keywords = Vec::new();
                for item_caps in QUOTED_ITEM_RE.captures_iter(array_str) {
                    if let Some(keyword) = item_caps.get(1) {
                        keywords.push(keyword.as_str().to_string());
                    }
                }
                if !keywords.is_empty() {
                    return Some(keywords);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(content: &str) -> InternalDocument {
        let mut budget = SecurityBudget::from_config(&ExtractionConfig::default());
        TypstExtractor::build_internal_document(content, &mut budget).expect("content within limits")
    }

    #[test]
    fn should_report_the_document_date_as_rfc3339() {
        let metadata = TypstExtractor::extract_metadata(r#"#set document(date: "2024-03-05")"#);

        assert_eq!(metadata.created_at.as_deref(), Some("2024-03-05T00:00:00Z"));
    }

    /// The element texts of the document built from `content`, one per line.
    fn document_text(content: &str) -> String {
        let document = build(content);
        let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        texts.join("\n")
    }

    /// Collect the text of every formula element, in document order.
    #[cfg(test)]
    fn typst_formulas(content: &str) -> Vec<String> {
        use crate::types::internal::ElementKind;
        let doc = build(content);
        doc.elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::Formula))
            .map(|e| e.text.clone())
            .collect()
    }

    /// A line that opens and closes its own math is one formula. What follows
    /// the closing `$` is text, not more math: the scanner used to treat such a
    /// line as the start of a block and swallow everything up to the next `$`
    /// in the document.
    #[test]
    fn test_inline_math_line_with_trailing_text_is_one_formula() {
        let content = concat!(
            "  $underbrace(x + y, |A|)$,\n",
            "  `underbrace(x + y, |A|)`,\n",
            "))\n",
            "\n",
            "= Dots\n",
            "Use low dots in a list.\n",
        );

        assert_eq!(typst_formulas(content), vec!["\\underbrace{x + y}_{|A|}"]);
    }

    #[test]
    fn test_display_math_block_still_spans_lines() {
        let content = "$\nf(x) = x^2\n+ 1\n$\n";

        assert_eq!(typst_formulas(content), vec!["f(x) = x^2 + 1"]);
    }

    #[test]
    fn test_math_opening_a_block_on_its_own_line_spans_to_the_close() {
        let content = "$ nabla dot bold(D) &= rho \\\nnabla dot bold(B) &= 0 $\n";

        assert_eq!(
            typst_formulas(content),
            vec![
                "\\begin{aligned}\\nabla \\cdot \\mathbf{D} & = \\rho \\\\ \\nabla \\cdot \\mathbf{B} & = 0\\end{aligned}"
            ]
        );
    }

    #[test]
    fn test_extract_metadata() {
        let content = r#"#set document(
            title: "Test Document",
            author: "Test Author"
        )

        = Heading
        Some text
        "#;

        let metadata = TypstExtractor::extract_metadata(content);

        assert!(metadata.title.is_some(), "Title should be extracted");
        assert_eq!(metadata.title.as_deref(), Some("Test Document"));
        assert!(metadata.authors.is_some(), "Author should be extracted");
        assert_eq!(metadata.authors.as_deref(), Some(&["Test Author".to_string()][..]));
    }

    #[test]
    fn test_extract_headings() {
        let content = r#"= Level 1
Content

== Level 2
More content
"#;

        let output = document_text(content);

        assert!(output.contains("Level 1"));
        assert!(output.contains("Level 2"));
    }

    #[test]
    fn should_render_heading_text_without_typst_markers() {
        let document = build("= Level 1\n\nBody\n\n== Level 2\n");

        let markdown = crate::rendering::render_markdown(&document);

        assert_eq!(markdown, "# Level 1\n\nBody\n\n## Level 2\n");
    }

    #[test]
    fn test_extract_formatting() {
        let content = r#"Some *bold* and _italic_ text with `code`."#;

        let output = document_text(content);

        assert!(output.contains("*bold*") || output.contains("bold"));
        assert!(output.contains("_italic_") || output.contains("italic"));
        assert!(output.contains("`code`") || output.contains("code"));
    }

    #[test]
    fn test_extract_code_blocks() {
        let content = r#"Here is code:

```python
def hello():
    print("world")
```

Done."#;

        let document = build(content);
        let code: Vec<&str> = document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, crate::types::internal::ElementKind::Code))
            .map(|element| element.text.as_str())
            .collect();

        assert_eq!(code, ["def hello():\n    print(\"world\")"]);
    }

    #[test]
    fn test_extract_links() {
        let content = r#"Visit #link("https://example.com")[example site] for info."#;

        let output = document_text(content);

        assert!(
            output.contains("example.com")
                || output.contains("example site")
                || output.contains("[example site](https://example.com)")
        );
    }

    #[test]
    fn test_extract_list_items() {
        let content = r#"= Lists

+ First item
+ Second item
+ Third item"#;

        let output = document_text(content);

        assert!(output.contains("First item"));
        assert!(output.contains("Second item"));
        assert!(output.contains("Third item"));
    }

    #[test]
    fn test_extract_tables() {
        let content = r#"== Tables

#table(
  columns: 2,
  [Name], [Age],
  [Alice], [30],
)"#;

        let document = build(content);

        assert_eq!(document.tables.len(), 1);
        assert_eq!(document.tables[0].cells, vec![vec!["Name", "Age"], vec!["Alice", "30"]]);
    }

    #[test]
    fn should_render_bare_table_with_synthetic_empty_header() {
        let content = r#"#table(
  columns: 2,
  [Alice], [30],
  [Bob], [40],
)"#;
        let document = build(content);

        assert_eq!(document.tables.len(), 1);
        assert_eq!(
            document.tables[0].cells,
            vec![
                vec!["Alice".to_string(), "30".to_string()],
                vec!["Bob".to_string(), "40".to_string()],
            ]
        );
        assert_eq!(document.tables[0].columns, None);
        assert!(!document.tables[0].has_header);
        let markdown = crate::rendering::render_markdown(&document);

        assert_eq!(markdown, "|  |  |\n| --- | --- |\n| Alice | 30 |\n| Bob | 40 |\n");
    }

    #[test]
    fn should_preserve_table_wrapped_in_figure() {
        let content = r#"#figure(
  align(center)[#table(
    columns: 3,
    table.header([Parameter], [Meaning], [Typical]),
    [`rate`], [Tokens added per second], [`50`],
    [`burst`], [Maximum tokens], [`100`],
  )],
  kind: table,
)"#;
        let document = build(content);

        assert_eq!(
            document.tables[0].cells,
            vec![
                vec!["Parameter".to_string(), "Meaning".to_string(), "Typical".to_string()],
                vec![
                    "`rate`".to_string(),
                    "Tokens added per second".to_string(),
                    "`50`".to_string()
                ],
                vec!["`burst`".to_string(), "Maximum tokens".to_string(), "`100`".to_string()],
            ]
        );
        assert_eq!(
            crate::rendering::render_markdown(&document),
            "| Parameter | Meaning | Typical |\n| --- | --- | --- |\n| \\`rate\\` | Tokens added per second | \\`50\\` |\n| \\`burst\\` | Maximum tokens | \\`100\\` |\n"
        );
    }

    #[test]
    fn should_preserve_explicit_table_header_as_columns() {
        let content = r#"#table(
  columns: 2,
  table.header (
    [Name], [Age],
  ),
  [Alice], [30],
)"#;
        let document = build(content);

        assert_eq!(
            document.tables[0].cells,
            vec![
                vec!["Name".to_string(), "Age".to_string()],
                vec!["Alice".to_string(), "30".to_string()],
            ]
        );
        assert_eq!(
            document.tables[0].columns,
            Some(vec!["Name".to_string(), "Age".to_string()])
        );
        assert!(document.tables[0].has_header);

        let markdown = crate::rendering::render_markdown(&document);

        assert_eq!(markdown, "| Name | Age |\n| --- | --- |\n| Alice | 30 |\n");
    }

    #[test]
    fn should_not_treat_table_header_text_in_a_cell_as_a_header_declaration() {
        let content = r#"#table(
  columns: 2,
  [table.header()], [value],
  [Alice], [30],
)"#;
        let document = build(content);

        assert_eq!(document.tables[0].columns, None);
        assert_eq!(
            crate::rendering::render_markdown(&document),
            "|  |  |\n| --- | --- |\n| table.header() | value |\n| Alice | 30 |\n"
        );
    }

    #[test]
    fn should_ignore_table_header_calls_in_comments() {
        let content = r#"#table(
  columns: 2,
  // table.header()
  /* table.header() */
  [Alice], [30],
)"#;
        let document = build(content);

        assert_eq!(document.tables[0].columns, None);
        assert_eq!(
            crate::rendering::render_markdown(&document),
            "|  |  |\n| --- | --- |\n| Alice | 30 |\n"
        );
    }

    #[test]
    fn should_not_treat_identifier_substrings_as_header_declarations() {
        let content = r#"#table(
  columns: 2,
  mytable.header(),
  [Alice], [30],
)"#;
        let document = build(content);

        assert_eq!(document.tables[0].columns, None);
    }

    #[test]
    fn should_preserve_imported_header_alias_as_columns() {
        let content = r#"#table(
  columns: 2,
  header(
    [Name], [Age],
  ),
  [Alice], [30],
)"#;
        let document = build(content);

        assert_eq!(
            document.tables[0].columns,
            Some(vec!["Name".to_string(), "Age".to_string()])
        );
        assert_eq!(
            crate::rendering::render_markdown(&document),
            "| Name | Age |\n| --- | --- |\n| Alice | 30 |\n"
        );
    }

    #[test]
    fn should_place_header_after_body_cells_first() {
        let content = r#"#table(
  columns: 2,
  [Alice], [30],
  table.header(
    [Name], [Age],
  ),
)"#;
        let document = build(content);

        assert_eq!(
            document.tables[0].cells,
            vec![
                vec!["Name".to_string(), "Age".to_string()],
                vec!["Alice".to_string(), "30".to_string()],
            ]
        );
        assert_eq!(
            document.tables[0].columns,
            Some(vec!["Name".to_string(), "Age".to_string()])
        );
        assert_eq!(
            crate::rendering::render_markdown(&document),
            "| Name | Age |\n| --- | --- |\n| Alice | 30 |\n"
        );
    }

    #[test]
    fn test_extract_math() {
        let content = r#"The formula $E = mc^2$ is important.

Display:
$ a^2 + b^2 = c^2 $"#;

        assert!(document_text(content).contains("mc"));
        assert_eq!(typst_formulas(content), vec!["a^2 + b^2 = c^2"]);
    }

    #[test]
    fn test_metadata_extraction_comprehensive() {
        let content = r#"#set document(
            title: "Advanced Document",
            author: "John Doe",
            date: "2024-12-06",
            subject: "Test Subject",
            keywords: ("test", "example", "rust")
        )

        Content here."#;

        let metadata = TypstExtractor::extract_metadata(content);

        assert_eq!(
            metadata.title.as_deref(),
            Some("Advanced Document"),
            "Title should be extracted"
        );
        assert!(metadata.authors.is_some(), "Author should be extracted");
        assert_eq!(metadata.authors.as_deref(), Some(&["John Doe".to_string()][..]));
        assert!(metadata.created_at.is_some(), "Date should be extracted");
        assert_eq!(
            metadata.subject.as_deref(),
            Some("Test Subject"),
            "Subject should be extracted"
        );
        assert!(metadata.keywords.is_some(), "Keywords should be extracted");
        let keywords = metadata.keywords.unwrap();
        assert_eq!(keywords, vec!["test", "example", "rust"]);
    }

    #[test]
    fn test_skip_directives() {
        let content = r#"#set heading(numbering: "1.")
#let x = 5
#import "@preview/foo:1.0"
#include "other.typ"

= Heading
Actual content"#;

        let output = document_text(content);

        assert!(!output.contains("#set"));
        assert!(!output.contains("#let"));
        assert!(!output.contains("#import"));
        assert!(!output.contains("#include"));
        assert!(output.contains("Heading"));
        assert!(output.contains("content"));
    }

    #[test]
    fn test_combined_formatting() {
        let content = r#"This is *bold with _nested italic_* and more."#;

        let output = document_text(content);

        assert!(output.contains("*") || output.contains("_") || (output.contains("bold") && output.contains("italic")));
    }

    #[test]
    fn test_cjk_with_inline_formatting() {
        let content = "これは*太字*テスト";
        let output = document_text(content);
        assert!(output.contains("太字"), "Bold content should be present");
        assert!(output.contains("これは"), "Leading CJK text preserved");
        assert!(output.contains("テスト"), "Trailing CJK text preserved");
    }

    #[test]
    fn test_emoji_with_inline_formatting() {
        let content = "Hello 🎉 *bold* world 🌍";
        let output = document_text(content);
        assert!(output.contains("🎉"), "Emoji preserved");
        assert!(output.contains("bold"), "Bold content present");
        assert!(output.contains("🌍"), "Trailing emoji preserved");
    }

    fn typst_warnings(doc: &InternalDocument) -> Vec<String> {
        doc.processing_warnings
            .iter()
            .filter(|w| w.source == TYPST_WARNING_SOURCE)
            .map(|w| w.message.to_string())
            .collect()
    }

    /// #171: `#include "path"` inlines another file's content, which this
    /// single-file, line-based parser has no way to read; it must not be
    /// dropped without a trace.
    #[test]
    fn should_warn_when_typst_include_is_skipped() {
        let content = "#include \"chapter1.typ\"\n\n= Heading\nBody text";
        let doc = build(content);

        let warnings = typst_warnings(&doc);
        assert_eq!(
            warnings.len(),
            1,
            "expected exactly one typst warning, got {warnings:?}"
        );
        assert!(
            warnings[0].contains("#include \"chapter1.typ\"") && warnings[0].contains("was not read"),
            "warning must name the skipped #include target, got {warnings:?}"
        );
    }

    /// `#import` only brings names into scope and renders nothing itself, so
    /// it must not warn.
    #[test]
    fn should_not_warn_for_typst_import() {
        let content = "#import \"@preview/foo:1.0\"\n\n= Heading\nBody text";
        let doc = build(content);

        assert!(
            typst_warnings(&doc).is_empty(),
            "#import must not warn, got {:?}",
            typst_warnings(&doc)
        );
    }

    /// The text of every paragraph, in document order.
    fn typst_paragraphs(content: &str) -> Vec<String> {
        use crate::types::internal::ElementKind;
        build(content)
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::Paragraph))
            .map(|e| e.text.clone())
            .collect()
    }

    #[test]
    fn should_leave_out_line_and_block_comments() {
        let content = "Before // a line comment\n// a whole comment line\n/* block /* nested */ comment\nspanning lines */\nAfter, see #link(\"https://x.org/a//b\")[the site] and https://y.org.\n\n`raw // kept` text.";
        assert_eq!(
            typst_paragraphs(content),
            ["Before After, see the site and https://y.org.", "raw // kept text."]
        );
    }

    #[test]
    fn should_treat_quotes_in_markup_parentheses_as_text_and_keep_whole_urls() {
        let content = "He said (a \"quote\" // hidden\nand more) and (b /* gone */ c).\n\nVisit https://x.org/a//b after, or #link(\"https://y.org/c//d\")[the page] // note\n";
        assert_eq!(
            typst_paragraphs(content),
            [
                "He said (a \"quote\" and more) and (b c).",
                "Visit https://x.org/a//b after, or the page"
            ]
        );
    }

    #[test]
    fn should_treat_strings_in_statements_and_code_expressions_as_strings() {
        assert_eq!(typst_paragraphs("#let marker = \"/*\"\nVisible."), ["Visible."]);
        assert_eq!(
            typst_paragraphs("Text #(\"/*\")\nVisible after."),
            ["Text #(\"/*\") Visible after."]
        );
        assert_eq!(typst_paragraphs("Note #\"//\" here // gone\n"), ["Note #\"//\" here"]);
    }

    #[test]
    fn should_treat_strings_in_multiline_code_blocks_as_strings() {
        // A code block's string is no comment, however many lines the block spans ~keep
        for source in [
            "#let sample() = {\n  let marker = \"/*\"\n}\nVisible.",
            "#{\n  let x = \"//\"\n}\nVisible.",
            "#if true {\n  \"/*\"\n} else {\n  \"*/\"\n}\nVisible.",
        ] {
            assert_eq!(TypstExtractor::strip_comments(source), source);
        }
        assert_eq!(
            TypstExtractor::strip_comments("#let f() = {\n  \"/*\"\n}\nKept // gone\n"),
            "#let f() = {\n  \"/*\"\n}\nKept \n"
        );
        // In markup a brace is text, and a comment after it is still one ~keep
        assert_eq!(typst_paragraphs("Set {a} here // gone"), ["Set {a} here"]);
    }

    #[test]
    fn should_use_typst_comment_tokens_after_escaped_hashes_and_inline_code() {
        for (source, expected) in [
            (
                "\\#{before \"/* hidden */\" after}\nVisible.",
                "\\#{before \"\" after}\nVisible.",
            ),
            (
                "\\#call(\"/* hidden */\") after\nVisible.",
                "\\#call(\"\") after\nVisible.",
            ),
            (
                "#if true { \"ok\" } Before \"/* hidden */\" after.\nVisible.",
                "#if true { \"ok\" } Before \"\" after.\nVisible.",
            ),
            (
                "#{ [Before (\"/* hidden */\") after.] }\nVisible.",
                "#{ [Before (\"\") after.] }\nVisible.",
            ),
        ] {
            assert_eq!(TypstExtractor::strip_comments(source), expected);
        }
    }

    #[test]
    fn should_preserve_strings_in_loop_and_context_code_blocks() {
        for (source, expected) in [
            (
                "#while false {\n  let marker = \"/*\"\n}\nVisible.",
                "#while false {\n  let marker = \"/*\"\n}\nVisible.",
            ),
            (
                "#for x in (1, 2) {\n  let marker = \"/*\"\n}\nVisible.",
                "#for x in (1, 2) {\n  let marker = \"/*\"\n}\nVisible.",
            ),
            (
                "#context {\n  let marker = \"/*\"\n}\nVisible.",
                "#context {\n  let marker = \"/*\"\n}\nVisible.",
            ),
        ] {
            assert_eq!(TypstExtractor::strip_comments(source), expected);
        }
    }

    #[test]
    fn should_keep_comment_line_boundaries_and_incomplete_literal_text() {
        for (source, expected) in [
            ("First\r\n// gone\r\nSecond", "First\r\nSecond"),
            ("λ /* gone */ μ", "λ μ"),
            ("Before /* unclosed", "Before "),
            ("Before `/* raw", "Before `/* raw"),
        ] {
            assert_eq!(TypstExtractor::strip_comments(source), expected);
        }
    }

    #[test]
    fn should_read_repeated_comments_and_unterminated_escapes_in_linear_time() {
        // A scan of the whole line or the whole rest per occurrence would take millions of steps ~keep
        let comments = "a /* c */ ".repeat(20_000);
        assert_eq!(typst_paragraphs(&comments), [vec!["a"; 20_000].join(" ")]);
        let escapes = "\\u{".repeat(20_000);
        assert!(!typst_paragraphs(&escapes).is_empty());
    }

    #[test]
    fn should_read_an_escape_as_the_character_it_stands_for() {
        assert_eq!(
            typst_paragraphs("A \\# hash, \\*no bold\\*, a \\\\ backslash and \\u{1F600}."),
            ["A # hash, *no bold*, a \\ backslash and \u{1F600}."]
        );
    }

    #[tokio::test]
    async fn should_keep_typst_text_and_warn_when_one_stray_byte_is_not_utf8() {
        use crate::plugins::InternalDocumentExtractor as _;
        let mut content = "= 건강검진 안내\n\n".as_bytes().to_vec();
        content.push(0xFF);
        content.push(b'\n');

        let doc = TypstExtractor::new()
            .extract_content(
                &content,
                "text/vnd.typst",
                &crate::core::config::ExtractionConfig::default(),
            )
            .await
            .expect("extraction should succeed");

        assert!(
            doc.elements.iter().any(|e| e.text == "건강검진 안내"),
            "valid multi-byte text must not turn into mojibake: {:?}",
            doc.elements
        );
        let warnings: Vec<_> = doc.processing_warnings.iter().filter(|w| w.source == "typst").collect();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].message.contains("not valid UTF-8"), "{warnings:?}");
    }

    #[test]
    fn should_decode_escapes_inside_inline_math() {
        assert_eq!(
            typst_paragraphs("The letter $\\u{03C2}$ is a sigma, and $arrow(\\u{1D6A4})$ has no dot. `\\u{03C2}`"),
            ["The letter $\u{03C2}$ is a sigma, and $arrow(\u{1D6A4})$ has no dot. \\u{03C2}"]
        );
    }

    #[test]
    fn should_keep_math_backslashes_except_unicode_escapes() {
        for written in [
            r"$\{ x \}$",
            r"$a\_b$",
            r"$a\^b$",
            r"$a \/ b$",
            r"$\#S$",
            r"$a \\ b$",
            r"$a \ b$",
            r#"$"cost \" q"$"#,
        ] {
            let source = format!("Set {written} and $\\u{{03C2}}$.");
            let expected = format!("Set {written} and $ς$.");
            assert_eq!(typst_paragraphs(&source), [expected], "written: {written}");
        }
    }

    #[test]
    fn should_decode_math_unicode_escapes_in_headings_lists_tables_and_emphasis() {
        let content = "= Head $\\u{03C2}$\n- item $\\u{03C2}$\n#table(columns: 2, [$\\u{03C2}$], [b])\n\n*bold $\\u{03C2}$* _em $\\u{03C2}$_\n";
        let document = build(content);
        let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        assert!(texts.contains(&"Head $ς$"), "{texts:?}");
        assert!(texts.contains(&"item $ς$"), "{texts:?}");
        assert_eq!(document.tables[0].cells, [["$ς$", "b"]]);
        let paragraph = texts.last().copied().unwrap_or_default();
        assert_eq!(paragraph, "bold $ς$ em $ς$");
    }

    #[test]
    fn should_keep_underscores_and_asterisks_inside_words() {
        assert_eq!(
            typst_paragraphs("Set max_retry_count, 2*3*4 and $a_1 b_2$ at https://x.org/a_b_c or http://x.org/_d_."),
            ["Set max_retry_count, 2*3*4 and $a_1 b_2$ at https://x.org/a_b_c or http://x.org/_d_."]
        );
        assert_eq!(
            typst_paragraphs("*bold_name* and _see https://x.org/a_ now."),
            ["bold_name and see https://x.org/a now."]
        );
        let unfinished = "*a ".to_string() + &"b_c ".repeat(20_000) + "_d";
        assert_eq!(typst_paragraphs(&unfinished), [unfinished]);
    }
}
