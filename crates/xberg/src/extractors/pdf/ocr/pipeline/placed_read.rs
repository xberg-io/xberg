//! The page text of a read without native glyphs: the read, with the native lines put in by position.

use super::super::document::{
    LineAt, LineBox, PageLineBoxes, insert_elements, known_line_boxes, line_key, native_line_runs, segments_line_at,
};
use super::super::hidden_layer::{
    drop_hidden_lines_in_tables, lines_not_read_in_place, missing_native_lines, pieces_of, place_lines,
};
use super::MergeGeometrySession;
use crate::ocr_metadata_keys::{OCR_AUTO_ROTATED_METADATA_KEY, OCR_ORIENTATION_DEGREES_METADATA_KEY};
use crate::pdf::hierarchy::{SegmentData, upright_rect_to_page};
use crate::pdf::structure::types::PdfParagraph;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use std::ops::Range;
use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::geometry::Rect;

/// What a page lends to its join: the read's line boxes come from its paragraphs, and the page
/// document takes the same lines as the text.
pub(super) struct PlacedPage<'a> {
    pub(super) number: u32,
    pub(super) scale: Option<(f32, f32)>,
    pub(super) paragraphs: &'a ahash::AHashMap<u32, Vec<PdfParagraph>>,
    pub(super) documents: &'a mut ahash::AHashMap<u32, InternalDocument>,
}

/// The read with the lines of `native` that it does not hold in their place put there. `None` when
/// the read adds no word to the native text.
pub(super) fn join(
    page: PlacedPage<'_>,
    geometry: &mut MergeGeometrySession<'_>,
    native: &str,
    read: &str,
) -> Option<String> {
    missing_native_lines(native, read)?;
    // Geometry is optional evidence: without it the lines follow the read. ~keep
    // The tables from the top of the page, or as the document holds them without geometry. ~keep
    let held = page
        .documents
        .get(&page.number)
        .map_or(0, |document| document.tables.len());
    let mut order: Vec<u32> = (0..held as u32).collect();
    let shown = shown_boxes(&page, geometry, &mut order);
    let normalized = shown
        .as_ref()
        .and_then(|shown| fold_positioned_whitespace(native, &shown.boxes.layer, &shown.inline_controls));
    let boxes = shown.as_ref().map(|shown| &shown.boxes);
    // A read that the backend turned holds its tables in a frame that the page does not show. No table takes a
    // place there, and the tables keep their order. ~keep
    let turned = page
        .documents
        .get(&page.number)
        .is_some_and(|document| backend_turned(&document.metadata));
    let rows = page
        .documents
        .get(&page.number)
        .filter(|_| !turned)
        .map_or_else(Vec::new, |document| table_rows(document, read, &order));
    let tops = shown.as_ref().map_or(&[][..], |shown| &shown.tops);
    let table_places: Vec<_> = rows
        .iter()
        .zip(tops)
        .map(|((_, lines), &top)| (lines.clone(), top))
        .collect();
    let mut missing = lines_not_read_in_place(normalized.as_deref().unwrap_or(native), boxes);
    let tables = page
        .documents
        .get(&page.number)
        .map_or(&[][..], |document| &document.tables);
    if !tables.is_empty()
        && let Some(painted) = painted_boxes(page.number, geometry)
    {
        drop_hidden_lines_in_tables(&mut missing, &painted, tables);
    }
    let (joined, placed) = place_lines(read, &missing, boxes, &table_places);
    if let Some(document) = page.documents.get_mut(&page.number) {
        add_table_elements(document, page.number);
        // A page that takes no line keeps its elements as they are. ~keep
        if !placed.is_empty() && !turned {
            order_table_elements(document, &order);
        }
        insert_lines(document, read, &placed, &rows);
    }
    Some(joined)
}

/// Whether the backend turned the raster to read it. The record stays after the boxes are turned back.
fn backend_turned(metadata: &crate::types::Metadata) -> bool {
    let fact = |key: &str| metadata.additional.get(key);
    fact(OCR_AUTO_ROTATED_METADATA_KEY).and_then(serde_json::Value::as_bool) == Some(true)
        && fact(OCR_ORIENTATION_DEGREES_METADATA_KEY)
            .and_then(serde_json::Value::as_i64)
            .is_some_and(|degrees| degrees % 360 != 0)
}

type RowControlBreaks = Option<Vec<usize>>;

/// Only collapse a separator within a positioned row after accounting for every native row in
/// source order. A break between two positioned rows is kept, and a partial inventory cannot
/// join even an otherwise matching pair of fragments. ~keep
fn fold_positioned_whitespace(native: &str, layer: &[LineAt], inline_controls: &[RowControlBreaks]) -> Option<String> {
    if layer.len() != inline_controls.len() || inline_controls.iter().all(Option::is_none) {
        return None;
    }
    let mut native = native.lines().filter(|line| !line.trim().is_empty());
    let mut projected = Vec::with_capacity(layer.len());
    for (row, controls) in layer.iter().zip(inline_controls) {
        let first = native.next()?;
        let key = line_key(first);
        let Some(breaks) = controls else {
            if key != row.key {
                return None;
            }
            projected.push(first.to_owned());
            continue;
        };
        let mut physical_line = first.to_owned();
        let mut unmatched = row.key.as_str();
        let mut fragment = key;
        while unmatched != fragment.as_str() {
            let rest = unmatched.strip_prefix(fragment.as_str())?;
            let boundary = row.key.len() - rest.len();
            if breaks.binary_search(&boundary).is_err() {
                return None;
            }
            unmatched = rest.strip_prefix(' ')?;
            let continuation = native.next()?;
            physical_line.push('\n');
            physical_line.push_str(continuation);
            fragment = line_key(continuation);
        }
        projected.push(fold_control_runs(&physical_line));
    }
    native.next().is_none().then(|| projected.join("\n"))
}

fn fold_control_runs(line: &str) -> String {
    let mut folded = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    let is_separator = |ch| matches!(ch, ' ' | '\t' | '\n' | '\r');
    while let Some(ch) = chars.next() {
        let start = folded.len();
        folded.push(ch);
        if is_separator(ch) {
            let mut has_control = ch != ' ';
            while let Some(ch) = chars.next_if(|&ch| is_separator(ch)) {
                folded.push(ch);
                has_control |= ch != ' ';
            }
            if has_control {
                folded.truncate(start);
                folded.push(' ');
            }
        }
    }
    folded
}

/// What the page shows where: the line boxes, the breaks inside a row and the top edge of each table.
struct ShownPage {
    boxes: PageLineBoxes,
    inline_controls: Vec<RowControlBreaks>,
    tops: Vec<Option<LineBox>>,
}

/// The line boxes of the page as it is shown, for the comparison and the order alone. Both sides come from the
/// page before its `/Rotate` turns it: a read is turned back to that page, and the native lines stand on it.
fn shown_boxes(page: &PlacedPage<'_>, geometry: &mut MergeGeometrySession<'_>, order: &mut [u32]) -> Option<ShownPage> {
    let segments = geometry.native_segments(page.number).ok().flatten()?;
    let paragraphs = page.paragraphs.get(&page.number).map_or(&[][..], Vec::as_slice);
    let (doc, index) = native_page(page.number, geometry)?;
    let (x, y) = geometry.page_box(page.number)?.0.corner();
    let (layer, inline_controls) = native_lines(&segments);
    let mut boxes = PageLineBoxes {
        layer,
        ocr: known_line_boxes(&[], &with_a_place(paragraphs), page.scale?).ocr,
    };
    for line in &mut boxes.layer {
        line.bbox = as_shown(doc, index, line.bbox);
    }
    // The lines of a read are measured from the corner of the page.
    for line in &mut boxes.ocr {
        let LineBox {
            left,
            top,
            right,
            bottom,
        } = line.bbox;
        let on_page = LineBox {
            left: left + x,
            top: top + y,
            right: right + x,
            bottom: bottom + y,
        };
        line.bbox = as_shown(doc, index, on_page);
    }
    let tops = page.documents.get(&page.number).map_or_else(Vec::new, |document| {
        table_tops(document, order, |place| as_shown(doc, index, place))
    });
    if boxes.layer.is_empty() {
        return None;
    }
    Some(ShownPage {
        boxes,
        inline_controls,
        tops,
    })
}

/// The paragraphs whose lines have a place. The segments of a line without a baseline are placeholders at the
/// corner of the page.
fn with_a_place(paragraphs: &[PdfParagraph]) -> Vec<PdfParagraph> {
    let placed = |paragraph: &&PdfParagraph| paragraph.lines.iter().all(|line| line.baseline_y.is_some());
    paragraphs.iter().filter(placed).cloned().collect()
}

/// The native lines with their boxes in the user space of the page. The width of a turned segment runs along its
/// text, so its lines are made where the text is upright.
fn native_lines(segments: &[SegmentData]) -> (Vec<LineAt>, Vec<RowControlBreaks>) {
    let mut lines = Vec::new();
    let mut inline_controls = Vec::new();
    for run in segments.chunk_by(SegmentData::has_same_rotation) {
        let upright: Vec<SegmentData> = run
            .iter()
            .map(|segment| {
                let (x, y) = segment.upright_origin();
                let baseline_y = segment.upright_baseline();
                SegmentData {
                    x,
                    y,
                    baseline_y,
                    ..segment.clone()
                }
            })
            .collect();
        let rotation = run[0].rotation_degrees;
        for row in native_line_runs(&upright) {
            if let Some(line) = segments_line_at(row, true) {
                inline_controls.push(control_breaks(row));
                lines.push(LineAt {
                    bbox: on_the_page(line.bbox, rotation),
                    ..line
                });
            }
        }
    }
    (lines, inline_controls)
}

/// Byte offsets in the normalized row key where a line break is actually inside a positioned
/// segment. A separator between independent segments never supplies evidence for folding. ~keep
fn control_breaks(row: &[SegmentData]) -> RowControlBreaks {
    if !row.iter().any(|segment| segment.text.contains(['\n', '\r', '\t'])) {
        return None;
    }
    let mut breaks = Vec::new();
    let mut key_len = 0;
    for segment in row {
        let text = crate::extractors::pdf::unmapped_glyphs::readable_text(&segment.text);
        let mut chunks = text.split('\n').map(line_key).filter(|key| !key.is_empty());
        if let Some(first) = chunks.next() {
            key_len += usize::from(key_len > 0) + first.len();
            for chunk in chunks {
                breaks.push(key_len);
                key_len += 1 + chunk.len();
            }
        }
    }
    Some(breaks)
}

/// The box on the page of a box in the frame where text turned by `rotation` degrees is upright.
fn on_the_page(upright: LineBox, rotation: f32) -> LineBox {
    let (left, top, right, bottom) =
        upright_rect_to_page((upright.left, upright.top, upright.right, upright.bottom), rotation);
    LineBox {
        left,
        top,
        right,
        bottom,
    }
}

/// The boxes of the text that paints, on the page as it is shown. The read of the spans has turned some of them
/// with the page already, and says so on each span.
fn painted_boxes(page_number: u32, geometry: &MergeGeometrySession<'_>) -> Option<Vec<LineBox>> {
    let (doc, index) = native_page(page_number, geometry)?;
    let spans = doc.extract_painting_spans(index).ok()?;
    let painted = spans.iter().filter(|span| !span.text.trim().is_empty());
    Some(
        painted
            .map(|span| {
                let place = line_box(span.page_bbox());
                if span.page_rotation_applied == 0 {
                    as_shown(doc, index, place)
                } else {
                    place
                }
            })
            .collect(),
    )
}

/// The open native document and the index of the page in it.
fn native_page<'g>(page_number: u32, geometry: &'g MergeGeometrySession<'_>) -> Option<(&'g PdfDocument, usize)> {
    let document = geometry.document.as_ref()?.as_ref()?;
    Some((&document.doc, (page_number as usize).checked_sub(1)?))
}

/// The place on the page as it is shown of a box in the user space of the page. A page without a box is not
/// turned: the read of the spans leaves it as it is too.
fn as_shown(doc: &PdfDocument, index: usize, place: LineBox) -> LineBox {
    let rect = Rect::new(
        place.left,
        place.top,
        place.right - place.left,
        place.bottom - place.top,
    );
    line_box(doc.rect_as_displayed(index, rect).unwrap_or(rect))
}

fn line_box(rect: Rect) -> LineBox {
    LineBox {
        left: rect.x,
        top: rect.y,
        right: rect.x + rect.width,
        bottom: rect.y + rect.height,
    }
}

/// The top edge that each table shows, as a box without height, in `order`: the order in which a read prints the
/// tables, from the top of the page and then from the left. A table without a box has no place and comes last, in
/// the order it is held, as the read prints it. The tables lie in the user space of the page.
fn table_tops(
    document: &InternalDocument,
    order: &mut [u32],
    as_shown: impl Fn(LineBox) -> LineBox,
) -> Vec<Option<LineBox>> {
    let places: Vec<Option<LineBox>> = document
        .tables
        .iter()
        .map(|table| {
            let bbox = table.bounding_box?;
            Some(as_shown(LineBox {
                left: bbox.x0 as f32,
                top: bbox.y0 as f32,
                right: bbox.x1 as f32,
                bottom: bbox.y1 as f32,
            }))
        })
        .collect();
    // The vertical axis points up: `bottom` is the edge that shows on top. ~keep
    order.sort_by(|&a, &b| match (places[a as usize], places[b as usize]) {
        (Some(a), Some(b)) => b.bottom.total_cmp(&a.bottom).then(a.left.total_cmp(&b.left)),
        (a, b) => a.is_none().cmp(&b.is_none()),
    });
    order
        .iter()
        .map(|&table| {
            places[table as usize].map(|place| LineBox {
                top: place.bottom,
                ..place
            })
        })
        .collect()
}

/// The lines of the read that print each table, in `order`. A read prints a table as a block of Markdown rows, one
/// for each row and one under the first row. A page whose blocks are not its tables, in number or in rows, has none.
fn table_rows(document: &InternalDocument, read: &str, order: &[u32]) -> Vec<(u32, Range<usize>)> {
    let mut blocks: Vec<Range<usize>> = Vec::new();
    for (at, line) in read.trim_end().lines().enumerate() {
        if !line.starts_with('|') {
            continue;
        }
        match blocks.last_mut() {
            Some(block) if block.end == at => block.end += 1,
            _ => blocks.push(at..at + 1),
        }
    }
    let printed = |table: u32| document.tables[table as usize].cells.len() + 1;
    let fits = blocks.len() == order.len()
        && blocks
            .iter()
            .zip(order)
            .all(|(block, &table)| block.len() == printed(table));
    if !fits {
        return Vec::new();
    }
    order.iter().copied().zip(blocks).collect()
}

/// Give each table of a read of tables alone an element. Without one a table would follow every line, and Plain would
/// not print it as text.
fn add_table_elements(document: &mut InternalDocument, page_number: u32) {
    if !document.elements.is_empty() {
        return;
    }
    for table_index in 0..document.tables.len() as u32 {
        let element = InternalElement::text(ElementKind::Table { table_index }, "", 0);
        document.push_element(element.with_page(page_number));
    }
}

/// Put the table elements in `order`, in the places that table elements hold: the document can hold a lower table
/// first.
fn order_table_elements(document: &mut InternalDocument, order: &[u32]) {
    let rank = |element: &InternalElement| match element.kind {
        ElementKind::Table { table_index } => order.iter().position(|&table| table == table_index),
        _ => None,
    };
    let places: Vec<usize> = (0..document.elements.len())
        .filter(|&at| rank(&document.elements[at]).is_some())
        .collect();
    let mut tables: Vec<_> = places.iter().map(|&at| document.elements[at].clone()).collect();
    tables.sort_by_key(rank);
    for (at, table) in places.into_iter().zip(tables) {
        document.elements[at] = table;
    }
}

/// Insert each line before the element that holds the read line it precedes, or after that element
/// when it also holds the read line above.
fn insert_lines(document: &mut InternalDocument, read: &str, placed: &[(usize, &str)], rows: &[(u32, Range<usize>)]) {
    let holders: Vec<Option<usize>> = holders(document, read)
        .into_iter()
        .zip(table_holders(document, read.trim_end().lines().count(), rows))
        .map(|(text, table)| text.or(table))
        .collect();
    // The document need not follow the read. A line goes below what the read puts before it, and below the typed
    // lines before it, so that they keep the order of the text. ~keep
    let mut last = 0;
    let at: Vec<(usize, &str)> = placed
        .iter()
        .map(|&(before, line)| {
            let (above, below) = holders.split_at(before.min(holders.len()));
            let above = above.iter().rev().find_map(|&holder| holder);
            let at = match below.iter().find_map(|&holder| holder) {
                // The lines that precede the whole read lead the document: its first element need not hold
                // the first read line. ~keep
                _ if before == 0 => 0,
                Some(holder) => above.map_or(holder, |above| holder.max(above + 1)),
                None => document.elements.len(),
            };
            last = last.max(at);
            (last, line)
        })
        .collect();
    // Each line that is in moves the later ones by one. ~keep
    for (inserted, (at, line)) in at.into_iter().enumerate() {
        let element = InternalElement::text(
            ElementKind::OcrText {
                level: crate::types::ocr_elements::OcrElementLevel::Block,
            },
            line,
            0,
        );
        insert_elements(document, at + inserted, vec![element]);
    }
}

/// The element of each table, at the line of the read that is its first row.
fn table_holders(document: &InternalDocument, lines: usize, rows: &[(u32, Range<usize>)]) -> Vec<Option<usize>> {
    let mut holders = vec![None; lines];
    for (table, block) in rows {
        let kind = ElementKind::Table { table_index: *table };
        holders[block.start] = document.elements.iter().position(|element| element.kind == kind);
    }
    holders
}

/// For each line of the read, the index of the element that holds it, or of the first one when the elements hold
/// its cells. The search goes forward, so that equal lines take the elements in order. A row of a table or a line
/// with markup has none.
fn holders(document: &InternalDocument, read: &str) -> Vec<Option<usize>> {
    let lines: Vec<(usize, &str)> = document
        .elements
        .iter()
        .enumerate()
        .flat_map(|(index, element)| element.text.lines().map(move |line| (index, line.trim())))
        .collect();
    let mut next = 0;
    read.trim_end()
        .lines()
        .map(|line| {
            let line = line.trim();
            let pieces = |at: usize| pieces_of(lines[at..].iter().map(|&(_, held)| held), line);
            let (found, count) = (next..lines.len()).find_map(|at| Some((at, pieces(at)?)))?;
            next = found + count;
            Some(lines[found].0)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::internal::{Relationship, RelationshipKind, RelationshipTarget};

    fn element(text: &str) -> InternalElement {
        let level = crate::types::ocr_elements::OcrElementLevel::Block;
        InternalElement::text(ElementKind::OcrText { level }, text, 0)
    }

    const LABEL: &str = "Harbor lantern winter check.";

    fn typed_label_pdf(mapped: bool) -> bytes::Bytes {
        label_pdf(mapped, "")
    }

    /// Two labels, each drawn after the text state operators of `mode`.
    fn label_pdf(mapped: bool, mode: &str) -> bytes::Bytes {
        use lopdf::{Document, Object, Stream, dictionary};

        let mut document = Document::load_mem(&crate::pdf::render::build_minimal_pdf_with_mediabox(612.0, 792.0))
            .expect("open the one-page fixture");
        let page = *document.get_pages().get(&1).expect("first page");
        let mut font = dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
        };
        let label = if mapped {
            let cmap = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
                1 begincodespacerange <00> <FF> endcodespacerange\n\
                3 beginbfchar <01> <0009000A0020> <02> <0009000D0020> <03> <0009> endbfchar\n\
                endcmap CMapName currentdict /CMap defineresource pop end end";
            let cmap = document.add_object(Stream::new(dictionary! {}, cmap.to_vec()));
            font.set("ToUnicode", cmap);
            font.set("Encoding", dictionary! {
                "Type" => "Encoding", "BaseEncoding" => "WinAnsiEncoding",
                "Differences" => vec![1.into(), Object::Name(b"space".to_vec()), Object::Name(b"space".to_vec()), Object::Name(b"space".to_vec())],
            });
            b"Harbor\x01lantern\x02winter\x03check.".as_slice()
        } else {
            LABEL.as_bytes()
        };
        let font = document.add_object(font);
        document.get_object_mut(page).unwrap().as_dict_mut().unwrap().set(
            "Resources",
            dictionary! {
                "Font" => dictionary! { "F1" => font },
            },
        );
        let label = hex::encode(label);
        let text = format!("BT {mode}/F1 14 Tf 1 0 0 1 72 700 Tm <{label}> Tj 1 0 0 1 72 80 Tm <{label}> Tj ET");
        document
            .add_page_contents(page, text.into_bytes())
            .expect("draw the two typed labels");
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("write the typed label fixture");
        bytes.into()
    }

    #[test]
    fn typed_space_glyph_controls_keep_both_labels_in_their_positions() {
        for mapped in [false, true] {
            let bytes = typed_label_pdf(mapped);
            let config = crate::ExtractionConfig::default();
            let mut geometry = MergeGeometrySession::new(&bytes, &config);
            let segments = geometry
                .native_segments(1)
                .expect("read native segments")
                .expect("first page");
            let (tops, inline_controls) = native_lines(&segments);
            assert_eq!(
                inline_controls.iter().map(Option::is_some).collect::<Vec<_>>(),
                [mapped, mapped]
            );
            assert_eq!(tops.len(), 2, "the PDF paints exactly two positioned lines");
            assert!(tops[0].bbox.bottom > 500.0 && tops[1].bbox.top < 200.0);
            let native = PdfDocument::from_bytes(bytes.clone())
                .unwrap()
                .extract_text(0)
                .expect("read native PDF text");
            if mapped {
                let expected_raw = "Harbor\t\n lantern\t\r winter\tcheck.";
                assert_eq!(
                    native.matches(expected_raw).count(),
                    2,
                    "the font must decode physical spaces as controls"
                );
                assert!(segments.iter().any(|segment| segment.text.contains("\t\n ")));
                assert!(segments.iter().any(|segment| segment.text.contains("\t\r ")));
            } else {
                assert_eq!(native.matches(LABEL).count(), 2);
            }

            let table = crate::types::Table {
                cells: vec![
                    vec!["Depot".into(), "Census".into()],
                    vec!["Lanterns".into(), "137".into()],
                ],
                bounding_box: Some(crate::types::BoundingBox {
                    x0: 72.0,
                    y0: 330.0,
                    x1: 300.0,
                    y1: 420.0,
                }),
                page_number: 1,
                ..Default::default()
            };
            let read = crate::rendering::common::render_table_markdown(&table.cells);
            let mut document = InternalDocument::new("application/pdf");
            document.tables.push(table);
            let mut documents = [(1, document)].into_iter().collect();
            let joined = join(
                PlacedPage {
                    number: 1,
                    scale: Some((1.0, 1.0)),
                    paragraphs: &Default::default(),
                    documents: &mut documents,
                },
                &mut geometry,
                &native,
                &read,
            )
            .expect("the scanned table adds independent words");
            let document = &documents[&1];
            for projected in [
                joined,
                crate::rendering::render_plain(document),
                crate::rendering::render_markdown(document),
            ] {
                let (above, rest) = projected.split_once(LABEL).expect("whole label before the table");
                let (between, below) = rest.split_once(LABEL).expect("whole equal label after the table");
                assert!(!above.contains("137") && between.contains("137") && !below.contains("137"));
                assert_eq!(projected.matches("Harbor").count(), 2);
                assert!(!projected.contains(['\t', '\r']));
            }
            let elements =
                crate::extraction::derive::build_ocr_elements(document).expect("two structured native blocks");
            let texts: Vec<_> = elements.iter().map(|element| element.text.as_str()).collect();
            assert_eq!(texts, [LABEL, LABEL]);
        }
    }

    #[test]
    fn unrelated_mapped_tab_does_not_join_distant_fields_on_one_baseline() {
        let bytes = typed_label_pdf(false);
        let config = crate::ExtractionConfig::default();
        let mut geometry = MergeGeometrySession::new(&bytes, &config);
        let native = geometry.native_segments(1).unwrap().unwrap();
        let first = &native[0];
        let field = |text: &str, x| SegmentData {
            text: text.into(),
            x,
            width: 90.0,
            ..first.clone()
        };
        let segments = [field("Harbor\tlantern", 30.0), field("Next item", 300.0)];
        let (rows, controls) = native_lines(&segments);
        assert_eq!(rows.len(), 1, "the baseline inventory groups disconnected fields");
        assert!(
            fold_positioned_whitespace("Harbor\tlantern\nNext item", &rows, &controls).is_none(),
            "a mapped tab does not prove that the break before the right field was inside a segment"
        );
        assert_eq!(
            fold_positioned_whitespace("Harbor\tlantern Next item", &rows, &controls).as_deref(),
            Some("Harbor lantern Next item")
        );

        let segments = [field("Harbor\t\nlantern", 30.0), field("Next item", 300.0)];
        let (rows, controls) = native_lines(&segments);
        assert!(fold_positioned_whitespace("Harbor\t\nlantern\nNext item", &rows, &controls).is_none());
        assert_eq!(
            fold_positioned_whitespace("Harbor\t\nlantern Next item", &rows, &controls).as_deref(),
            Some("Harbor lantern Next item")
        );
    }

    #[test]
    fn only_a_complete_positioned_inventory_can_fold_inline_breaks() {
        let row = |text| {
            LineAt::new(
                text,
                LineBox {
                    left: 0.0,
                    top: 0.0,
                    right: 72.0,
                    bottom: 12.0,
                },
            )
        };
        let rows = [row("Harbor lantern check"), row("Harbor"), row("lantern")];
        let native = "Harbor  lantern\t\n check\nHarbor\nlantern";
        assert_eq!(
            fold_positioned_whitespace(native, &rows, &[Some(vec!["Harbor lantern".len()]), None, None]).as_deref(),
            Some("Harbor  lantern check\nHarbor\nlantern")
        );
        assert!(fold_positioned_whitespace(native, &rows[..2], &[Some(vec!["Harbor lantern".len()]), None]).is_none());
        assert!(fold_positioned_whitespace(native, &rows, &[None, None, None]).is_none());
    }

    /// The lines of `read` that print each table of `document`, in the order the document holds them.
    fn rows_of(document: &InternalDocument, read: &str) -> Vec<(u32, Range<usize>)> {
        let held: Vec<u32> = (0..document.tables.len() as u32).collect();
        table_rows(document, read, &held)
    }

    /// The Markdown rows of a table with the first row `head` and one more row.
    fn markdown(head: &str) -> String {
        format!("| {head} | South |\n| --- | --- |\n| 1 | 137 |")
    }

    #[test]
    fn a_blank_line_of_the_read_takes_no_element() {
        let mut document = InternalDocument::new("ocr");
        document.push_element(element("Title"));
        document.push_element(element("Note\n\nEnd"));
        insert_lines(&mut document, "Title\n\nNote", &[(2, "Added")], &[]);
        let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(texts, ["Title", "Added", "Note\n\nEnd"]);
    }

    #[test]
    fn lines_above_the_read_lead_the_document_in_their_order() {
        // The first element renders more than one read line, so no element starts with the first one. ~keep
        let mut document = InternalDocument::new("ocr");
        document.push_element(element("table"));
        document.push_element(element("total"));
        insert_lines(
            &mut document,
            "apples\n12\ntotal",
            &[(0, "Title"), (0, "Subtitle"), (3, "End")],
            &[],
        );
        let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(texts, ["Title", "Subtitle", "table", "total", "End"]);
    }

    #[test]
    fn lines_go_between_the_tables_of_a_read_of_tables_alone() {
        let table = |head: &str| crate::types::Table {
            cells: vec![vec![head.into(), "South".into()], vec!["1".into(), "137".into()]],
            ..Default::default()
        };
        let mut document = InternalDocument::new("ocr");
        document.tables = vec![table("Year"), table("Month")];
        add_table_elements(&mut document, 2);
        assert!(document.elements.iter().all(|element| element.page == Some(2)));
        let read = format!("{}\n\n{}", markdown("Year"), markdown("Month"));
        let rows = rows_of(&document, &read);
        insert_lines(
            &mut document,
            &read,
            &[(0, "Above"), (4, "Between"), (7, "Below")],
            &rows,
        );
        let order: Vec<String> = document
            .elements
            .iter()
            .map(|element| match element.kind {
                ElementKind::Table { table_index } => format!("table {table_index}"),
                _ => element.text.clone(),
            })
            .collect();
        assert_eq!(order, ["Above", "table 0", "Between", "table 1", "Below"]);
    }

    /// A document with two text elements, and one table put in before the element at `table_at`.
    fn with_a_table(texts: [&str; 2], table_at: usize) -> InternalDocument {
        let mut document = InternalDocument::new("ocr");
        document.tables = vec![crate::types::Table {
            cells: vec![vec!["Year".into(), "South".into()], vec!["1".into(), "137".into()]],
            ..Default::default()
        }];
        for text in texts {
            document.push_element(element(text));
        }
        let table = InternalElement::text(ElementKind::Table { table_index: 0 }, "", 0);
        insert_elements(&mut document, table_at, vec![table]);
        document
    }

    fn order(document: &InternalDocument) -> Vec<&str> {
        document
            .elements
            .iter()
            .map(|element| match element.kind {
                ElementKind::Table { .. } => "table",
                _ => element.text.as_str(),
            })
            .collect()
    }

    #[test]
    fn lines_go_between_a_table_and_the_text_around_it() {
        let mut document = with_a_table(["Title", "Note"], 1);
        let read = format!("Title\n\n{}\n\nNote", markdown("Year"));
        let rows = rows_of(&document, &read);
        insert_lines(&mut document, &read, &[(2, "Above"), (6, "Below")], &rows);
        assert_eq!(order(&document), ["Title", "Above", "table", "Below", "Note"]);
    }

    #[test]
    fn typed_lines_keep_their_order_when_the_document_holds_a_table_after_the_text_beside_it() {
        let mut document = with_a_table(["Title", "Beside"], 2);
        document.push_element(element("More"));
        document.elements.swap(2, 3);
        let read = format!("Title\n{}\nBeside\nMore", markdown("Year"));
        let rows = rows_of(&document, &read);
        let lines = [(1, "Above the table"), (4, "Below the table"), (5, "Between the texts")];
        insert_lines(&mut document, &read, &lines, &rows);
        let expected = [
            "Title",
            "Beside",
            "More",
            "Above the table",
            "table",
            "Below the table",
            "Between the texts",
        ];
        assert_eq!(order(&document), expected);
    }

    #[test]
    fn a_line_between_two_tables_stays_below_the_first_one_when_the_document_holds_it_last() {
        let table = |head: &str| crate::types::Table {
            cells: vec![vec![head.into(), "South".into()], vec!["1".into(), "137".into()]],
            ..Default::default()
        };
        let mut document = InternalDocument::new("ocr");
        document.tables = vec![table("Month"), table("Year")];
        add_table_elements(&mut document, 2);
        // The document holds the lower table first; the read prints the upper one first. ~keep
        let read = format!("{}\n\n{}", markdown("Year"), markdown("Month"));
        let rows = table_rows(&document, &read, &[1, 0]);
        insert_lines(&mut document, &read, &[(4, "Between")], &rows);
        assert_eq!(order(&document), ["table", "table", "Between"]);
    }

    #[test]
    fn a_line_never_goes_above_the_text_that_the_read_puts_before_it() {
        let mut document = with_a_table(["Beside", "More"], 0);
        let read = format!("Beside\n{}\nMore", markdown("Year"));
        let rows = rows_of(&document, &read);
        insert_lines(&mut document, &read, &[(1, "Above the table")], &rows);
        assert_eq!(order(&document), ["table", "Beside", "Above the table", "More"]);
    }

    #[test]
    fn a_line_below_a_table_goes_before_the_next_read_line_and_not_right_after_the_table() {
        let mut document = with_a_table(["Not in the read", "Note"], 0);
        let read = format!("{}\nNote", markdown("Year"));
        let rows = rows_of(&document, &read);
        insert_lines(&mut document, &read, &[(3, "Below the table")], &rows);
        assert_eq!(
            order(&document),
            ["table", "Not in the read", "Below the table", "Note"]
        );
    }

    #[test]
    fn two_tables_with_one_head_row_each_hold_their_own_line() {
        let mut document = with_a_table(["Between", "End"], 0);
        let table = InternalElement::text(ElementKind::Table { table_index: 1 }, "", 0);
        insert_elements(&mut document, 2, vec![table]);
        document.tables.push(document.tables[0].clone());
        let read = format!("{}\n\nBetween\n\n{}\nEnd", markdown("Year"), markdown("Year"));
        let rows = rows_of(&document, &read);
        insert_lines(&mut document, &read, &[(6, "Above the second table")], &rows);
        let expected = ["table", "Between", "Above the second table", "table", "End"];
        assert_eq!(order(&document), expected);
    }

    #[test]
    fn three_tables_with_one_head_row_each_hold_their_own_line() {
        let mut document = with_a_table(["First", "Second"], 2);
        document.tables = vec![document.tables[0].clone(); 3];
        for (at, table_index) in [(0, 2), (2, 1)] {
            let kind = ElementKind::Table { table_index };
            insert_elements(&mut document, at, vec![InternalElement::text(kind, "", 0)]);
        }
        order_table_elements(&mut document, &[0, 1, 2]);
        let head = markdown("Year");
        let read = format!("{head}\nFirst\n{head}\nSecond\n{head}");
        let rows = rows_of(&document, &read);
        insert_lines(
            &mut document,
            &read,
            &[(4, "Above table two"), (8, "Above table three")],
            &rows,
        );
        let expected = [
            "table",
            "First",
            "Above table two",
            "table",
            "Second",
            "Above table three",
            "table",
        ];
        assert_eq!(order(&document), expected);
    }

    #[test]
    fn a_read_with_prose_keeps_its_elements_as_they_are() {
        let mut document = InternalDocument::new("ocr");
        document.tables = vec![crate::types::Table::default()];
        document.push_element(element("Prose"));
        add_table_elements(&mut document, 2);
        assert_eq!(document.elements.len(), 1);
    }

    #[test]
    fn a_line_beside_a_relationship_goes_to_its_place_and_the_relationship_follows_its_elements() {
        let mut document = InternalDocument::new("ocr");
        for text in ["above", "figure", "caption"] {
            document.push_element(element(text));
        }
        document.push_relationship(Relationship {
            source: 2,
            target: RelationshipTarget::Index(1),
            kind: RelationshipKind::Caption,
        });
        insert_lines(&mut document, "above\nfigure\ncaption", &[(1, "Typed line")], &[]);
        let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(texts, ["above", "Typed line", "figure", "caption"]);
        assert_eq!(document.relationships[0].source, 3);
        assert_eq!(document.relationships[0].target, RelationshipTarget::Index(2));
    }

    #[test]
    fn a_line_goes_before_the_first_cell_of_the_row_below_it() {
        let mut document = InternalDocument::new("ocr");
        for text in ["Title", "Pier", "4", "Pier", "5", "Note"] {
            document.push_element(element(text));
        }
        let read = "Title\nPier 4\nPier 5\nNote";
        insert_lines(&mut document, read, &[(1, "Above"), (2, "Between"), (3, "Below")], &[]);
        let expected = ["Title", "Above", "Pier", "4", "Between", "Pier", "5", "Below", "Note"];
        assert_eq!(order(&document), expected);
    }

    #[test]
    fn a_line_inside_an_element_follows_that_element() {
        let mut document = InternalDocument::new("ocr");
        document.push_element(element("one\ntwo\nthree"));
        document.push_element(element("last"));
        insert_lines(
            &mut document,
            "one\ntwo\nthree\nlast",
            &[(1, "Typed line"), (3, "Second typed line")],
            &[],
        );
        let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(texts, ["one\ntwo\nthree", "Typed line", "Second typed line", "last"]);
    }

    #[test]
    fn tables_are_ordered_by_their_top_edges_and_from_the_left_at_one_height() {
        let table = |name: &str, x0: f64, y0: f64| crate::types::Table {
            cells: vec![vec![name.into()], vec!["1".into()]],
            bounding_box: Some(crate::types::BoundingBox {
                x0,
                y0,
                x1: x0 + 200.0,
                y1: y0 + 100.0,
            }),
            ..Default::default()
        };
        let mut document = InternalDocument::new("ocr");
        document.tables = vec![
            table("low", 50.0, 100.0),
            table("right", 340.0, 500.0),
            table("left", 50.0, 500.0),
        ];
        let mut order = vec![0, 1, 2];
        let tops = table_tops(&document, &mut order, |place| place);
        assert_eq!(order, [2, 1, 0]);
        document.elements.clear();
        add_table_elements(&mut document, 1);
        document.push_element(element("Note"));
        order_table_elements(&mut document, &order);
        let held: Vec<_> = document.elements.iter().map(|element| element.kind).collect();
        let table = |table_index| ElementKind::Table { table_index };
        assert_eq!(held[..3], [table(2), table(1), table(0)]);
        assert_eq!(tops.len(), 3);
        // A table top with a height would own the typed lines that stand in the table.
        assert!(tops.iter().all(|top| top.is_some_and(|top| top.top == top.bottom)));
        // A table without a box comes last, as the read prints it, and the others keep their places. ~keep
        document.tables[1].bounding_box = None;
        let mut order = vec![0, 1, 2];
        let tops = table_tops(&document, &mut order, |place| place);
        assert_eq!(order, [2, 0, 1]);
        let heights: Vec<Option<f32>> = tops.iter().map(|top| top.map(|top| top.top)).collect();
        assert_eq!(heights, [Some(600.0), Some(200.0), None]);
    }

    #[test]
    fn a_table_with_an_empty_first_row_takes_no_blank_line() {
        let mut document = with_a_table(["Title", "Note"], 2);
        document.tables[0].cells[0] = vec![String::new(), String::new()];
        let read = "Title\n\n|  |  |\n| --- | --- |\n| 1 | 137 |\n\nNote";
        let rows = rows_of(&document, read);
        let holders = table_holders(&document, read.lines().count(), &rows);
        assert_eq!(holders, [None, None, Some(2), None, None, None, None]);
    }

    #[test]
    fn each_block_of_rows_is_the_table_at_its_rank() {
        let mut document = with_a_table(["Title", "Note"], 1);
        document.tables.push(document.tables[0].clone());
        document.tables[1].cells.push(vec!["2".into(), "48".into()]);
        let head = markdown("Year");
        let read = format!("Title\n\n{head}\n| 2 | 48 |\n\n{head}");
        // Equal first rows: the order alone says which block is which table. ~keep
        assert_eq!(table_rows(&document, &read, &[1, 0]), [(1, 2..6), (0, 7..10)]);
    }

    #[test]
    fn a_read_whose_blocks_are_not_its_tables_gives_no_table_a_place() {
        let mut document = with_a_table(["Title", "Note"], 1);
        document.tables.push(document.tables[0].clone());
        let head = markdown("Year");
        for read in [
            // A line of the prose starts with a bar, so there is one block more. ~keep
            format!("| aside\n\n{head}\n\n{head}"),
            // One table printed as plain rows, so there is one block less. ~keep
            format!("Year South\n1 137\n\n{head}"),
            // A block with one row more than its table holds. ~keep
            format!("{head}\n| 2 | 48 |\n\n{head}"),
        ] {
            assert_eq!(table_rows(&document, &read, &[0, 1]), [], "{read:?}");
        }
    }

    #[test]
    fn a_read_with_a_bar_line_in_its_prose_keeps_every_word() {
        let bytes = typed_label_pdf(false);
        let config = crate::ExtractionConfig::default();
        let mut geometry = MergeGeometrySession::new(&bytes, &config);
        let native = PdfDocument::from_bytes(bytes.clone())
            .unwrap()
            .extract_text(0)
            .expect("read native PDF text");
        let table = crate::types::Table {
            cells: vec![
                vec!["Depot".into(), "Census".into()],
                vec!["Lanterns".into(), "137".into()],
            ],
            bounding_box: Some(crate::types::BoundingBox {
                x0: 72.0,
                y0: 330.0,
                x1: 300.0,
                y1: 420.0,
            }),
            page_number: 1,
            ..Default::default()
        };
        let read = format!(
            "| aside\n\n{}",
            crate::rendering::common::render_table_markdown(&table.cells)
        );
        let mut document = InternalDocument::new("application/pdf");
        document.tables.push(table);
        let mut documents = [(1, document)].into_iter().collect();
        let page = PlacedPage {
            number: 1,
            scale: Some((1.0, 1.0)),
            paragraphs: &Default::default(),
            documents: &mut documents,
        };
        let joined = join(page, &mut geometry, &native, &read).expect("the read adds words");
        for part in ["| aside", "Depot", "Lanterns", "137"] {
            assert_eq!(joined.matches(part).count(), 1, "{part:?} in {joined}");
        }
        assert_eq!(joined.matches(LABEL).count(), 2, "{joined}");
    }

    #[test]
    fn only_a_recorded_turn_of_the_backend_counts() {
        let metadata = |auto_rotated: Option<bool>, degrees: i64| {
            let mut metadata = crate::types::Metadata::default();
            if let Some(auto_rotated) = auto_rotated {
                let value = serde_json::json!(auto_rotated);
                metadata.additional.insert(OCR_AUTO_ROTATED_METADATA_KEY.into(), value);
            }
            let value = serde_json::json!(degrees);
            metadata
                .additional
                .insert(OCR_ORIENTATION_DEGREES_METADATA_KEY.into(), value);
            metadata
        };
        for degrees in [90, 180, 270] {
            assert!(backend_turned(&metadata(Some(true), degrees)), "{degrees}");
        }
        assert!(!backend_turned(&metadata(Some(true), 0)));
        assert!(!backend_turned(&metadata(Some(false), 180)));
        assert!(!backend_turned(&metadata(None, 180)));
    }

    #[test]
    fn a_read_that_the_backend_turned_gives_no_table_a_place_and_keeps_their_order() {
        let bytes = typed_label_pdf(false);
        let config = crate::ExtractionConfig::default();
        let native = PdfDocument::from_bytes(bytes.clone())
            .unwrap()
            .extract_text(0)
            .expect("read native PDF text");
        let table = |name: &str, y0: f64| crate::types::Table {
            cells: vec![
                vec![name.into(), "Census".into()],
                vec!["Lanterns".into(), "137".into()],
            ],
            bounding_box: Some(crate::types::BoundingBox {
                x0: 72.0,
                y0,
                x1: 300.0,
                y1: y0 + 90.0,
            }),
            page_number: 1,
            ..Default::default()
        };
        // The read prints the table first whose box stands lower on the page. ~keep
        let tables = vec![table("Depot", 330.0), table("Reach", 500.0)];
        let read = [&tables[0], &tables[1]].map(|table| crate::rendering::common::render_table_markdown(&table.cells));
        let read = read.each_ref().map(|rows| rows.trim_end()).join("\n\n");
        for (turned, held, leads) in [(false, [1, 0], LABEL), (true, [0, 1], "| Depot")] {
            let mut document = InternalDocument::new("application/pdf");
            document.tables = tables.clone();
            for (key, value) in [
                (OCR_AUTO_ROTATED_METADATA_KEY, serde_json::json!(turned)),
                (OCR_ORIENTATION_DEGREES_METADATA_KEY, serde_json::json!(180)),
            ] {
                document.metadata.additional.insert(key.into(), value);
            }
            let mut documents = [(1, document)].into_iter().collect();
            let page = PlacedPage {
                number: 1,
                scale: Some((1.0, 1.0)),
                paragraphs: &Default::default(),
                documents: &mut documents,
            };
            let mut geometry = MergeGeometrySession::new(&bytes, &config);
            let joined = join(page, &mut geometry, &native, &read).expect("the read adds words");
            assert!(joined.starts_with(leads), "turned {turned}: {joined}");
            let order: Vec<_> = documents[&1]
                .elements
                .iter()
                .filter_map(|element| match element.kind {
                    ElementKind::Table { table_index } => Some(table_index),
                    _ => None,
                })
                .collect();
            assert_eq!(order, held, "turned {turned}");
        }
    }

    #[test]
    fn a_page_that_takes_no_line_keeps_its_tables_as_the_document_holds_them() {
        // Both labels are hidden text that a table prints, so the read takes neither. ~keep
        let bytes = label_pdf(false, "3 Tr ");
        let config = crate::ExtractionConfig::default();
        let mut geometry = MergeGeometrySession::new(&bytes, &config);
        let native = PdfDocument::from_bytes(bytes.clone())
            .unwrap()
            .extract_text(0)
            .expect("read native PDF text");
        let table = |y0, y1| crate::types::Table {
            cells: vec![vec![LABEL.into()]],
            bounding_box: Some(crate::types::BoundingBox {
                x0: 72.0,
                y0,
                x1: 300.0,
                y1,
            }),
            page_number: 1,
            ..Default::default()
        };
        // The document holds the lower table first. ~keep
        let mut document = InternalDocument::new("application/pdf");
        document.tables = vec![table(60.0, 120.0), table(680.0, 740.0)];
        add_table_elements(&mut document, 1);
        let mut documents = [(1, document)].into_iter().collect();
        let page = PlacedPage {
            number: 1,
            scale: Some((1.0, 1.0)),
            paragraphs: &Default::default(),
            documents: &mut documents,
        };
        let read = "Depot Census";
        let joined = join(page, &mut geometry, &native, read).expect("the read lacks the labels");
        assert_eq!(joined, read);
        let held: Vec<_> = documents[&1]
            .elements
            .iter()
            .filter_map(|element| match element.kind {
                ElementKind::Table { table_index } => Some(table_index),
                _ => None,
            })
            .collect();
        assert_eq!(held, [0, 1]);
    }
}
