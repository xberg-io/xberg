//! Resolving the markers [`super::lift_inline_html`] and the HTML table parse leave in a parsed page:
//! line breaks, script annotations and the table Markdown that carries them.

use super::*;

/// The byte offsets of the script markers in `text` that pair up. A close that matches an open
/// marker below the innermost one crosses it, and every marker of that group stays unpaired, as
/// [`lift_inline_html`] keeps it.
fn paired_markers(text: &str) -> std::collections::HashSet<usize> {
    let mut open: Vec<(Script, usize)> = Vec::new();
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for (at, ch) in text.char_indices() {
        let script = match ch {
            SUP_OPEN | SUB_OPEN => {
                open.push((if ch == SUP_OPEN { Script::Super } else { Script::Sub }, at));
                continue;
            }
            SUP_CLOSE => Script::Super,
            SUB_CLOSE => Script::Sub,
            _ => continue,
        };
        match open.last().copied() {
            Some((open_script, from)) if open_script == script => {
                open.pop();
                pairs.push((from, at));
            }
            _ => {
                if let Some(index) = open.iter().rposition(|(open_script, _)| *open_script == script) {
                    let from = open[index].1;
                    open.truncate(index);
                    pairs.retain(|(start, _)| *start < from);
                }
            }
        }
    }
    pairs.into_iter().flat_map(|(from, to)| [from, to]).collect()
}

/// Text with its markers resolved: line breaks as `\n`, balanced script markers as annotations, an
/// unbalanced one as the literal tag it stood for (the renderers escape it), trimmed, and the
/// element's own annotations moved to the new offsets.
fn resolve_text(text: &str, annotations: &[TextAnnotation]) -> (String, Vec<TextAnnotation>) {
    // Pair the script markers first, so an unpaired one can be written back as its tag. ~keep
    let paired = paired_markers(text);
    let mut resolved = String::with_capacity(text.len());
    // `offsets[i]` is where byte `i` of `text` lands. ~keep
    let mut offsets = Vec::with_capacity(text.len() + 1);
    let mut starts: Vec<(Script, u32)> = Vec::new();
    let mut scripts = Vec::new();
    for (at, ch) in text.char_indices() {
        offsets.extend(std::iter::repeat_n(resolved.len() as u32, ch.len_utf8()));
        let position = resolved.len() as u32;
        let tag = match ch {
            SUP_OPEN => "<sup>",
            SUP_CLOSE => "</sup>",
            SUB_OPEN => "<sub>",
            SUB_CLOSE => "</sub>",
            LINE_BREAK => {
                resolved.push('\n');
                continue;
            }
            _ => {
                resolved.push(ch);
                continue;
            }
        };
        if !paired.contains(&at) {
            resolved.push_str(tag);
            continue;
        }
        match ch {
            SUP_OPEN => starts.push((Script::Super, position)),
            SUB_OPEN => starts.push((Script::Sub, position)),
            _ => {
                let script = if ch == SUP_CLOSE { Script::Super } else { Script::Sub };
                if let Some(index) = starts.iter().rposition(|(open_script, _)| *open_script == script) {
                    let (_, start) = starts.remove(index);
                    let kind = match script {
                        Script::Super => AnnotationKind::Superscript,
                        Script::Sub => AnnotationKind::Subscript,
                    };
                    scripts.push(TextAnnotation {
                        start,
                        end: position,
                        kind,
                    });
                }
            }
        }
    }
    offsets.push(resolved.len() as u32);
    let moved = annotations.iter().map(|annotation| TextAnnotation {
        start: offsets[(annotation.start as usize).min(text.len())],
        end: offsets[(annotation.end as usize).min(text.len())],
        kind: annotation.kind.clone(),
    });
    let all: Vec<TextAnnotation> = moved.chain(scripts.into_iter().filter(|a| a.start < a.end)).collect();
    let trimmed = resolved.trim();
    let all = crate::extractors::annotation_utils::adjust_annotations_for_trim(all, &resolved, trimmed);
    (trimmed.to_string(), all)
}

/// The cells with their script annotations written as `<sup>`/`<sub>`, for the table's own Markdown;
/// the cells themselves stay plain text, as DOC and native PDF tables keep them.
fn cells_with_script_tags(cells: &[Vec<String>], records: &[CellScriptAnnotation]) -> Vec<Vec<String>> {
    let mut by_cell: HashMap<(usize, usize), Vec<&TextAnnotation>> = HashMap::new();
    for record in records {
        by_cell
            .entry((record.row, record.col))
            .or_default()
            .push(&record.annotation);
    }
    let mut tagged = cells.to_vec();
    for ((row, col), annotations) in by_cell {
        let Some(cell) = tagged.get_mut(row).and_then(|cells| cells.get_mut(col)) else {
            continue;
        };
        *cell = cell_with_script_tags(cell, &annotations);
    }
    tagged
}

/// One cell's text with its script tags, every other `<`, `>` and `\` escaped so the cell's own
/// text cannot read as HTML (a source `\<` would otherwise unescape the `<`). Closing tags come
/// before opening ones at one offset; a wider span opens first and closes last (the later-starting
/// span closes first), and of two spans with equal bounds the one recorded last (the outer, as the
/// inner closes first) opens first. ~keep
fn cell_with_script_tags(cell: &str, annotations: &[&TextAnnotation]) -> String {
    let mut tags: Vec<(u32, bool, u32, usize, &str)> = Vec::new();
    for (index, annotation) in annotations.iter().enumerate() {
        let (open, close) = match annotation.kind {
            AnnotationKind::Superscript => ("<sup>", "</sup>"),
            AnnotationKind::Subscript => ("<sub>", "</sub>"),
            _ => continue,
        };
        tags.push((
            annotation.start,
            true,
            u32::MAX - annotation.end,
            usize::MAX - index,
            open,
        ));
        tags.push((annotation.end, false, u32::MAX - annotation.start, index, close));
    }
    tags.sort_by_key(|&(at, opening, order, tiebreak, _)| (at, opening, order, tiebreak));
    let escape = |out: &mut String, text: &str| {
        for ch in text.chars() {
            if matches!(ch, '<' | '>' | '\\') {
                out.push('\\');
            }
            out.push(ch);
        }
    };
    let mut out = String::with_capacity(cell.len() + tags.len() * "</sup>".len());
    let mut last = 0;
    for (at, _, _, _, tag) in tags {
        let at = (at as usize).clamp(last, cell.len());
        escape(&mut out, &cell[last..at]);
        out.push_str(tag);
        last = at;
    }
    escape(&mut out, &cell[last..]);
    out
}

/// Resolve the markers in the cells of the source grid the HTML table parse retained (header roles and
/// merged cells), so the grid still matches the table's resolved cells and the renderers keep it.
fn resolve_retained_grid(attributes: &mut ahash::AHashMap<String, String>) {
    let key = crate::types::internal::NATIVE_TABLE_GRID_ATTRIBUTE;
    let Some(mut grid) = crate::types::document_structure::decode_retained_grid(Some(attributes)) else {
        return;
    };
    for cell in grid.cells.iter_mut().filter(|cell| cell.content.contains(MARKERS)) {
        cell.content = resolve_text(&cell.content, &[]).0;
    }
    if let Ok(encoded) = serde_json::to_string(&grid) {
        attributes.insert(key.into(), encoded);
    }
}

/// Resolve the markers [`lift_inline_html`] and the HTML table parse left in element texts and
/// table cells. An element or table that holds a line break is marked so the renderers keep it,
/// and a cell's scripts go to the private attribute the renderers read cell annotations from.
/// Returns whether any marker was found.
pub(super) fn resolve_markers(document: &mut InternalDocument) -> bool {
    let mut found = false;
    for element in &mut document.elements {
        if !element.text.contains(MARKERS) {
            continue;
        }
        found = true;
        let (mut text, annotations) = resolve_text(&element.text, &element.annotations);
        if text.contains('\n') {
            if matches!(element.kind, ElementKind::Paragraph | ElementKind::ListItem { .. }) {
                element
                    .attributes
                    .get_or_insert_with(Default::default)
                    .insert(HARD_LINE_BREAKS_ATTRIBUTE.into(), String::new());
            } else {
                text = text.replace('\n', " ");
            }
        }
        element.text = text;
        element.annotations = annotations;
    }
    for (table_index, table) in document.tables.iter_mut().enumerate() {
        if !table.cells.iter().flatten().any(|cell| cell.contains(MARKERS)) {
            continue;
        }
        found = true;
        let mut records = Vec::new();
        for (row, cells) in table.cells.iter_mut().enumerate() {
            for (col, cell) in cells.iter_mut().enumerate().filter(|(_, cell)| cell.contains(MARKERS)) {
                let (text, annotations) = resolve_text(cell, &[]);
                *cell = text;
                records.extend(
                    annotations
                        .into_iter()
                        .map(|annotation| CellScriptAnnotation { row, col, annotation }),
                );
            }
        }
        table.markdown =
            crate::rendering::common::render_table_markdown(&cells_with_script_tags(&table.cells, &records));
        let line_breaks = table.cells.iter().flatten().any(|cell| cell.contains('\n'));
        let Some(element) = document.elements.iter_mut().find(|element| {
            element.kind
                == ElementKind::Table {
                    table_index: table_index as u32,
                }
        }) else {
            continue;
        };
        let attributes = element.attributes.get_or_insert_with(Default::default);
        resolve_retained_grid(attributes);
        if line_breaks {
            attributes.insert(HARD_LINE_BREAKS_ATTRIBUTE.into(), String::new());
        }
        if !records.is_empty()
            && let Ok(encoded) = serde_json::to_string(&records)
        {
            attributes.insert(TABLE_CELL_SCRIPTS_ATTRIBUTE.into(), encoded);
        }
    }
    found
}
