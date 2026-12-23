//! The printed lines of an OCR page that a table of the same page already holds. A scan often reads as
//! one paragraph for the whole page, so the answer is given for each line, not for a paragraph.

use std::borrow::Cow;
use std::collections::HashMap;

use crate::ocr::layout_assembly::RecognizedTablesOutcome;
use crate::pdf::structure::{LineInTables, lines_held_by_tables, rect_is_covered_by_box};
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use crate::types::{BoundingBox, OcrBoundingGeometry, Table, TextAnnotation};

/// Where one printed line stands: `(left, top, right, bottom)` as fractions of the read image.
type LineBox = (f32, f32, f32, f32);

/// `tables`, whose boxes are pixels of `image`, with each box as a fraction of `image`.
pub(super) fn in_fractions_of<'a>(tables: impl IntoIterator<Item = &'a Table>, image: (u32, u32)) -> Vec<Table> {
    let (width, height) = (f64::from(image.0.max(1)), f64::from(image.1.max(1)));
    tables
        .into_iter()
        .map(|table| {
            let mut table = table.clone();
            if let Some(bbox) = table.bounding_box.as_mut() {
                (bbox.x0, bbox.x1) = (bbox.x0 / width, bbox.x1 / width);
                (bbox.y0, bbox.y1) = (bbox.y0 / height, bbox.y1 / height);
            }
            table
        })
        .collect()
}

/// The text of each region that did not become a table, without the lines that the page text of `doc`
/// already prints in the area of the region. A line with one new word stays whole; each printed word
/// stands for one line. The region boxes are pixels of `region_image`. ~keep
pub(super) fn unprinted_region_text(
    recognized: &RecognizedTablesOutcome,
    doc: &InternalDocument,
    region_image: (u32, u32),
    image: (u32, u32),
) -> Vec<String> {
    let (width, height) = (f64::from(region_image.0.max(1)), f64::from(region_image.1.max(1)));
    let printed = printed_lines(doc, &[], image);
    recognized
        .unrecognized_table_text
        .iter()
        .zip(&recognized.unrecognized_table_regions)
        .filter_map(|(text, region)| {
            let area = BoundingBox {
                x0: f64::from(region.bbox.x1) / width,
                y0: f64::from(region.bbox.y1) / height,
                x1: f64::from(region.bbox.x2) / width,
                y1: f64::from(region.bbox.y2) / height,
            };
            let printed_there = printed
                .iter()
                .filter(|line| line.place.is_some_and(|place| rect_is_covered_by_box(place, area)))
                .map(|line| line.text)
                .collect::<Vec<_>>()
                .join(" ");
            // The printed words of the area are one row: the order of the words is not asked for.
            let row = Table {
                cells: vec![vec![printed_there]],
                ..Default::default()
            };
            let lines: Vec<&str> = region.lines.iter().map(String::as_str).collect();
            let in_row: Vec<LineInTables<'_>> = lines
                .iter()
                .map(|&text| LineInTables {
                    text,
                    within: vec![0],
                    across: Vec::new(),
                })
                .collect();
            let held = lines_held_by_tables(&in_row, &[&row]);
            if !held.contains(&true) {
                return Some(text.clone());
            }
            let new: Vec<&str> = lines
                .iter()
                .zip(held)
                .filter(|&(_, held)| !held)
                .map(|(&line, _)| line)
                .collect();
            new.iter()
                .any(|line| line.chars().any(char::is_alphanumeric))
                .then(|| new.join(" "))
        })
        .collect()
}

pub(super) struct PrintedLine<'a> {
    element: usize,
    text: &'a str,
    /// The byte where the line starts in the text of its element.
    start: usize,
    place: Option<LineBox>,
    /// The index of the word line of the read that this text line is.
    pub(super) words: Option<usize>,
}

/// `doc` without the lines that stand inside the box of a table and that its rows hold. Each word of a
/// table stands for one printed word. A table box is a fraction of the read image, top edge first,
/// as the word boxes of `doc` are; `image` is the size of that image, the frame of the element boxes. ~keep
pub(super) fn without_lines_held_by_tables<'a>(
    doc: &'a InternalDocument,
    tables: &[Table],
    image: (u32, u32),
) -> Cow<'a, InternalDocument> {
    if tables.is_empty() || image.0 == 0 || image.1 == 0 {
        return Cow::Borrowed(doc);
    }
    let lines = printed_lines(doc, tables, image);
    let placed: Vec<usize> = (0..lines.len())
        .filter(|&index| {
            let line = &lines[index];
            line.place.is_some() && matches!(doc.elements[line.element].kind, ElementKind::OcrText { .. })
        })
        .collect();
    let in_tables: Vec<LineInTables<'_>> = placed
        .iter()
        .map(|&index| line_in_tables(&lines[index], tables))
        .collect();
    let mut held = vec![false; lines.len()];
    let all: Vec<&Table> = tables.iter().collect();
    for (index, is_held) in placed.into_iter().zip(lines_held_by_tables(&in_tables, &all)) {
        held[index] = is_held;
    }
    if !held.contains(&true) {
        return Cow::Borrowed(doc);
    }

    let mut kept: HashMap<usize, Vec<&PrintedLine<'_>>> = lines
        .iter()
        .zip(&held)
        .filter(|&(_, &is_held)| is_held)
        .map(|(line, _)| (line.element, Vec::new()))
        .collect();
    for (line, _) in lines.iter().zip(&held).filter(|&(_, &is_held)| !is_held) {
        if let Some(lines) = kept.get_mut(&line.element) {
            lines.push(line);
        }
    }
    let mut filtered = doc.clone();
    for (element, lines) in kept {
        keep_lines(&mut filtered.elements[element], &lines, image);
    }
    Cow::Owned(filtered)
}

/// The tables that `line` stands in. A line that runs through two tables side by side stands in them
/// together. ~keep
fn line_in_tables<'a>(line: &PrintedLine<'a>, tables: &[Table]) -> LineInTables<'a> {
    let mut within = Vec::new();
    let mut touched = Vec::new();
    if let Some(place) = line.place {
        for (index, table) in tables.iter().enumerate() {
            let Some(area) = table.bounding_box else {
                continue;
            };
            if rect_is_covered_by_box(place, area) {
                within.push(index);
            }
            let (left, right) = (place.0.max(area.x0 as f32), place.2.min(area.x1 as f32));
            let level = (area.y0 as f32..=area.y1 as f32).contains(&((place.1 + place.3) / 2.0));
            if level && left < right {
                touched.push((index, left, right));
            }
        }
    }
    let mut across = Vec::new();
    for (position, &(first, first_left, first_right)) in touched.iter().enumerate() {
        for &(second, second_left, second_right) in &touched[position + 1..] {
            let apart = first_right <= second_left || second_right <= first_left;
            let together = (first_right - first_left) + (second_right - second_left);
            if apart && line.place.is_some_and(|place| together >= (place.2 - place.0) / 2.0) {
                across.push((first, second));
            }
        }
    }
    LineInTables {
        text: line.text,
        within,
        across,
    }
}

/// The text lines of `doc`, each with its box. A line takes the box of a word line with the same
/// characters that stands inside the box of its element: an equal line elsewhere on the page, such as a
/// row that the engine took for its table, is not its place. When the read has more equal lines than
/// the text, the engine took some of them for a table, so the text lines take those outside `tables`
/// first. An element of one line may take its own box. ~keep
pub(super) fn printed_lines<'a>(
    doc: &'a InternalDocument,
    tables: &[Table],
    image: (u32, u32),
) -> Vec<PrintedLine<'a>> {
    let mut word_lines: HashMap<String, Vec<(usize, LineBox)>> = HashMap::new();
    for (index, words) in doc.ocr_word_lines.iter().enumerate() {
        let place = words
            .iter()
            .map(|word| (word.bounds[0], word.bounds[1], word.bounds[2], word.bounds[3]))
            .reduce(union);
        if let Some(place) = place {
            let key = line_key(words.iter().map(|word| word.text.as_ref()));
            word_lines.entry(key).or_default().push((index, place));
        }
    }

    let mut in_text: HashMap<String, usize> = HashMap::new();
    for line in doc.elements.iter().flat_map(|element| element.text.lines()) {
        *in_text.entry(line_key([line])).or_default() += 1;
    }
    let in_a_table = |place: LineBox| {
        tables
            .iter()
            .filter_map(|table| table.bounding_box)
            .any(|area| rect_is_covered_by_box(place, area))
    };
    for (key, same) in &mut word_lines {
        if same.len() > in_text.get(key).copied().unwrap_or(0) {
            same.sort_by_key(|&(_, place)| in_a_table(place));
        }
    }

    let (width, height) = (f64::from(image.0), f64::from(image.1));
    let mut lines = Vec::new();
    for (element, item) in doc.elements.iter().enumerate() {
        let element_box = item.bbox.map(|bbox| {
            (
                (bbox.x0 / width) as f32,
                (bbox.y0 / height) as f32,
                (bbox.x1 / width) as f32,
                (bbox.y1 / height) as f32,
            )
        });
        let own_box = element_box.filter(|_| item.text.trim().lines().count() == 1);
        for text in item.text.lines() {
            let start = text.as_ptr() as usize - item.text.as_ptr() as usize;
            let found = word_lines.get_mut(&line_key([text])).and_then(|same| {
                let position = same
                    .iter()
                    .position(|&(_, place)| element_box.is_none_or(|area| holds_centre(area, place)))?;
                Some(same.remove(position))
            });
            lines.push(PrintedLine {
                element,
                text,
                start,
                place: found.map(|(_, place)| place).or(own_box),
                words: found.map(|(index, _)| index),
            });
        }
    }
    lines
}

/// Whether the centre of `place` lies in `area`. The two come from pixels by different roundings.
fn holds_centre(area: LineBox, place: LineBox) -> bool {
    const ROUNDING: f32 = 0.002;
    let (x, y) = ((place.0 + place.2) / 2.0, (place.1 + place.3) / 2.0);
    area.0 - ROUNDING <= x && x <= area.2 + ROUNDING && area.1 - ROUNDING <= y && y <= area.3 + ROUNDING
}

fn line_key<'a>(words: impl IntoIterator<Item = &'a str>) -> String {
    words
        .into_iter()
        .flat_map(str::chars)
        .filter(|character| !character.is_whitespace())
        .collect()
}

pub(super) fn union(a: LineBox, b: LineBox) -> LineBox {
    (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))
}

/// Leave `lines` as the whole text of `element`, and draw its box around them.
fn keep_lines(element: &mut InternalElement, lines: &[&PrintedLine<'_>], image: (u32, u32)) {
    element.text = lines.iter().map(|line| line.text).collect::<Vec<_>>().join("\n");
    move_annotations(&mut element.annotations, lines);
    // It holds byte offsets into the text that was just cut. ~keep
    element.ocr_source_spans.clear();

    let places: Option<Vec<LineBox>> = lines.iter().map(|line| line.place).collect();
    let Some((left, top, right, bottom)) = places.and_then(|places| places.into_iter().reduce(union)) else {
        return;
    };
    let (bbox, geometry) = in_pixels((left, top, right, bottom), image);
    if element.bbox.is_some() {
        element.bbox = Some(bbox);
    }
    if matches!(element.ocr_geometry, Some(OcrBoundingGeometry::Rectangle { .. })) {
        element.ocr_geometry = Some(geometry);
    }
}

/// A box in fractions of the read image as the box and the geometry that an element of the text holds.
pub(super) fn in_pixels(place: LineBox, image: (u32, u32)) -> (BoundingBox, OcrBoundingGeometry) {
    let (width, height) = (f64::from(image.0), f64::from(image.1));
    let bbox = BoundingBox {
        x0: f64::from(place.0) * width,
        y0: f64::from(place.1) * height,
        x1: f64::from(place.2) * width,
        y1: f64::from(place.3) * height,
    };
    let geometry = OcrBoundingGeometry::Rectangle {
        left: bbox.x0.round() as u32,
        top: bbox.y0.round() as u32,
        width: (bbox.x1 - bbox.x0).round() as u32,
        height: (bbox.y1 - bbox.y0).round() as u32,
    };
    (bbox, geometry)
}

/// Move each annotation to where its words stand now. An annotation of removed lines only goes.
fn move_annotations(annotations: &mut Vec<TextAnnotation>, lines: &[&PrintedLine<'_>]) {
    annotations.retain_mut(|annotation| {
        let (from, to) = (annotation.start as usize, annotation.end as usize);
        let mut at = 0;
        let mut moved: Option<(usize, usize)> = None;
        for line in lines {
            let (start, end) = (from.max(line.start), to.min(line.start + line.text.len()));
            if start < end {
                let first = moved.map_or(at + start - line.start, |(first, _)| first);
                moved = Some((first, at + end - line.start));
            }
            at += line.text.len() + 1;
        }
        if let Some((start, end)) = moved {
            (annotation.start, annotation.end) = (start as u32, end as u32);
        }
        moved.is_some()
    });
}

#[cfg(test)]
#[path = "table_line_claims_tests.rs"]
mod tests;
