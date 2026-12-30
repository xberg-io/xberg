use super::prose::word_rect as iterator_rect;
use super::{iterator_word, table_matches_words};
use crate::core::config::OcrQualityThresholds;
use crate::extractors::pdf::ocr::document::{
    processed_ocr_layout_dimensions, resolved_ocr_correction_degrees, undo_auto_rotate_point,
};
use crate::ocr_receipt::{RetainedWordCount, selected_word_count};
use crate::security::SecurityLimits;
use crate::table_core::{HocrWord, table_to_markdown};
use crate::types::internal::{ElementKind, InternalElement};
use crate::types::{BoundingBox, ExtractedDocument, OcrBoundingGeometry, OcrElement, OcrElementLevel, Table};

const MAX_CELLS: usize = 1024;
use crate::ocr::tesseract_backend::orientation_evidence::{MAX_BYTES, MAX_WORDS};
/// Two reads are compared, each already capped at [`MAX_WORDS`] captured words. ~keep
const MAX_PAIR_WORDS: usize = MAX_WORDS * 2;
const MAX_WORK: usize = MAX_PAIR_WORDS * MAX_CELLS;
const PROSE_WORK_PASSES: usize = 3;

pub(super) fn complete_text(
    result: &ExtractedDocument,
    original: &ExtractedDocument,
    thresholds: &OcrQualityThresholds,
    limits: &SecurityLimits,
    row_threshold: f64,
) -> Option<String> {
    let [first, second] = result.tables.as_slice() else {
        return None;
    };
    let (dims, correction) = candidate_frame(result, original)?;
    let read = Some(result.ocr_elements.as_slice()).filter(|items| !items.is_empty())?;
    let primary = Some(original.ocr_elements.as_slice()).filter(|items| !items.is_empty())?;
    let remaining_work = remaining_work([first, second], [result, original], read, primary, limits)?;
    if !plain_page_payload(result)
        || !super::recognition::primary_covers_output(original)
        || !same_page([first, second], read, primary)
    {
        return None;
    }
    let boxes = canonical_table_boxes([first, second], dims)?;
    let prose = prose_bands(result, [first, second])?;
    if !structured_prose_matches(result, prose) {
        return None;
    }
    let (tables, bands) = partition_words(read, boxes, dims)?;
    let prose_words = bands.iter().flatten().copied().collect::<Vec<_>>();
    if prose_work(&prose_words, primary) > remaining_work {
        return None;
    }
    let [a, b] = tables;
    if !table_matches_words(&first.cells, &a, row_threshold) || !table_matches_words(&second.cells, &b, row_threshold) {
        return None;
    }
    if !bands
        .iter()
        .zip(prose)
        .all(|(words, text)| super::prose::reads_in_order(words, text, row_threshold))
    {
        return None;
    }
    if !primary_inside_tables(primary, &prose_words, boxes, dims, correction, thresholds) {
        return None;
    }
    Some(flattened_page([first, second], prose))
}

fn same_page(tables: [&Table; 2], read: &[OcrElement], primary: &[OcrElement]) -> bool {
    let page = tables[0].page_number;
    page != 0 && page == tables[1].page_number && read.iter().chain(primary).all(|word| word.page_number == page)
}

fn candidate_frame(result: &ExtractedDocument, original: &ExtractedDocument) -> Option<((u32, u32), u16)> {
    let dims = processed_ocr_layout_dimensions(&result.metadata)?;
    let original_dims = processed_ocr_layout_dimensions(&original.metadata)?;
    let correction = resolved_ocr_correction_degrees(&result.metadata)?;
    if !matches!(correction, 90 | 180 | 270)
        || original_dims != original_dimensions(dims, correction)
        || resolved_ocr_correction_degrees(&original.metadata).is_some_and(|angle| angle != 0)
    {
        return None;
    }
    Some((dims, correction))
}

/// The dimensions of the raster before a correction: a quarter turn swaps width and height,
/// while a half turn keeps them.
fn original_dimensions(dims: (u32, u32), correction: u16) -> (u32, u32) {
    if matches!(correction, 90 | 270) {
        (dims.1, dims.0)
    } else {
        dims
    }
}

fn plain_page_payload(result: &ExtractedDocument) -> bool {
    result.formulas.is_empty()
        && result.document.is_none()
        && result.internal_document.is_none()
        && result.elements.is_empty()
        && result.annotations.is_empty()
        && result.uris.is_empty()
        && result.form_fields.is_empty()
        && result.images.is_empty()
        && result.llm_usage.is_empty()
        && result.ocr_internal_document.as_ref().is_none_or(|doc| {
            doc.elements.iter().all(plain_prose_element)
                && doc.tables.is_empty()
                && doc.images.is_empty()
                && doc.relationships.is_empty()
                && doc.uris.is_empty()
                && doc.formulas.is_empty()
                && doc.form_fields.is_empty()
                && doc.diagrams.is_empty()
                && doc.recorded_formulas.is_empty()
                && doc.annotations.is_none()
                && doc.children.is_none()
                && doc.revisions.is_none()
                && doc.prebuilt_pages.is_none()
                && doc.prebuilt_ocr_elements.is_none()
                && doc.supplied_content.is_none()
        })
}

fn plain_prose_element(element: &crate::types::internal::InternalElement) -> bool {
    use crate::ocr::hocr_parser::*;
    matches!(element.kind, ElementKind::OcrText { .. } | ElementKind::Paragraph)
        && element.depth == 0
        && element.layer == crate::types::ContentLayer::Body
        && element.anchor.is_none()
        && element.annotations.is_empty()
        && element.attributes.as_ref().is_none_or(|attributes| {
            attributes.iter().all(|(name, value)| match name.as_str() {
                HOCR_BOLD_FRACTION_ATTRIBUTE | HOCR_ITALIC_FRACTION_ATTRIBUTE => value.parse::<f64>().ok() == Some(0.0),
                HOCR_BLOCK_ID_ATTRIBUTE
                | HOCR_FONT_SIZE_ATTRIBUTE
                | HOCR_TEXT_ANGLE_ATTRIBUTE
                | HOCR_X_HEIGHT_ATTRIBUTE
                | HOCR_X_ASCENDERS_ATTRIBUTE
                | HOCR_X_DESCENDERS_ATTRIBUTE
                | HOCR_BASELINE_SLOPE_ATTRIBUTE
                | HOCR_BASELINE_CONST_ATTRIBUTE
                | HOCR_LINE_FONT_SIZES_ATTRIBUTE
                | HOCR_LINE_X_HEIGHTS_ATTRIBUTE
                | HOCR_FONT_NAME_ATTRIBUTE => true,
                _ => false,
            })
        })
}

fn structured_prose_matches(result: &ExtractedDocument, bands: [&str; 3]) -> bool {
    result.ocr_internal_document.as_ref().is_none_or(|document| {
        document
            .elements
            .iter()
            .flat_map(|element| element.text.split_whitespace())
            .eq(bands.into_iter().flat_map(str::split_whitespace))
    })
}

fn remaining_work(
    tables: [&Table; 2],
    reads: [&ExtractedDocument; 2],
    words: &[OcrElement],
    primary: &[OcrElement],
    limits: &SecurityLimits,
) -> Option<usize> {
    let elements = words.len().saturating_add(primary.len());
    if elements > MAX_PAIR_WORDS {
        return None;
    }
    let mut bytes = reads
        .iter()
        .map(|read| read.content.len())
        .fold(0usize, usize::saturating_add);
    bytes = bytes.saturating_add(structured_bytes(reads[0])?);
    let mut cells = 0usize;
    for table in tables {
        bytes = bytes.saturating_add(crate::table_to_markdown(table).len());
        if table.cells.len() > MAX_CELLS {
            return None;
        }
        for row in &table.cells {
            cells = cells.saturating_add(row.len());
            if cells > MAX_CELLS.min(limits.max_table_cells) {
                return None;
            }
            bytes = row.iter().fold(bytes, |sum, cell| sum.saturating_add(cell.len()));
        }
    }
    bytes = words
        .iter()
        .chain(primary)
        .fold(bytes, |sum, word| sum.saturating_add(word.text.len()));
    if bytes > MAX_BYTES.min(limits.max_content_size) {
        return None;
    }
    MAX_WORK
        .min(limits.max_iterations)
        .checked_sub(elements.saturating_mul(cells.saturating_add(1)).saturating_add(bytes))
}

fn structured_bytes(read: &ExtractedDocument) -> Option<usize> {
    let mut bytes = 0usize;
    if let Some(document) = read.ocr_internal_document.as_ref() {
        if document.elements.len() > MAX_WORDS {
            return None;
        }
        for element in &document.elements {
            bytes = bytes.saturating_add(element.text.len());
            if let Some(attributes) = &element.attributes {
                if attributes.len() > MAX_WORDS {
                    return None;
                }
                bytes = attributes.iter().fold(bytes, |sum, (key, value)| {
                    sum.saturating_add(key.len()).saturating_add(value.len())
                });
            }
        }
    }
    Some(bytes)
}

fn prose_work(prose: &[&OcrElement], primary: &[OcrElement]) -> usize {
    let prose_bytes = prose
        .iter()
        .fold(0usize, |sum, word| sum.saturating_add(word.text.len()));
    let primary_bytes = primary
        .iter()
        .fold(0usize, |sum, word| sum.saturating_add(word.text.len()));
    prose
        .len()
        .saturating_mul(prose.len())
        .saturating_mul(PROSE_WORK_PASSES)
        .saturating_add(primary.len().saturating_mul(prose_bytes))
        .saturating_add(prose.len().saturating_mul(primary_bytes))
}

fn canonical_table_boxes(tables: [&Table; 2], dims: (u32, u32)) -> Option<[BoundingBox; 2]> {
    let [first, second] = tables;
    let boxes = [table_box(first, dims)?, table_box(second, dims)?];
    if boxes[0].y1 >= boxes[1].y0
        || [first, second]
            .iter()
            .any(|table| table_to_markdown(&table.cells).trim() != crate::table_to_markdown(table).trim())
    {
        return None;
    }
    Some(boxes)
}

fn table_box(table: &Table, (width, height): (u32, u32)) -> Option<BoundingBox> {
    let bbox = table.bounding_box?;
    let columns = table.cells.first()?.len();
    (0.0 <= bbox.x0
        && bbox.x0 < bbox.x1
        && bbox.x1 <= f64::from(width)
        && 0.0 <= bbox.y0
        && bbox.y0 < bbox.y1
        && bbox.y1 <= f64::from(height)
        && table.cells.len() >= 3
        && columns >= 2
        && table
            .cells
            .iter()
            .all(|row| row.len() == columns && row.iter().all(|cell| !cell.trim().is_empty())))
    .then_some(bbox)
}

fn exact_table_markdown(result: &ExtractedDocument, first: &Table, second: &Table) -> bool {
    let first = crate::table_to_markdown(first);
    let second = crate::table_to_markdown(second);
    let a = first.trim();
    let b = second.trim();
    !a.is_empty()
        && !b.is_empty()
        && result.content.trim().strip_prefix(a).is_some_and(|tail| {
            let after_space = tail.trim_start();
            tail.len() > after_space.len() && after_space == b
        })
}

type PartitionedWords<'a> = ([Vec<HocrWord>; 2], [Vec<&'a OcrElement>; 3]);

fn partition_words(elements: &[OcrElement], boxes: [BoundingBox; 2], dims: (u32, u32)) -> Option<PartitionedWords<'_>> {
    let mut tables = [Vec::new(), Vec::new()];
    let mut prose = [Vec::new(), Vec::new(), Vec::new()];
    for element in elements.iter().filter(|element| element.level == OcrElementLevel::Word) {
        let rect = iterator_rect(element, dims)?;
        if let Some(index) = boxes.iter().position(|bbox| contains(*bbox, rect)) {
            tables[index].push(iterator_word(element, boxes[index])?);
        } else {
            let band = if rect.y1 <= boxes[0].y0 {
                0
            } else if rect.y0 >= boxes[0].y1 && rect.y1 <= boxes[1].y0 {
                1
            } else if rect.y0 >= boxes[1].y1 {
                2
            } else {
                return None;
            };
            prose[band].push(element);
        }
    }
    Some((tables, prose))
}

fn primary_inside_tables(
    elements: &[OcrElement],
    prose: &[&OcrElement],
    boxes: [BoundingBox; 2],
    dims: (u32, u32),
    correction: u16,
    thresholds: &OcrQualityThresholds,
) -> bool {
    let rotated = boxes.map(|bbox| original_frame(bbox, dims, correction));
    let original_dims = original_dimensions(dims, correction);
    let mut used = std::collections::HashSet::new();
    let mut words = elements
        .iter()
        .filter(|element| element.level == OcrElementLevel::Word)
        .peekable();
    words.peek().is_some()
        && words.all(|word| {
            let Some(rect) = iterator_rect(word, original_dims) else {
                return false;
            };
            if !super::recognition::protected(word, thresholds, minimum_protected_length(thresholds)) {
                return true;
            }
            rotated.iter().any(|table| reads_within(*table, rect))
                || claim_primary_prose(word, rect, prose, dims, correction, &mut used)
        })
}

/// Adds to the accepted turned read each sure word of the page at whose place the turned read has no word.
///
/// The turned read replaces the whole page, and it cannot read a word that stands upright on a page whose
/// tables lie on their side. `original` is the page with the words of both of its reads. A word whose height
/// falls inside a table prints on a line of its own directly after that table, and no cell changes.
pub(super) fn keep_unread_words(
    result: &mut ExtractedDocument,
    original: &ExtractedDocument,
    thresholds: &OcrQualityThresholds,
) {
    let Some((dims, words)) = unread_words(result, original, thresholds) else {
        return;
    };
    let [first, second] = result.tables.as_slice() else {
        return;
    };
    let (Some(boxes), Some(spans)) = (
        canonical_table_boxes([first, second], dims),
        table_spans(&result.content, [first, second]),
    ) else {
        return;
    };
    let ends = [spans[0].start, spans[0].end, spans[1].start, spans[1].end];
    let mut parts = Vec::new();
    let mut from = 0;
    for (slot, end) in ends.into_iter().chain([result.content.len()]).enumerate() {
        let kept = words
            .iter()
            .filter(|(rect, _)| page_slot(*rect, boxes) == slot)
            .map(|(_, word)| word.text.trim());
        // A word inside a table goes directly after it, and a word outside both ends its band.
        let text = result.content[from..end].trim();
        parts.push(text);
        parts.extend(kept);
        from = end;
    }
    result.content = parts
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    if let Some(count) = selected_word_count(result) {
        let added = words
            .iter()
            .map(|(_, word)| word.text.split_whitespace().count())
            .sum::<usize>();
        let count = (count as usize).saturating_add(added);
        result
            .metadata
            .additional
            .insert(crate::types::metadata_keys::WORD_COUNT.into(), count.into());
        if let Some(receipt) = result.ocr_read_receipt.as_mut()
            && matches!(receipt.retained_word_count, RetainedWordCount::Recorded(_))
        {
            receipt.retained_word_count = RetainedWordCount::Recorded(Some(u32::try_from(count).unwrap_or(u32::MAX)));
        }
    }
    if let Some(document) = result.ocr_internal_document.as_mut() {
        for (rect, word) in &words {
            let at = document
                .elements
                .iter()
                .position(|element| element.bbox.is_some_and(|bbox| bbox.y0 > rect.y0))
                .unwrap_or(document.elements.len());
            document.elements.insert(at, line_element(*rect, word));
        }
        document.ocr_text_claimed_by_tables = false;
    }
    result.ocr_elements.extend(words.into_iter().map(|(_, word)| word));
}

/// Words with their boxes, all in one frame.
type PlacedWords = Vec<(BoundingBox, OcrElement)>;

/// The sure words of `original` at whose place `result` has no word, with their boxes in the frame of
/// `result`. Of two readings of one word, the surer one.
fn unread_words(
    result: &ExtractedDocument,
    original: &ExtractedDocument,
    thresholds: &OcrQualityThresholds,
) -> Option<((u32, u32), PlacedWords)> {
    let (dims, correction) = candidate_frame(result, original)?;
    let original_dims = original_dimensions(dims, correction);
    let minimum_length = minimum_protected_length(thresholds);
    let words = |read: &ExtractedDocument| {
        let words = read.ocr_elements.iter();
        words
            .filter(|word| word.level == OcrElementLevel::Word)
            .cloned()
            .collect::<Vec<_>>()
    };
    let read = words(result)
        .iter()
        .filter_map(|word| iterator_rect(word, dims))
        .collect::<Vec<_>>();
    let mut kept = PlacedWords::new();
    for mut word in words(original) {
        if !super::recognition::protected(&word, thresholds, minimum_length) {
            continue;
        }
        let Some(rect) = iterator_rect(&word, original_dims) else {
            continue;
        };
        // The turn that takes the page's frame to the frame of the turned read undoes the opposite turn.
        let rect = original_frame(rect, original_dims, 360 - correction);
        if read.iter().any(|other| overlaps(rect, *other)) {
            continue;
        }
        word.geometry = OcrBoundingGeometry::Rectangle {
            left: rect.x0 as u32,
            top: rect.y0 as u32,
            width: (rect.x1 - rect.x0) as u32,
            height: (rect.y1 - rect.y0) as u32,
        };
        match kept.iter_mut().find(|(other, _)| overlaps(rect, *other)) {
            Some(held) if held.1.confidence.recognition < word.confidence.recognition => *held = (rect, word),
            Some(_) => {}
            None => kept.push((rect, word)),
        }
    }
    kept.sort_by(|(a, _), (b, _)| a.y0.total_cmp(&b.y0).then(a.x0.total_cmp(&b.x0)));
    (!kept.is_empty()).then_some((dims, kept))
}

fn overlaps(a: BoundingBox, b: BoundingBox) -> bool {
    a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1
}

/// Where a word goes: above the tables, in the first table, between them, in the second one, or below them.
fn page_slot(rect: BoundingBox, boxes: [BoundingBox; 2]) -> usize {
    let middle = (rect.y0 + rect.y1) / 2.0;
    [boxes[0].y0, boxes[0].y1, boxes[1].y0, boxes[1].y1]
        .into_iter()
        .filter(|edge| middle > *edge)
        .count()
}

/// The parts of `content` that hold the two tables: their Markdown, or their cell words in reading order.
fn table_spans(content: &str, tables: [&Table; 2]) -> Option<[std::ops::Range<usize>; 2]> {
    let marks = tables.map(crate::table_to_markdown);
    let markdown = |mark: &str, from: usize| {
        let start = from + content[from..].find(mark.trim())?;
        Some(start..start + mark.trim().len())
    };
    if let Some(first) = markdown(&marks[0], 0) {
        let second = markdown(&marks[1], first.end)?;
        return Some([first, second]);
    }
    let count = table_words(tables[0]).count();
    let last = content.split_whitespace().nth(count.checked_sub(1)?)?;
    let end = last.as_ptr() as usize - content.as_ptr() as usize + last.len();
    let next = end + content[end..].find(|sign: char| !sign.is_whitespace())?;
    Some([0..end, next..content.len()])
}

fn line_element(rect: BoundingBox, word: &OcrElement) -> InternalElement {
    let mut element = InternalElement::text(
        ElementKind::OcrText {
            level: OcrElementLevel::Block,
        },
        word.text.trim(),
        0,
    );
    element.bbox = Some(rect);
    element.ocr_geometry = Some(word.geometry.clone());
    element.ocr_confidence = Some(word.confidence.clone());
    element.page = Some(word.page_number);
    element
}

fn minimum_protected_length(thresholds: &OcrQualityThresholds) -> usize {
    thresholds
        .min_meaningful_word_len
        .min(super::recognition::MIN_UNIT_LETTERS)
}

fn contains(outer: BoundingBox, inner: BoundingBox) -> bool {
    outer.x0 <= inner.x0 && inner.x1 <= outer.x1 && outer.y0 <= inner.y0 && inner.y1 <= outer.y1
}

/// Whether the page's own read has a word in `table`, whose box is the hull of the words of the turned read.
/// The two reads can place one edge a few pixels apart, so the word can reach over it by a quarter of its
/// shorter side. ~keep
fn reads_within(table: BoundingBox, word: BoundingBox) -> bool {
    let slack = (word.x1 - word.x0).min(word.y1 - word.y0) / 4.0;
    let grown = BoundingBox {
        x0: table.x0 - slack,
        y0: table.y0 - slack,
        x1: table.x1 + slack,
        y1: table.y1 + slack,
    };
    contains(grown, word)
}

fn original_frame(bbox: BoundingBox, dims: (u32, u32), correction: u16) -> BoundingBox {
    let undo = |x, y| undo_auto_rotate_point(x, y, correction, f64::from(dims.0), f64::from(dims.1));
    let (x0, y0) = undo(bbox.x0, bbox.y0);
    let (x1, y1) = undo(bbox.x1, bbox.y1);
    BoundingBox {
        x0: x0.min(x1),
        y0: y0.min(y1),
        x1: x0.max(x1),
        y1: y0.max(y1),
    }
}

fn claim_primary_prose(
    primary: &OcrElement,
    rect: BoundingBox,
    prose: &[&OcrElement],
    dims: (u32, u32),
    correction: u16,
    used: &mut std::collections::HashSet<usize>,
) -> bool {
    let center_inside = |outer: BoundingBox, inner: BoundingBox| {
        (outer.x0..=outer.x1).contains(&((inner.x0 + inner.x1) / 2.0))
            && (outer.y0..=outer.y1).contains(&((inner.y0 + inner.y1) / 2.0))
    };
    let mut matching = prose.iter().enumerate().filter(|(_, word)| {
        if primary.page_number != word.page_number || !primary.text.split_whitespace().eq(word.text.split_whitespace())
        {
            return false;
        }
        iterator_rect(word, dims).is_some_and(|candidate| {
            let candidate = original_frame(candidate, dims, correction);
            center_inside(rect, candidate) && center_inside(candidate, rect)
        })
    });
    let Some((at, _)) = matching.next() else { return false };
    matching.next().is_none() && used.insert(at)
}

fn prose_bands<'a>(result: &'a ExtractedDocument, tables: [&Table; 2]) -> Option<[&'a str; 3]> {
    let cell_words = tables
        .iter()
        .flat_map(|table| table.cells.iter().flatten().flat_map(|cell| cell.split_whitespace()));
    let content = result.content.trim();
    let bands =
        if cell_words.clone().eq(content.split_whitespace()) || exact_table_markdown(result, tables[0], tables[1]) {
            ["", "", ""]
        } else {
            let marks = [crate::table_to_markdown(tables[0]), crate::table_to_markdown(tables[1])];
            let (above, rest) = content.split_once(marks[0].trim())?;
            let (between, below) = rest.split_once(marks[1].trim())?;
            [above, between, below]
        };
    let count = cell_words.count() + bands.iter().map(|text| text.split_whitespace().count()).sum::<usize>();
    (usize::try_from(selected_word_count(result)?).ok()? == count).then_some(bands)
}

fn flattened_page(tables: [&Table; 2], bands: [&str; 3]) -> String {
    bands[0]
        .split_whitespace()
        .chain(table_words(tables[0]))
        .chain(bands[1].split_whitespace())
        .chain(table_words(tables[1]))
        .chain(bands[2].split_whitespace())
        .collect::<Vec<_>>()
        .join(" ")
}

fn table_words(table: &Table) -> impl Iterator<Item = &str> {
    table.cells.iter().flatten().flat_map(|cell| cell.split_whitespace())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr_metadata_keys::{OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY};

    fn two_table_candidate() -> (ExtractedDocument, ExtractedDocument) {
        let mut candidate = super::super::tests::table_candidate();
        std::sync::Arc::make_mut(&mut candidate.tables[0]).page_number = 1;
        let mut second = candidate.tables[0].clone();
        let bounds = std::sync::Arc::make_mut(&mut second).bounding_box.as_mut().unwrap();
        bounds.y0 += 180.;
        bounds.y1 += 180.;
        candidate.tables.push(second);
        candidate.content = format!("{} {}", candidate.content, candidate.content);
        candidate
            .metadata
            .additional
            .insert(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(), 400.into());
        candidate.metadata.additional.insert("word_count".into(), 18.into());
        let words = &mut candidate.ocr_elements;
        for word in words.iter_mut() {
            word.page_number = 1;
        }
        let mut lower = words.clone();
        for word in &mut lower {
            if let OcrBoundingGeometry::Rectangle { top, .. } = &mut word.geometry {
                *top += 180;
            }
        }
        words.extend(lower);
        let mut supported = words[0].clone();
        supported.text = "49".into();
        supported.confidence.recognition = 0.95;
        supported.geometry = OcrBoundingGeometry::Rectangle {
            left: 300,
            top: 70,
            width: 10,
            height: 10,
        };
        let mut primary = ExtractedDocument {
            content: "49".into(),
            ocr_elements: vec![supported],
            ..Default::default()
        };
        primary
            .metadata
            .additional
            .insert(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(), 400.into());
        primary
            .metadata
            .additional
            .insert(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(), 200.into());
        primary.metadata.additional.insert("word_count".into(), 1.into());
        (candidate, primary)
    }

    #[test]
    fn half_turn_two_table_pages_use_their_unswapped_original_dimensions() {
        let (mut candidate, mut primary) = two_table_candidate();
        candidate.metadata.additional.insert(
            crate::ocr_metadata_keys::OCR_ORIENTATION_DEGREES_METADATA_KEY.into(),
            180.into(),
        );
        for table in &mut primary.metadata.additional {
            let _ = table;
        }
        primary
            .metadata
            .additional
            .insert(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(), 200.into());
        primary
            .metadata
            .additional
            .insert(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(), 400.into());
        primary.ocr_elements[0].geometry = OcrBoundingGeometry::Rectangle {
            left: 30,
            top: 300,
            width: 10,
            height: 10,
        };
        assert_eq!(candidate_frame(&candidate, &primary), Some(((200, 400), 180)));
        assert_eq!(original_dimensions((200, 400), 180), (200, 400));
        assert_eq!(original_dimensions((200, 400), 90), (400, 200));
        assert_eq!(
            complete_text(&candidate, &primary, &Default::default(), &Default::default(), 0.5).as_deref(),
            Some(candidate.content.as_str())
        );
    }

    #[test]
    fn protects_credible_primary_words_outside_both_rotated_tables() {
        let (candidate, mut primary) = two_table_candidate();
        let prove = |primary: &ExtractedDocument| {
            complete_text(&candidate, primary, &Default::default(), &Default::default(), 0.5)
        };
        assert_eq!(prove(&primary).as_deref(), Some(candidate.content.as_str()));
        let word = &mut primary.ocr_elements[0];
        let OcrBoundingGeometry::Rectangle { left, .. } = &mut word.geometry else {
            unreachable!()
        };
        *left = 200;
        assert_eq!(prove(&primary), None);
        primary.ocr_elements[0].confidence.recognition = 0.10;
        assert_eq!(prove(&primary).as_deref(), Some(candidate.content.as_str()));
        primary
            .metadata
            .additional
            .insert(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(), 201.into());
        assert_eq!(prove(&primary), None);
    }

    /// A merged primary: the first read's word "49" and a word that only the second read saw.
    fn merged_primary(second_read_word: &str) -> ExtractedDocument {
        use crate::types::internal::{ElementKind, InternalDocument, InternalElement, OCR_HEADING_TEXT_ATTRIBUTE};
        let (_, mut primary) = two_table_candidate();
        primary.content = format!("49 {second_read_word}");
        let mut element = InternalElement::text(ElementKind::Paragraph, primary.content.clone(), 0);
        element.attributes = Some(
            [(OCR_HEADING_TEXT_ATTRIBUTE.to_owned(), "49".to_owned())]
                .into_iter()
                .collect(),
        );
        let mut document = InternalDocument::new("ocr");
        document.push_element(element);
        primary.ocr_internal_document = Some(document);
        primary
    }

    #[test]
    fn a_rotated_read_does_not_owe_the_second_read_word_of_the_merged_primary() {
        let (candidate, _) = two_table_candidate();
        let prove = |primary: &ExtractedDocument, candidate: &ExtractedDocument| {
            complete_text(candidate, primary, &Default::default(), &Default::default(), 0.5)
        };
        let mut plain = merged_primary("77");
        plain.ocr_internal_document = None;
        plain.content = "49".into();
        assert!(prove(&plain, &candidate).is_some(), "the unmerged primary is covered");
        assert_eq!(
            prove(&merged_primary("77"), &candidate).as_deref(),
            Some(candidate.content.as_str()),
            "the candidate holds no \"77\", a word only the second read saw, and does not owe it"
        );
        assert_eq!(
            prove(&merged_primary("Cash"), &candidate).as_deref(),
            Some(candidate.content.as_str()),
            "the candidate holds the second read's word"
        );
    }

    /// A sure word of the sideways page at `turned`, a place in the frame of the turned read.
    fn sideways_word(text: &str, turned: [u32; 2]) -> OcrElement {
        let (_, mut primary) = two_table_candidate();
        let mut word = primary.ocr_elements.remove(0);
        word.text = text.into();
        // The page is 200 wide once turned by 90 degrees; every word of these tests is 10 by 10.
        word.geometry = OcrBoundingGeometry::Rectangle {
            left: turned[1],
            top: 190 - turned[0],
            width: 10,
            height: 10,
        };
        word
    }

    /// `both_reads` with so many lines of its second read that the page with both reads refuses the turned read.
    fn primary_with(first: Vec<OcrElement>, second: Vec<OcrElement>) -> ExtractedDocument {
        let mut merged = both_reads(first, second);
        let elements = &mut merged.ocr_elements;
        let line = OcrElement {
            level: OcrElementLevel::Line,
            ..elements[0].clone()
        };
        elements.extend(vec![line; MAX_WORDS]);
        merged
    }

    /// The primary whose first read holds `first` and whose unbinarized second read adds `second`.
    fn both_reads(first: Vec<OcrElement>, second: Vec<OcrElement>) -> ExtractedDocument {
        let content = |words: &[OcrElement]| {
            words
                .iter()
                .map(|word| word.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let (_, mut first_read) = two_table_candidate();
        first_read.content = content(&first);
        first_read
            .metadata
            .additional
            .insert("word_count".into(), first.len().into());
        first_read.ocr_elements = first;
        let mut merged = first_read.clone();
        merged.ocr_elements.extend(second);
        merged.content = content(&merged.ocr_elements);
        merged.ocr_first_read = Some(Box::new(first_read));
        merged
    }

    const UPPER: &str = "Cash 100 31,290 Rent 107 77,078 Fuel 114 71,433";
    /// A place inside the upper table where no word of the turned read stands.
    const GAP: [u32; 2] = [130, 80];
    /// The place of the cell word "107" of the upper table.
    const ON_CELL: [u32; 2] = [55, 80];

    #[test]
    fn a_sure_word_of_either_read_that_the_turned_read_misses_prints_after_its_table() {
        let (mut candidate, _) = two_table_candidate();
        let mut receipt = crate::ocr_receipt::OcrReadReceipt::from_metadata(&candidate.metadata);
        receipt.retained_word_count = RetainedWordCount::Recorded(Some(18));
        candidate.ocr_read_receipt = Some(receipt);
        let known = || sideways_word("107", ON_CELL);
        for primary in [
            primary_with(vec![known(), sideways_word("482", GAP)], vec![]),
            primary_with(vec![known()], vec![sideways_word("482", GAP)]),
        ] {
            let selected = select(candidate.clone(), primary);
            assert!(adopted(&selected));
            assert_eq!(selected.content, format!("{UPPER}\n\n482\n\n{UPPER}"));
            assert_eq!(selected.metadata.additional["word_count"], 19);
            assert_eq!(selected_word_count(&selected), Some(19));
            for (table, turned) in selected.tables.iter().zip(&candidate.tables) {
                assert_eq!(table.cells, turned.cells, "no cell changes");
            }
        }
    }

    /// The acceptance counts a word inside the outline of a table, or a little over its edge, as covered.
    /// Neither word has a cell (#5162).
    #[test]
    fn a_missed_word_prints_after_its_table_when_both_reads_accept_the_turned_read() {
        let (candidate, _) = two_table_candidate();
        // The upper table ends at 180, and the second word at 182.
        for place in [GAP, [172, 80]] {
            let primary = both_reads(vec![sideways_word("107", ON_CELL), sideways_word("482", place)], vec![]);
            let selected = select(candidate.clone(), primary);
            assert!(adopted(&selected));
            assert_eq!(selected.content, format!("{UPPER}\n\n482\n\n{UPPER}"), "{place:?}");
            for (table, turned) in selected.tables.iter().zip(&candidate.tables) {
                assert_eq!(table.cells, turned.cells, "no cell changes");
            }
        }
    }

    #[test]
    fn a_word_at_whose_place_the_turned_read_has_a_word_does_not_print_again() {
        let (candidate, _) = two_table_candidate();
        for text in ["107", "A107"] {
            let primary = primary_with(vec![sideways_word("100", [55, 50])], vec![sideways_word(text, ON_CELL)]);
            let selected = select(candidate.clone(), primary);
            assert!(adopted(&selected));
            assert_eq!(
                selected.content, candidate.content,
                "the turned read's word stands for {text}"
            );
        }
    }

    #[test]
    fn an_unsure_word_that_the_turned_read_misses_does_not_print() {
        let (candidate, _) = two_table_candidate();
        let mut unsure = sideways_word("482", GAP);
        unsure.confidence.recognition = 0.10;
        let selected = select(
            candidate.clone(),
            primary_with(vec![sideways_word("107", ON_CELL)], vec![unsure]),
        );
        assert!(adopted(&selected));
        assert_eq!(selected.content, candidate.content);
    }

    #[test]
    fn two_readings_of_one_missed_word_print_the_surer_one() {
        let (candidate, _) = two_table_candidate();
        let mut worse = sideways_word("A482", GAP);
        worse.confidence.recognition = 0.80;
        let selected = select(candidate, primary_with(vec![worse], vec![sideways_word("482", GAP)]));
        assert_eq!(selected.content, format!("{UPPER}\n\n482\n\n{UPPER}"));
    }

    #[test]
    fn a_missed_word_outside_both_tables_prints_in_its_band() {
        let (mut candidate, _) = two_table_candidate();
        let tables = [0, 1].map(|at| crate::table_to_markdown(&candidate.tables[at]).trim().to_owned());
        candidate.content = tables.join("\n\n");
        let outside = [("Above", [30, 10]), ("Between", [30, 180]), ("Below", [30, 370])];
        let second = outside.map(|(text, turned)| sideways_word(text, turned)).to_vec();
        let selected = select(candidate, primary_with(vec![sideways_word("107", ON_CELL)], second));
        assert!(adopted(&selected));
        let [upper, lower] = tables;
        assert_eq!(
            selected.content,
            format!("Above\n\n{upper}\n\nBetween\n\n{lower}\n\nBelow")
        );
    }

    #[test]
    fn a_missed_word_enters_every_representation_of_the_page() {
        use crate::types::internal::InternalDocument;
        let (mut candidate, _) = two_table_candidate();
        let mut document = InternalDocument::new("ocr");
        document.ocr_text_claimed_by_tables = true;
        candidate.ocr_internal_document = Some(document);
        let primary = primary_with(vec![sideways_word("107", ON_CELL)], vec![sideways_word("482", GAP)]);
        let config = crate::core::config::OcrConfig {
            element_config: Some(crate::types::OcrElementConfig {
                include_elements: true,
                min_level: OcrElementLevel::Word,
                ..Default::default()
            }),
            ..Default::default()
        };
        let selected = select_with(candidate, primary, &config);
        let document = selected.ocr_internal_document.as_ref().unwrap();
        assert!(
            !document.ocr_text_claimed_by_tables,
            "the page holds text outside its cells"
        );
        let [line] = document.elements.as_slice() else {
            panic!("one line, not {}", document.elements.len());
        };
        assert_eq!((line.text.as_str(), line.page), ("482", Some(1)));
        let bbox = line.bbox.unwrap();
        assert_eq!([bbox.x0, bbox.y0, bbox.x1, bbox.y1], [130., 80., 140., 90.]);
        let words = selected.ocr_elements;
        let word = words
            .iter()
            .find(|word| word.text == "482")
            .expect("the word is an element");
        assert_eq!(
            word.geometry.to_aabb(),
            (130, 80, 10, 10),
            "in the frame of the turned read"
        );
    }

    fn select(candidate: ExtractedDocument, primary: ExtractedDocument) -> ExtractedDocument {
        select_with(candidate, primary, &crate::core::config::OcrConfig::default())
    }

    fn select_with(
        candidate: ExtractedDocument,
        primary: ExtractedDocument,
        config: &crate::core::config::OcrConfig,
    ) -> ExtractedDocument {
        let retry = super::super::OrientationRetry::new(
            &crate::core::config::ExtractionConfig::default(),
            crate::core::config::OcrQualityThresholds::default(),
        );
        retry
            .select_implicit(
                Ok(candidate),
                primary,
                config,
                crate::plugins::ConfidenceSemantics::Legibility { scale_max: 100.0 },
                0.5,
            )
            .unwrap()
    }

    fn adopted(selected: &ExtractedDocument) -> bool {
        selected.tables.len() == 2
    }

    fn unmerged_primary() -> ExtractedDocument {
        let mut plain = merged_primary("77");
        plain.ocr_internal_document = None;
        plain.content = "49".into();
        plain
    }

    #[test]
    fn a_page_the_classifier_turned_adopts_the_read_that_holds_the_second_read_word() {
        let (candidate, _) = two_table_candidate();
        assert!(adopted(&select(candidate.clone(), merged_primary("Cash"))));
        assert!(adopted(&select(candidate, unmerged_primary())));
    }

    #[test]
    fn a_page_the_classifier_turned_does_not_owe_the_garble_of_the_merged_second_read() {
        let (candidate, _) = two_table_candidate();
        let selected = select(candidate, merged_primary("77"));
        assert!(
            adopted(&selected),
            "the candidate holds no \"77\", a word only the second read saw"
        );
    }

    #[test]
    fn a_confident_first_read_word_outside_both_tables_still_refuses_the_read() {
        let (candidate, _) = two_table_candidate();
        let mut primary = merged_primary("77");
        let mut outside = primary.ocr_elements[0].clone();
        outside.confidence.recognition = 0.95;
        outside.text = "88".into();
        let OcrBoundingGeometry::Rectangle { left, .. } = &mut outside.geometry else {
            unreachable!()
        };
        *left = 200;
        primary.ocr_elements.push(outside);
        primary.content = "49 88 77".into();
        primary.metadata.additional.insert("word_count".into(), 2.into());
        assert!(!adopted(&select(candidate, primary)));
    }

    /// A page that gained a sure word outside both tables, and more lines than the check takes, from its
    /// unbinarized second read.
    fn unbinarized_primary() -> ExtractedDocument {
        let first_read = unmerged_primary();
        let mut merged = first_read.clone();
        let elements = &mut merged.ocr_elements;
        let mut added = elements[0].clone();
        added.text = "Final".into();
        let OcrBoundingGeometry::Rectangle { left, .. } = &mut added.geometry else {
            unreachable!()
        };
        *left = 200;
        let line = OcrElement {
            level: OcrElementLevel::Line,
            ..added.clone()
        };
        elements.push(added);
        elements.extend(vec![line; MAX_WORDS]);
        merged.content = "49 Final".into();
        merged.ocr_first_read = Some(Box::new(first_read));
        merged
    }

    #[test]
    fn a_turned_page_is_checked_as_its_first_read_left_it() {
        let (candidate, _) = two_table_candidate();
        assert!(adopted(&select(candidate.clone(), unbinarized_primary())));
        let mut alone = unbinarized_primary();
        alone.ocr_first_read = None;
        assert!(
            !adopted(&select(candidate, alone)),
            "the words of the second read refuse the turned read"
        );
    }

    #[test]
    fn a_page_that_is_not_turned_keeps_the_words_of_its_second_read() {
        let (mut candidate, _) = two_table_candidate();
        candidate
            .metadata
            .additional
            .remove(crate::ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY);
        let primary = unbinarized_primary();
        let kept = select(candidate, primary.clone());
        assert_eq!(
            serde_json::to_string(&kept).unwrap(),
            serde_json::to_string(&primary).unwrap()
        );
        assert_eq!(kept.content, "49 Final");
    }

    #[test]
    fn a_page_without_a_classifier_correction_adopts_nothing_whatever_the_second_read_holds() {
        let (mut candidate, _) = two_table_candidate();
        candidate
            .metadata
            .additional
            .remove(crate::ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY);
        assert!(!adopted(&select(candidate.clone(), unmerged_primary())));
        assert!(!adopted(&select(candidate, merged_primary("77"))));
    }

    #[test]
    fn a_merged_page_whose_content_no_evidence_explains_is_still_refused() {
        // The primary holds a content word that neither an iterator word nor the second read backs, so the
        // coverage check of the two-table read refuses it, garble or not.
        let (candidate, _) = two_table_candidate();
        let mut primary = merged_primary("77");
        primary.content = "49 77 ZZ".into();
        assert!(!adopted(&select(candidate, primary)));
    }

    #[test]
    fn table_only_reads_do_not_pay_for_absent_prose_matching() {
        let (candidate, mut primary) = two_table_candidate();
        let word = primary.ocr_elements[0].clone();
        primary.ocr_elements = vec![word; 600];
        primary.content = vec!["49"; 600].join(" ");
        primary.metadata.additional.insert("word_count".into(), 600.into());
        assert_eq!(
            complete_text(&candidate, &primary, &Default::default(), &Default::default(), 0.5).as_deref(),
            Some(candidate.content.as_str()),
            "bounded primary table evidence needs no quadratic prose search"
        );
    }

    fn covering_primary(content: &str, evidence: &[&str]) -> ExtractedDocument {
        let (_, mut primary) = two_table_candidate();
        let template = primary.ocr_elements[0].clone();
        primary.ocr_elements = evidence
            .iter()
            .map(|text| {
                let mut word = template.clone();
                word.text = (*text).into();
                word
            })
            .collect();
        primary.content = content.into();
        let reported = content.split_whitespace().count();
        primary.metadata.additional.insert("word_count".into(), reported.into());
        primary
    }

    #[test]
    fn covering_primary_counts_tokens_and_bounds_the_extra_iterator_words() {
        use super::super::recognition::primary_covers_output;
        let four = ["aa", "bb", "cc", "dd"];
        assert!(primary_covers_output(&covering_primary("aa bb cc dd", &four)));
        let at_cap = ["aa", "bb", "cc", "dd", "zz"];
        assert!(primary_covers_output(&covering_primary("aa bb cc dd", &at_cap)));
        let over_cap = ["aa", "bb", "cc", "dd", "zz", "yy"];
        assert!(!primary_covers_output(&covering_primary("aa bb cc dd", &over_cap)));
        let mut under_reported = covering_primary("aa bb cc dd", &four);
        under_reported.metadata.additional.insert("word_count".into(), 5.into());
        assert!(!primary_covers_output(&under_reported));
        let mut missing = covering_primary("aa bb cc dd", &four);
        missing.content = "aa bb cc ee".into();
        assert!(!primary_covers_output(&missing));
        let duplicate = covering_primary("aa aa bb cc", &["aa", "bb", "cc", "dd"]);
        assert!(
            !primary_covers_output(&duplicate),
            "a repeated token needs a repeated word"
        );
        assert!(primary_covers_output(&covering_primary(
            "aa aa bb cc",
            &["aa", "aa", "bb", "cc"]
        )));
    }

    #[test]
    fn a_confident_primary_word_outside_both_tables_still_blocks_a_covered_read() {
        let (candidate, mut primary) = two_table_candidate();
        let prove = |primary: &ExtractedDocument| {
            complete_text(&candidate, primary, &Default::default(), &Default::default(), 0.5)
        };
        let mut outside = primary.ocr_elements[0].clone();
        outside.confidence.recognition = 0.95;
        outside.text = "77".into();
        let OcrBoundingGeometry::Rectangle { left, .. } = &mut outside.geometry else {
            unreachable!()
        };
        *left = 200;
        primary.content = "49 77".into();
        primary.metadata.additional.insert("word_count".into(), 2.into());
        primary.ocr_elements.push(outside);
        assert_eq!(prove(&primary), None);
    }

    /// The noise word `AM` of a page on its side reached 3 pixels over the edge of a table and refused the
    /// 400 words of the turned read.
    #[test]
    fn a_word_that_reaches_a_little_over_a_table_edge_is_a_word_of_the_table() {
        let bbox = |x0, y0, x1, y1| BoundingBox { x0, y0, x1, y1 };
        let table = bbox(1808.0, 572.0, 2984.0, 2392.0);
        assert!(reads_within(table, bbox(2892.0, 1213.0, 2987.0, 1255.0)));
        assert!(
            !reads_within(table, bbox(2902.0, 1213.0, 2997.0, 1255.0)),
            "13 of 42 pixels"
        );
        assert!(
            !reads_within(table, bbox(2990.0, 1213.0, 3085.0, 1255.0)),
            "beside the table"
        );
        assert!(
            !reads_within(table, bbox(2000.0, 520.0, 2095.0, 562.0)),
            "above the table"
        );
    }

    #[test]
    fn table_boxes_must_have_positive_vertical_separation() {
        let (mut candidate, _) = two_table_candidate();
        let boxes = |candidate: &ExtractedDocument| {
            canonical_table_boxes([&candidate.tables[0], &candidate.tables[1]], (200, 400))
                .map(|[first, second]| (first.y1, second.y0))
        };
        assert_eq!(boxes(&candidate), Some((160.0, 220.0)));
        std::sync::Arc::make_mut(&mut candidate.tables[1])
            .bounding_box
            .as_mut()
            .unwrap()
            .y0 = 160.0;
        assert_eq!(boxes(&candidate), None);
    }

    #[test]
    fn refuses_overlapping_tables_unowned_candidate_words_and_exhausted_budget() {
        let (candidate, primary) = two_table_candidate();
        let prove = |candidate: &ExtractedDocument, limits: &SecurityLimits| {
            complete_text(candidate, &primary, &Default::default(), limits, 0.5)
        };
        assert!(prove(&candidate, &Default::default()).is_some());

        let mut overlap = candidate.clone();
        std::sync::Arc::make_mut(&mut overlap.tables[1])
            .bounding_box
            .as_mut()
            .unwrap()
            .y0 = 150.;
        assert_eq!(prove(&overlap, &Default::default()), None);
        let mut foreign_word = candidate.clone();
        foreign_word.ocr_elements[0].page_number = 2;
        assert_eq!(prove(&foreign_word, &Default::default()), None);
        let mut displaced = candidate.clone();
        let word = &mut displaced.ocr_elements[0];
        let OcrBoundingGeometry::Rectangle { top, .. } = &mut word.geometry else {
            unreachable!()
        };
        *top += 180;
        assert_eq!(prove(&displaced, &Default::default()), None);
        let mut forged_markdown = candidate.clone();
        std::sync::Arc::make_mut(&mut forged_markdown.tables[0]).has_header = false;
        forged_markdown.content = format!(
            "{}\n\n{}",
            crate::table_to_markdown(&forged_markdown.tables[0]),
            crate::table_to_markdown(&forged_markdown.tables[1])
        );
        assert_eq!(prove(&forged_markdown, &Default::default()), None);
        let tight = SecurityLimits {
            max_table_cells: 11,
            ..Default::default()
        };
        assert_eq!(prove(&candidate, &tight), None);
    }

    #[test]
    fn implicit_retry_uses_the_callers_two_table_work_limit() {
        use crate::extractors::pdf::ocr::orientation_retry::OrientationRetry;
        use crate::plugins::ConfidenceSemantics;
        let (candidate, primary) = two_table_candidate();
        let select = |config: &crate::core::config::OcrConfig| {
            OrientationRetry::new(&Default::default(), Default::default())
                .select_implicit(
                    Ok(candidate.clone()),
                    primary.clone(),
                    config,
                    ConfidenceSemantics::Legibility { scale_max: 100.0 },
                    0.5,
                )
                .unwrap()
        };
        let accepted = select(&Default::default());
        // The turned read has no word at the place of the upright "49", so that word is kept.
        assert_eq!(accepted.content, format!("{UPPER}\n\n{UPPER}\n\n49"));
        assert_eq!(accepted.tables.len(), 2);
        let tight = crate::core::config::OcrConfig {
            security_limits: Some(SecurityLimits {
                max_iterations: 1,
                ..Default::default()
            }),
            ..Default::default()
        };
        let refused = select(&tight);
        assert_eq!(refused.content, primary.content);
        assert_eq!(refused.tables.len(), 0);
    }

    #[test]
    fn selector_keeps_primary_with_unproved_counts_rich_content_or_boundary_crossing() {
        use crate::extractors::pdf::ocr::orientation_retry::OrientationRetry;
        use crate::plugins::ConfidenceSemantics;
        let (candidate, primary) = two_table_candidate();
        let select = |primary| {
            OrientationRetry::new(&Default::default(), Default::default())
                .select_implicit(
                    Ok(candidate.clone()),
                    primary,
                    &Default::default(),
                    ConfidenceSemantics::Legibility { scale_max: 100.0 },
                    0.5,
                )
                .unwrap()
        };
        assert_eq!(select(primary.clone()).tables.len(), 2);
        let mut incomplete = primary.clone();
        incomplete.metadata.additional.insert("word_count".into(), 2.into());
        let mut rich = primary.clone();
        let mut document = crate::extractors::pdf::ocr::document::flat_ocr_page_document("49");
        document.elements[0].anchor = Some("retained-link-target".into());
        rich.ocr_internal_document = Some(document);
        let mut crosses = primary.clone();
        crosses.ocr_elements[0].geometry = OcrBoundingGeometry::Rectangle {
            left: 215,
            top: 70,
            width: 12,
            height: 10,
        };
        let mut incomplete_iterator = primary;
        incomplete_iterator.ocr_elements = Vec::new();
        for unproved in [incomplete, rich, crosses, incomplete_iterator] {
            let result = select(unproved);
            assert!(result.tables.is_empty());
            assert_eq!(result.content, "49");
        }
    }

    #[test]
    fn scales_both_recovered_table_boxes_into_the_same_raster() {
        let (mut candidate, _) = two_table_candidate();
        assert!(super::super::scale_recovered_table_to_raster(
            &mut candidate,
            (100, 100)
        ));
        let boxes = candidate
            .tables
            .iter()
            .map(|table| table.bounding_box.unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            boxes,
            [
                BoundingBox {
                    x0: 10.,
                    y0: 10.,
                    x1: 90.,
                    y1: 40.
                },
                BoundingBox {
                    x0: 10.,
                    y0: 55.,
                    x1: 90.,
                    y1: 85.
                },
            ]
        );
    }

    fn mixed_two_table_candidate() -> (ExtractedDocument, ExtractedDocument) {
        let (mut candidate, mut primary) = two_table_candidate();
        let markdowns = [
            crate::table_to_markdown(&candidate.tables[0]),
            crate::table_to_markdown(&candidate.tables[1]),
        ];
        candidate.content = format!(
            "Overview 7\n\n{}\n\nSubtotal 8\n\n{}\n\nBalance 9",
            markdowns[0].trim(),
            markdowns[1].trim()
        );
        candidate.metadata.additional.insert("word_count".into(), 24.into());
        let prototype = candidate.ocr_elements[0].clone();
        for (text, left, top) in [
            ("Overview", 30, 10),
            ("7", 60, 10),
            ("Subtotal", 30, 180),
            ("8", 60, 180),
            ("Balance", 30, 370),
            ("9", 60, 370),
        ] {
            let mut word = prototype.clone();
            word.text = text.into();
            word.geometry = OcrBoundingGeometry::Rectangle {
                left,
                top,
                width: 10,
                height: 10,
            };
            candidate.ocr_elements.push(word);
        }
        let mut heading = prototype;
        heading.text = "Overview".into();
        heading.confidence.recognition = 0.95;
        heading.geometry = OcrBoundingGeometry::Rectangle {
            left: 10,
            top: 160,
            width: 10,
            height: 10,
        };
        primary.ocr_elements.push(heading);
        primary.content = "49 Overview".into();
        primary.metadata.additional.insert("word_count".into(), 2.into());
        (candidate, primary)
    }

    #[test]
    fn mixed_two_tables_prove_prose_above_between_and_below_the_grids() {
        let (candidate, primary) = mixed_two_table_candidate();
        assert_eq!(
            complete_text(&candidate, &primary, &Default::default(), &Default::default(), 0.5).as_deref(),
            Some(
                "Overview 7 Cash 100 31,290 Rent 107 77,078 Fuel 114 71,433 Subtotal 8 Cash 100 31,290 Rent 107 77,078 Fuel 114 71,433 Balance 9"
            )
        );
    }

    #[test]
    fn mixed_two_tables_keep_only_matching_plain_ocr_prose_payload() {
        use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
        let (mut candidate, primary) = mixed_two_table_candidate();
        let mut document = InternalDocument::new("ocr");
        for text in ["Overview 7", "Subtotal 8", "Balance 9"] {
            document.push_element(InternalElement::text(
                ElementKind::OcrText {
                    level: OcrElementLevel::Block,
                },
                text,
                0,
            ));
        }
        candidate.ocr_internal_document = Some(document);
        let prove =
            |read: &ExtractedDocument| complete_text(read, &primary, &Default::default(), &Default::default(), 0.5);
        assert!(
            prove(&candidate).is_some(),
            "independently owned plain prose remains structured"
        );
        let mut changed = candidate.clone();
        changed.ocr_internal_document.as_mut().unwrap().elements[0].text = "Other 7".into();
        assert!(prove(&changed).is_none(), "all output representations must agree");
        let mut anchored = candidate.clone();
        anchored.ocr_internal_document.as_mut().unwrap().elements[0].anchor = Some("owned-anchor".into());
        assert!(
            prove(&anchored).is_none(),
            "rich payload cannot use the plain-prose proof"
        );
    }

    #[test]
    fn mixed_two_tables_refuse_unowned_missing_crossing_and_reordered_prose() {
        let (candidate, primary) = mixed_two_table_candidate();
        let prove = |candidate: &ExtractedDocument| {
            complete_text(candidate, &primary, &Default::default(), &Default::default(), 0.5)
        };
        assert!(
            prove(&candidate).is_some(),
            "valid mixed evidence must reach the guards"
        );
        let mut reordered = candidate.clone();
        reordered.content = reordered.content.replace("Overview 7", "7 Overview");
        let mut missing = candidate.clone();
        missing.ocr_elements.retain(|word| word.text != "Subtotal");
        let mut crossing = candidate.clone();
        let word = crossing
            .ocr_elements
            .iter_mut()
            .find(|word| word.text == "Subtotal")
            .unwrap();
        word.geometry = OcrBoundingGeometry::Rectangle {
            left: 30,
            top: 155,
            width: 10,
            height: 10,
        };
        let mut beside = candidate.clone();
        let word = beside
            .ocr_elements
            .iter_mut()
            .find(|word| word.text == "Subtotal")
            .unwrap();
        word.geometry = OcrBoundingGeometry::Rectangle {
            left: 190,
            top: 90,
            width: 10,
            height: 10,
        };
        for (reason, invalid) in [
            ("reordered", reordered),
            ("missing", missing),
            ("crossing", crossing),
            ("beside", beside),
        ] {
            assert!(prove(&invalid).is_none(), "{reason}");
        }
    }

    #[test]
    fn mixed_two_tables_preserve_each_protected_primary_prose_occurrence() {
        let (candidate, primary) = mixed_two_table_candidate();
        let prove = |primary: &ExtractedDocument| {
            complete_text(&candidate, primary, &Default::default(), &Default::default(), 0.5)
        };
        assert!(
            prove(&primary).is_some(),
            "valid primary prose must reach occurrence protection"
        );
        let mut changed = primary.clone();
        changed.ocr_elements[1].text = "Other".into();
        changed.content = "49 Other".into();
        let mut displaced = primary.clone();
        displaced.ocr_elements[1].geometry = OcrBoundingGeometry::Rectangle {
            left: 200,
            top: 190,
            width: 10,
            height: 10,
        };
        let mut duplicate = primary.clone();
        let word = duplicate.ocr_elements[1].clone();
        duplicate.ocr_elements.push(word);
        duplicate.content.push_str(" Overview");
        duplicate.metadata.additional.insert("word_count".into(), 3.into());
        for (reason, invalid) in [("changed", changed), ("displaced", displaced), ("duplicate", duplicate)] {
            assert!(prove(&invalid).is_none(), "{reason}");
        }
    }

    /// The flattened page the accepted mixed read proves, matching the existing mixed test.
    const MIXED_PAGE: &str = "Overview 7 Cash 100 31,290 Rent 107 77,078 Fuel 114 71,433 Subtotal 8 \
                              Cash 100 31,290 Rent 107 77,078 Fuel 114 71,433 Balance 9";

    /// Only the prose work budget refuses this read: the reported count, the band geometry and
    /// the occurrence claims stay exactly as in the accepted mixed read, and the budget left
    /// over is one work unit short of the prose work.
    #[test]
    fn the_prose_work_budget_alone_refuses_the_mixed_two_table_read() {
        let (candidate, primary) = mixed_two_table_candidate();
        let read = &candidate.ocr_elements;
        let primary_words = &primary.ocr_elements;
        let dims = (200, 400);
        let boxes = canonical_table_boxes([&candidate.tables[0], &candidate.tables[1]], dims).unwrap();
        let (_, bands) = partition_words(read, boxes, dims).unwrap();
        let prose_words = bands.iter().flatten().copied().collect::<Vec<_>>();
        assert_eq!(prose_words.len(), 6);
        let work = 220;
        assert_eq!(prose_work(&prose_words, primary_words), work);
        let limits = SecurityLimits::default();
        let remaining = remaining_work(
            [&candidate.tables[0], &candidate.tables[1]],
            [&candidate, &primary],
            read,
            primary_words,
            &limits,
        )
        .unwrap();
        assert!(work <= remaining, "the default limits must accept the mixed read");
        let tight = SecurityLimits {
            max_iterations: MAX_WORK - (remaining - (work - 1)),
            ..Default::default()
        };
        let prove = |limits: &SecurityLimits| complete_text(&candidate, &primary, &Default::default(), limits, 0.5);
        assert_eq!(
            prove(&limits).as_deref(),
            Some(MIXED_PAGE),
            "the mixed read passes under the default limits"
        );
        assert_eq!(
            prove(&tight),
            None,
            "one work unit of prose work short must refuse the read"
        );
    }

    #[test]
    fn two_reads_each_within_the_capture_word_bound_fit_the_work_budget() {
        let (candidate, primary) = two_table_candidate();
        let words = vec![candidate.ocr_elements[0].clone(); MAX_WORDS - 10];
        let primary_words = vec![primary.ocr_elements[0].clone(); MAX_WORDS - 10];
        assert!(words.len() + primary_words.len() > MAX_WORDS);
        assert!(
            remaining_work(
                [&candidate.tables[0], &candidate.tables[1]],
                [&candidate, &primary],
                &words,
                &primary_words,
                &Default::default(),
            )
            .is_some()
        );
    }

    /// Only the band-crossing branch refuses this read: the extra word carries no tokens, so the
    /// word count, the prose order, the work budget and the occurrence claims all stay as in the
    /// accepted mixed read no matter which band a weakened branch would put it in.
    #[test]
    fn a_word_whose_box_crosses_a_table_edge_refuses_even_without_tokens() {
        let (mut candidate, primary) = mixed_two_table_candidate();
        let mut straddler = candidate.ocr_elements[0].clone();
        straddler.text = String::new();
        straddler.geometry = OcrBoundingGeometry::Rectangle {
            left: 100,
            top: 155,
            width: 10,
            height: 10,
        };
        candidate.ocr_elements.push(straddler);
        assert_eq!(
            complete_text(&candidate, &primary, &Default::default(), &Default::default(), 0.5),
            None,
            "a box crossing the first table's bottom edge is in no prose band"
        );
    }

    /// Only the mutual centre test refuses these reads: the read occurrence's box undoes to
    /// exactly the primary word's box (10, 160)-(20, 170), so each one-directional half of the
    /// centre test must be unable to claim on its own.
    #[test]
    fn primary_prose_is_claimed_only_when_the_centre_test_holds_in_both_directions() {
        let (candidate, mut primary) = mixed_two_table_candidate();
        let prove = |primary: &ExtractedDocument| {
            complete_text(&candidate, primary, &Default::default(), &Default::default(), 0.5)
        };
        assert!(
            prove(&primary).is_some(),
            "the mixed read must reach the occurrence claim"
        );
        // The primary box holds the read occurrence's centre, but its own centre is outside.
        primary.ocr_elements[1].geometry = OcrBoundingGeometry::Rectangle {
            left: 0,
            top: 150,
            width: 100,
            height: 25,
        };
        assert_eq!(prove(&primary), None, "one direction of the centre test cannot claim");
        // The primary box's centre is inside the read occurrence, but the read occurrence's
        // centre is outside the primary box.
        let (candidate, mut primary) = mixed_two_table_candidate();
        primary.ocr_elements[1].geometry = OcrBoundingGeometry::Rectangle {
            left: 16,
            top: 160,
            width: 4,
            height: 4,
        };
        assert_eq!(
            complete_text(&candidate, &primary, &Default::default(), &Default::default(), 0.5),
            None,
            "the mirrored one-directional centre test cannot claim either"
        );
    }

    /// Only the reported word count refuses this read: the count feeds `prose_bands` alone, and
    /// every other guard sees the same accepted read. Both directions of a wrong count are
    /// pinned, so a weakened comparison cannot pass.
    #[test]
    fn the_reported_word_count_alone_refuses_the_mixed_two_table_read() {
        let (mut candidate, primary) = mixed_two_table_candidate();
        let prove = |candidate: &ExtractedDocument| {
            complete_text(candidate, &primary, &Default::default(), &Default::default(), 0.5)
        };
        assert_eq!(prove(&candidate).as_deref(), Some(MIXED_PAGE));
        candidate.metadata.additional.insert("word_count".into(), 23.into());
        assert_eq!(prove(&candidate), None, "an under-reported count must refuse the read");
        candidate.metadata.additional.insert("word_count".into(), 25.into());
        assert_eq!(prove(&candidate), None, "an over-reported count must refuse the read");
    }
}
