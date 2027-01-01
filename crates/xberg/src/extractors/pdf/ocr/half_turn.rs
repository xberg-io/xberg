//! Reading order for a page whose text the backend read upright in a raster turned half a turn
//! from the page's own.
//!
//! Its boxes are mapped back into the page raster, where the text stands upside down. Paragraph
//! assembly and the document-wide structure pass order and group text by position, so there the
//! pieces of each row came out right to left and the lines of each block bottom to top. Both run
//! where the text reads upright; the geometry they produce is turned back afterwards.
//!
//! A half turn is its own inverse and maps an axis-aligned box onto one of the same size, the same
//! way in a top-left and a bottom-left frame, so no frame convention is involved.
//!
//! A quarter turn leaves the text running down or up the page raster, where the header and footer
//! bands lie on its left and right edges and the document-wide pass orders lines by position. Both
//! run where the text reads upright, on paragraphs (bottom-left frame) turned by [`QuarterTurn`].

use crate::pdf::structure::types::PdfParagraph;
use crate::types::internal::{InternalDocument, InternalElement};

/// The turn that brings the text of a page raster upright: the sum of the page route's own upright
/// correction (a PDF `/Rotate`) and the backend's own detected one.
pub(super) fn read_turn(upright_correction_degrees: u32, backend_correction_degrees: Option<u16>) -> u16 {
    ((upright_correction_degrees + u32::from(backend_correction_degrees.unwrap_or(0))) % 360) as u16
}

/// A page read a quarter turn from its raster: the correction that brings it upright and the
/// raster's `(width, height)`, in the units of its paragraphs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct QuarterTurn {
    correction: u16,
    frame: (f32, f32),
}

impl QuarterTurn {
    /// `None` unless `correction` is a quarter turn and the raster has a size.
    pub(super) fn new(correction: u16, (width, height): (u32, u32)) -> Option<Self> {
        (matches!(correction, 90 | 270) && width > 0 && height > 0).then_some(Self {
            correction,
            frame: (width as f32, height as f32),
        })
    }

    /// The turn that returns upright geometry to the raster.
    fn back(self) -> Self {
        Self {
            correction: 360 - self.correction,
            frame: (self.frame.1, self.frame.0),
        }
    }

    /// The height of the page where its text reads upright.
    pub(super) fn upright_height(self) -> f32 {
        self.frame.0
    }

    /// A `(left, bottom, right, top)` box of the raster in the turned frame.
    fn map(self, (left, bottom, right, top): (f32, f32, f32, f32)) -> (f32, f32, f32, f32) {
        let (width, height) = self.frame;
        if self.correction == 90 {
            (bottom, width - right, top, width - left)
        } else {
            (height - top, left, height - bottom, right)
        }
    }
}

/// Whether the boxes of a page turned a quarter turn show its text running across the raster, not
/// along the turn. A PDF `/Rotate` can turn a scan whose text was upright: the backend then reads
/// the sideways raster without reporting an orientation, and its boxes come back upright.
///
/// Each paragraph votes, with its letters, for the direction in which its box gives the letters a
/// likelier width for their row height. A tie keeps the reported turn. ~keep
pub(super) fn text_runs_across(paragraphs: &[PdfParagraph]) -> bool {
    let (across, along) = text_direction_votes(paragraphs);
    across > along
}

fn text_direction_votes(paragraphs: &[PdfParagraph]) -> (usize, usize) {
    const LETTER_WIDTH_PER_ROW: f32 = 0.45;
    let (mut across, mut along) = (0usize, 0usize);
    for paragraph in paragraphs {
        let segments = || paragraph.lines.iter().flat_map(|line| &line.segments);
        let row_letters = |line: &crate::pdf::structure::types::PdfLine| {
            line.segments.iter().map(|segment| segment.text.chars().count()).sum()
        };
        let longest: usize = paragraph.lines.iter().map(row_letters).max().unwrap_or(0);
        let extent = |low: fn(&crate::pdf::hierarchy::SegmentData) -> (f32, f32)| {
            let (from, to) = segments()
                .map(low)
                .fold((f32::INFINITY, f32::NEG_INFINITY), |(from, to), (start, length)| {
                    (from.min(start), to.max(start + length))
                });
            to - from
        };
        let width = extent(|segment| (segment.x, segment.width));
        let height = extent(|segment| (segment.y, segment.height));
        if longest < 2 || !(width > 0.0 && height > 0.0 && width.is_finite() && height.is_finite()) {
            continue;
        }
        let cells = longest as f32 / paragraph.lines.len() as f32;
        let unlikeliness =
            |along_row: f32, down_rows: f32| (along_row / (down_rows * cells * LETTER_WIDTH_PER_ROW)).ln().abs();
        let letters: usize = paragraph.lines.iter().map(row_letters).sum();
        let (upright, turned) = (unlikeliness(width, height), unlikeliness(height, width));
        if upright < turned {
            across += letters;
        } else if turned < upright {
            along += letters;
        }
    }
    (across, along)
}

/// A detached read can have been turned upright for the backend solely because of the
/// PDF's /Rotate, without the backend auto-rotating it. Its returned boxes are back in
/// the MediaBox raster. Admit that route only when its text also runs along the turn.
pub(super) fn detached_route_turn(
    metadata: &crate::types::Metadata,
    raster: (u32, u32),
    paragraphs: &[PdfParagraph],
) -> Option<QuarterTurn> {
    use crate::ocr_metadata_keys::{OCR_AUTO_ROTATED_METADATA_KEY, OCR_PAGE_CORRECTION_METADATA_KEY};

    if metadata
        .additional
        .get(OCR_AUTO_ROTATED_METADATA_KEY)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    let correction = metadata
        .additional
        .get(OCR_PAGE_CORRECTION_METADATA_KEY)
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u16::try_from(value).ok())?;
    let turn = QuarterTurn::new(correction, raster)?;
    let (across, along) = text_direction_votes(paragraphs);
    (along > across).then_some(turn)
}

fn turn_quarter(paragraphs: &mut [PdfParagraph], turn: QuarterTurn) {
    for paragraph in paragraphs {
        paragraph.block_bbox = paragraph.block_bbox.map(|bbox| turn.map(bbox));
        for line in &mut paragraph.lines {
            for segment in &mut line.segments {
                let baseline_above_bottom = segment.baseline_y - segment.y;
                let (left, bottom, right, top) = turn.map((
                    segment.x,
                    segment.y,
                    segment.x + segment.width,
                    segment.y + segment.height,
                ));
                (segment.x, segment.y, segment.width, segment.height) = (left, bottom, right - left, top - bottom);
                segment.baseline_y = bottom + baseline_above_bottom;
                segment.ink_extent = None;
            }
            line.baseline_y = line
                .baseline_y
                .and_then(|_| line.segments.first().map(|segment| segment.baseline_y));
        }
    }
}

/// `pass`, run with every page that has a turn in `turns` (by page index) upright and at its
/// upright height, with the paragraphs it leaves turned back.
pub(super) fn with_quarter_turns_upright<T>(
    pages: &mut [Vec<PdfParagraph>],
    turns: &[Option<QuarterTurn>],
    page_heights: &[f32],
    pass: impl FnOnce(&mut [Vec<PdfParagraph>], &[f32]) -> T,
) -> T {
    let mut heights = page_heights.to_vec();
    for (index, (paragraphs, turn)) in pages.iter_mut().zip(turns).enumerate() {
        if let Some(turn) = *turn {
            turn_quarter(paragraphs, turn);
            if let Some(height) = heights.get_mut(index) {
                *height = turn.upright_height();
            }
        }
    }
    let result = pass(pages, &heights);
    for (paragraphs, turn) in pages.iter_mut().zip(turns) {
        if let Some(turn) = *turn {
            turn_quarter(paragraphs, turn.back());
        }
    }
    result
}

/// `restructure`'s document for `pages`, run with every sideways page upright and its boxes
/// returned to the raster. `restructure` gets the pages, their heights, and the turns it still has
/// to apply itself: a run with tables keeps every frame, as [`upright_pages`] does.
pub(super) fn restructured_sideways_upright(
    pages: &[Vec<PdfParagraph>],
    turns: &[Option<QuarterTurn>],
    tables: &[crate::types::Table],
    page_heights: &[f32],
    restructure: impl FnOnce(&[Vec<PdfParagraph>], &[f32], &[Option<QuarterTurn>]) -> Option<InternalDocument>,
) -> Option<InternalDocument> {
    if !tables.is_empty() || turns.iter().all(Option::is_none) {
        return restructure(pages, page_heights, turns);
    }
    let mut upright = pages.to_vec();
    let mut doc = with_quarter_turns_upright(&mut upright, turns, page_heights, |pages, heights| {
        restructure(pages, heights, &[])
    })?;
    for element in &mut doc.elements {
        let turn = element
            .page
            .and_then(|page| turns.get((page as usize).checked_sub(1)?).copied().flatten());
        if let (Some(turn), Some(bbox)) = (turn, element.bbox.as_mut()) {
            let (left, bottom, right, top) =
                turn.back()
                    .map((bbox.x0 as f32, bbox.y0 as f32, bbox.x1 as f32, bbox.y1 as f32));
            (bbox.x0, bbox.y0, bbox.x1, bbox.y1) = (left.into(), bottom.into(), right.into(), top.into());
        }
    }
    Some(doc)
}

/// Correct a sideways table placed on the wrong side of adjacent text in the upright reading
/// frame. A table moves past following leaves wholly above it; at 270 degrees it can also move
/// before its immediately preceding leaf when that leaf lies wholly below it. Only ordering
/// changes: tables keep MediaBox boxes and text keeps its source-raster geometry.
pub(super) fn order_sideways_tables(
    doc: &mut InternalDocument,
    frame: impl Fn(u32) -> Option<(QuarterTurn, super::rendering::PageBoxPt)>,
) {
    order_sideways_tables_in_frame(doc, frame, false);
}

/// A detached page owner has already published both text and tables in page points.
pub(super) fn order_sideways_tables_in_points(
    doc: &mut InternalDocument,
    page: u32,
    turn: QuarterTurn,
    page_box: super::rendering::PageBoxPt,
) {
    order_sideways_tables_in_frame(doc, |candidate| (candidate == page).then_some((turn, page_box)), true);
}

fn order_sideways_tables_in_frame(
    doc: &mut InternalDocument,
    frame: impl Fn(u32) -> Option<(QuarterTurn, super::rendering::PageBoxPt)>,
    text_in_points: bool,
) {
    use crate::types::internal::ElementKind;

    // Relationship endpoints use element indices. This correction is limited to
    // plain OCR assembly with no indexed links between elements.
    if !doc.relationships.is_empty() {
        return;
    }
    let mut index = 0;
    while index < doc.elements.len() {
        let start = index;
        index += 1;
        let element = &doc.elements[start];
        let ElementKind::Table { table_index } = element.kind else {
            continue;
        };
        if element.depth != 0 {
            continue;
        }
        let Some(page) = element.page else {
            continue;
        };
        let Some((turn, page_box)) = frame(page) else {
            continue;
        };
        let Some(table) = doc
            .tables
            .get(table_index as usize)
            .filter(|table| table.page_number == page)
        else {
            continue;
        };
        let Some(bbox) = table.bounding_box else {
            continue;
        };
        let (width, height) = (page_box.urx - page_box.llx, page_box.ury - page_box.lly);
        if !(width.is_finite() && width > 0.0 && height.is_finite() && height > 0.0) {
            continue;
        }
        let x = |points: f64| ((points - f64::from(page_box.llx)) * f64::from(turn.frame.0 / width)) as f32;
        let y = |points: f64| ((points - f64::from(page_box.lly)) * f64::from(turn.frame.1 / height)) as f32;
        let (left, bottom, right, top) = (x(bbox.x0), y(bbox.y0), x(bbox.x1), y(bbox.y1));
        if !(0.0 <= left
            && left < right
            && right <= turn.frame.0
            && 0.0 <= bottom
            && bottom < top
            && top <= turn.frame.1)
        {
            continue;
        }
        let (table_left, table_bottom, table_right, table_top) = turn.map((left, bottom, right, top));
        while let Some(text) = doc.elements.get(index) {
            if text.page != Some(page)
                || text.depth != 0
                || !matches!(
                    text.kind,
                    ElementKind::Title | ElementKind::Heading { .. } | ElementKind::Paragraph
                )
                || doc.elements.get(index + 1).is_some_and(|next| next.depth > text.depth)
            {
                break;
            }
            let Some(bbox) = text.bbox else {
                break;
            };
            let bounds = if text_in_points {
                // Detached paragraph publication scales from the raster's origin.
                // Table coordinates, in contrast, retain the MediaBox corner.
                let text_x = |points: f64| (points * f64::from(turn.frame.0 / width)) as f32;
                let text_y = |points: f64| (points * f64::from(turn.frame.1 / height)) as f32;
                (text_x(bbox.x0), text_y(bbox.y0), text_x(bbox.x1), text_y(bbox.y1))
            } else {
                (bbox.x0 as f32, bbox.y0 as f32, bbox.x1 as f32, bbox.y1 as f32)
            };
            let (left, bottom, right, top) = turn.map(bounds);
            let center = f32::midpoint(left, right);
            if !(left < right && table_top <= bottom && bottom < top && table_left <= center && center <= table_right) {
                break;
            }
            index += 1;
        }
        if index > start + 1 {
            doc.elements[start..index].rotate_left(1);
        } else if turn.correction == 270
            && let Some(text) = start.checked_sub(1).and_then(|preceding| doc.elements.get(preceding))
            && text.page == Some(page)
            && text.depth == 0
            && matches!(
                text.kind,
                ElementKind::Title | ElementKind::Heading { .. } | ElementKind::Paragraph
            )
            && !doc.elements.get(start + 1).is_some_and(|next| next.depth > 0)
            && let Some(bbox) = text.bbox
        {
            let bounds = if text_in_points {
                let text_x = |points: f64| (points * f64::from(turn.frame.0 / width)) as f32;
                let text_y = |points: f64| (points * f64::from(turn.frame.1 / height)) as f32;
                (text_x(bbox.x0), text_y(bbox.y0), text_x(bbox.x1), text_y(bbox.y1))
            } else {
                (bbox.x0 as f32, bbox.y0 as f32, bbox.x1 as f32, bbox.y1 as f32)
            };
            let (left, bottom, right, top) = turn.map(bounds);
            let center = f32::midpoint(left, right);
            if left < right && bottom < top && top <= table_bottom && table_left <= center && center <= table_right {
                doc.elements[start - 1..=start].rotate_right(1);
            }
        }
    }
}

/// Turn element boxes half a turn about the centre of the box whose corner coordinates sum to
/// `(sum_x, sum_y)`: a frame's own size, or the extent of the content.
fn turn_element_boxes<'a>(elements: impl Iterator<Item = &'a mut InternalElement>, (sum_x, sum_y): (f64, f64)) {
    for bbox in elements.filter_map(|element| element.bbox.as_mut()) {
        (bbox.x0, bbox.y0, bbox.x1, bbox.y1) = (sum_x - bbox.x1, sum_y - bbox.y1, sum_x - bbox.x0, sum_y - bbox.y0);
    }
}

/// [`turn_element_boxes`] for paragraph geometry. A segment keeps its baseline's height above the
/// bottom of its box: OCR segments put the baseline on the bottom edge of the line box.
fn turn_paragraphs(paragraphs: &mut [PdfParagraph], (sum_x, sum_y): (f32, f32)) {
    for paragraph in paragraphs {
        if let Some((left, bottom, right, top)) = paragraph.block_bbox {
            paragraph.block_bbox = Some((sum_x - right, sum_y - top, sum_x - left, sum_y - bottom));
        }
        for line in &mut paragraph.lines {
            for segment in &mut line.segments {
                let baseline_above_bottom = segment.baseline_y - segment.y;
                segment.x = sum_x - segment.x - segment.width;
                segment.y = sum_y - segment.y - segment.height;
                segment.baseline_y = segment.y + baseline_above_bottom;
                segment.ink_extent = None;
            }
            line.baseline_y = line.baseline_y.map(|baseline| {
                line.segments
                    .first()
                    .map_or(sum_y - baseline, |segment| segment.baseline_y)
            });
        }
    }
}

/// `build`'s paragraphs for `doc`, a page read turned half a turn within its `(width, height)`
/// pixel frame, assembled where its text reads upright and returned in that frame. With no frame
/// the page was read in its own orientation and `build` sees `doc` as it is.
#[cfg_attr(
    all(feature = "layout-detection", not(feature = "ocr"), not(feature = "ocr-wasm")),
    allow(dead_code)
)]
pub(super) fn paragraphs_read_upright(
    doc: &InternalDocument,
    turned_frame: Option<(u32, u32)>,
    build: impl FnOnce(&InternalDocument) -> Vec<PdfParagraph>,
) -> Vec<PdfParagraph> {
    let Some((width, height)) = turned_frame else {
        return build(doc);
    };
    let mut upright = doc.clone();
    turn_element_boxes(upright.elements.iter_mut(), (f64::from(width), f64::from(height)));
    let mut paragraphs = build(&upright);
    turn_paragraphs(&mut paragraphs, (width as f32, height as f32));
    paragraphs
}

/// Per page, the corner coordinate sums a turned page's content is turned upright by, or `None` for
/// a page left as read.
type PageSums = Vec<Option<(f32, f32)>>;

/// The corner coordinate sums of the box around a page's paragraphs, or `None` when a paragraph
/// has no box to place it by.
fn content_sums(paragraphs: &[PdfParagraph]) -> Option<(f32, f32)> {
    let mut extent: Option<(f32, f32, f32, f32)> = None;
    for paragraph in paragraphs {
        let (left, bottom, right, top) = paragraph.block_bbox?;
        let segments = paragraph.lines.iter().flat_map(|line| &line.segments);
        for (x0, y0, x1, y1) in std::iter::once((left, bottom, right, top)).chain(segments.map(|segment| {
            (
                segment.x,
                segment.y,
                segment.x + segment.width,
                segment.y + segment.height,
            )
        })) {
            extent = Some(extent.map_or((x0, y0, x1, y1), |(a, b, c, d)| {
                (a.min(x0), b.min(y0), c.max(x1), d.max(y1))
            }));
        }
    }
    let (left, bottom, right, top) = extent?;
    [left, bottom, right, top]
        .iter()
        .all(|value| value.is_finite())
        .then_some((left + right, bottom + top))
}

/// `restructure`'s document for `pages`, run with every page in `turned` read where its text is
/// upright (see [`upright_pages`]) and its boxes returned to the page frame.
pub(super) fn restructured_upright(
    pages: &[Vec<PdfParagraph>],
    turned: &[bool],
    tables: &[crate::types::Table],
    page_heights: &[f32],
    restructure: impl FnOnce(&[Vec<PdfParagraph>]) -> Option<InternalDocument>,
) -> Option<InternalDocument> {
    let Some((upright, sums)) = upright_pages(pages, turned, tables, page_heights) else {
        return restructure(pages);
    };
    let mut doc = restructure(&upright)?;
    restore_document(&mut doc, &sums);
    Some(doc)
}

/// Pages in which every turned page is turned upright, for the document-wide structure pass, with
/// the sums [`restore_document`] turns its output back by. `None` when no page is turned. A page
/// turns about its height from `page_heights`, the frame the structure pass places its header and
/// footer bands in: turned about its content's own extent, text near the content's top would land
/// in the bottom band and read as a footer. Across, and with no height, it turns within its
/// content's extent. A run with tables keeps every frame: a table's box is not necessarily in its
/// paragraphs' frame, and its page number counts from the document's first page rather than the
/// run's. ~keep
fn upright_pages(
    pages: &[Vec<PdfParagraph>],
    turned: &[bool],
    tables: &[crate::types::Table],
    page_heights: &[f32],
) -> Option<(Vec<Vec<PdfParagraph>>, PageSums)> {
    if !tables.is_empty() {
        return None;
    }
    let sums: Vec<Option<(f32, f32)>> = pages
        .iter()
        .enumerate()
        .map(|(index, paragraphs)| {
            turned
                .get(index)
                .copied()
                .unwrap_or(false)
                .then(|| content_sums(paragraphs))
                .flatten()
                .map(|(sum_x, sum_y)| {
                    let height = page_heights.get(index).copied().filter(|h| h.is_finite() && *h > 0.0);
                    (sum_x, height.unwrap_or(sum_y))
                })
        })
        .collect();
    if sums.iter().all(Option::is_none) {
        return None;
    }
    let mut upright = pages.to_vec();
    for (paragraphs, page_sums) in upright.iter_mut().zip(&sums) {
        if let Some(page_sums) = page_sums {
            turn_paragraphs(paragraphs, *page_sums);
        }
    }
    Some((upright, sums))
}

/// Turn the boxes of the structure pass's output for the pages [`upright_pages`] turned back into
/// their page frame.
fn restore_document(doc: &mut InternalDocument, sums: &[Option<(f32, f32)>]) {
    for (index, page_sums) in sums.iter().enumerate() {
        let (Some((sum_x, sum_y)), Ok(page_number)) = (page_sums, u32::try_from(index + 1)) else {
            continue;
        };
        turn_element_boxes(
            doc.elements
                .iter_mut()
                .filter(|element| element.page == Some(page_number)),
            (f64::from(*sum_x), f64::from(*sum_y)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::hierarchy::SegmentData;
    use crate::pdf::structure::types::PdfLine;

    fn segment(text: &str, x: f32, y: f32, width: f32, height: f32) -> SegmentData {
        SegmentData {
            vertical_writing: false,
            text: text.into(),
            x,
            y,
            width,
            height,
            font_size: 10.0,
            is_bold: false,
            is_italic: false,
            is_monospace: false,
            baseline_y: y,
            rotation_degrees: 0.0,
            assigned_role: None,
            ocr_heading_spans: None,
            heading_text: None,
            ink_extent: None,
            text_style: None,
            inferred_space_offsets: Vec::new(),
        }
    }

    fn paragraph(segments: Vec<SegmentData>, block_bbox: Option<(f32, f32, f32, f32)>) -> PdfParagraph {
        let text = segments
            .iter()
            .map(|segment| segment.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let lines = segments
            .into_iter()
            .map(|segment| PdfLine {
                baseline_y: Some(segment.baseline_y),
                segments: vec![segment],
                native_scripts: Vec::new(),
                dominant_font_size: 10.0,
                is_bold: false,
                is_monospace: false,
                end: Default::default(),
            })
            .collect();
        PdfParagraph {
            word_count: 0,
            text,
            lines,
            dominant_font_size: 10.0,
            heading_level: None,
            is_bold: false,
            is_list_item: false,
            is_code_block: false,
            is_formula: false,
            is_page_furniture: false,
            layout_class: None,
            layout_region_path: None,
            ocr_source_spans: Vec::new(),
            caption_for: None,
            block_bbox,
        }
    }

    fn turned_table_doc(note_box: crate::types::BoundingBox, table_depth: u16) -> InternalDocument {
        use crate::types::{BoundingBox, Table, internal::ElementKind};

        let table_box = BoundingBox {
            x0: 100.0,
            y0: 100.0,
            x1: 500.0,
            y1: 400.0,
        };
        let mut doc = InternalDocument::new("pdf");
        let table_index = doc.push_table(Table {
            page_number: 1,
            bounding_box: Some(table_box),
            cells: vec![vec!["Cell".into()]],
            ..Default::default()
        });
        for (text, bbox) in [
            (
                "title",
                BoundingBox {
                    x0: 520.0,
                    y0: 240.0,
                    x1: 550.0,
                    y1: 260.0,
                },
            ),
            ("note", note_box),
        ] {
            let mut element = InternalElement::text(ElementKind::Paragraph, text, 0);
            element.page = Some(1);
            element.bbox = Some(bbox);
            doc.push_element(element);
        }
        let mut table = InternalElement::text(ElementKind::Table { table_index }, "", table_depth);
        table.page = Some(1);
        table.bbox = Some(table_box);
        doc.push_element(table);
        doc
    }

    fn element_order(doc: &InternalDocument) -> Vec<&str> {
        doc.elements
            .iter()
            .map(|element| match element.kind {
                crate::types::internal::ElementKind::Table { .. } => "table",
                _ => element.text.as_str(),
            })
            .collect()
    }

    type SegmentBox = (f32, f32, f32, f32, f32);
    type Geometry = (Option<(f32, f32, f32, f32)>, Vec<SegmentBox>);

    fn geometry(paragraph: &PdfParagraph) -> Geometry {
        (
            paragraph.block_bbox,
            paragraph
                .lines
                .iter()
                .flat_map(|line| &line.segments)
                .map(|segment| (segment.x, segment.y, segment.width, segment.height, segment.baseline_y))
                .collect(),
        )
    }

    #[test]
    fn a_read_turn_sums_the_page_and_backend_corrections() {
        assert_eq!(read_turn(0, Some(180)), 180);
        assert_eq!(read_turn(180, None), 180);
        assert_eq!(read_turn(90, Some(90)), 180);
        assert_eq!(read_turn(180, Some(180)), 0);
        assert_eq!(read_turn(0, Some(90)), 90);
        assert_eq!(read_turn(270, None), 270);
        assert_eq!(read_turn(0, None), 0);
    }

    /// A backend can read the rows of a raster that a PDF `/Rotate` turned, and report no orientation.
    /// Its boxes then lie across the page raster although the page was turned. ~keep
    #[test]
    fn the_boxes_tell_text_across_the_raster_from_text_along_the_turn() {
        let rows = [
            "Docling bundles PDF document conversion to",
            "JSON and Markdown in an easy self contained",
            "package",
        ];
        let stacked = |width: f32, height: f32| {
            let row = height / rows.len() as f32;
            let segments = rows
                .iter()
                .enumerate()
                .map(|(index, text)| segment(text, 302.0, 2882.0 + row * (rows.len() - 1 - index) as f32, width, row));
            paragraph(segments.collect(), None)
        };
        let short = |width: f32, height: f32| paragraph(vec![segment("package", 10.0, 10.0, width, height)], None);

        assert!(text_runs_across(&[stacked(1795.0, 301.0)]));
        assert!(!text_runs_across(&[stacked(301.0, 1795.0)]));
        assert!(text_runs_across(&[short(320.0, 77.0)]));
        assert!(!text_runs_across(&[short(77.0, 320.0)]));
        assert!(
            !text_runs_across(&[stacked(301.0, 1795.0), short(320.0, 77.0)]),
            "the longer text decides"
        );
        assert!(!text_runs_across(&[short(80.0, 80.0)]), "a tie keeps the turn");
        assert!(!text_runs_across(&[]));
    }

    /// A line near the top of the upright page stands along a side edge of the raster.
    #[test]
    fn a_quarter_turn_brings_a_side_edge_line_to_the_top_and_back() {
        for (correction, raster) in [(90, (10.0, 100.0, 20.0, 300.0)), (270, (80.0, 100.0, 90.0, 300.0))] {
            let (left, bottom, right, top) = raster;
            let original = paragraph(
                vec![segment("header", left, bottom, right - left, top - bottom)],
                Some(raster),
            );
            let turn = QuarterTurn::new(correction, (100, 400)).expect("a quarter turn");
            let mut pages = vec![vec![original.clone()]];

            let seen = with_quarter_turns_upright(&mut pages, &[Some(turn)], &[400.0], |pages, heights| {
                (pages[0][0].block_bbox, heights.to_vec())
            });

            assert_eq!(seen, (Some((100.0, 80.0, 300.0, 90.0)), vec![100.0]), "{correction}");
            assert_eq!(geometry(&pages[0][0]).0, geometry(&original).0, "{correction}");
        }
        assert_eq!(QuarterTurn::new(180, (100, 400)), None);
    }

    #[test]
    fn a_sideways_ocr_title_stays_above_its_table_in_assembly() {
        use crate::types::{BoundingBox, Table, internal::ElementKind};

        // Use the same units for both inputs to isolate the reading axis from
        // any pixel-to-point scaling. Both boxes are horizontal when upright.
        let title = paragraph(
            vec![segment("Warehouse Inventory", 120.0, 120.0, 30.0, 220.0)],
            Some((120.0, 120.0, 150.0, 340.0)),
        );
        let table = Table {
            cells: vec![vec!["Item".into(), "Units".into()], vec!["Crate".into(), "17".into()]],
            page_number: 1,
            bounding_box: Some(BoundingBox {
                x0: 240.0,
                y0: 160.0,
                x1: 490.0,
                y1: 540.0,
            }),
            ..Default::default()
        };
        let turn = QuarterTurn::new(90, (600, 800)).unwrap();
        let pages = vec![vec![title]];
        assert!(!text_runs_across(&pages[0]));
        let table_is_after_title = |doc: &InternalDocument| {
            let title = doc
                .elements
                .iter()
                .position(|element| &*element.text == "Warehouse Inventory");
            let table = doc
                .elements
                .iter()
                .position(|element| matches!(element.kind, ElementKind::Table { .. }));
            title.zip(table).is_some_and(|(title, table)| title < table)
        };

        // Demonstrate that assembly itself places the same two boxes correctly
        // when they are actually supplied in the upright reading frame.
        let mut upright = pages[0].clone();
        turn_quarter(&mut upright, turn);
        let mut upright_table = table.clone();
        let (x0, y0, x1, y1) = turn.map((240.0, 160.0, 490.0, 540.0));
        upright_table.bounding_box = Some(BoundingBox {
            x0: x0.into(),
            y0: y0.into(),
            x1: x1.into(),
            y1: y1.into(),
        });
        let control = crate::pdf::structure::assemble_single_page_document(upright, &[upright_table], None);
        assert!(
            table_is_after_title(&control),
            "upright control must retain both title and table in order"
        );

        let tables = [table];
        let mut assembled = restructured_sideways_upright(&pages, &[Some(turn)], &tables, &[800.0], |pages, _, _| {
            Some(crate::pdf::structure::assemble_single_page_document(
                pages[0].clone(),
                &tables,
                None,
            ))
        })
        .expect("sideways assembly");
        order_sideways_tables(&mut assembled, |_| None);
        assert!(
            !table_is_after_title(&assembled),
            "unknown frames must retain baseline order"
        );
        use super::super::rendering::PageBoxPt;
        let media_box = PageBoxPt {
            llx: 40.0,
            lly: -50.0,
            urx: 340.0,
            ury: 150.0,
        };
        let media_table_box = BoundingBox {
            x0: 160.0,
            y0: -10.0,
            x1: 285.0,
            y1: 85.0,
        };
        assembled.tables[0].bounding_box = Some(media_table_box);
        let title_box = assembled
            .elements
            .iter()
            .find(|element| element.text == "Warehouse Inventory")
            .unwrap()
            .bbox;
        let mut with_child = assembled.clone();
        let title_index = with_child
            .elements
            .iter()
            .position(|element| element.text == "Warehouse Inventory")
            .unwrap();
        with_child.elements.insert(
            title_index + 1,
            InternalElement::text(ElementKind::Paragraph, "Child", 1),
        );
        order_sideways_tables(&mut with_child, |_| Some((turn, media_box)));
        assert!(
            !table_is_after_title(&with_child),
            "the correction must not split an element subtree"
        );
        let mut with_relationship = assembled.clone();
        with_relationship
            .relationships
            .push(crate::types::internal::Relationship {
                source: title_index as u32,
                target: crate::types::internal::RelationshipTarget::Index(0),
                kind: crate::types::internal::RelationshipKind::Caption,
            });
        order_sideways_tables(&mut with_relationship, |_| Some((turn, media_box)));
        assert!(
            !table_is_after_title(&with_relationship),
            "linked elements must retain their indices"
        );
        order_sideways_tables(&mut assembled, |_| Some((turn, media_box)));
        assert!(
            table_is_after_title(&assembled),
            "sideways title/table ordering must match the upright control"
        );
        assert_eq!(assembled.tables[0].bounding_box, Some(media_table_box));
        assert_eq!(
            assembled
                .elements
                .iter()
                .find(|element| element.text == "Warehouse Inventory")
                .unwrap()
                .bbox,
            title_box
        );
        let plain = crate::rendering::render_plain(&assembled);
        assert!(
            plain
                .find("Warehouse Inventory")
                .zip(plain.find("Crate"))
                .is_some_and(|(title, table)| title < table),
            "the plain renderer must follow the corrected element order"
        );
    }

    #[test]
    fn a_270_degree_table_moves_before_only_its_adjacent_leaf_below_it() {
        use crate::types::BoundingBox;

        let turn = QuarterTurn::new(270, (600, 800)).expect("a quarter turn");
        let page_box = super::super::rendering::PageBoxPt {
            llx: 0.0,
            lly: 0.0,
            urx: 600.0,
            ury: 800.0,
        };
        let below = BoundingBox {
            x0: 20.0,
            y0: 240.0,
            x1: 40.0,
            y1: 260.0,
        };
        let mut doc = turned_table_doc(below, 0);
        let table_box = doc.tables[0].bounding_box;

        order_sideways_tables(&mut doc, |_| Some((turn, page_box)));

        assert_eq!(element_order(&doc), ["title", "table", "note"]);
        assert_eq!(doc.tables[0].bounding_box, table_box);

        let overlapping_note = BoundingBox {
            x0: 80.0,
            y0: 240.0,
            x1: 120.0,
            y1: 260.0,
        };
        let mut overlap = turned_table_doc(overlapping_note, 0);
        order_sideways_tables(&mut overlap, |_| Some((turn, page_box)));
        assert_eq!(element_order(&overlap), ["title", "note", "table"]);

        let mut nested = turned_table_doc(below, 1);
        order_sideways_tables(&mut nested, |_| Some((turn, page_box)));
        assert_eq!(element_order(&nested), ["title", "note", "table"]);

        let mut table_with_child = turned_table_doc(below, 0);
        let mut child =
            crate::types::internal::InternalElement::text(crate::types::internal::ElementKind::Paragraph, "child", 1);
        child.page = Some(1);
        table_with_child.push_element(child);
        order_sideways_tables(&mut table_with_child, |_| Some((turn, page_box)));
        assert_eq!(element_order(&table_with_child), ["title", "note", "table", "child"]);

        let mut owned = turned_table_doc(below, 0);
        owned.relationships.push(crate::types::internal::Relationship {
            source: 0,
            target: crate::types::internal::RelationshipTarget::Index(2),
            kind: crate::types::internal::RelationshipKind::Caption,
        });
        order_sideways_tables(&mut owned, |_| Some((turn, page_box)));
        assert_eq!(element_order(&owned), ["title", "note", "table"]);

        let quarter_turn = QuarterTurn::new(90, (600, 800)).expect("a quarter turn");
        let mut ninety = turned_table_doc(
            BoundingBox {
                x0: 520.0,
                y0: 240.0,
                x1: 550.0,
                y1: 260.0,
            },
            0,
        );
        order_sideways_tables(&mut ninety, |_| Some((quarter_turn, page_box)));
        assert_eq!(element_order(&ninety), ["title", "note", "table"]);

        let mut no_frame = turned_table_doc(below, 0);
        order_sideways_tables(&mut no_frame, |_| None);
        assert_eq!(element_order(&no_frame), ["title", "note", "table"]);
    }

    #[test]
    fn a_detached_pdf_route_orders_point_boxes_without_backend_auto_rotation() {
        use crate::types::{BoundingBox, Table, internal::ElementKind};

        let mut metadata = crate::types::Metadata::default();
        metadata
            .additional
            .insert("ocr_page_correction_degrees".into(), 90.into());
        let vertical = vec![paragraph(
            vec![segment("Quarterly overview", 40.0, 80.0, 60.0, 170.0)],
            Some((40.0, 80.0, 100.0, 250.0)),
        )];
        let turn = detached_route_turn(&metadata, (600, 400), &vertical).expect("route turn");
        let across = vec![paragraph(
            vec![segment("Quarterly overview", 40.0, 80.0, 170.0, 10.0)],
            Some((40.0, 80.0, 210.0, 90.0)),
        )];
        assert!(detached_route_turn(&metadata, (600, 400), &across).is_none());
        let tied = vec![vertical[0].clone(), across[0].clone()];
        assert!(detached_route_turn(&metadata, (600, 400), &tied).is_none());
        let unmeasurable = vec![paragraph(vec![segment("No geometry", 0.0, 0.0, 0.0, 0.0)], None)];
        assert!(detached_route_turn(&metadata, (600, 400), &unmeasurable).is_none());
        assert!(detached_route_turn(&metadata, (600, 400), &[]).is_none());
        assert!(detached_route_turn(&metadata, (0, 400), &vertical).is_none());
        metadata.additional.insert("auto_rotated".into(), true.into());
        assert!(detached_route_turn(&metadata, (600, 400), &vertical).is_none());

        // The detached owner publishes text relative to the raster origin and
        // tables in MediaBox coordinates. Use a nonzero MediaBox and 2 px/pt.
        let page_box = super::super::rendering::PageBoxPt {
            llx: 40.0,
            lly: -50.0,
            urx: 340.0,
            ury: 150.0,
        };
        let table_box = BoundingBox {
            x0: 160.0,
            y0: -10.0,
            x1: 285.0,
            y1: 85.0,
        };
        let title_box = BoundingBox {
            x0: 20.0,
            y0: 40.0,
            x1: 50.0,
            y1: 125.0,
        };
        let mut doc = InternalDocument::new("pdf");
        let table_index = doc.push_table(Table {
            page_number: 1,
            bounding_box: Some(table_box),
            cells: vec![vec!["Family".into()]],
            ..Default::default()
        });
        let mut table = InternalElement::text(ElementKind::Table { table_index }, "", 0);
        table.page = Some(1);
        table.bbox = Some(table_box);
        doc.push_element(table);
        let mut title = InternalElement::text(ElementKind::Paragraph, "Quarterly overview", 0);
        title.page = Some(1);
        title.bbox = Some(title_box);
        doc.push_element(title);

        order_sideways_tables_in_points(&mut doc, 2, turn, page_box);
        assert!(matches!(doc.elements[0].kind, ElementKind::Table { .. }));
        order_sideways_tables_in_points(&mut doc, 1, turn, page_box);
        assert_eq!(doc.elements[0].text, "Quarterly overview");
        assert_eq!(doc.elements[0].bbox, Some(title_box));
        assert_eq!(doc.tables[0].bounding_box, Some(table_box));
        assert!(matches!(doc.elements[1].kind, ElementKind::Table { .. }));
    }

    #[test]
    fn a_half_turn_maps_boxes_onto_boxes_and_undoes_itself() {
        let original = paragraph(
            vec![
                segment("first", 10.0, 70.0, 30.0, 10.0),
                segment("second", 10.0, 60.0, 50.0, 10.0),
            ],
            Some((10.0, 60.0, 60.0, 80.0)),
        );
        let mut turned = vec![original.clone()];
        turn_paragraphs(&mut turned, (100.0, 200.0));

        assert_eq!(
            geometry(&turned[0]),
            (
                Some((40.0, 120.0, 90.0, 140.0)),
                vec![(60.0, 120.0, 30.0, 10.0, 120.0), (40.0, 130.0, 50.0, 10.0, 130.0)]
            )
        );
        assert_eq!(turned[0].lines[0].baseline_y, Some(120.0));
        turn_paragraphs(&mut turned, (100.0, 200.0));
        assert_eq!(geometry(&turned[0]), geometry(&original));
        assert_eq!(turned[0].lines[1].baseline_y, Some(60.0));
    }

    /// The two pieces of one upside-down row: in the page raster the row's first piece is the
    /// right one. Turned upright within the content's own extent it is the left one.
    #[test]
    fn a_turned_page_is_upright_for_the_structure_pass_and_restored_after() {
        let first = paragraph(
            vec![segment("Landlord:", 300.0, 50.0, 60.0, 10.0)],
            Some((300.0, 50.0, 360.0, 60.0)),
        );
        let second = paragraph(
            vec![segment("Brazos Industrial", 200.0, 50.0, 90.0, 10.0)],
            Some((200.0, 50.0, 290.0, 60.0)),
        );
        let pages = vec![vec![first, second]];

        let (upright, sums) = upright_pages(&pages, &[true], &[], &[]).expect("a turned page");
        assert_eq!(sums, vec![Some((560.0, 110.0))]);
        let lefts: Vec<f32> = upright[0]
            .iter()
            .map(|paragraph| paragraph.lines[0].segments[0].x)
            .collect();
        assert_eq!(lefts, vec![200.0, 270.0]);

        let mut doc = InternalDocument::new("pdf");
        let mut element = InternalElement::text(crate::types::internal::ElementKind::Paragraph, "Landlord:", 0);
        element.page = Some(1);
        element.bbox = Some(crate::types::BoundingBox {
            x0: 200.0,
            y0: 50.0,
            x1: 260.0,
            y1: 60.0,
        });
        doc.push_element(element);
        restore_document(&mut doc, &sums);
        assert_eq!(
            doc.elements[0].bbox,
            Some(crate::types::BoundingBox {
                x0: 300.0,
                y0: 50.0,
                x1: 360.0,
                y1: 60.0,
            })
        );
    }

    /// With its height known, a page turns about it: a body line near the content's top stays as
    /// far from the page's bottom edge as it sat from the top, out of the footer band.
    #[test]
    fn a_turned_page_with_a_height_turns_about_the_page_not_its_content() {
        let line = paragraph(
            vec![segment("repeated", 100.0, 580.0, 200.0, 20.0)],
            Some((100.0, 580.0, 300.0, 600.0)),
        );
        let prose = paragraph(
            vec![segment("prose", 100.0, 50.0, 300.0, 350.0)],
            Some((100.0, 50.0, 400.0, 400.0)),
        );
        let pages = vec![vec![line, prose]];

        let (upright, sums) = upright_pages(&pages, &[true], &[], &[1000.0]).expect("a turned page");
        assert_eq!(sums, vec![Some((500.0, 1000.0))]);
        assert_eq!(upright[0][0].block_bbox, Some((200.0, 400.0, 400.0, 420.0)));
    }

    #[test]
    fn upright_pages_leave_unturned_pages_and_runs_with_tables_alone() {
        let page = vec![paragraph(
            vec![segment("text", 0.0, 0.0, 10.0, 10.0)],
            Some((0.0, 0.0, 10.0, 10.0)),
        )];
        assert!(upright_pages(std::slice::from_ref(&page), &[false], &[], &[]).is_none());
        let table = crate::types::Table {
            page_number: 1,
            ..Default::default()
        };
        assert!(upright_pages(std::slice::from_ref(&page), &[true], &[table], &[]).is_none());
        let boxless = vec![paragraph(vec![segment("text", 0.0, 0.0, 10.0, 10.0)], None)];
        assert!(upright_pages(&[boxless], &[true], &[], &[]).is_none());
    }

    #[test]
    fn a_read_turned_in_its_frame_is_assembled_upright_and_returned_in_the_frame() {
        let mut doc = InternalDocument::new("pdf");
        let mut element = InternalElement::text(crate::types::internal::ElementKind::Paragraph, "row", 0);
        element.bbox = Some(crate::types::BoundingBox {
            x0: 10.0,
            y0: 20.0,
            x1: 40.0,
            y1: 30.0,
        });
        doc.push_element(element);

        let paragraphs = paragraphs_read_upright(&doc, Some((100, 200)), |upright| {
            let bbox = upright.elements[0].bbox.expect("a box");
            assert_eq!((bbox.x0, bbox.y0, bbox.x1, bbox.y1), (60.0, 170.0, 90.0, 180.0));
            let (left, bottom, right, top) = (
                bbox.x0 as f32,
                200.0 - bbox.y1 as f32,
                bbox.x1 as f32,
                200.0 - bbox.y0 as f32,
            );
            vec![paragraph(
                vec![segment("row", left, bottom, right - left, top - bottom)],
                Some((left, bottom, right, top)),
            )]
        });

        assert_eq!(paragraphs[0].block_bbox, Some((10.0, 170.0, 40.0, 180.0)));
        assert_eq!(
            doc.elements[0].bbox.map(|bbox| bbox.x0),
            Some(10.0),
            "the read itself is untouched"
        );
    }
}
