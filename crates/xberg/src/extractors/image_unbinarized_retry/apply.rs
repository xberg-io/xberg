use super::{
    AddedWord, BoxBounds, LineChange, MergeMode, Neighbor, NewLine, ReplacedWord, TableCellLocation, TextLine,
    line_center_inside, table_bounds,
};
use crate::hocr_attributes::{HOCR_LINE_FONT_SIZES_ATTRIBUTE, HOCR_LINE_X_HEIGHTS_ATTRIBUTE};
use crate::types::extraction::BoundingBox;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement, OcrWordBox};
use crate::types::{ExtractedDocument, OcrBoundingGeometry, OcrConfidence, OcrElement, OcrElementLevel, Table};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

pub(super) fn apply_changes(
    primary: &mut ExtractedDocument,
    primary_lines: &[TextLine],
    changes: &[LineChange],
    new_lines: &[NewLine],
    mode: MergeMode,
) {
    apply_element_changes(primary, primary_lines, changes, new_lines, mode);
    apply_internal_changes(primary, primary_lines, changes, new_lines);
    apply_table_changes(primary, changes);
    let raster = super::raster_size(primary, None);
    let raster = raster.map(|frame| (frame.width, frame.height));
    for doc in [&mut primary.ocr_internal_document, &mut primary.internal_document]
        .into_iter()
        .flatten()
    {
        update_word_lines(&mut doc.ocr_word_lines, raster, primary_lines, changes, new_lines);
    }
    let texts = changes.iter().map(|change| &change.new_text);
    let texts: Vec<String> = texts.chain(new_lines.iter().map(|line| &line.text)).cloned().collect();
    let documents = [&mut primary.ocr_internal_document, &mut primary.internal_document];
    for table in documents.into_iter().flatten().flat_map(|doc| &mut doc.tables) {
        keep_beside(table, &texts);
    }
    for table in &mut primary.tables {
        keep_beside(Arc::make_mut(table), &texts);
    }
}

/// Note at `table` that the page prints `lines` beside it. The read that found the table does not have
/// them, so the table is no proof that it prints them. ~keep
fn keep_beside(table: &mut Table, lines: &[String]) {
    if let Some(read) = table.ocr_read.0.as_mut() {
        Arc::make_mut(read).outside.extend_from_slice(lines);
    }
}

fn location_matches_table(location: &TableCellLocation, table: &crate::types::Table) -> bool {
    location.table_id == table.table_id
        && location.page_number == table.page_number
        && location.table_bounds == table_bounds(table)
}

fn find_table_markdown(content: &str, from: usize, markdown: &str) -> Option<(usize, usize)> {
    let block = markdown.trim_end_matches('\n');
    if block.is_empty() {
        return None;
    }
    let mut search = from;
    while let Some(offset) = content.get(search..)?.find(block) {
        let start = search + offset;
        let end = start + block.len();
        let at_line_start = start == 0 || content.as_bytes().get(start - 1) == Some(&b'\n');
        let at_line_end = end == content.len() || content.as_bytes().get(end) == Some(&b'\n');
        if at_line_start && at_line_end {
            return Some((start, end));
        }
        search = start + content[start..].chars().next()?.len_utf8();
    }
    None
}

fn table_markdown_spans(tables: &[std::sync::Arc<crate::types::Table>], content: &str) -> Vec<Option<(usize, usize)>> {
    let mut cursor = 0;
    tables
        .iter()
        .map(|table| {
            let markdown = crate::table_to_markdown(table);
            let span = find_table_markdown(content, cursor, &markdown);
            if let Some((_, end)) = span {
                cursor = end;
            }
            span
        })
        .collect()
}

fn apply_table_cell_change(table: &mut crate::types::Table, location: &TableCellLocation, change: &LineChange) -> bool {
    let old_text = change.old_text.trim();
    let Some(cell) = table
        .cells
        .get_mut(location.row)
        .and_then(|row| row.get_mut(location.col))
    else {
        return false;
    };
    if cell.trim() != old_text || *cell == change.new_text {
        return false;
    }
    *cell = change.new_text.clone();
    if location.row == 0
        && let Some(column) = table.columns.as_mut().and_then(|columns| columns.get_mut(location.col))
        && column.trim() == old_text
    {
        *column = change.new_text.clone();
    }
    true
}

fn replace_content_spans(content: &mut String, updates: &[(usize, usize, String)]) {
    if updates.is_empty() {
        return;
    }
    let mut ordered: Vec<&(usize, usize, String)> = updates.iter().collect();
    ordered.sort_by_key(|(start, _, _)| *start);
    let original = std::mem::take(content);
    let mut rebuilt = String::with_capacity(original.len());
    let mut cursor = 0;
    for (start, end, replacement) in ordered {
        let (start, end) = (*start, *end);
        if start < cursor
            || end > original.len()
            || !original.is_char_boundary(start)
            || !original.is_char_boundary(end)
        {
            continue;
        }
        rebuilt.push_str(&original[cursor..start]);
        rebuilt.push_str(replacement);
        cursor = end;
    }
    rebuilt.push_str(&original[cursor..]);
    *content = rebuilt;
}

fn apply_table_changes(primary: &mut ExtractedDocument, changes: &[LineChange]) {
    if changes.is_empty() || primary.tables.is_empty() {
        return;
    }
    let table_changes: Vec<&LineChange> = changes.iter().filter(|change| change.table_cell.is_some()).collect();
    if table_changes.is_empty() {
        return;
    }
    let markdown_spans = table_markdown_spans(&primary.tables, &primary.content);
    let mut updates = Vec::new();
    crate::types::tables::edit_tables(&mut primary.tables, |tables| {
        for (table_index, table) in tables.iter_mut().enumerate() {
            let old_markdown = crate::table_to_markdown(table);
            let before = table.cells.clone();
            let changed = table_changes.iter().fold(false, |changed, change| {
                let Some(location) = change.table_cell.as_ref() else {
                    return changed;
                };
                if location.table_index != table_index || !location_matches_table(location, table) {
                    return changed;
                }
                apply_table_cell_change(table, location, change) || changed
            });
            if !changed {
                continue;
            }
            table.drop_stale_cell_annotations(&before);
            let new_markdown = crate::table_to_markdown(table);
            if old_markdown != new_markdown
                && let Some((start, end)) = markdown_spans.get(table_index).copied().flatten()
            {
                updates.push((start, end, new_markdown.trim_end_matches('\n').to_owned()));
            }
        }
    });
    replace_content_spans(&mut primary.content, &updates);
}

/// Keep the word boxes of the read in step with the rows it now prints: a changed row takes the place of the
/// read row it came from, or joins the rows when that one is not found, and a new row joins them. A reader
/// takes a row out by its text, so every row that prints must have its boxes here. With no raster size the
/// boxes cannot be placed, and the read keeps none.
fn update_word_lines(
    word_lines: &mut Vec<Vec<OcrWordBox>>,
    raster: Option<(f64, f64)>,
    primary_lines: &[TextLine],
    changes: &[LineChange],
    new_lines: &[NewLine],
) {
    if word_lines.is_empty() {
        return;
    }
    let Some((width, height)) = raster else {
        word_lines.clear();
        return;
    };
    let placed = |text: &str, at: &BoxBounds| OcrWordBox {
        text: text.into(),
        bounds: [at.left / width, at.top / height, at.right / width, at.bottom / height].map(|side| side as f32),
    };
    let in_pixels = |word: &OcrWordBox| {
        let [left, top, right, bottom] = word.bounds.map(f64::from);
        BoxBounds {
            left: left * width,
            top: top * height,
            right: right * width,
            bottom: bottom * height,
        }
    };
    for change in changes {
        let read = &primary_lines[change.line_index].words;
        let row = change
            .words
            .iter()
            .map(|word| placed(&word.text, &word.bounds))
            .collect();
        let came_from = word_lines.iter_mut().find(|line| {
            line.len() == read.len()
                && line.iter().zip(read).all(|(kept, word)| {
                    *kept.text == *word.text && in_pixels(kept).intersection_area(&word.bounds) > 0.0
                })
        });
        match came_from {
            Some(line) => *line = row,
            None => word_lines.push(row),
        }
    }
    word_lines.extend(
        new_lines
            .iter()
            .map(|line| line.words.iter().map(|word| placed(&word.text, &word.bounds)).collect()),
    );
}

/// Queue each added word behind the first-read word it follows in the changed line, so that the elements
/// keep the order of the line's text.
fn queue_added_in_reading_order(
    change: &LineChange,
    primary_lines: &[TextLine],
    before: &mut HashMap<usize, Vec<OcrElement>>,
    after: &mut HashMap<usize, Vec<OcrElement>>,
) {
    let first_read = change.words.iter().find_map(|word| word.element_index);
    let line = primary_lines[change.line_index].line_element_index.unwrap_or(0);
    let mut previous = None;
    for word in &change.words {
        if word.element_index.is_some() {
            previous = word.element_index;
            continue;
        }
        let added = change.added_words.iter();
        let Some(added) = added
            .filter(|added| added.text == word.text)
            .find(|added| added.bounds == word.bounds)
        else {
            continue;
        };
        let queue = match (previous, first_read) {
            (Some(index), _) => after.entry(index),
            (None, Some(index)) => before.entry(index),
            (None, None) => after.entry(line),
        };
        queue.or_default().push(added.to_ocr_element());
    }
}

fn apply_element_changes(
    primary: &mut ExtractedDocument,
    primary_lines: &[TextLine],
    changes: &[LineChange],
    new_lines: &[NewLine],
    mode: MergeMode,
) {
    let mut line_updates: HashMap<usize, (String, BoxBounds)> = HashMap::new();
    let mut word_updates: HashMap<usize, &ReplacedWord> = HashMap::new();
    for change in changes {
        if let Some(index) = primary_lines[change.line_index].line_element_index {
            line_updates.insert(index, (change.new_text.clone(), change.bounds));
        }
        for replacement in &change.replaced_words {
            if let Some(index) = replacement.element_index {
                word_updates.insert(index, replacement);
            }
        }
    }
    let mut before: HashMap<usize, Vec<OcrElement>> = HashMap::new();
    let mut after: HashMap<usize, Vec<OcrElement>> = HashMap::new();
    for change in changes {
        if mode == MergeMode::AddOnly {
            queue_added_in_reading_order(change, primary_lines, &mut before, &mut after);
            continue;
        }
        let original_words: Vec<(usize, f64)> = primary_lines[change.line_index]
            .words
            .iter()
            .filter_map(|word| word.element_index.map(|index| (index, word.bounds.center_x())))
            .collect();
        let mut added = change.added_words.clone();
        added.sort_by(|left, right| left.bounds.left.total_cmp(&right.bounds.left));
        for word in added {
            let element = word.to_ocr_element();
            if let Some((index, _)) = original_words
                .iter()
                .find(|(_, center)| *center > word.bounds.center_x())
            {
                before.entry(*index).or_default().push(element);
            } else if let Some((index, _)) = original_words.last() {
                after.entry(*index).or_default().push(element);
            } else if let Some(index) = primary_lines[change.line_index].line_element_index {
                after.entry(index).or_default().push(element);
            } else {
                after.entry(0).or_default().push(element);
            }
        }
    }
    let end = primary.ocr_elements.len();
    match mode {
        MergeMode::Replace => queue_new_line_elements(primary_lines, new_lines, &mut before, &mut after),
        MergeMode::AddOnly => queue_new_lines_in_reading_order(primary_lines, new_lines, end, &mut before, &mut after),
    }
    let elements = std::mem::take(&mut primary.ocr_elements);
    let mut rebuilt = Vec::with_capacity(elements.len() + changes.len());
    for (index, mut element) in elements.into_iter().enumerate() {
        if let Some(added) = before.remove(&index) {
            rebuilt.extend(added);
        }
        if let Some(replacement) = word_updates.get(&index) {
            element.text = replacement.word.text.clone();
            element.geometry = replacement.word.bounds.to_u32_geometry();
            element.confidence.recognition = replacement.word.confidence;
        }
        if let Some((text, bounds)) = line_updates.remove(&index) {
            element.text = text;
            element.geometry = bounds.to_u32_geometry();
        }
        rebuilt.push(element);
        if let Some(added) = after.remove(&index) {
            rebuilt.extend(added);
        }
    }
    for mut remaining in before.into_values().chain(after.into_values()) {
        rebuilt.append(&mut remaining);
    }
    primary.ocr_elements = rebuilt;
}

/// Queue the elements of each new line where its text goes: beside the nearer of the lines around it, else
/// beside the one it has, else at the end of the page.
fn queue_new_lines_in_reading_order(
    primary_lines: &[TextLine],
    new_lines: &[NewLine],
    end: usize,
    before: &mut HashMap<usize, Vec<OcrElement>>,
    after: &mut HashMap<usize, Vec<OcrElement>>,
) {
    // A new line precedes the words added at the start of the line it is put before. ~keep
    let mut leading: HashMap<usize, Vec<OcrElement>> = HashMap::new();
    let mut queue = |nearer, previous: Option<usize>, next: Option<usize>, elements: Vec<OcrElement>| {
        let previous = previous.filter(|_| nearer != Some(Neighbor::Next) || next.is_none());
        let queue = match (previous, next) {
            (Some(index), _) => after.entry(index),
            (None, Some(index)) => leading.entry(index),
            (None, None) => after.entry(end.saturating_sub(1)),
        };
        queue.or_default().extend(elements);
    };
    for new_line in new_lines {
        let previous = new_line.after_line.map(|index| &primary_lines[index]);
        let next = new_line.before_line.map(|index| &primary_lines[index]);
        queue(
            new_line.nearer,
            previous.and_then(|line| line.line_element_index),
            next.and_then(|line| line.line_element_index),
            vec![line_ocr_element(new_line)],
        );
        queue(
            new_line.nearer,
            previous.and_then(|line| line.words.iter().filter_map(|word| word.element_index).max()),
            next.and_then(|line| line.words.iter().filter_map(|word| word.element_index).min()),
            new_line.words.iter().map(AddedWord::to_ocr_element).collect(),
        );
    }
    for (index, mut elements) in leading {
        elements.extend(before.remove(&index).unwrap_or_default());
        before.insert(index, elements);
    }
}

fn queue_new_line_elements(
    primary_lines: &[TextLine],
    new_lines: &[NewLine],
    before: &mut HashMap<usize, Vec<OcrElement>>,
    after: &mut HashMap<usize, Vec<OcrElement>>,
) {
    for new_line in new_lines {
        let words: Vec<OcrElement> = new_line.words.iter().map(AddedWord::to_ocr_element).collect();
        let line_element = line_ocr_element(new_line);
        let after_line = new_line
            .after_line
            .and_then(|line_index| primary_lines[line_index].line_element_index);
        if let Some(index) = after_line {
            after.entry(index).or_default().push(line_element);
        } else {
            before.entry(0).or_default().push(line_element);
        }
        let after_words = new_line
            .after_line
            .and_then(|line_index| last_word_index(&primary_lines[line_index]));
        if let Some(index) = after_words {
            after.entry(index).or_default().extend(words);
        } else {
            after.entry(0).or_default().extend(words);
        }
    }
}

fn last_word_index(line: &TextLine) -> Option<usize> {
    line.words.iter().rev().find_map(|word| word.element_index)
}

fn line_ocr_element(new_line: &NewLine) -> OcrElement {
    let first = new_line.words.first().map(|word| &word.original);
    let page_number = first.map_or(1, |element| element.page_number);
    let confidence = if new_line.words.is_empty() {
        0.0
    } else {
        new_line
            .words
            .iter()
            .map(|word| word.original.confidence.recognition)
            .sum::<f64>()
            / new_line.words.len() as f64
    };
    let mut element = OcrElement {
        text: new_line.text.clone(),
        geometry: new_line.bounds.to_u32_geometry(),
        confidence: OcrConfidence {
            detection: None,
            recognition: confidence,
        },
        level: OcrElementLevel::Line,
        rotation: None,
        page_number,
        parent_id: None,
        backend_metadata: HashMap::new(),
    };
    if let Some(original) = first
        && let Some(backend) = original.backend_metadata.get("backend")
    {
        element.backend_metadata.insert("backend".to_owned(), backend.clone());
    }
    element
}

fn apply_internal_changes(
    primary: &mut ExtractedDocument,
    primary_lines: &[TextLine],
    changes: &[LineChange],
    new_lines: &[NewLine],
) {
    let original_content = primary.content.clone();
    let tables = primary.tables.clone();
    let render_matches = primary
        .ocr_internal_document
        .as_ref()
        .is_some_and(|doc| crate::rendering::render_plain(doc) == original_content);
    if let Some(mut doc) = primary.ocr_internal_document.take() {
        update_internal_document(&mut doc, primary_lines, changes, new_lines, &tables);
        if render_matches {
            primary.content = crate::rendering::render_plain(&doc);
        }
        primary.ocr_internal_document = Some(doc);
    }
    if let Some(mut doc) = primary.internal_document.take() {
        update_internal_document(&mut doc, primary_lines, changes, new_lines, &tables);
        if render_matches {
            primary.content = crate::rendering::render_plain(&doc);
        }
        primary.internal_document = Some(doc);
    }
    if !render_matches {
        update_content_text(&mut primary.content, primary_lines, changes, new_lines, &tables);
    }
}

fn update_internal_document(
    doc: &mut InternalDocument,
    primary_lines: &[TextLine],
    changes: &[LineChange],
    new_lines: &[NewLine],
    tables: &[Arc<Table>],
) {
    let mut remaining: Vec<usize> = (0..changes.len()).collect();
    for element in &mut doc.elements {
        if remaining.is_empty() {
            break;
        }
        if element.text.is_empty() {
            continue;
        }
        let element_bounds = element.bbox.map(|bbox| BoxBounds {
            left: bbox.x0,
            top: bbox.y0,
            right: bbox.x1,
            bottom: bbox.y1,
        });
        let mut lines: Vec<String> = element.text.split('\n').map(str::to_owned).collect();
        let mut changed = false;
        for line in &mut lines {
            let matched = remaining
                .iter()
                .copied()
                .filter(|index| changes[*index].old_text.trim_end() == line.trim_end())
                .map(|index| {
                    let overlap = element_bounds
                        .map(|bounds| bounds.intersection_area(&changes[index].bounds))
                        .unwrap_or(1.0);
                    (index, overlap)
                })
                .filter(|(_, overlap)| *overlap > 0.0 || element_bounds.is_none())
                .max_by(|left, right| left.1.total_cmp(&right.1))
                .map(|(index, _)| index);
            if let Some(index) = matched {
                *line = changes[index].new_text.clone();
                remaining.retain(|candidate| *candidate != index);
                changed = true;
            }
        }
        if changed {
            element.text = lines.join("\n");
        }
    }
    let mut unplaced = Vec::new();
    for index in remaining {
        let change = &changes[index];
        let mut placed = false;
        for element in &mut doc.elements {
            if element
                .text
                .split('\n')
                .any(|line| line.trim_end() == change.old_text.trim_end())
            {
                element.text = element
                    .text
                    .split('\n')
                    .map(|line| {
                        if line.trim_end() == change.old_text.trim_end() {
                            change.new_text.clone()
                        } else {
                            line.to_owned()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                placed = true;
                break;
            }
        }
        if !placed {
            unplaced.push(change);
        }
    }
    let text = doc.elements.iter().map(|element| element.text.as_str());
    let text = text.collect::<Vec<_>>().join("\n");
    let holds = |line| resolve_line_anchor(doc, primary_lines, changes, line).is_some();
    let new_lines = with_missing_lines(new_lines, &text, &unplaced, primary_lines, tables, holds);
    insert_internal_new_lines(doc, primary_lines, changes, &new_lines);
}

fn words_in(text: &str) -> Vec<String> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn word_counts<'a>(texts: impl Iterator<Item = &'a str>) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for word in texts.flat_map(words_in) {
        *counts.entry(word).or_insert(0) += 1;
    }
    counts
}

/// Whether a table of the read holds the middle of `bounds`. The backend takes such a line out of the text
/// and prints it in the table.
pub(super) fn in_a_table(bounds: &BoxBounds, tables: &[Arc<Table>]) -> bool {
    tables
        .iter()
        .filter_map(|table| table_bounds(table))
        .any(|table| line_center_inside(table, bounds))
}

/// `new_lines`, and each changed line that the elements of the read hold and `text` does not, in page order.
/// The noise filter takes a line out of the text only, so such a change has no line to replace. A line counts
/// as missing when most of its words are and `text` does not hold its letters and digits in one run. In doubt
/// it stays out: a line that `text` holds in another shape does not print two times. Rows of a table print in
/// the table, so their words do not count. A line inside a table stays with its table, and so does a line
/// matched to a cell of a table with no box.
fn with_missing_lines<'a>(
    new_lines: &'a [NewLine],
    text: &str,
    unplaced: &[&LineChange],
    primary_lines: &[TextLine],
    tables: &[Arc<Table>],
    holds: impl Fn(usize) -> bool,
) -> Cow<'a, [NewLine]> {
    let shown = word_counts(std::iter::once(text));
    let outside = primary_lines.iter().filter(|line| !in_a_table(&line.bounds, tables));
    let mut short = word_counts(outside.map(|line| line.original_text.as_str()));
    for (word, count) in &mut short {
        *count = count.saturating_sub(shown.get(word).copied().unwrap_or(0));
    }
    let shown_run = words_in(text).concat();
    let mut lines = Cow::Borrowed(new_lines);
    for change in unplaced {
        if change
            .table_cell
            .as_ref()
            .is_some_and(|cell| cell.table_bounds.is_none())
            || in_a_table(&change.bounds, tables)
            || shown_run.contains(&words_in(&change.old_text).concat())
        {
            continue;
        }
        let words = words_in(&change.old_text);
        let mut left = short.clone();
        let mut missing = 0;
        for word in &words {
            if let Some(count) = left.get_mut(word).filter(|count| **count > 0) {
                *count -= 1;
                missing += 1;
            }
        }
        if missing * 2 <= words.len() {
            continue;
        }
        short = left;
        lines.to_mut().push(NewLine {
            candidate_index: 0,
            text: change.new_text.clone(),
            bounds: change.bounds,
            words: change.added_words.clone(),
            after_line: (0..change.line_index).rev().find(|line| holds(*line)),
            before_line: (change.line_index + 1..primary_lines.len()).find(|line| holds(*line)),
            nearer: None,
        });
    }
    if let Cow::Owned(all) = &mut lines {
        all.sort_by(|left, right| left.bounds.top.total_cmp(&right.bounds.top));
    }
    lines
}

fn updated_line_text<'a>(line_index: usize, primary_lines: &'a [TextLine], changes: &'a [LineChange]) -> &'a str {
    changes
        .iter()
        .find(|change| change.line_index == line_index)
        .map_or(primary_lines[line_index].original_text.as_str(), |change| {
            change.new_text.as_str()
        })
}

#[derive(Clone, Copy)]
struct LineAnchor {
    element_index: usize,
    line_offset: usize,
    line_count: usize,
}

#[derive(Clone, Copy)]
enum InsertionAnchor {
    After(LineAnchor),
    Before(LineAnchor),
}

fn line_anchor(line_offset: usize, line_count: usize, element_index: usize) -> LineAnchor {
    LineAnchor {
        element_index,
        line_offset,
        line_count,
    }
}

/// Locate the document element and line offset holding the primary line at `line_index`, using
/// the line's text and geometry so a repeated line resolves to its own occurrence rather than the
/// first match.
fn resolve_line_anchor(
    doc: &InternalDocument,
    primary_lines: &[TextLine],
    changes: &[LineChange],
    line_index: usize,
) -> Option<LineAnchor> {
    let line = &primary_lines[line_index];
    let expected = updated_line_text(line_index, primary_lines, changes).trim_end();
    if expected.is_empty() {
        return None;
    }
    let mut best_overlap: Option<(LineAnchor, f64)> = None;
    for (element_index, element) in doc.elements.iter().enumerate() {
        let lines: Vec<&str> = element.text.split('\n').collect();
        let Some(line_offset) = lines.iter().position(|text| text.trim_end() == expected) else {
            continue;
        };
        let overlap = element.bbox.map_or(0.0, |bbox| {
            let bounds = BoxBounds {
                left: bbox.x0,
                top: bbox.y0,
                right: bbox.x1,
                bottom: bbox.y1,
            };
            bounds.intersection_area(&line.bounds)
        });
        let anchor = line_anchor(line_offset, lines.len(), element_index);
        if overlap > 0.0 && best_overlap.is_none_or(|(_, best)| overlap > best) {
            best_overlap = Some((anchor, overlap));
        }
    }
    if let Some((anchor, _)) = best_overlap {
        return Some(anchor);
    }
    let occurrence = (0..=line_index)
        .filter(|index| updated_line_text(*index, primary_lines, changes).trim_end() == expected)
        .count();
    let mut seen = 0;
    for (element_index, element) in doc.elements.iter().enumerate() {
        let lines: Vec<&str> = element.text.split('\n').collect();
        for (line_offset, text) in lines.iter().enumerate() {
            if text.trim_end() == expected {
                seen += 1;
                if seen == occurrence {
                    return Some(line_anchor(line_offset, lines.len(), element_index));
                }
            }
        }
    }
    None
}

fn element_bounds_of(element: &InternalElement) -> Option<BoxBounds> {
    element.bbox.map(|bbox| BoxBounds {
        left: bbox.x0,
        top: bbox.y0,
        right: bbox.x1,
        bottom: bbox.y1,
    })
}

pub(super) fn gap_within_or_outside(inner: &BoxBounds, outer: &BoxBounds) -> f64 {
    let horizontal = (outer.left - inner.right).max(inner.left - outer.right).max(0.0);
    let vertical = (outer.top - inner.bottom).max(inner.top - outer.bottom).max(0.0);
    horizontal * horizontal + vertical * vertical
}

fn anchor_distance(doc: &InternalDocument, anchor: LineAnchor, bounds: &BoxBounds) -> f64 {
    doc.elements
        .get(anchor.element_index)
        .and_then(element_bounds_of)
        .map_or(f64::INFINITY, |element_bounds| {
            gap_within_or_outside(bounds, &element_bounds)
        })
}

fn choose_anchor(
    doc: &InternalDocument,
    after: Option<LineAnchor>,
    before: Option<LineAnchor>,
    new_line: &NewLine,
) -> Option<InsertionAnchor> {
    match (after, before) {
        (Some(after), Some(before)) => {
            let next_is_nearer = new_line.nearer.map_or_else(
                || anchor_distance(doc, before, &new_line.bounds) < anchor_distance(doc, after, &new_line.bounds),
                |nearer| nearer == Neighbor::Next,
            );
            if next_is_nearer {
                Some(InsertionAnchor::Before(before))
            } else {
                Some(InsertionAnchor::After(after))
            }
        }
        (Some(after), None) => Some(InsertionAnchor::After(after)),
        (None, Some(before)) => Some(InsertionAnchor::Before(before)),
        (None, None) => None,
    }
}

fn insert_line_attribute_placeholders(
    element: &mut InternalElement,
    key: &str,
    original_line_count: usize,
    inserted_counts: &[usize],
) {
    let Some(attributes) = element.attributes.as_mut() else {
        return;
    };
    let Some(raw) = attributes.get(key).cloned() else {
        return;
    };
    let fields: Vec<&str> = raw.split(',').collect();
    if fields.len() != original_line_count {
        return;
    }
    let mut updated = Vec::with_capacity(fields.len() + inserted_counts.iter().sum::<usize>());
    for (offset, inserted) in inserted_counts.iter().enumerate() {
        updated.resize(updated.len() + *inserted, "");
        if let Some(field) = fields.get(offset) {
            updated.push(*field);
        }
    }
    attributes.insert(key.to_owned(), updated.join(","));
}

fn union_ocr_geometry(element: &mut InternalElement, bounds: BoxBounds) {
    let Some(OcrBoundingGeometry::Rectangle {
        left,
        top,
        width,
        height,
    }) = element.ocr_geometry.as_ref()
    else {
        return;
    };
    let existing = BoxBounds {
        left: f64::from(*left),
        top: f64::from(*top),
        right: f64::from(left.saturating_add(*width)),
        bottom: f64::from(top.saturating_add(*height)),
    };
    element.ocr_geometry = Some(existing.union(bounds).to_u32_geometry());
}

fn extend_element_bounds(element: &mut InternalElement, bounds: BoxBounds) {
    let inserted = BoundingBox {
        x0: bounds.left,
        y0: bounds.top,
        x1: bounds.right,
        y1: bounds.bottom,
    };
    element.bbox = Some(match element.bbox {
        Some(existing) => BoundingBox {
            x0: existing.x0.min(inserted.x0),
            y0: existing.y0.min(inserted.y0),
            x1: existing.x1.max(inserted.x1),
            y1: existing.y1.max(inserted.y1),
        },
        None => inserted,
    });
    union_ocr_geometry(element, bounds);
}

fn apply_inside_insertions(element: &mut InternalElement, insertions: &[(usize, String, BoxBounds)]) {
    let original_lines: Vec<&str> = element.text.split('\n').collect();
    let original_line_count = original_lines.len();
    let mut buckets: Vec<Vec<&str>> = vec![Vec::new(); original_line_count + 1];
    let mut buckets_bounds: Vec<Vec<BoxBounds>> = vec![Vec::new(); original_line_count + 1];
    let mut inserted_counts = vec![0usize; original_line_count + 1];
    for (line_offset, text, bounds) in insertions {
        let offset = (*line_offset).min(original_line_count);
        buckets[offset].push(text.as_str());
        buckets_bounds[offset].push(*bounds);
        inserted_counts[offset] += 1;
    }
    let mut lines = Vec::with_capacity(original_line_count + insertions.len());
    for (offset, bucket) in buckets.iter().enumerate() {
        lines.extend(bucket.iter().copied());
        if let Some(line) = original_lines.get(offset) {
            lines.push(*line);
        }
    }
    element.text = lines.join("\n");
    insert_line_attribute_placeholders(
        element,
        HOCR_LINE_FONT_SIZES_ATTRIBUTE,
        original_line_count,
        &inserted_counts,
    );
    insert_line_attribute_placeholders(
        element,
        HOCR_LINE_X_HEIGHTS_ATTRIBUTE,
        original_line_count,
        &inserted_counts,
    );
    for bounds in buckets_bounds.into_iter().flatten() {
        extend_element_bounds(element, bounds);
    }
}

fn new_top_level_line_element(new_line: &NewLine, fallback_page: Option<u32>, index: usize) -> InternalElement {
    let mut element = InternalElement::text(
        ElementKind::OcrText {
            level: OcrElementLevel::Block,
        },
        new_line.text.clone(),
        0,
    );
    element.bbox = Some(BoundingBox {
        x0: new_line.bounds.left,
        y0: new_line.bounds.top,
        x1: new_line.bounds.right,
        y1: new_line.bounds.bottom,
    });
    element.ocr_geometry = Some(new_line.bounds.to_u32_geometry());
    element.page = new_line
        .words
        .first()
        .map(|word| word.original.page_number)
        .filter(|page| *page > 0)
        .or(fallback_page);
    element.with_index(index as u32)
}

enum InsertionTarget {
    Inside { element_index: usize, line_offset: usize },
    TopLevel { position: usize },
}

fn resolve_insertion_target(
    doc: &InternalDocument,
    primary_lines: &[TextLine],
    changes: &[LineChange],
    new_line: &NewLine,
) -> InsertionTarget {
    let after = new_line
        .after_line
        .and_then(|line_index| resolve_line_anchor(doc, primary_lines, changes, line_index));
    let before = new_line
        .before_line
        .and_then(|line_index| resolve_line_anchor(doc, primary_lines, changes, line_index));
    match choose_anchor(doc, after, before, new_line) {
        Some(InsertionAnchor::After(anchor)) if anchor.line_count > 1 => InsertionTarget::Inside {
            element_index: anchor.element_index,
            line_offset: anchor.line_offset + 1,
        },
        Some(InsertionAnchor::Before(anchor)) if anchor.line_count > 1 => InsertionTarget::Inside {
            element_index: anchor.element_index,
            line_offset: anchor.line_offset,
        },
        Some(InsertionAnchor::After(anchor)) => InsertionTarget::TopLevel {
            position: anchor.element_index + 1,
        },
        Some(InsertionAnchor::Before(anchor)) => InsertionTarget::TopLevel {
            position: anchor.element_index,
        },
        None => InsertionTarget::TopLevel {
            position: doc.elements.len(),
        },
    }
}

fn insert_internal_new_lines(
    doc: &mut InternalDocument,
    primary_lines: &[TextLine],
    changes: &[LineChange],
    new_lines: &[NewLine],
) {
    let fallback_page = doc.elements.iter().find_map(|element| element.page);
    let mut inside_by_element: HashMap<usize, Vec<(usize, String, BoxBounds)>> = HashMap::new();
    let mut top_level_by_position: HashMap<usize, Vec<usize>> = HashMap::new();
    for (new_line_index, new_line) in new_lines.iter().enumerate() {
        match resolve_insertion_target(doc, primary_lines, changes, new_line) {
            InsertionTarget::Inside {
                element_index,
                line_offset,
            } => {
                inside_by_element.entry(element_index).or_default().push((
                    line_offset,
                    new_line.text.clone(),
                    new_line.bounds,
                ));
            }
            InsertionTarget::TopLevel { position } => {
                top_level_by_position.entry(position).or_default().push(new_line_index);
            }
        }
    }
    for (element_index, insertions) in inside_by_element {
        if let Some(element) = doc.elements.get_mut(element_index) {
            apply_inside_insertions(element, &insertions);
        }
    }
    rebuild_with_top_level_lines(doc, new_lines, fallback_page, top_level_by_position);
}

fn append_top_level_lines(
    rebuilt: &mut Vec<InternalElement>,
    new_lines: &[NewLine],
    fallback_page: Option<u32>,
    line_indices: Vec<usize>,
) {
    for line_index in line_indices {
        let position = rebuilt.len();
        rebuilt.push(new_top_level_line_element(
            &new_lines[line_index],
            fallback_page,
            position,
        ));
    }
}

fn rebuild_with_top_level_lines(
    doc: &mut InternalDocument,
    new_lines: &[NewLine],
    fallback_page: Option<u32>,
    mut top_level_by_position: HashMap<usize, Vec<usize>>,
) {
    let old_elements = std::mem::take(&mut doc.elements);
    let element_count = old_elements.len();
    let mut rebuilt = Vec::with_capacity(element_count + new_lines.len());
    for (index, element) in old_elements.into_iter().enumerate() {
        if let Some(line_indices) = top_level_by_position.remove(&index) {
            append_top_level_lines(&mut rebuilt, new_lines, fallback_page, line_indices);
        }
        rebuilt.push(element);
    }
    if let Some(line_indices) = top_level_by_position.remove(&element_count) {
        append_top_level_lines(&mut rebuilt, new_lines, fallback_page, line_indices);
    }
    doc.elements = rebuilt;
}

fn content_line_positions(lines: &[String], primary_lines: &[TextLine]) -> Vec<Option<usize>> {
    let mut positions = vec![None; primary_lines.len()];
    let mut cursor = 0;
    for (line_index, primary_line) in primary_lines.iter().enumerate() {
        let expected = primary_line.original_text.trim_end();
        if expected.is_empty() {
            continue;
        }
        if let Some(offset) = lines[cursor..].iter().position(|line| line.trim_end() == expected) {
            let position = cursor + offset;
            positions[line_index] = Some(position);
            cursor = position + 1;
        }
    }
    positions
}

fn update_content_text(
    content: &mut String,
    primary_lines: &[TextLine],
    changes: &[LineChange],
    new_lines: &[NewLine],
    tables: &[Arc<Table>],
) {
    let mut lines: Vec<String> = content.split('\n').map(str::to_owned).collect();
    let positions = content_line_positions(&lines, primary_lines);
    let mut unplaced = Vec::new();
    for change in changes {
        if let Some(index) = positions.get(change.line_index).copied().flatten() {
            lines[index] = change.new_text.clone();
        } else if let Some(index) = lines
            .iter()
            .position(|line| line.trim_end() == change.old_text.trim_end())
        {
            lines[index] = change.new_text.clone();
        } else {
            unplaced.push(change);
        }
    }
    let holds = |line: usize| {
        let expected = updated_line_text(line, primary_lines, changes).trim_end();
        positions.get(line).copied().flatten().is_some() || lines.iter().any(|kept| kept.trim_end() == expected)
    };
    let new_lines = with_missing_lines(new_lines, &lines.join("\n"), &unplaced, primary_lines, tables, holds);
    let table_blocks = table_line_blocks(&lines, tables);
    let mut insertions: Vec<(usize, &NewLine)> = Vec::new();
    for new_line in new_lines.iter() {
        let after = new_line.after_line.and_then(|line_index| {
            positions
                .get(line_index)
                .copied()
                .flatten()
                .map(|index| index + 1)
                .or_else(|| {
                    let expected = updated_line_text(line_index, primary_lines, changes).trim_end();
                    lines
                        .iter()
                        .rposition(|line| line.trim_end() == expected)
                        .map(|index| index + 1)
                })
        });
        let before = new_line.before_line.and_then(|line_index| {
            positions.get(line_index).copied().flatten().or_else(|| {
                let expected = updated_line_text(line_index, primary_lines, changes).trim_end();
                lines.iter().position(|line| line.trim_end() == expected)
            })
        });
        let position = match new_line.nearer {
            Some(Neighbor::Next) => before.or(after),
            _ => after.or(before),
        };
        let position = position.unwrap_or(lines.len());
        let position = table_blocks
            .iter()
            .find(|block| block.start < position && position < block.end)
            .map_or(position, |block| block.end);
        insertions.push((position, new_line));
    }
    insertions.sort_by_key(|(position, _)| *position);
    let mut insertions = insertions.into_iter().peekable();
    let mut rebuilt = Vec::with_capacity(lines.len() + insertions.len());
    for index in 0..=lines.len() {
        if insertions.peek().is_some_and(|(position, _)| *position == index) {
            if table_blocks.iter().any(|block| block.end == index) {
                rebuilt.push(String::new());
            }
            while let Some((_, new_line)) = insertions.next_if(|(position, _)| *position == index) {
                rebuilt.push(new_line.text.clone());
            }
            if table_blocks.iter().any(|block| block.start == index) {
                rebuilt.push(String::new());
            }
        }
        if let Some(line) = lines.get_mut(index) {
            rebuilt.push(std::mem::take(line));
        }
    }
    *content = rebuilt.join("\n");
}

/// The line ranges that the tables take in the text. A pipe table runs to the next blank line, so a line that
/// joins the text beside a table needs a blank line between them, or it reads as a row of the table. ~keep
fn table_line_blocks(lines: &[String], tables: &[Arc<Table>]) -> Vec<std::ops::Range<usize>> {
    let content = lines.join("\n");
    table_markdown_spans(tables, &content)
        .into_iter()
        .flatten()
        .map(|(start, end)| {
            let first = content[..start].matches('\n').count();
            first..first + content[start..end].matches('\n').count() + 1
        })
        .collect()
}
