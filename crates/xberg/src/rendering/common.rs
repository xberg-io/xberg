//! Shared rendering infrastructure for `InternalDocument`-based renderers.
//!
//! Provides nesting state tracking, annotated text rendering, footnote collection,
//! table formatting helpers, and HTML escaping.

use std::borrow::Cow;

use crate::types::document_structure::{AnnotationKind, ContentLayer, TextAnnotation};
use crate::types::internal::{
    ADMONITION_BLOCKS_ATTRIBUTE, ElementKind, InternalDocument, InternalElement, KML_FIELD_NAME_ATTRIBUTE,
    LIST_ITEM_SOURCE_LABEL_ATTRIBUTE, RelationshipKind, RelationshipTarget, SOURCE_HEADING_LEVEL_ATTRIBUTE,
    STYLE_NAME_ATTRIBUTE, is_internal_only_attribute,
};

pub(super) const MAX_INLINE_ANNOTATION_DEPTH: usize = 32;

pub(crate) fn annotated_math<'a>(span: &'a str, kind: &AnnotationKind) -> Option<(&'a str, bool)> {
    let display = kind.math_display()?;
    if !display && span.starts_with("$$") {
        return None;
    }
    let delimiter = if display { "$$" } else { "$" };
    let literal = span.strip_prefix(delimiter)?.strip_suffix(delimiter)?;
    if literal.is_empty() || literal.starts_with('$') {
        return None;
    }
    if let Some(prefix) = literal.strip_suffix('$') {
        let backslashes = prefix.bytes().rev().take_while(|byte| *byte == b'\\').count();
        if backslashes.is_multiple_of(2) {
            return None;
        }
    }
    Some((literal, display))
}

/// Byte offset of the first `%` in a TeX line that starts a comment: one preceded by an even
/// number of backslashes, since `\%` is a literal percent sign. Verbatim text such as
/// `\verb|%|` is not understood: its `%` counts as a comment.
pub(crate) fn tex_comment_start(line: &str) -> Option<usize> {
    let mut backslashes = 0;
    for (index, byte) in line.bytes().enumerate() {
        if byte == b'%' && backslashes % 2 == 0 {
            return Some(index);
        }
        backslashes = if byte == b'\\' { backslashes + 1 } else { 0 };
    }
    None
}

pub(crate) fn has_tex_comment(tex: &str) -> bool {
    tex.lines().any(|line| tex_comment_start(line).is_some())
}

/// TeX on one line: a comment runs to the end of its line, so joining lines with a space would
/// bring the next line into it. The comments, which render nothing, are dropped before the join.
pub(crate) fn join_tex_lines(tex: &str) -> String {
    tex.replace("\r\n", "\n")
        .split(['\r', '\n'])
        .map(|line| {
            line.get(..tex_comment_start(line).unwrap_or(line.len()))
                .unwrap_or(line)
                .trim()
        })
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The TeX of a math node that comrak read from the Markdown writer's output, on one line.
///
/// The writer escapes inline and one-line math as CommonMark text, since a GitHub-style reader
/// applies those escapes before it looks for math, and comrak keeps the escapes in the literal.
/// Display math between `$$` lines and code math are written as they are.
#[cfg(any(feature = "office", feature = "pdf"))]
pub(crate) fn math_node_tex(math: &comrak::nodes::NodeMath) -> String {
    join_tex_lines(&math_node_literal(math))
}

#[cfg(any(feature = "office", feature = "pdf", feature = "redaction"))]
pub(crate) fn math_node_literal(math: &comrak::nodes::NodeMath) -> Cow<'_, str> {
    if markdown_math_is_unescaped(math) {
        Cow::Borrowed(&math.literal)
    } else {
        Cow::Owned(unescape_markdown_text(&math.literal))
    }
}

/// Code math and display math that the Markdown writer put between `$$` lines hold their TeX
/// unescaped. The second starts with a line break, which no single-dollar literal does: comrak
/// turns the line breaks of those into spaces.
#[cfg(any(test, feature = "office", feature = "pdf", feature = "redaction"))]
pub(crate) fn markdown_math_is_unescaped(math: &comrak::nodes::NodeMath) -> bool {
    !math.dollar_math || math.literal.starts_with('\n')
}

/// Undo the CommonMark backslash escape (a backslash before an ASCII punctuation mark) and the
/// decimal character references the writer uses, such as `&#42;`.
#[cfg(any(test, feature = "office", feature = "pdf", feature = "redaction"))]
pub(crate) fn unescape_markdown_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\'
            && let Some(next) = chars.next_if(char::is_ascii_punctuation)
        {
            out.push(next);
        } else if ch == '&'
            && let Some(decoded) = numeric_reference(&mut chars)
        {
            out.push(decoded);
        } else {
            out.push(ch);
        }
    }
    out
}

/// The character of a decimal reference whose `&` the caller has read: `#42;` gives `*`. Reads
/// nothing when the text is not a reference.
#[cfg(any(test, feature = "office", feature = "pdf", feature = "redaction"))]
fn numeric_reference(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<char> {
    let mut ahead = chars.clone();
    (ahead.next()? == '#').then_some(())?;
    let mut code = 0u32;
    let mut digits = 0;
    loop {
        match ahead.next()? {
            ';' if digits > 0 => break,
            digit @ '0'..='9' if digits < 7 => {
                code = code * 10 + digit.to_digit(10)?;
                digits += 1;
            }
            _ => return None,
        }
    }
    let decoded = char::from_u32(code)?;
    *chars = ahead;
    Some(decoded)
}

pub(crate) fn valid_math_annotation(text: &str, annotation: &TextAnnotation) -> bool {
    text.get(annotation.start as usize..annotation.end as usize)
        .and_then(|span| annotated_math(span, &annotation.kind))
        .is_some()
}

pub(crate) fn sorted_inline_annotations<'a>(text: &str, annotations: &'a [TextAnnotation]) -> Vec<&'a TextAnnotation> {
    let mut sorted: Vec<_> = annotations
        .iter()
        .filter(|annotation| annotation.kind.math_display().is_none() || valid_math_annotation(text, annotation))
        .collect();
    sorted.sort_by_key(|annotation| {
        let priority = match &annotation.kind {
            AnnotationKind::Link { .. } => 0,
            // Formatting around a picture or an equation wraps it: each replaces its whole span. ~keep
            kind if kind.math_display().is_some()
                || crate::types::internal::annotated_picture(kind).is_some()
                || crate::types::internal::is_raw_inline_annotation(kind) =>
            {
                2
            }
            _ => 1,
        };
        (
            annotation.start,
            std::cmp::Reverse(annotation.end.saturating_sub(annotation.start)),
            priority,
        )
    });
    sorted
}

/// Kinds that add no inline markup of their own. Like the comrak bridge, an annotation
/// nested inside one is dropped unless it is math. A table cell's picture is markup of its own.
pub(crate) fn is_transparent_annotation(kind: &AnnotationKind) -> bool {
    matches!(
        kind,
        AnnotationKind::Color { .. } | AnnotationKind::FontSize { .. } | AnnotationKind::Custom { .. }
    ) && kind.math_display().is_none()
        && crate::types::internal::annotated_picture(kind).is_none()
        && !crate::types::internal::is_raw_inline_annotation(kind)
        && !crate::types::internal::is_inserted_annotation(kind)
}

pub(crate) fn render_nested_annotated_text(
    text: &str,
    annotations: &[TextAnnotation],
    atomic: &impl Fn(&str, &AnnotationKind) -> Option<String>,
    wrap: &impl Fn(&str, &AnnotationKind) -> String,
    plain: &impl Fn(&str) -> String,
) -> String {
    render_nested_annotations(text, annotations, atomic, wrap, plain, 0)
}

fn render_nested_annotations(
    text: &str,
    annotations: &[TextAnnotation],
    atomic: &impl Fn(&str, &AnnotationKind) -> Option<String>,
    wrap: &impl Fn(&str, &AnnotationKind) -> String,
    plain: &impl Fn(&str) -> String,
    depth: usize,
) -> String {
    // Same-range annotations consume no text as they nest; bound their recursion. ~keep
    if depth >= MAX_INLINE_ANNOTATION_DEPTH {
        tracing::warn!(
            depth_limit = MAX_INLINE_ANNOTATION_DEPTH,
            "inline annotation nesting limit reached"
        );
        return plain(text);
    }
    let sorted = sorted_inline_annotations(text, annotations);
    let mut output = String::new();
    let mut position = 0;
    for (index, annotation) in sorted.iter().enumerate() {
        let start = text.ceil_char_boundary((annotation.start as usize).min(text.len()));
        let end = text.floor_char_boundary((annotation.end as usize).min(text.len()));
        if start < position || start >= end {
            continue;
        }
        output.push_str(&plain(&text[position..start]));
        let span = &text[start..end];
        if let Some(rendered) = atomic(span, &annotation.kind) {
            output.push_str(&rendered);
        } else {
            let mut inner = contained_annotations(text, &sorted[index + 1..], start, end);
            let rendered = if is_transparent_annotation(&annotation.kind) {
                if inner.iter().any(|annotation| valid_math_annotation(span, annotation)) {
                    inner.retain(|annotation| !is_transparent_annotation(&annotation.kind));
                    render_nested_annotations(span, &inner, atomic, wrap, plain, depth + 1)
                } else {
                    plain(span)
                }
            } else {
                render_nested_annotations(span, &inner, atomic, wrap, plain, depth + 1)
            };
            output.push_str(&wrap(&rendered, &annotation.kind));
        }
        position = end;
    }
    output.push_str(&plain(&text[position..]));
    output
}

fn contained_annotations(text: &str, annotations: &[&TextAnnotation], start: usize, end: usize) -> Vec<TextAnnotation> {
    annotations
        .iter()
        .take_while(|annotation| (annotation.start as usize) < end)
        .filter_map(|annotation| {
            let inner_start = text.ceil_char_boundary((annotation.start as usize).min(text.len()));
            let inner_end = text.floor_char_boundary((annotation.end as usize).min(text.len()));
            (inner_start >= start && inner_end <= end && inner_start < inner_end).then(|| TextAnnotation {
                start: (inner_start - start) as u32,
                end: (inner_end - start) as u32,
                kind: annotation.kind.clone(),
            })
        })
        .collect()
}

/// Kind of container on the nesting stack.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum NestingKind {
    List { ordered: bool, item_count: u32 },
    BlockQuote,
    Group,
}

/// Tracks nesting depth during a linear pass over elements.
#[derive(Debug, Default)]
pub(crate) struct RenderState {
    /// Stack of `(depth, kind)` entries.
    stack: Vec<(u16, NestingKind)>,
}

impl RenderState {
    /// Push a container onto the nesting stack.
    pub(crate) fn push_container(&mut self, kind: NestingKind, depth: u16) {
        self.stack.push((depth, kind));
    }

    /// Pop the top container if it matches the given kind category.
    pub(crate) fn pop_container(&mut self, kind: &NestingKind) {
        for i in (0..self.stack.len()).rev() {
            if matches!(
                (&self.stack[i].1, kind),
                (NestingKind::List { .. }, NestingKind::List { .. })
                    | (NestingKind::BlockQuote, NestingKind::BlockQuote)
                    | (NestingKind::Group, NestingKind::Group)
            ) {
                self.stack.remove(i);
                return;
            }
        }
    }

    /// Pop entries whose depth >= the given depth (fallback for missing end markers).
    pub(crate) fn pop_to_depth(&mut self, depth: u16) {
        while let Some(&(d, _)) = self.stack.last() {
            if d >= depth {
                self.stack.pop();
            } else {
                break;
            }
        }
    }

    /// Current list nesting depth.
    pub(crate) fn list_depth(&self) -> usize {
        self.stack
            .iter()
            .filter(|(_, k)| matches!(k, NestingKind::List { .. }))
            .count()
    }

    /// Current blockquote nesting depth.
    pub(crate) fn blockquote_depth(&self) -> usize {
        self.stack
            .iter()
            .filter(|(_, k)| matches!(k, NestingKind::BlockQuote))
            .count()
    }

    /// Increment and return the next list item number for the innermost list.
    pub(crate) fn next_list_number(&mut self) -> u32 {
        for (_, kind) in self.stack.iter_mut().rev() {
            if let NestingKind::List {
                ordered: true,
                item_count,
            } = kind
            {
                *item_count += 1;
                return *item_count;
            }
            if let NestingKind::List { ordered: false, .. } = kind {
                break;
            }
        }
        1
    }
}

/// Render text with byte-range annotations, calling `emit` for each annotated span.
///
/// Annotations are sorted by `(start, end)`. Overlapping annotations (where
/// `start < current_pos`) are skipped, matching the existing renderer behavior.
///
/// Plain (unannotated) text segments are passed through without transformation.
#[cfg(test)]
pub(crate) fn render_annotated_text(
    text: &str,
    annotations: &[TextAnnotation],
    emit: impl Fn(&str, &AnnotationKind) -> String,
) -> String {
    render_annotated_text_with_plain(text, annotations, emit, |s| s.to_string())
}

#[cfg(test)]
pub(crate) fn render_annotated_text_with_plain(
    text: &str,
    annotations: &[TextAnnotation],
    emit: impl Fn(&str, &AnnotationKind) -> String,
    plain: impl Fn(&str) -> String,
) -> String {
    if annotations.is_empty() {
        return plain(text);
    }

    let mut sorted: Vec<&TextAnnotation> = annotations.iter().collect();
    sorted.sort_by_key(|a| (a.start, a.end));

    let bytes = text.as_bytes();
    let len = bytes.len() as u32;
    let mut pos: u32 = 0;
    let mut out = String::with_capacity(text.len() + 64);

    for ann in &sorted {
        // `TextAnnotation::start`/`end` are byte offsets that may originate from any
        // extractor, not just the ones in this crate that are provably char-boundary-safe
        // (e.g. `pdf::structure::assembly::extract_text_and_annotations`, which derives
        // them from `text.len()` on the exact same buffer). Nothing here guarantees that
        // in general, so — matching `comrak_bridge::build_comrak_ast`'s identical guard on
        // the same annotation type — clamp to the nearest char boundary before slicing
        // `text`, rather than trusting the offset outright and panicking on a mid-codepoint
        // cut.
        let start = text.ceil_char_boundary(ann.start.min(len) as usize) as u32;
        let end = text.floor_char_boundary(ann.end.min(len) as usize) as u32;
        if start < pos || start >= end {
            continue;
        }
        if start > pos {
            out.push_str(&plain(&text[pos as usize..start as usize]));
        }
        let span = &text[start as usize..end as usize];
        out.push_str(&emit(span, &ann.kind));
        pos = end;
    }

    if (pos as usize) < bytes.len() {
        out.push_str(&plain(&text[pos as usize..]));
    }

    out
}

/// Collected footnote data: definition text and assigned number.
#[derive(Debug)]
pub(crate) struct FootnoteEntry {
    pub(crate) text: String,
    pub(crate) annotations: Vec<TextAnnotation>,
    pub(crate) number: u32,
    /// Index of the definition element in `doc.elements`, when it has one.
    pub(crate) element_index: Option<usize>,
}

/// Pre-scans elements and relationships to build a sequential footnote numbering.
#[derive(Debug)]
pub(crate) struct FootnoteCollector {
    /// Map from element index (FootnoteRef) -> assigned number.
    ref_numbers: ahash::AHashMap<u32, u32>,
    /// Ordered definitions.
    definitions: Vec<FootnoteEntry>,
    /// Map from the anchor of a definition that a reference points at -> the number that
    /// reference carries; an unreferenced definition has none.
    anchor_numbers: ahash::AHashMap<String, u32>,
}

/// Maps each `FootnoteDefinition` element's anchor to its `(element index, text)`.
/// Split out of [`FootnoteCollector::new`] purely to shorten that constructor.
fn build_footnote_def_by_anchor(doc: &InternalDocument) -> ahash::AHashMap<String, (u32, String)> {
    let mut def_by_anchor: ahash::AHashMap<String, (u32, String)> = ahash::AHashMap::new();
    for (i, elem) in doc.elements.iter().enumerate() {
        if elem.kind == ElementKind::FootnoteDefinition
            && let Some(ref anchor) = elem.anchor
        {
            def_by_anchor.insert(anchor.clone(), (i as u32, elem.text.clone()));
        }
    }
    def_by_anchor
}

/// Maps each `FootnoteRef` element index to the anchor of the definition it points at,
/// first from `doc.relationships`, then falling back to a `FootnoteRef` element's own
/// anchor or text for refs no relationship covers. Split out of
/// [`FootnoteCollector::new`] purely to shorten that constructor.
fn build_footnote_ref_to_def_anchor(doc: &InternalDocument) -> ahash::AHashMap<u32, String> {
    let mut ref_to_def_anchor: ahash::AHashMap<u32, String> = ahash::AHashMap::new();
    for rel in &doc.relationships {
        if rel.kind == RelationshipKind::FootnoteReference {
            match &rel.target {
                RelationshipTarget::Key(key) => {
                    ref_to_def_anchor.insert(rel.source, key.clone());
                }
                RelationshipTarget::Index(idx) => {
                    if let Some(elem) = doc.elements.get(*idx as usize)
                        && let Some(ref anchor) = elem.anchor
                    {
                        ref_to_def_anchor.insert(rel.source, anchor.clone());
                    }
                }
            }
        }
    }

    for (i, elem) in doc.elements.iter().enumerate() {
        if elem.kind == ElementKind::FootnoteRef {
            let idx = i as u32;
            if !ref_to_def_anchor.contains_key(&idx) {
                if let Some(ref anchor) = elem.anchor {
                    ref_to_def_anchor.insert(idx, anchor.clone());
                } else if !elem.text.is_empty() {
                    ref_to_def_anchor.insert(idx, elem.text.clone());
                }
            }
        }
    }
    ref_to_def_anchor
}

impl FootnoteCollector {
    /// Scan the document and build footnote mappings.
    pub(crate) fn new(doc: &InternalDocument) -> Self {
        let def_by_anchor = build_footnote_def_by_anchor(doc);
        let ref_to_def_anchor = build_footnote_ref_to_def_anchor(doc);

        let mut ref_numbers: ahash::AHashMap<u32, u32> = ahash::AHashMap::new();
        let mut anchor_to_number: ahash::AHashMap<String, u32> = ahash::AHashMap::new();
        let mut next_number: u32 = 1;
        let mut definitions = Vec::new();

        for (i, elem) in doc.elements.iter().enumerate() {
            if elem.kind == ElementKind::FootnoteRef {
                let idx = i as u32;
                if let Some(anchor) = ref_to_def_anchor.get(&idx) {
                    let number = *anchor_to_number.entry(anchor.clone()).or_insert_with(|| {
                        let n = next_number;
                        next_number += 1;
                        let text = def_by_anchor.get(anchor).map(|(_, t)| t.clone()).unwrap_or_default();
                        let annotations = def_by_anchor
                            .get(anchor)
                            .and_then(|(index, _)| doc.elements.get(*index as usize))
                            .map(|element| element.annotations.clone())
                            .unwrap_or_default();
                        let element_index = def_by_anchor.get(anchor).map(|(index, _)| *index as usize);
                        definitions.push(FootnoteEntry {
                            text,
                            annotations,
                            number: n,
                            element_index,
                        });
                        n
                    });
                    ref_numbers.insert(idx, number);
                }
            }
        }

        let referenced_numbers = anchor_to_number;

        // A definition that no reference points at is still authored content.
        // `definitions` was previously populated only from inside the FootnoteRef
        // loop above, so an unreferenced definition never reached any renderer and
        // was silently lost. Append the orphans after the referenced ones, in
        // document order, continuing the same numbering. See #68.
        // Definitions can share an anchor, so what was emitted is told apart by element.
        let emitted: ahash::AHashSet<usize> = definitions.iter().filter_map(|entry| entry.element_index).collect();
        for (element_index, elem) in doc.elements.iter().enumerate() {
            if elem.kind != ElementKind::FootnoteDefinition {
                continue;
            }
            let Some(anchor) = elem.anchor.as_ref() else {
                continue;
            };
            // A source can repeat a referenced definition word for word; it is one note.
            let repeats_referenced = def_by_anchor
                .get(anchor)
                .is_some_and(|(_, text)| referenced_numbers.contains_key(anchor) && *text == elem.text);
            if emitted.contains(&element_index) || repeats_referenced {
                continue;
            }
            let number = next_number;
            next_number += 1;
            definitions.push(FootnoteEntry {
                text: elem.text.clone(),
                annotations: elem.annotations.clone(),
                number,
                element_index: Some(element_index),
            });
        }

        Self {
            ref_numbers,
            definitions,
            anchor_numbers: referenced_numbers,
        }
    }

    /// Get the footnote number of the definition with this anchor.
    pub(crate) fn anchor_number(&self, anchor: &str) -> Option<u32> {
        self.anchor_numbers.get(anchor).copied()
    }

    /// Get the footnote number for a FootnoteRef element at the given index.
    pub(crate) fn ref_number(&self, elem_index: u32) -> Option<u32> {
        self.ref_numbers.get(&elem_index).copied()
    }

    /// Get ordered footnote definitions.
    pub(crate) fn definitions(&self) -> &[FootnoteEntry] {
        &self.definitions
    }
}

/// Render a table (from `Table.cells`) as a GFM pipe table.
///
/// This is the crate's single table-to-markdown renderer: every extractor and
/// every output renderer routes through it, so the same table serialises
/// identically whether it came from a PDF, a DOCX, an HTML page or OCR
/// (xberg-io/xberg#220).
///
/// The grid is normalised to the width of its *widest* row, so a row carrying
/// more cells than the header keeps every one of them instead of having the
/// overflow silently dropped (xberg-io/xberg#221); short rows are padded so the
/// pipe columns stay aligned with the header.
///
/// Cell content is escaped so no cell can break out of the row it lives in:
/// `|` becomes `\|` and any line break becomes `<br>` (xberg-io/xberg#163).
pub(crate) fn render_table_markdown(cells: &[Vec<String>]) -> String {
    let mut out = String::new();
    render_table_markdown_into(&mut out, cells);
    out
}

/// Render a GFM pipe table into an existing buffer.
///
/// Identical contract to [`render_table_markdown`]; callers that can pre-size
/// the buffer from a capacity estimate use this to skip the intermediate
/// allocation.
pub(crate) fn render_table_markdown_into(out: &mut String, cells: &[Vec<String>]) {
    render_table_markdown_rows(out, cells, true);
}

/// Byte length of what [`render_table_markdown`] returns, counted without building it: for a caller
/// that only charges the size against a budget.
#[cfg(any(feature = "sqlite", test))]
pub(crate) fn table_markdown_len(cells: &[Vec<String>]) -> usize {
    let num_cols = cells.iter().map(|row| row.len()).max().unwrap_or(0);
    if num_cols == 0 {
        return 0;
    }
    // `|` and `\n` frame each row; every column adds ` ` + cell + ` |`. The separator row is `|` + ` --- |` per column.
    let framing = 2 + 3 * num_cols;
    let separator = 2 + 6 * num_cols;
    let rows: usize = cells
        .iter()
        .map(|row| framing + row.iter().map(|cell| escaped_cell_len(cell)).sum::<usize>())
        .sum();
    rows + separator
}

/// Byte length of `content` after [`push_escaped_cell`].
#[cfg(any(feature = "sqlite", test))]
fn escaped_cell_len(content: &str) -> usize {
    let bytes = content.as_bytes();
    if memchr::memchr3(b'|', b'\n', b'\r', bytes).is_none() {
        return bytes.len();
    }
    let mut len = 0;
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'|' => len += 2,
            b'\r' => {
                if bytes.get(index + 1) == Some(&b'\n') {
                    index += 1;
                }
                len += CELL_LINE_BREAK.len();
            }
            b'\n' => len += CELL_LINE_BREAK.len(),
            _ => len += 1,
        }
        index += 1;
    }
    len
}

pub(crate) fn render_cells_markdown(cells: &[Vec<String>], has_header: bool) -> String {
    let mut out = String::new();
    render_table_markdown_rows(&mut out, cells, has_header);
    out
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
pub(crate) fn render_headerless_table_markdown(cells: &[Vec<String>]) -> String {
    let mut out = String::new();
    render_table_markdown_rows(&mut out, cells, false);
    out
}

fn render_table_markdown_rows(out: &mut String, cells: &[Vec<String>], has_header: bool) {
    let num_cols = cells.iter().map(|row| row.len()).max().unwrap_or(0);
    if num_cols == 0 {
        return;
    }
    let (header, body) = if has_header {
        (cells[0].as_slice(), &cells[1..])
    } else {
        (&[][..], cells)
    };
    push_table_row(out, header, num_cols);
    out.push('|');
    for _ in 0..num_cols {
        out.push_str(" --- |");
    }
    out.push('\n');
    for row in body {
        push_table_row(out, row, num_cols);
    }
}

/// Push one pipe-delimited row, padded out to `num_cols` columns.
fn push_table_row(out: &mut String, row: &[String], num_cols: usize) {
    out.push('|');
    for col in 0..num_cols {
        out.push(' ');
        let content = row.get(col).map(String::as_str).unwrap_or("");
        push_escaped_cell(out, content);
        out.push_str(" |");
    }
    out.push('\n');
}

/// Stand-in for a line break inside a table cell. A raw newline ends the table
/// row, splitting one cell's content across two rows (xberg-io/xberg#163).
pub(crate) const CELL_LINE_BREAK: &str = "<br>";

/// Push `content` into `out`, escaping every character that would let a cell
/// break out of its row. Avoids allocation when there is nothing to escape (the
/// common case for table cell content).
pub(crate) fn push_escaped_cell(out: &mut String, content: &str) {
    if memchr::memchr3(b'|', b'\n', b'\r', content.as_bytes()).is_none() {
        out.push_str(content);
        return;
    }
    let mut chars = content.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '|' => out.push_str("\\|"),
            '\r' => {
                // Consume the LF of a CRLF pair so it yields one break, not two.
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str(CELL_LINE_BREAK);
            }
            '\n' => out.push_str(CELL_LINE_BREAK),
            _ => out.push(ch),
        }
    }
}

/// Render a table as plain space-separated text.
pub(crate) fn render_table_plain(cells: &[Vec<String>]) -> String {
    if cells.is_empty() {
        return String::new();
    }

    let mut out = String::new();
    for row in cells {
        out.push_str(&row.join(" "));
        out.push('\n');
    }
    out
}

/// Render a table as djot pipe table (same syntax as GFM), except that Djot has no line break
/// inside a pipe-table cell and `<br>` would print literally: a cell's line break becomes a space.
pub(crate) fn render_table_djot(cells: &[Vec<String>]) -> String {
    let flat = |cell: &String| cell.replace("\r\n", " ").replace(['\r', '\n'], " ");
    render_table_markdown(
        &cells
            .iter()
            .map(|row| row.iter().map(flat).collect())
            .collect::<Vec<_>>(),
    )
}

const OPENING_MARKS: &[char] = &['(', '[', '"', '\'', '“', '‘', '„', '«', '¿', '¡'];
const CLOSING_MARKS: &[char] = &[')', ']', '"', '\'', '“', '”', '’', '»'];
const SENTENCE_ENDS: &[char] = &['.', '!', '?', '…'];
const CLAUSE_MARKS: &[char] = &[',', ';', ':'];

/// Whether an XML/SVG attribute value reads as prose rather than markup, geometry, an identifier or a
/// style value: at least two words, no code characters, and no more numeric tokens than words. The
/// rule is format-agnostic: it inspects only the value, never the element or attribute name, so it
/// can be shared by every structured text renderer.
///
/// Punctuation and hyphens also occur in font lists, style declarations and class lists, so a value
/// that has them must end like a sentence, or start with a capital or uncased letter and hold two
/// words separated by nothing but space, the second of two or more letters and not capitalized.
pub(crate) fn is_readable_xml_attribute_value(value: &str) -> bool {
    let mut words = 0usize;
    let mut numbers = 0usize;
    let mut plain = true;
    let mut has_phrase = false;
    let mut follows_word = false;
    for token in value.split_whitespace() {
        let unopened = token.trim_start_matches(OPENING_MARKS);
        let core = unopened.trim_end_matches(|c| {
            SENTENCE_ENDS.contains(&c) || CLAUSE_MARKS.contains(&c) || CLOSING_MARKS.contains(&c)
        });
        let is_word = is_prose_word(core);
        if is_word {
            words += 1;
            // One letter does not make a phrase: path data closes and moves with `z m`.
            has_phrase |= follows_word
                && unopened == token
                && core.chars().nth(1).is_some()
                && !core.starts_with(char::is_uppercase);
        } else if is_prose_number(core) {
            numbers += 1;
        } else if !matches!(token, "-" | "–" | "—" | "&") {
            return false;
        }
        plain &= token.chars().all(char::is_alphabetic) || token.chars().all(char::is_numeric);
        follows_word = is_word && core.len() == unopened.len();
    }
    if words < 2 || numbers > words {
        return false;
    }
    plain
        || value
            .trim_end()
            .trim_end_matches(CLOSING_MARKS)
            .ends_with(SENTENCE_ENDS)
        || (has_phrase
            && value
                .chars()
                .find(|c| c.is_alphabetic())
                .is_some_and(|c| !c.is_lowercase()))
}

/// A word, a word with apostrophes, a dotted abbreviation such as `e.g`, or a hyphenated compound
/// whose parts are not camel-cased identifiers.
fn is_prose_word(token: &str) -> bool {
    let is_letters = |part: &str| !part.is_empty() && part.chars().all(char::is_alphabetic);
    if token.contains('.') {
        return token
            .split('.')
            .all(|part| is_letters(part) && part.chars().count() == 1);
    }
    if !token.contains('-') {
        return token.split(['\'', '’']).all(is_letters);
    }
    let is_number = |part: &str| !part.is_empty() && part.chars().all(char::is_numeric);
    let is_compound_part = |part: &str| {
        is_letters(part) && (part.chars().skip(1).all(|c| !c.is_uppercase()) || part.chars().all(|c| !c.is_lowercase()))
    };
    token.split('-').all(|part| is_number(part) || is_compound_part(part)) && token.chars().any(char::is_alphabetic)
}

/// A number, with separators between its digits and an optional percent sign.
fn is_prose_number(token: &str) -> bool {
    token
        .strip_suffix('%')
        .unwrap_or(token)
        .split(['.', ',', ':'])
        .all(|part| !part.is_empty() && part.chars().all(char::is_numeric))
}

/// The attribute values a structured renderer writes for an element, in attribute-key order with
/// duplicate values removed: the readable prose values, and the `name` of a KML data field. Shared by
/// Markdown, HTML, Djot, JSON and DocTags so they keep the same selection.
pub(crate) fn readable_xml_attribute_values(attributes: Option<&ahash::AHashMap<String, String>>) -> Vec<String> {
    let Some(attributes) = attributes else {
        return Vec::new();
    };
    let mut entries: Vec<(&str, &str)> = attributes
        .iter()
        .filter(|(key, value)| {
            let key = key.as_str();
            !key.starts_with("xmlns")
                && !is_internal_only_attribute(key)
                && !matches!(
                    key,
                    STYLE_NAME_ATTRIBUTE | LIST_ITEM_SOURCE_LABEL_ATTRIBUTE | SOURCE_HEADING_LEVEL_ATTRIBUTE
                )
                && !value.trim().is_empty()
        })
        .map(|(key, value)| (key.as_str(), value.trim()))
        .collect();
    entries.sort_by_key(|(key, _)| *key);
    let names_a_field = attributes.contains_key(KML_FIELD_NAME_ATTRIBUTE);
    let mut values = Vec::new();
    for (key, value) in entries {
        if (names_a_field && key == "name") || is_readable_xml_attribute_value(value) {
            let normalized = value.split_whitespace().collect::<Vec<_>>().join(" ");
            if !values.contains(&normalized) {
                values.push(normalized);
            }
        }
    }
    values
}

/// What a structured renderer writes after a heading's text, with its leading space: the readable
/// attribute values of XML and SVG, and every public attribute of an OPML outline, whose feed
/// addresses and type are its content.
pub(crate) fn heading_attribute_text(
    source_format: &str,
    attributes: Option<&ahash::AHashMap<String, String>>,
) -> String {
    match source_format {
        "xml" => readable_xml_attribute_values(attributes)
            .iter()
            .flat_map(|value| [" ", value.as_str()])
            .collect(),
        "opml" => super::plain::heading_attribute_suffix(attributes),
        _ => String::new(),
    }
}

/// The text a structured renderer writes for a heading, including its attribute text.
pub(crate) fn heading_text_with_attributes<'a>(source_format: &str, elem: &'a InternalElement) -> Cow<'a, str> {
    let text = elem.text_with_source_label();
    let attributes = heading_attribute_text(source_format, elem.attributes.as_ref());
    if attributes.is_empty() {
        return text;
    }
    Cow::Owned(text.into_owned() + &attributes)
}

/// Normalize inline text for consistent output across renderers.
///
/// - Collapses multiple consecutive whitespace (spaces, tabs) into a single space
/// - Replaces newlines with spaces (mid-paragraph line breaks from PDF extraction)
/// - Strips control characters (< 0x20) except tab
pub(crate) fn normalize_inline_text(text: &str) -> Cow<'_, str> {
    let needs_normalization = text.as_bytes().windows(2).any(|w| w[0] == b' ' && w[1] == b' ')
        || text.bytes().any(|b| b < 0x20 && b != b'\t');
    if !needs_normalization {
        return Cow::Borrowed(text);
    }

    let mut result = String::with_capacity(text.len());
    let mut prev_space = false;
    for ch in text.chars() {
        if ch == '\n' || ch == ' ' {
            if !prev_space {
                result.push(' ');
            }
            prev_space = true;
        } else if ch < '\u{20}' && ch != '\t' {
        } else {
            prev_space = false;
            result.push(ch);
        }
    }
    Cow::Owned(result)
}

/// Ensure the output has a trailing newline (but not doubled).
pub(crate) fn ensure_trailing_newline(out: &mut String) {
    if !out.ends_with('\n') {
        out.push('\n');
    }
}

/// Trim trailing whitespace, then ensure exactly one trailing newline.
pub(crate) fn finalize_output(mut out: String) -> String {
    let trimmed_len = out.trim_end().len();
    if trimmed_len == 0 {
        return String::new();
    }
    out.truncate(trimmed_len);
    out.push('\n');
    out
}

/// Prefix every line of `text` with the blockquote prefix (`> ` repeated N times).
pub(crate) fn apply_blockquote_prefix(text: &str, depth: usize) -> Cow<'_, str> {
    if depth == 0 {
        return Cow::Borrowed(text);
    }
    let prefix = "> ".repeat(depth);
    let mut out = String::with_capacity(text.len() + prefix.len() * text.lines().count());
    for line in text.lines() {
        out.push_str(&prefix);
        out.push_str(line);
        out.push('\n');
    }
    Cow::Owned(out)
}

/// Push a block of text, optionally applying blockquote prefixes.
pub(crate) fn push_with_bq(out: &mut String, text: &str, bq_depth: usize) {
    if bq_depth > 0 {
        out.push_str(&apply_blockquote_prefix(text, bq_depth));
    } else {
        out.push_str(text);
    }
}

/// Handle container end elements (ListEnd/QuoteEnd/GroupEnd) by popping the
/// corresponding entry from the nesting state. Returns `true` if a container
/// was handled.
pub(crate) fn handle_container_end(kind: &ElementKind, state: &mut RenderState) -> bool {
    match kind {
        ElementKind::ListEnd => {
            state.pop_container(&NestingKind::List {
                ordered: false,
                item_count: 0,
            });
            true
        }
        ElementKind::QuoteEnd => {
            state.pop_container(&NestingKind::BlockQuote);
            true
        }
        ElementKind::GroupEnd => {
            state.pop_container(&NestingKind::Group);
            true
        }
        _ => false,
    }
}

/// Check if an element should be rendered in the body pass.
pub(crate) fn is_body_element(elem: &InternalElement) -> bool {
    elem.layer == ContentLayer::Body
        || (matches!(elem.layer, ContentLayer::Header | ContentLayer::Footer)
            && elem
                .attributes
                .as_ref()
                .and_then(|attributes| attributes.get(crate::types::internal::RETAINED_FURNITURE_RENDER_ATTRIBUTE))
                .is_some_and(|value| value == "true"))
}

/// The OCR text of the picture that the image element `elem` shows, where there is text to add.
///
/// `None` for a picture with no OCR text, and for a picture whose text whole-page OCR
/// replaced. Plain output and the plain content of a page both read it here, so the two
/// cannot disagree about a picture. ~keep
pub(crate) fn image_ocr_text<'a>(
    doc: &'a InternalDocument,
    elem: &InternalElement,
    image_index: u32,
) -> Option<&'a str> {
    if !elem.should_render_image_ocr() {
        return None;
    }
    doc.images
        .get(image_index as usize)?
        .ocr_result
        .as_ref()
        .map(|result| result.content.as_str())
        .filter(|content| !content.is_empty())
}

/// Check if an element is a container end marker.
pub(crate) fn is_container_end(elem: &InternalElement) -> bool {
    elem.kind.is_container_end()
}

/// Get the language attribute from an element's attributes map.
pub(crate) fn get_language(elem: &InternalElement) -> Option<&str> {
    elem.attributes
        .as_ref()
        .and_then(|attrs| attrs.get("language").map(|s| s.as_str()))
}

/// Get the admonition kind from attributes.
pub(crate) fn get_admonition_kind(elem: &InternalElement) -> &str {
    elem.attributes
        .as_ref()
        .and_then(|attrs| attrs.get("kind").map(|s| s.as_str()))
        .unwrap_or("note")
}

/// Get the admonition title from attributes.
pub(crate) fn get_admonition_title(elem: &InternalElement) -> Option<&str> {
    elem.attributes
        .as_ref()
        .and_then(|attrs| attrs.get("title").map(|s| s.as_str()))
}

/// Whether `elem` is an admonition whose body is the block elements that follow it.
pub(crate) fn holds_admonition_blocks(elem: &InternalElement) -> bool {
    elem.kind == ElementKind::Admonition
        && elem
            .attributes
            .as_ref()
            .is_some_and(|attributes| attributes.contains_key(ADMONITION_BLOCKS_ATTRIBUTE))
}

/// For each element, the number of admonition bodies that end after it. A renderer that writes a
/// container closes that many once it has written the element.
pub(crate) fn admonition_body_ends(elements: &[InternalElement]) -> Vec<usize> {
    let mut ends = vec![0; elements.len()];
    let mut open = 0;
    let mut last = 0;
    for (index, elem) in elements.iter().enumerate().filter(|(_, elem)| is_body_element(elem)) {
        let depth = elem.admonition_depth();
        if open > depth {
            ends[last] += open - depth;
            open = depth;
        }
        if holds_admonition_blocks(elem) {
            open += 1;
        }
        last = index;
    }
    if let Some(end) = ends.get_mut(last) {
        *end += open;
    }
    ends
}

/// Get metadata entries from the text (stored as `key: value` lines).
pub(crate) fn parse_metadata_entries(text: &str) -> Vec<(&str, &str)> {
    text.lines()
        .filter_map(|line| {
            let idx = line.find(':')?;
            let key = line[..idx].trim();
            let value = line[idx + 1..].trim();
            if key.is_empty() { None } else { Some((key, value)) }
        })
        .collect()
}

/// Human-readable label for a [`PdfAnnotationType`], shared by every
/// renderer's annotation appendix (issue #63).
pub(crate) fn annotation_type_label(kind: crate::types::annotations::PdfAnnotationType) -> &'static str {
    use crate::types::annotations::PdfAnnotationType;
    match kind {
        PdfAnnotationType::Text => "Text",
        PdfAnnotationType::Highlight => "Highlight",
        PdfAnnotationType::Link => "Link",
        PdfAnnotationType::Stamp => "Stamp",
        PdfAnnotationType::Underline => "Underline",
        PdfAnnotationType::StrikeOut => "StrikeOut",
        PdfAnnotationType::Squiggly => "Squiggly",
        PdfAnnotationType::Ink => "Ink",
        PdfAnnotationType::Square => "Square",
        PdfAnnotationType::Circle => "Circle",
        PdfAnnotationType::Polygon => "Polygon",
        PdfAnnotationType::PolyLine => "PolyLine",
        PdfAnnotationType::Line => "Line",
        PdfAnnotationType::Caret => "Caret",
        PdfAnnotationType::FileAttachment => "FileAttachment",
        PdfAnnotationType::Sound => "Sound",
        PdfAnnotationType::Movie => "Movie",
        PdfAnnotationType::Other => "Other",
    }
}

/// The best available text for a rendered annotation: the QuadPoints-derived
/// marked-up text (Highlight/Underline/StrikeOut/Squiggly) takes priority
/// over the free-form comment/URL in `content`, since the marked text is what
/// the annotation is actually about.
pub(crate) fn annotation_display_text(annotation: &crate::types::annotations::PdfAnnotation) -> Option<&str> {
    annotation
        .marked_text
        .as_deref()
        .or(annotation.content.as_deref())
        .filter(|s| !s.is_empty())
}

/// Escape a string for safe inclusion in HTML text content (not attributes).
///
/// Only the three characters that matter for text nodes are escaped, matching
/// the minimal escaping `comrak`'s own HTML formatter performs for body text.
pub(crate) fn escape_html_text(input: &str) -> Cow<'_, str> {
    if !input.contains(['&', '<', '>']) {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len() + 16);
    push_html_text(&mut out, input);
    Cow::Owned(out)
}

pub(crate) fn push_html_text(out: &mut String, input: &str) {
    for c in input.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
}

// ~keep Read only by the DOCX and PDF writers, which need `office` and `pdf`; a
// hand-kept union-of-consumers `cfg` is what drifted and failed the 1.3.0 publish (GH#1951).
/// The target of a link a reader can open outside the document, in the URL parser's
/// percent-encoded form. Fragment and relative links have no such target, so a binary
/// format keeps their text and drops the link.
#[allow(dead_code)]
pub(crate) fn external_link_target(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    matches!(parsed.scheme(), "http" | "https" | "mailto" | "ftp").then(|| parsed.into())
}

mod link_url;
pub(crate) use link_url::{safe_image_url, safe_link_url};

#[cfg(test)]
mod tests;

/// The non-empty trimmed lines of a paragraph marked as leader rows, each of which a renderer
/// that folds paragraph line breaks into spaces (Markdown, HTML, Djot) emits as its own
/// paragraph. `None` when the paragraph is unmarked or carries annotations.
pub(crate) fn marked_row_lines<'a>(
    text: &'a str,
    annotations: &[crate::types::document_structure::TextAnnotation],
    attributes: Option<&ahash::AHashMap<String, String>>,
) -> Option<impl Iterator<Item = &'a str>> {
    if !annotations.is_empty() || !attributes?.contains_key(crate::types::internal::MARKDOWN_ROW_LINES_ATTRIBUTE) {
        return None;
    }
    Some(text.lines().map(str::trim).filter(|line| !line.is_empty()))
}

const MAX_DECIMAL_ORDINAL_DIGITS: usize = 9;

/// A source list label CommonMark and Djot can express with their own ordered
/// decimal marker: a `N.` run of digits that no renumbering could corrupt. Any
/// other label (lettered, roman, `(1)`, zero-padded) keeps its literal text on a
/// bullet, because the renderers' ordered marker is an auto-incrementing
/// decimal that cannot be made to show it.
pub(crate) fn decimal_ordinal(label: &str) -> Option<usize> {
    let digits = label.strip_suffix('.')?;
    if digits.is_empty()
        || digits.len() > MAX_DECIMAL_ORDINAL_DIGITS
        || !digits.bytes().all(|byte| byte.is_ascii_digit())
        || digits.len() > 1 && digits.starts_with('0')
    {
        return None;
    }
    digits.parse().ok()
}

#[cfg(test)]
mod retained_furniture_tests {
    use super::*;

    const RENDER_MARKER: &str = "xberg:internal:render-retained-furniture";

    fn marked_element(text: &str, layer: ContentLayer) -> InternalElement {
        let mut element = InternalElement::text(ElementKind::Paragraph, text, 0);
        element.layer = layer;
        element.attributes = Some(ahash::AHashMap::from([(RENDER_MARKER.to_owned(), "true".to_owned())]));
        element
    }

    #[test]
    fn should_only_render_explicitly_retained_header_and_footer_layers_gh2304() {
        for layer in [ContentLayer::Header, ContentLayer::Footer, ContentLayer::Footnote] {
            let mut plain = InternalElement::text(ElementKind::Paragraph, "Region", 0);
            plain.layer = layer;
            assert!(!is_body_element(&plain), "unmarked non-body regions stay excluded");
            let mut marked = marked_element("Region", layer);
            assert_eq!(is_body_element(&marked), layer != ContentLayer::Footnote);
            marked
                .attributes
                .as_mut()
                .unwrap()
                .insert(RENDER_MARKER.to_owned(), "false".to_owned());
            assert!(!is_body_element(&marked), "only an explicit true marker opts in");
        }
        assert!(is_body_element(&InternalElement::text(
            ElementKind::Paragraph,
            "Body",
            0
        )));
    }

    #[test]
    fn should_render_retained_furniture_without_leaking_private_markers_gh2304() {
        let header = marked_element("Retained header", ContentLayer::Header);
        let footer = marked_element("Retained footer", ContentLayer::Footer);
        assert!(header.public_attributes().is_none());
        assert!(footer.public_attributes().is_none());
        let document = InternalDocument {
            elements: vec![
                header,
                InternalElement::text(ElementKind::Paragraph, "Body", 0),
                footer,
                marked_element("Hidden footnote", ContentLayer::Footnote),
            ],
            ..Default::default()
        };
        let expected = "Retained header\n\nBody\n\nRetained footer";
        assert_eq!(crate::rendering::render_plain(&document), expected);
        assert_eq!(crate::rendering::render_markdown(&document).trim(), expected);
        #[cfg(feature = "html")]
        {
            use crate::plugins::InternalRenderer;
            let html = crate::rendering::html_styled::StyledHtmlRenderer::new(Default::default())
                .unwrap()
                .render(&document)
                .unwrap();
            for included in ["Retained header", "Body", "Retained footer"] {
                assert!(html.contains(included));
            }
            assert!(!html.contains("Hidden footnote"));
            assert!(!html.contains(RENDER_MARKER));
        }
    }
}
