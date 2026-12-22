use super::{AddedWord, BoxBounds, LineChange, NewLine, TextLine};
use crate::types::extraction::BoundingBox;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use crate::types::{ExtractedDocument, OcrConfidence, OcrElement, OcrElementLevel};
use std::collections::HashMap;

pub(super) fn apply_changes(
    primary: &mut ExtractedDocument,
    primary_lines: &[TextLine],
    changes: &[LineChange],
    new_lines: &[NewLine],
) {
    apply_element_changes(primary, primary_lines, changes, new_lines);
    apply_internal_changes(primary, primary_lines, changes, new_lines);
}

fn apply_element_changes(
    primary: &mut ExtractedDocument,
    primary_lines: &[TextLine],
    changes: &[LineChange],
    new_lines: &[NewLine],
) {
    let mut line_updates: HashMap<usize, (String, BoxBounds)> = HashMap::new();
    for change in changes {
        if let Some(index) = primary_lines[change.line_index].line_element_index {
            line_updates.insert(index, (change.new_text.clone(), change.bounds));
        }
    }
    let mut before: HashMap<usize, Vec<OcrElement>> = HashMap::new();
    let mut after: HashMap<usize, Vec<OcrElement>> = HashMap::new();
    for change in changes {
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
    queue_new_line_elements(primary_lines, new_lines, &mut before, &mut after);
    let elements = primary.ocr_elements.take().unwrap_or_default();
    let mut rebuilt = Vec::with_capacity(elements.len() + changes.len());
    for (index, mut element) in elements.into_iter().enumerate() {
        if let Some(added) = before.remove(&index) {
            rebuilt.extend(added);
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
    primary.ocr_elements = Some(rebuilt);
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
    let render_matches = primary
        .ocr_internal_document
        .as_ref()
        .is_some_and(|doc| crate::rendering::render_plain(doc) == original_content);
    if let Some(mut doc) = primary.ocr_internal_document.take() {
        update_internal_document(&mut doc, primary_lines, changes, new_lines);
        if render_matches {
            primary.content = crate::rendering::render_plain(&doc);
        }
        primary.ocr_internal_document = Some(doc);
    }
    if let Some(mut doc) = primary.internal_document.take() {
        update_internal_document(&mut doc, primary_lines, changes, new_lines);
        if render_matches {
            primary.content = crate::rendering::render_plain(&doc);
        }
        primary.internal_document = Some(doc);
    }
    if !render_matches {
        update_content_text(&mut primary.content, primary_lines, changes, new_lines);
    }
}

fn update_internal_document(
    doc: &mut InternalDocument,
    primary_lines: &[TextLine],
    changes: &[LineChange],
    new_lines: &[NewLine],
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
    for index in remaining {
        let change = &changes[index];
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
                break;
            }
        }
    }
    insert_internal_new_lines(doc, primary_lines, changes, new_lines);
}

fn updated_line_text<'a>(line_index: usize, primary_lines: &'a [TextLine], changes: &'a [LineChange]) -> &'a str {
    changes
        .iter()
        .find(|change| change.line_index == line_index)
        .map_or(primary_lines[line_index].original_text.as_str(), |change| {
            change.new_text.as_str()
        })
}

/// Locate the document element holding the primary line at `line_index`, using the line's text
/// and geometry so a repeated line resolves to its own occurrence rather than the first match.
fn element_index_for_line(
    doc: &InternalDocument,
    primary_lines: &[TextLine],
    changes: &[LineChange],
    line_index: usize,
) -> Option<usize> {
    let line = &primary_lines[line_index];
    let expected = updated_line_text(line_index, primary_lines, changes).trim_end();
    if expected.is_empty() {
        return None;
    }
    let mut best_overlap: Option<(usize, f64)> = None;
    for (element_index, element) in doc.elements.iter().enumerate() {
        if !element.text.lines().any(|text| text.trim_end() == expected) {
            continue;
        }
        let overlap = element.bbox.map_or(0.0, |bbox| {
            let bounds = BoxBounds {
                left: bbox.x0,
                top: bbox.y0,
                right: bbox.x1,
                bottom: bbox.y1,
            };
            bounds.intersection_area(&line.bounds)
        });
        if overlap > 0.0 && best_overlap.is_none_or(|(_, best)| overlap > best) {
            best_overlap = Some((element_index, overlap));
        }
    }
    if let Some((element_index, _)) = best_overlap {
        return Some(element_index);
    }
    let occurrence = (0..=line_index)
        .filter(|index| updated_line_text(*index, primary_lines, changes).trim_end() == expected)
        .count();
    let mut seen = 0;
    for (element_index, element) in doc.elements.iter().enumerate() {
        for text in element.text.lines() {
            if text.trim_end() == expected {
                seen += 1;
                if seen == occurrence {
                    return Some(element_index);
                }
            }
        }
    }
    None
}

fn insert_internal_new_lines(
    doc: &mut InternalDocument,
    primary_lines: &[TextLine],
    changes: &[LineChange],
    new_lines: &[NewLine],
) {
    let mut insertions: Vec<(usize, NewLine)> = Vec::new();
    for new_line in new_lines {
        let after = new_line.after_line.and_then(|line_index| {
            element_index_for_line(doc, primary_lines, changes, line_index).map(|index| index + 1)
        });
        let before = new_line
            .before_line
            .and_then(|line_index| element_index_for_line(doc, primary_lines, changes, line_index));
        let position = after.or(before).unwrap_or(doc.elements.len());
        insertions.push((position, new_line.clone()));
    }
    for (offset, (position, new_line)) in insertions.into_iter().enumerate() {
        let position = (position + offset).min(doc.elements.len());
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
            .or_else(|| doc.elements.iter().find_map(|element| element.page));
        let element = element.with_index(position as u32);
        doc.elements.insert(position, element);
    }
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
) {
    let mut lines: Vec<String> = content.split('\n').map(str::to_owned).collect();
    let positions = content_line_positions(&lines, primary_lines);
    for change in changes {
        if let Some(index) = positions.get(change.line_index).copied().flatten() {
            lines[index] = change.new_text.clone();
        } else if let Some(index) = lines
            .iter()
            .position(|line| line.trim_end() == change.old_text.trim_end())
        {
            lines[index] = change.new_text.clone();
        }
    }
    let mut insertions: Vec<(usize, &NewLine)> = Vec::new();
    for new_line in new_lines {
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
        let position = after.or(before).unwrap_or(lines.len());
        insertions.push((position, new_line));
    }
    for (offset, (position, new_line)) in insertions.into_iter().enumerate() {
        let position = (position + offset).min(lines.len());
        lines.insert(position, new_line.text.clone());
    }
    *content = lines.join("\n");
}
