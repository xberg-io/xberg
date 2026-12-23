//! Two tables for one area of an OCR page: one that the OCR engine built and one that the layout model
//! built. The overlap function of the native route decides which one stays.

use std::borrow::Cow;
use std::collections::HashMap;

use crate::core::config::layout::TableOverlapPreference;
use crate::pdf::hierarchy::SegmentData;
use crate::pdf::structure::{deduplicate_overlapping_tables, printed_words_held};
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use crate::types::{BoundingBox, OcrBoundingGeometry, OcrElementLevel, Table};

/// The scale that turns the fractions of a box into coordinates of the size of page points.
const PAGE_SPAN: f64 = 1000.0;

/// Which tables of one page repeat another and go. `areas` holds each table with its box in fractions
/// of the read image; the first `engine` of them are the tables of the OCR engine.
///
/// Of two tables for one area, the one that holds more of the read words stays. Without word boxes
/// the lines that the engine took for its own table cannot go back to the text, so its table stays. ~keep
pub(super) fn repeated_tables(areas: &[Table], engine: usize, doc: &InternalDocument) -> Vec<bool> {
    let mut dropped = vec![false; areas.len()];
    let pairs: Vec<(usize, usize)> = (0..engine.min(areas.len()))
        .flat_map(|first| (engine..areas.len()).map(move |second| (first, second)))
        .filter(|&(first, second)| overlap(&areas[first], &areas[second]))
        .collect();
    if pairs.is_empty() {
        return dropped;
    }

    let words: Vec<&str> = doc
        .ocr_word_lines
        .iter()
        .flatten()
        .map(|word| word.text.as_ref())
        .collect();
    let segments = vec![doc.ocr_word_lines.iter().flatten().map(segment).collect()];
    let preference = |&(first, second): &(usize, usize)| match printed_words_held(&areas[first], &words)
        .cmp(&printed_words_held(&areas[second], &words))
    {
        std::cmp::Ordering::Greater => TableOverlapPreference::Native,
        std::cmp::Ordering::Less => TableOverlapPreference::Layout,
        std::cmp::Ordering::Equal => TableOverlapPreference::Content,
    };

    // One preference holds for one call: one call when every pair agrees, else one call for each pair. ~keep
    let first = preference(&pairs[0]);
    if pairs.iter().all(|pair| preference(pair) == first) {
        arbitrate(
            areas,
            engine,
            (0..areas.len()).collect(),
            first,
            &segments,
            &mut dropped,
        );
    } else {
        for pair in &pairs {
            if !dropped[pair.0] && !dropped[pair.1] {
                arbitrate(
                    areas,
                    engine,
                    vec![pair.0, pair.1],
                    preference(pair),
                    &segments,
                    &mut dropped,
                );
            }
        }
    }
    if doc.ocr_word_lines.is_empty() {
        dropped.iter_mut().take(engine).for_each(|dropped| *dropped = false);
    }
    dropped
}

fn arbitrate(
    areas: &[Table],
    engine: usize,
    members: Vec<usize>,
    preference: TableOverlapPreference,
    segments: &[Vec<SegmentData>],
    dropped: &mut [bool],
) {
    let mut tables: Vec<Table> = members
        .iter()
        .map(|&index| {
            let mut table = areas[index].clone();
            table.table_id = Some(index.to_string());
            table.page_number = 1;
            if let Some(bbox) = table.bounding_box.as_mut() {
                (bbox.x0, bbox.x1) = (bbox.x0 * PAGE_SPAN, bbox.x1 * PAGE_SPAN);
                (bbox.y0, bbox.y1) = (bbox.y0 * PAGE_SPAN, bbox.y1 * PAGE_SPAN);
            }
            table
        })
        .collect();
    let engine_members = members.iter().filter(|&&index| index < engine).count();
    deduplicate_overlapping_tables(&mut tables, engine_members, preference, segments);
    for index in members {
        let id = index.to_string();
        if !tables.iter().any(|table| table.table_id.as_deref() == Some(&id)) {
            dropped[index] = true;
        }
    }
}

fn overlap(first: &Table, second: &Table) -> bool {
    first
        .bounding_box
        .zip(second.bounding_box)
        .is_some_and(|(a, b)| a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1)
}

fn segment(word: &crate::types::internal::OcrWordBox) -> SegmentData {
    let [left, top, right, bottom] = word.bounds.map(|edge| edge * PAGE_SPAN as f32);
    SegmentData {
        text: word.text.to_string(),
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
        font_size: bottom - top,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y: top,
        rotation_degrees: 0.0,
        assigned_role: None,
        inferred_space_offsets: Vec::new(),
        ocr_heading_spans: None,
        heading_text: None,
        ink_extent: None,
        text_style: None,
    }
}

/// `doc` with the lines that the OCR engine took out of the text for a table that is now dropped.
/// `areas` and `dropped` are those of [`repeated_tables`]; `image` is the size of the read image. ~keep
pub(super) fn with_lines_of_dropped_tables<'a>(
    doc: &'a InternalDocument,
    areas: &[Table],
    engine: usize,
    dropped: &[bool],
    image: (u32, u32),
) -> Cow<'a, InternalDocument> {
    let lost: Vec<BoundingBox> = areas
        .iter()
        .zip(dropped)
        .take(engine)
        .filter(|&(_, &dropped)| dropped)
        .filter_map(|(table, _)| table.bounding_box)
        .collect();
    if lost.is_empty() {
        return Cow::Borrowed(doc);
    }

    let mut in_text: HashMap<String, usize> = HashMap::new();
    for line in doc.elements.iter().flat_map(|element| element.text.lines()) {
        *in_text.entry(key(line.split_whitespace())).or_default() += 1;
    }
    let mut taken: Vec<(String, [f32; 4])> = Vec::new();
    for words in &doc.ocr_word_lines {
        if let Some(count) = in_text.get_mut(&key(words.iter().map(|word| word.text.as_ref())))
            && *count > 0
        {
            *count -= 1;
            continue;
        }
        let Some(bounds) = words
            .iter()
            .map(|word| word.bounds)
            .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
        else {
            continue;
        };
        let (x, y) = (
            f64::from((bounds[0] + bounds[2]) / 2.0),
            f64::from((bounds[1] + bounds[3]) / 2.0),
        );
        if lost.iter().any(|a| a.x0 <= x && x <= a.x1 && a.y0 <= y && y <= a.y1) {
            let text = words
                .iter()
                .map(|word| word.text.as_ref())
                .collect::<Vec<_>>()
                .join(" ");
            taken.push((text, bounds));
        }
    }
    if taken.is_empty() {
        return Cow::Borrowed(doc);
    }

    let (width, height) = (f64::from(image.0), f64::from(image.1));
    let bounds = taken
        .iter()
        .map(|(_, bounds)| *bounds)
        .fold([1.0, 1.0, 0.0, 0.0], |a: [f32; 4], b| {
            [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
        });
    let bbox = BoundingBox {
        x0: f64::from(bounds[0]) * width,
        y0: f64::from(bounds[1]) * height,
        x1: f64::from(bounds[2]) * width,
        y1: f64::from(bounds[3]) * height,
    };
    let text = taken.into_iter().map(|(text, _)| text).collect::<Vec<_>>().join("\n");
    let mut element = InternalElement::text(
        ElementKind::OcrText {
            level: OcrElementLevel::Block,
        },
        text,
        0,
    );
    element.page = doc.elements.iter().find_map(|element| element.page);
    element.bbox = Some(bbox);
    element.ocr_geometry = Some(OcrBoundingGeometry::Rectangle {
        left: bbox.x0.round() as u32,
        top: bbox.y0.round() as u32,
        width: (bbox.x1 - bbox.x0).round() as u32,
        height: (bbox.y1 - bbox.y0).round() as u32,
    });

    let mut restored = doc.clone();
    let below = restored
        .elements
        .iter()
        .position(|element| element.bbox.is_some_and(|other| other.y0 > bbox.y0));
    match below {
        Some(position) if restored.relationships.is_empty() => restored.elements.insert(position, element),
        _ => restored.elements.push(element),
    }
    Cow::Owned(restored)
}

/// Take the dropped tables of one page out of the tables of the document, with their cell data, and
/// number the rest again. `places` holds the index in `tables` of each entry of `dropped`. ~keep
pub(super) fn remove_tables(
    places: &[usize],
    dropped: &[bool],
    tables: &mut Vec<Table>,
    grids: &mut Vec<crate::types::internal::table_grid::TableGridSidecar>,
) {
    let mut gone: Vec<usize> = places
        .iter()
        .zip(dropped)
        .filter(|&(_, &dropped)| dropped)
        .map(|(&place, _)| place)
        .collect();
    gone.sort_unstable();
    let Some(&first) = gone.first() else {
        return;
    };
    for &place in gone.iter().rev() {
        let table = tables.remove(place);
        if let Some(position) = grids.iter().position(|grid| grid.table == table) {
            grids.remove(position);
        }
    }
    for (index, table) in tables.iter_mut().enumerate().skip(first) {
        if table.table_id.as_deref().is_some_and(|id| id.starts_with("table-")) {
            let id = Some(format!("table-{}", index + 1));
            if let Some(grid) = grids.iter_mut().find(|grid| grid.table == *table) {
                grid.table.table_id.clone_from(&id);
            }
            table.table_id = id;
        }
    }
}

fn key<'a>(words: impl IntoIterator<Item = &'a str>) -> String {
    words
        .into_iter()
        .flat_map(str::chars)
        .filter(|character| !character.is_whitespace())
        .collect()
}

#[cfg(test)]
#[path = "table_twins_tests.rs"]
mod tests;
