//! The words of a PDF text layer that lie under a picture, and what the OCR read of the picture
//! adds to them.
//!
//! A scan stored in pieces and a slide drawn as pictures carry a text layer with the words of the
//! pictures. The page prints its layer, so a picture adds only the words that the layer lacks at
//! their place. ~keep

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::geometry::Rect;
use xberg_native_pdf::layout::{TextSpan, Word};

use super::WordBoxes;
use super::read_union::{Extent, applied_turn, extent, raster_size, takes_place, word_key};
use crate::extraction::value_signs::{sign_of, value_signs};
use crate::pdf::native::math_latex::glyphs::spell_glyph;
use crate::rendering::common::is_body_element;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use crate::types::{BoundingBox, ExtractedDocument, ExtractedImage, Metadata, OcrElement, OcrElementLevel};

mod runs;

/// The share of a word's box that must lie in the picture for the word to lie under it.
const MIN_WORD_SHARE_IN_PICTURE: f64 = 0.5;

/// The characters that end or enclose a number without being part of it.
const NUMBER_PUNCTUATION: &[char] = &['.', ',', ';', ':', '!', '?', '[', ']', '"', '\''];

/// How many times each word occurs.
type WordCounts = HashMap<String, usize>;

/// The text layer as one picture meets it.
#[derive(Debug, Clone, Default)]
pub(crate) struct LayerWords {
    under_picture: Vec<LayerWord>,
    on_page: Arc<Vec<PageWord>>,
    /// Whether the words come from a read of the page. Their rows are the rows that the read of the
    /// picture finds, so they run along the same axis of the raster.
    of_page_read: bool,
}

/// A word of the text layer and its box on the page.
#[derive(Debug, Clone)]
struct PageWord {
    key: String,
    place: Rect,
}

/// A word of the text layer under a picture.
#[derive(Debug, Clone)]
struct LayerWord {
    key: String,
    /// The box of the word in the raster of the picture, whose sides are 1 long.
    place: Extent,
    /// The axis of the raster along which the row of the word runs: 0 across, 1 down.
    along: usize,
    /// The line of the page that holds the word.
    line: usize,
    /// The position of the word in the words of the page.
    on_page: usize,
}

/// The matrix that paints each picture in the user space of its page, by `image_index`. A picture that
/// no handle of the page paints at its place stands upright in it.
pub(crate) fn picture_matrices(doc: &PdfDocument, images: &[ExtractedImage]) -> HashMap<u32, [f64; 6]> {
    let mut matrices = HashMap::new();
    for on_page in images.chunk_by(|left, right| left.page_number == right.page_number) {
        let Some(page_index) = on_page[0].page_number.and_then(|page| page.checked_sub(1)) else {
            continue;
        };
        let handles = doc.page_image_handles(page_index as usize).unwrap_or_default();
        for image in on_page {
            let Some(place) = &image.bounding_box else { continue };
            let handle = handles.iter().find(|handle| box_of(&handle.bbox) == *place);
            let matrix = handle.map_or_else(|| upright_matrix(place), |handle| handle.matrix().map(f64::from));
            matrices.insert(image.image_index, matrix);
        }
    }
    matrices
}

/// The words of the text layer under each picture, by `image_index`. A picture with none has no
/// entry. A page whose words cannot be read has no entries, so its pictures keep their whole text.
/// `matrices` are the [`picture_matrices`] of `images`.
pub(crate) fn words_under_pictures(
    doc: &PdfDocument,
    images: &[ExtractedImage],
    matrices: &HashMap<u32, [f64; 6]>,
) -> HashMap<u32, LayerWords> {
    let mut under = HashMap::new();
    for on_page in images.chunk_by(|left, right| left.page_number == right.page_number) {
        let Some(page_index) = on_page[0].page_number.and_then(|page| page.checked_sub(1)) else {
            continue;
        };
        let page_index = page_index as usize;
        let Ok(words) = placed_words(doc, page_index) else {
            continue;
        };
        if words.is_empty() {
            continue;
        }
        let (sources, on_page_words): (Vec<&PlacedWord>, Vec<PageWord>) = words
            .iter()
            .flat_map(|word| {
                let keys = word.text.split_whitespace().filter_map(key_of);
                keys.map(move |key| (word, PageWord { key, place: word.place }))
            })
            .unzip();
        let on_page_words = Arc::new(on_page_words);
        for image in on_page {
            let Some(&matrix) = matrices.get(&image.image_index) else {
                continue;
            };
            let Some((in_user_space, as_displayed)) = raster_frames(doc, page_index, matrix) else {
                continue;
            };
            let under_picture: Vec<LayerWord> = sources
                .iter()
                .zip(on_page_words.iter())
                .enumerate()
                .filter_map(|(on_page, (source, word))| {
                    let frame = if source.displayed {
                        &as_displayed
                    } else {
                        &in_user_space
                    };
                    let place = frame.place_of(&word.place);
                    lies_in_raster(&place).then(|| LayerWord {
                        key: word.key.clone(),
                        place,
                        along: frame.axis_of_row(source.runs_up),
                        line: source.line,
                        on_page,
                    })
                })
                .collect();
            if !under_picture.is_empty() {
                let on_page = Arc::clone(&on_page_words);
                let words = LayerWords {
                    under_picture,
                    on_page,
                    of_page_read: false,
                };
                under.insert(image.image_index, words);
            }
        }
    }
    under
}

/// The words that `doc` prints on each of `pages`, as the layer of the pictures of that page, by
/// `image_index`.
///
/// OCR read such a page whole and the page prints that read, so the read is to a picture of the page
/// what a text layer is: the picture adds only the words that the read lacks at their place. A word
/// stands in the box of the element or the table that prints it. The place of a word of an element
/// without a box is not known, so it stands under no picture and the picture keeps its own word.
///
/// A flat document prints the paragraphs of a page read without a box, and only its tables with
/// one. `reads` holds the document of that read by page number, with the same words in their boxes,
/// so the places of a page without a placed paragraph come from there.
///
/// The boxes of `doc` and of `reads` are in user space, and `matrices`, the [`picture_matrices`], paint the
/// pictures there. On a page with a `/Rotate` that shows upright the pictures are painted turned. ~keep
pub(crate) fn printed_words_under_pictures(
    doc: &InternalDocument,
    pages: &[u32],
    reads: Option<&ahash::AHashMap<u32, InternalDocument>>,
    matrices: &HashMap<u32, [f64; 6]>,
) -> HashMap<u32, LayerWords> {
    let mut under = HashMap::new();
    for &page in pages {
        let on_page = |element: &&InternalElement| is_body_element(element) && element.page == Some(page);
        let is_flat = doc
            .elements
            .iter()
            .filter(on_page)
            .all(|element| element.bbox.is_none() || matches!(element.kind, ElementKind::Table { .. }));
        let placed = match reads.and_then(|reads| reads.get(&page)) {
            Some(read) if is_flat => placed_texts(read, None),
            _ => placed_texts(doc, Some(page)),
        };
        let mut on_page_words = Vec::new();
        let mut sources: Vec<(usize, bool)> = Vec::new();
        for (line, (place, texts)) in placed.into_iter().enumerate() {
            let rect = place.map_or(Rect::new(f32::MAX, f32::MAX, 0.0, 0.0), |place| rect_of(&place));
            for key in texts.iter().flat_map(|text| text.split_whitespace()).filter_map(key_of) {
                on_page_words.push(PageWord { key, place: rect });
                sources.push((line, place.is_some()));
            }
        }
        if on_page_words.is_empty() {
            continue;
        }
        let on_page_words = Arc::new(on_page_words);
        for image in doc.images.iter().filter(|image| image.page_number == Some(page)) {
            let matrix = matrices.get(&image.image_index);
            let Some(frame) = matrix.and_then(|&matrix| RasterFrame::painted_by(matrix)) else {
                continue;
            };
            let under_picture: Vec<LayerWord> = sources
                .iter()
                .zip(on_page_words.iter())
                .enumerate()
                .filter_map(|(on_page, (&(line, place_is_known), word))| {
                    let place = frame.place_of(&word.place);
                    (place_is_known && meets_raster(&place)).then(|| LayerWord {
                        key: word.key.clone(),
                        place,
                        // The read of the picture gives the axis, in `Held::by_place`.
                        along: 0,
                        line,
                        on_page,
                    })
                })
                .collect();
            if !under_picture.is_empty() {
                let on_page = Arc::clone(&on_page_words);
                let words = LayerWords {
                    under_picture,
                    on_page,
                    of_page_read: true,
                };
                under.insert(image.image_index, words);
            }
        }
    }
    under
}

/// The texts of the body elements and of the table cells of `doc`, each with the box of its element
/// or table. `page` limits them to one page; `None` takes the whole document.
fn placed_texts(doc: &InternalDocument, page: Option<u32>) -> Vec<(Option<BoundingBox>, Vec<&str>)> {
    let on_page = |of: Option<u32>| page.is_none() || of == page;
    let elements = doc.elements.iter().filter(|element| is_body_element(element));
    let texts = elements
        .filter(|element| on_page(element.page))
        .map(|element| (element.bbox, vec![element.text.as_str()]));
    let tables = doc.tables.iter().filter(|table| on_page(Some(table.page_number)));
    let cells = tables.map(|table| {
        let cells = table.cells.iter().flatten().map(String::as_str).collect();
        (table.bounding_box, cells)
    });
    texts.chain(cells).collect()
}

fn rect_of(place: &BoundingBox) -> Rect {
    Rect::new(
        place.x0 as f32,
        place.y0 as f32,
        (place.x1 - place.x0) as f32,
        (place.y1 - place.y0) as f32,
    )
}

/// Whether a box has a part in the raster.
fn meets_raster(&[left, top, right, bottom]: &Extent) -> bool {
    left < 1.0 && right > 0.0 && top < 1.0 && bottom > 0.0
}

fn box_of(rect: &Rect) -> BoundingBox {
    BoundingBox {
        x0: f64::from(rect.x),
        y0: f64::from(rect.y),
        x1: f64::from(rect.x + rect.width),
        y1: f64::from(rect.y + rect.height),
    }
}

/// The matrix that paints a picture upright in `place`.
fn upright_matrix(place: &BoundingBox) -> [f64; 6] {
    [place.x1 - place.x0, 0.0, 0.0, place.y1 - place.y0, place.x0, place.y0]
}

/// The raster of a picture as a frame on the page. The sides of the raster are 1 long, and its
/// origin is its first pixel.
struct RasterFrame {
    origin: (f64, f64),
    across: (f64, f64),
    down: (f64, f64),
}

impl RasterFrame {
    fn new(first: (f64, f64), end_of_row: (f64, f64), end_of_column: (f64, f64)) -> Option<Self> {
        let frame = Self {
            origin: first,
            across: (end_of_row.0 - first.0, end_of_row.1 - first.1),
            down: (end_of_column.0 - first.0, end_of_column.1 - first.1),
        };
        let area = frame.area();
        (area.is_finite() && area.abs() > f64::EPSILON).then_some(frame)
    }

    /// The raster of a picture painted with `matrix`, in user space.
    fn painted_by(matrix: [f64; 6]) -> Option<Self> {
        let [first, end_of_row, end_of_column] = raster_corners(matrix);
        Self::new(first, end_of_row, end_of_column)
    }

    fn area(&self) -> f64 {
        self.across.0 * self.down.1 - self.across.1 * self.down.0
    }

    /// The axis of the raster along which a row of the page runs.
    fn axis_of_row(&self, runs_up: bool) -> usize {
        let is_level = self.across.0.abs() >= self.across.1.abs();
        usize::from(is_level == runs_up)
    }

    /// The box in the raster of a box on the page.
    fn place_of(&self, rect: &Rect) -> Extent {
        let area = self.area();
        let corner = |x: f32, y: f32| {
            let (x, y) = (f64::from(x) - self.origin.0, f64::from(y) - self.origin.1);
            (
                (x * self.down.1 - y * self.down.0) / area,
                (self.across.0 * y - self.across.1 * x) / area,
            )
        };
        let (right, top) = (rect.x + rect.width, rect.y + rect.height);
        box_around([
            corner(rect.x, rect.y),
            corner(right, rect.y),
            corner(rect.x, top),
            corner(right, top),
        ])
    }
}

fn box_around<const N: usize>(corners: [(f64, f64); N]) -> Extent {
    let start = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    corners.into_iter().fold(start, |[left, top, right, bottom], (x, y)| {
        [left.min(x), top.min(y), right.max(x), bottom.max(y)]
    })
}

/// The first pixel, the end of the first row and the end of the first column of a picture painted with `matrix`.
fn raster_corners([a, b, c, d, e, f]: [f64; 6]) -> [(f64, f64); 3] {
    // The first row of the raster is the top of the unit square. ~keep
    [(c + e, d + f), (a + c + e, b + d + f), (e, f)]
}

/// The raster of a picture painted with `matrix`, in user space and in the frame that the page
/// displays.
fn raster_frames(doc: &PdfDocument, page_index: usize, matrix: [f64; 6]) -> Option<(RasterFrame, RasterFrame)> {
    let displayed = |(x, y): (f64, f64)| {
        let point = Rect::new(x as f32, y as f32, 0.0, 0.0);
        let shown = doc.rect_as_displayed(page_index, point).ok()?;
        Some((f64::from(shown.x), f64::from(shown.y)))
    };
    let [first, end_of_row, end_of_column] = raster_corners(matrix);
    Some((
        RasterFrame::painted_by(matrix)?,
        RasterFrame::new(displayed(first)?, displayed(end_of_row)?, displayed(end_of_column)?)?,
    ))
}

fn lies_in_raster(&[left, top, right, bottom]: &Extent) -> bool {
    let inside = (right.min(1.0) - left.max(0.0)).max(0.0) * (bottom.min(1.0) - top.max(0.0)).max(0.0);
    let whole = (right - left) * (bottom - top);
    whole > 0.0 && inside >= whole * MIN_WORD_SHARE_IN_PICTURE
}

/// A word and its box, in user space or in the frame that the page displays.
struct PlacedWord {
    text: String,
    place: Rect,
    displayed: bool,
    /// Whether the row of the word runs along the y axis of that frame.
    runs_up: bool,
    line: usize,
}

/// The words of a page, each with the box that its glyphs fill.
///
/// A word has that box itself only when its run is horizontal in user space. The box of any other
/// word runs along the x axis whatever the direction of its glyphs, so it is taken from the span
/// of the word. A span that reads upright on the displayed page still tells its words apart along
/// the line; the words of one in another direction all get the box of the span. A word whose span
/// is not found is left out, so a picture over it keeps its text. ~keep
fn placed_words(doc: &PdfDocument, page_index: usize) -> xberg_native_pdf::error::Result<Vec<PlacedWord>> {
    let turned_over = doc.get_page_rotation(page_index)?.rem_euclid(360) == 180;
    let words = doc.extract_words(page_index)?;
    let has_own_box = |word: &Word| !turned_over && word.chars.iter().all(|c| c.rotation_degrees == 0.0);
    let spans: HashMap<usize, TextSpan> = if words.iter().all(has_own_box) {
        HashMap::new()
    } else {
        let spans = doc.extract_spans(page_index)?;
        spans.into_iter().map(|span| (span.sequence, span)).collect()
    };
    let mut placed: Vec<PlacedWord> = Vec::with_capacity(words.len());
    for word in words {
        let (place, displayed, runs_up) = if has_own_box(&word) {
            (word.bbox, false, false)
        } else {
            let Some(span) = spans.get(&word.sequence) else {
                continue;
            };
            let runs_up = (45..135).contains(&direction_of(span).rem_euclid(180));
            (word_box_in_span(&word, span), span.page_rotation_applied != 0, runs_up)
        };
        let line = placed.last().map_or(0, |previous| {
            let same_line = previous.displayed == displayed && share_a_line(&previous.place, &place);
            previous.line + usize::from(!same_line)
        });
        placed.push(PlacedWord {
            text: word.text,
            place,
            displayed,
            runs_up,
            line,
        });
    }
    Ok(placed)
}

/// Whether the middle of each box lies in the height of the other.
fn share_a_line(one: &Rect, other: &Rect) -> bool {
    let middle = |rect: &Rect| rect.y + rect.height / 2.0;
    let holds = |rect: &Rect, y: f32| (rect.y..=rect.y + rect.height).contains(&y);
    holds(one, middle(other)) && holds(other, middle(one))
}

/// The direction of the row of a span, in degrees, in the frame of its box.
fn direction_of(span: &TextSpan) -> i32 {
    span.rotation_degrees.round() as i32 - span.page_rotation_applied
}

fn word_box_in_span(word: &Word, span: &TextSpan) -> Rect {
    let filled = span.page_bbox();
    if direction_of(span).rem_euclid(360) != 0 {
        return filled;
    }
    let along = word.bbox.x - span.bbox.x;
    Rect::new(filled.x + along, filled.y, word.bbox.width, filled.height)
}

/// Whether the output prints a word of the layer.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Printed {
    No,
    Yes,
    /// The output prints some copies of the word, and which of them is not known.
    Unknown,
}

/// A part of the output: its box on the page, if it has one, and its words.
type Block = (Option<BoundingBox>, WordCounts);

/// For each word of the layer of each page, whether `doc` prints it in its elements and tables. The
/// text of pictures and the headers, footers and other parts that the output leaves out print
/// nothing. An element without a page counts for every page. ~keep
fn printed_words(doc: &InternalDocument, layers: &HashMap<u32, LayerWords>) -> HashMap<u32, Vec<Printed>> {
    let mut pages: HashMap<u32, (&[PageWord], Vec<Block>)> = HashMap::new();
    for image in &doc.images {
        if let (Some(page), Some(layer)) = (image.page_number, layers.get(&image.image_index)) {
            pages.entry(page).or_insert_with(|| (&layer.on_page, Vec::new()));
        }
    }
    for element in doc.elements.iter().filter(|element| is_body_element(element)) {
        let words = || word_counts(std::iter::once(element.text.as_str()));
        match element.page {
            Some(page) => {
                if let Some((_, blocks)) = pages.get_mut(&page) {
                    blocks.push((element.bbox, words()));
                }
            }
            None => pages.values_mut().for_each(|(_, blocks)| blocks.push((None, words()))),
        }
    }
    for table in &doc.tables {
        if let Some((_, blocks)) = pages.get_mut(&table.page_number) {
            let cells = table.cells.iter().flatten().map(String::as_str);
            blocks.push((table.bounding_box, word_counts(cells)));
        }
    }
    let printed_on_page = |(page, (words, blocks))| (page, printed_in_blocks(words, blocks));
    pages.into_iter().map(printed_on_page).collect()
}

/// For each of `words`, the layer of a page, whether `blocks` print it.
///
/// A block with a box prints the words that lie in it, so a word that stands both in a block and in
/// a part that is left out is printed only in the block. The words that no block took by its place
/// are printed when the blocks hold enough copies for all of them, and unknown when they hold copies
/// for some.
///
/// A block writes `I ≤ J` of a formula as `$I \leq J$`, so a word that it does not hold as it is
/// counts as printed when it holds the [`key_in_formula`] of the word. The equal words come first, so
/// `US` does not stand for `US$`. ~keep
fn printed_in_blocks(words: &[PageWord], blocks: Vec<Block>) -> Vec<Printed> {
    let middle = |word: &PageWord| {
        let Rect { x, y, width, height } = word.place;
        (f64::from(x + width / 2.0), f64::from(y + height / 2.0))
    };
    let mut by_height: Vec<(f64, usize)> = words.iter().map(|word| middle(word).1).zip(0..).collect();
    by_height.sort_by(|left, right| left.0.total_cmp(&right.0));

    let mut printed = vec![Printed::No; words.len()];
    let mut others = WordCounts::new();
    for (place, unplaced) in blocks {
        let mut take_words_in_place = |copies_of: &mut WordCounts, key_in_block: fn(&str) -> Cow<'_, str>| {
            let Some(place) = &place else { return };
            let start = by_height.partition_point(|(y, _)| *y < place.y0);
            let in_height = by_height[start..].iter().take_while(|(y, _)| *y <= place.y1);
            for &(_, index) in in_height {
                let word = &words[index];
                if printed[index] == Printed::No
                    && (place.x0..=place.x1).contains(&middle(word).0)
                    && let Some(copies) = copies_of
                        .get_mut(&*key_in_block(&word.key))
                        .filter(|copies| **copies > 0)
                {
                    *copies -= 1;
                    printed[index] = Printed::Yes;
                }
            }
        };
        let mut equal = unplaced;
        take_words_in_place(&mut equal, |key| Cow::Borrowed(key));
        let mut in_formula = WordCounts::new();
        for (word, copies) in equal {
            *in_formula.entry(key_in_formula(&word).into_owned()).or_insert(0) += copies;
        }
        take_words_in_place(&mut in_formula, key_in_formula);
        for (word, copies) in in_formula {
            *others.entry(word).or_insert(0) += copies;
        }
    }

    let mut without_place: HashMap<Cow<'_, str>, usize> = HashMap::new();
    for (word, _) in words
        .iter()
        .zip(&printed)
        .filter(|(_, printed)| **printed == Printed::No)
    {
        *without_place.entry(key_in_formula(&word.key)).or_insert(0) += 1;
    }
    for (word, printed) in words.iter().zip(&mut printed) {
        if *printed == Printed::No {
            let key = key_in_formula(&word.key);
            *printed = match others.get(&*key).copied().unwrap_or(0) {
                0 => Printed::No,
                copies if copies >= without_place[&key] => Printed::Yes,
                _ => Printed::Unknown,
            };
        }
    }
    printed
}

/// The whole reads of the pictures that show less than their read, by position in the images.
pub(crate) struct WholeReads(Vec<(usize, String)>);

impl WholeReads {
    /// Give the pictures their whole reads back.
    pub(crate) fn put_back(self, images: Option<&mut Vec<ExtractedImage>>) {
        let Some(images) = images else { return };
        for (position, read) in self.0 {
            if let Some(result) = images.get_mut(position).and_then(|image| image.ocr_result.as_mut()) {
                result.content = read;
            }
        }
    }
}

/// Leave on each picture over a text layer only the text that the page does not print from the
/// layer, for every renderer that follows. The caller puts the whole reads back after the rendering.
///
/// A page can paint one picture several times at one place, which shows it once, so a repeat shows
/// no text. `gap_text` is the text that the page shows of the only picture of the document in place
/// of its read. The lines that it adds to the read stay whole: they were found by comparing the read
/// with the layer. ~keep
pub(crate) fn show_only_new_text(
    doc: &mut InternalDocument,
    layers: &HashMap<u32, LayerWords>,
    boxes: &WordBoxes,
    gap_text: Option<&mut String>,
) -> WholeReads {
    let mut whole = Vec::new();
    let printed_by_page = printed_words(doc, layers);
    let mut met: HashSet<(u32, [u64; 4], String)> = HashSet::new();
    let mut gap_text = gap_text;
    for position in 0..doc.images.len() {
        let image = &doc.images[position];
        let (Some(layer), Some(page), Some(place), Some(read)) = (
            layers.get(&image.image_index),
            image.page_number,
            &image.bounding_box,
            image.ocr_result.as_deref(),
        ) else {
            continue;
        };
        let place = [place.x0, place.y0, place.x1, place.y1].map(f64::to_bits);
        let shown = if met.insert((page, place, read.content.clone())) {
            let printed = &printed_by_page[&page];
            let elements = boxes.of(image.image_index);
            if let Some(text) = gap_text.take() {
                let is_added = |line: &str| !read.content.lines().any(|own| own == line);
                *text = text_new_to_layer(text, is_added, image, read, elements, layer, printed).into_owned();
            }
            match text_new_to_layer(&read.content, |_| false, image, read, elements, layer, printed) {
                Cow::Borrowed(_) => continue,
                Cow::Owned(shown) => shown,
            }
        } else {
            String::new()
        };
        if let Some(result) = doc.images[position].ocr_result.as_mut() {
            whole.push((position, std::mem::replace(&mut result.content, shown)));
        }
    }
    WholeReads(whole)
}

/// The part of `text`, the text of a picture, that the page does not print from its layer.
///
/// A word leaves when the page prints the same word of the layer at its place. A read without boxes
/// loses a line only when the layer holds the same whole line. A line with a word of the layer of
/// which the output is not known (`printed`) stays whole: a repeated line reads better than a torn
/// one. A line in which a sign of a value stands alone leaves whole or stays whole, so neither the
/// sign nor its value prints without the other. A line that loses no word, and a line that `stays`,
/// stay as they are, and a line that loses all its words leaves. Rows of a Markdown table leave
/// together when the layer holds most of their words, and stay together when it does not. ~keep
fn text_new_to_layer<'a>(
    text: &'a str,
    stays: impl Fn(&str) -> bool,
    image: &ExtractedImage,
    read: &ExtractedDocument,
    elements: &[OcrElement],
    layer: &LayerWords,
    printed: &[Printed],
) -> Cow<'a, str> {
    let lines: Vec<&str> = text.lines().collect();
    let mut held = if elements.is_empty() {
        Held::by_line(layer, printed)
    } else {
        let own_lines = lines.iter().copied().filter(|line| !stays(line));
        Held::by_place(own_lines, elements, image, read, layer, printed)
    };
    let line_new_to_layer = |line: &&'a str| -> Cow<'a, str> {
        if stays(line) {
            return Cow::Borrowed(*line);
        }
        without_printed_words(line, &mut held)
    };
    let new: Vec<Cow<'a, str>> = lines.iter().map(line_new_to_layer).collect();

    let mut kept: Vec<Cow<'a, str>> = Vec::with_capacity(lines.len());
    let mut changed = false;
    let mut start = 0;
    for block in lines.chunk_by(|left, right| is_table_row(left) && is_table_row(right)) {
        let new = &new[start..start + block.len()];
        start += block.len();
        let all: usize = block.iter().map(|line| count_of_words(line)).sum();
        let added: usize = new.iter().map(|line| count_of_words(line)).sum();
        let lost_nothing = block.iter().eq(new.iter());
        if lost_nothing || (is_table_row(block[0]) && added * 2 > all) {
            kept.extend(block.iter().map(|line| Cow::Borrowed(*line)));
            continue;
        }
        changed = true;
        let has_text = |line: &&Cow<'a, str>| count_of_words(line) > 0 || value_signs(line).next().is_some();
        kept.extend(new.iter().filter(has_text).cloned());
    }
    if !changed {
        return Cow::Borrowed(text);
    }
    Cow::Owned(without_repeated_blank_lines(&kept))
}

/// Which words of a read the layer holds.
enum Held {
    /// For each occurrence of a word in reading order, whether the page prints it from the layer.
    ByPlace(HashMap<String, VecDeque<Printed>>),
    /// The lines of the layer that no line of the read has taken.
    ByLine(Vec<Vec<(String, Printed)>>),
}

impl Held {
    /// `lines` are the lines of the text of the read, which the word boxes of `elements` follow.
    fn by_place<'a>(
        _lines: impl Iterator<Item = &'a str>,
        elements: &[OcrElement],
        image: &ExtractedImage,
        read: &ExtractedDocument,
        layer: &LayerWords,
        printed: &[Printed],
    ) -> Self {
        let mut under_picture = Cow::Borrowed(&layer.under_picture);
        if layer.of_page_read && rows_run_down(&read.metadata) {
            under_picture.to_mut().iter_mut().for_each(|word| word.along = 1);
        }
        let copies: Vec<&LayerWord> = under_picture.iter().collect();
        let allowed: Vec<bool> = copies.iter().map(|word| printed[word.on_page] != Printed::No).collect();
        let has_words = elements.iter().any(|element| element.level == OcrElementLevel::Word);
        let level = if has_words {
            OcrElementLevel::Word
        } else {
            OcrElementLevel::Line
        };
        let mut held: HashMap<String, VecDeque<Printed>> = HashMap::new();
        let Some(raster) = raster_size(&read.metadata).or_else(|| {
            let (width, height) = (f64::from(image.width?), f64::from(image.height?));
            (width > 0.0 && height > 0.0).then_some((width, height))
        }) else {
            return Self::ByPlace(held);
        };
        let scale = (raster.0.recip(), raster.1.recip());
        let turn = applied_turn(&read.metadata);
        let placed: Vec<(Extent, Vec<String>)> = elements
            .iter()
            .filter(|element| element.level == level)
            .map(|element| {
                let place = turned_back(extent(element, scale), turn);
                let keys = element.text.split_whitespace().filter_map(key_of).collect();
                (place, keys)
            })
            .collect();
        let line_of_box = box_line_numbers(&placed);
        let mut words = Vec::new();
        let mut word_lines = Vec::new();
        for ((place, keys), line) in placed.into_iter().zip(line_of_box) {
            for key in keys {
                words.push((key, place));
                word_lines.push(line);
            }
        }
        let found = {
            let read_words: Vec<runs::ReadWord<'_>> = words
                .iter()
                .zip(&word_lines)
                .map(|((key, place), line)| runs::ReadWord {
                    key: key.as_str(),
                    place: *place,
                    line: *line,
                })
                .collect();
            if has_words {
                runs::copies_of_allowed(&read_words, &copies, &allowed)
            } else {
                runs::copies_in_line_boxes_allowed(&read_words, &copies, &allowed)
            }
        };
        let Some(found) = found else {
            return Self::by_own_place(words, &copies, printed);
        };
        for ((key, _), copy) in words.into_iter().zip(found) {
            let is_printed = copy.map_or(Printed::No, |copy| printed[copies[copy].on_page]);
            held.entry(key).or_default().push_back(is_printed);
        }
        Self::ByPlace(held)
    }

    /// Each of `words` takes any copy that overlaps it. The words beside it do not count, so this needs no
    /// search. For a read with too many equal words. ~keep
    fn by_own_place(words: Vec<(String, Extent)>, copies: &[&LayerWord], printed: &[Printed]) -> Self {
        let mut on_paper: HashMap<&str, Vec<Extent>> = HashMap::new();
        let mut unknown: HashMap<&str, Vec<Extent>> = HashMap::new();
        for copy in copies {
            let free = match printed[copy.on_page] {
                Printed::No => continue,
                Printed::Unknown => &mut unknown,
                Printed::Yes => &mut on_paper,
            };
            free.entry(&copy.key).or_default().push(copy.place);
        }
        let mut held: HashMap<String, VecDeque<Printed>> = HashMap::new();
        for (key, place) in words {
            let is_printed = if takes_place(on_paper.get_mut(key.as_str()), &place) {
                Printed::Yes
            } else if takes_place(unknown.get_mut(key.as_str()), &place) {
                Printed::Unknown
            } else {
                Printed::No
            };
            held.entry(key).or_default().push_back(is_printed);
        }
        Self::ByPlace(held)
    }

    fn by_line(layer: &LayerWords, printed: &[Printed]) -> Self {
        let lines = layer.under_picture.chunk_by(|left, right| left.line == right.line);
        Self::ByLine(
            lines
                .map(|words| {
                    words
                        .iter()
                        .map(|word| (word.key.clone(), printed[word.on_page]))
                        .collect()
                })
                .collect(),
        )
    }

    /// Whether the page prints each of `keys`, the words of the next line of the read.
    fn take_line(&mut self, keys: &[Option<String>]) -> Vec<Printed> {
        match self {
            Self::ByPlace(occurrences) => keys
                .iter()
                .map(|key| {
                    let of_word = key.as_ref().and_then(|key| occurrences.get_mut(key));
                    of_word.and_then(VecDeque::pop_front).unwrap_or(Printed::No)
                })
                .collect(),
            Self::ByLine(lines) => {
                // The words alone make two lines the same. A sign that only the read has is new. ~keep
                let words = || keys.iter().flatten().filter(|key| is_word(key));
                let is_same = |line: &Vec<(String, Printed)>| {
                    line.iter().map(|(key, _)| key).filter(|key| is_word(key)).eq(words())
                };
                let same = words().next().and_then(|_| lines.iter().position(is_same));
                let line = same.map(|index| lines.remove(index)).unwrap_or_default();
                let mut line = line.into_iter().peekable();
                let mut take = |key: &String| {
                    if is_word(key) {
                        line.find(|(own, _)| is_word(own))
                    } else {
                        line.next_if(|(own, _)| own == key)
                    }
                };
                let is_printed = |key: &Option<String>| {
                    let taken = key.as_ref().and_then(&mut take);
                    taken.map_or(Printed::No, |(_, printed)| printed)
                };
                keys.iter().map(is_printed).collect()
            }
        }
    }
}

/// The line number of each box, from where the box stands: boxes whose vertical centers lie in
/// one row get the same line, and the rows count from the top. A read merges several OCR passes,
/// so the order of its boxes is not the order of its text lines. ~keep
fn box_line_numbers(placed: &[(Extent, Vec<String>)]) -> Vec<Option<usize>> {
    let mut order: Vec<usize> = (0..placed.len()).collect();
    let center = |index: usize| {
        let place = placed[index].0;
        (place[1] + place[3]) / 2.0
    };
    let height = |index: usize| (placed[index].0[3] - placed[index].0[1]).abs();
    order.sort_by(|&left, &right| center(left).total_cmp(&center(right)).then(left.cmp(&right)));
    let mut line_of = vec![None; placed.len()];
    let mut row = 0usize;
    let mut anchor = f64::NAN;
    let mut anchor_height: f64 = 0.0;
    for index in order {
        let distance = (center(index) - anchor).abs();
        let close = distance
            .partial_cmp(&(anchor_height.max(height(index)) * 0.5))
            .is_none_or(|order| order.is_le());
        if row == 0 || !close {
            row += 1;
            anchor = center(index);
            anchor_height = height(index);
        }
        line_of[index] = Some(row);
    }
    line_of
}

/// Whether the engine read the raster on its side, so that its rows run down the raster as it is stored.
fn rows_run_down(metadata: &Metadata) -> bool {
    use crate::ocr_metadata_keys::{OCR_AUTO_ROTATED_METADATA_KEY, OCR_ORIENTATION_DEGREES_METADATA_KEY};
    let fact = |key: &str| metadata.additional.get(key);
    let is_turned = fact(OCR_AUTO_ROTATED_METADATA_KEY).and_then(serde_json::Value::as_bool) == Some(true);
    let degrees = fact(OCR_ORIENTATION_DEGREES_METADATA_KEY).and_then(serde_json::Value::as_i64);
    is_turned && matches!(degrees, Some(90 | 270))
}

/// A box of a read that the engine made on a raster turned by `turn` degrees, in the raster as it
/// is stored. The sides of both are 1 long.
fn turned_back([left, top, right, bottom]: Extent, turn: Option<i64>) -> Extent {
    match turn {
        // The engine undoes a clockwise turn of 270 degrees with one of 90, and the reverse. ~keep
        Some(270) => [top, 1.0 - right, bottom, 1.0 - left],
        Some(180) => [1.0 - right, 1.0 - bottom, 1.0 - left, 1.0 - top],
        Some(90) => [1.0 - bottom, left, 1.0 - top, right],
        _ => [left, top, right, bottom],
    }
}

/// `line` without the words that the page prints from the layer, or whole when that is not known of
/// one of its words, or when a part of it would stay beside a sign of a value that stands alone.
/// What is left of a table row is no row any more, so its cell marks leave with the words. ~keep
fn without_printed_words<'a>(line: &'a str, held: &mut Held) -> Cow<'a, str> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    let keys: Vec<Option<String>> = tokens.iter().map(|token| key_of(token)).collect();
    let mut printed = held.take_line(&keys);
    let signs: Vec<usize> = value_signs(line).map(|(index, _)| index).collect();
    let is_lone_sign = |token: &str| {
        let start = token.as_ptr() as usize - line.as_ptr() as usize;
        !is_word(token) && signs.iter().any(|sign| (start..start + token.len()).contains(sign))
    };
    // Another mark, such as the dash of a list, does not come from the layer. ~keep
    for (token, printed) in tokens.iter().zip(&mut printed) {
        if !is_word(token) && !is_lone_sign(token) {
            *printed = Printed::No;
        }
    }
    if printed.contains(&Printed::Unknown) {
        return Cow::Borrowed(line);
    }
    let is_new = |(token, printed): (&&'a str, Printed)| (printed == Printed::No).then_some(*token);
    let mut new: Vec<&str> = tokens.iter().zip(printed).filter_map(is_new).collect();
    let is_torn =
        tokens.iter().any(|token| is_lone_sign(token)) && new.iter().any(|token| is_word(token) || is_lone_sign(token));
    if new.len() == tokens.len() || is_torn {
        return Cow::Borrowed(line);
    }
    if is_table_row(line) {
        new.retain(|token| *token != "|");
    }
    Cow::Owned(new.join(" "))
}

fn without_repeated_blank_lines(lines: &[Cow<'_, str>]) -> String {
    let mut text = String::new();
    let mut blank_since_text = false;
    for line in lines {
        if line.trim().is_empty() {
            blank_since_text = true;
            continue;
        }
        if !text.is_empty() {
            text.push_str(if blank_since_text { "\n\n" } else { "\n" });
        }
        text.push_str(line);
        blank_since_text = false;
    }
    text
}

fn is_table_row(line: &str) -> bool {
    line.trim_start().starts_with('|')
}

/// Whether a token or a key holds more than marks.
fn is_word(token: &str) -> bool {
    token.chars().any(char::is_alphanumeric)
}

fn count_of_words(line: &str) -> usize {
    line.split_whitespace().filter(|token| is_word(token)).count()
}

fn word_counts<'a>(texts: impl Iterator<Item = &'a str>) -> WordCounts {
    let mut counts = WordCounts::new();
    for key in texts.flat_map(str::split_whitespace).filter_map(key_of) {
        *counts.entry(key).or_insert(0) += 1;
    }
    counts
}

/// What makes two tokens the same word. Punctuation and case do not make a word new, but in a
/// token with a digit a sign, a separator or a pair of parentheses changes the value: neither
/// `-100` nor `(100)` is `100`. A word without a digit keeps its signs too, except a dash, a tilde
/// or `≈`: `<LOD` is not `LOD`. A token of marks alone is its signs, and nothing without one. ~keep
fn key_of(token: &str) -> Option<String> {
    let key = word_key(token);
    let mut signs: String = token.chars().filter_map(sign_of).collect();
    if key.is_empty() {
        return (!signs.is_empty()).then_some(signs);
    }
    if token.chars().any(|c| c.is_ascii_digit()) {
        let number = token.trim_matches(NUMBER_PUNCTUATION);
        let enclosed = number.starts_with('(') && number.ends_with(')');
        let number = if enclosed {
            number
        } else {
            number.trim_matches(['(', ')'])
        };
        return Some(number.trim_matches(NUMBER_PUNCTUATION).to_lowercase());
    }
    signs.retain(|sign| !matches!(sign, '-' | '~' | '≈'));
    Some(signs + &key)
}

/// The key that a word has in a formula of the output. The `$` that marks a formula is no part of a
/// word. In a word with a digit, and alone, a `$` is the sign of an amount and stays. A sign that
/// stands alone has the name that the formula gives it, such as `\leq` for `≤`. ~keep
fn key_in_formula(key: &str) -> Cow<'_, str> {
    if is_word(key) {
        let has_mark = key.contains('$') && !key.chars().any(|c| c.is_ascii_digit());
        return if has_mark {
            key.replace('$', "").into()
        } else {
            key.into()
        };
    }
    let mut characters = key.chars();
    match (characters.next(), characters.next()) {
        (Some(sign), None) => key_of(&spell_glyph(sign, None).tex).map_or(key.into(), Cow::Owned),
        _ => key.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr_metadata_keys::{
        OCR_AUTO_ROTATED_METADATA_KEY, OCR_ORIENTATION_DEGREES_METADATA_KEY, OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY,
        OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY,
    };
    use crate::types::{OcrBoundingGeometry, OcrConfidence};

    const LINE_HEIGHT: f64 = 0.1;

    /// The words of `lines` as a layer that lies under the picture, and the page with those words.
    /// Every line has its own height in the raster, and every word its own place in the line. The
    /// output prints all words, without boxes.
    fn layer(lines: &[&str]) -> (LayerWords, Vec<Printed>) {
        let mut under_picture = Vec::new();
        let mut on_page = Vec::new();
        for (line, text) in lines.iter().enumerate() {
            for (column, token) in text.split_whitespace().enumerate() {
                let (left, top) = (column as f64 * 0.1, line as f64 * LINE_HEIGHT);
                let Some(key) = key_of(token) else { continue };
                under_picture.push(LayerWord {
                    key: key.clone(),
                    place: [left + 0.01, top + 0.01, left + 0.09, top + 0.09],
                    along: 0,
                    line,
                    on_page: on_page.len(),
                });
                let (x, y) = (column as f32 * 10.0 + 1.0, 91.0 - line as f32 * 10.0);
                let place = Rect::new(x, y, 8.0, 8.0);
                on_page.push(PageWord { key, place });
            }
        }
        let printed = without_boxes(&on_page, &lines.join(" "));
        let on_page = Arc::new(on_page);
        let words = LayerWords {
            under_picture,
            on_page,
            of_page_read: false,
        };
        (words, printed)
    }

    /// Which of `words` the output prints, as a block `text` without a box.
    fn without_boxes(words: &[PageWord], text: &str) -> Vec<Printed> {
        printed_in_blocks(words, vec![(None, word_counts(std::iter::once(text)))])
    }

    /// The word boxes of `text` in a raster of 1000 x 1000 pixels, laid out as [`layer`] does.
    fn boxes(text: &str) -> Vec<OcrElement> {
        let lines = text.lines().enumerate();
        lines
            .flat_map(|(line, text)| {
                text.split_whitespace().enumerate().map(move |(column, token)| {
                    let geometry = OcrBoundingGeometry::Rectangle {
                        left: column as u32 * 100 + 20,
                        top: line as u32 * 100 + 20,
                        width: 60,
                        height: 60,
                    };
                    OcrElement::new(token, geometry, OcrConfidence::from_tesseract(95.0))
                        .with_level(OcrElementLevel::Word)
                })
            })
            .collect()
    }

    fn new_text(text: &str, elements: &[OcrElement], layer: &LayerWords, printed: &[Printed]) -> String {
        new_text_of(&ExtractedDocument::default(), text, elements, layer, printed)
    }

    fn new_text_of(
        read: &ExtractedDocument,
        text: &str,
        elements: &[OcrElement],
        layer: &LayerWords,
        printed: &[Printed],
    ) -> String {
        let image = ExtractedImage {
            width: Some(1000),
            height: Some(1000),
            ..Default::default()
        };
        text_new_to_layer(text, |_| false, &image, read, elements, layer, printed).into_owned()
    }

    /// What `text`, read with word boxes, adds to a layer that holds `lines`.
    fn new_by_place(text: &str, lines: &[&str]) -> String {
        let (layer, printed) = layer(lines);
        new_text(text, &boxes(text), &layer, &printed)
    }

    /// The same as [`new_by_place`], with another box for the third word of `text`, as left, top, width
    /// and height.
    fn new_with_third_box(text: &str, lines: &[&str], [left, top, width, height]: [u32; 4]) -> String {
        let (layer, printed) = layer(lines);
        let mut elements = boxes(text);
        elements[2].geometry = OcrBoundingGeometry::Rectangle {
            left,
            top,
            width,
            height,
        };
        new_text(text, &elements, &layer, &printed)
    }

    /// The same as [`new_by_place`], with `place` applied to the box of each word: its number in `text`,
    /// and its left, top, width and height.
    fn new_with_boxes(text: &str, lines: &[&str], place: impl Fn(usize, [u32; 4]) -> [u32; 4]) -> String {
        let (layer, printed) = layer(lines);
        let mut elements = boxes(text);
        for (index, element) in elements.iter_mut().enumerate() {
            let OcrBoundingGeometry::Rectangle {
                left,
                top,
                width,
                height,
            } = &mut element.geometry
            else {
                unreachable!("`boxes` makes rectangles");
            };
            [*left, *top, *width, *height] = place(index, [*left, *top, *width, *height]);
        }
        new_text(text, &elements, &layer, &printed)
    }

    /// The box of a word read 0.7 heights of a layer word below its copy: it overlaps the copy, and its
    /// middle lies outside the copy.
    fn lower(_: usize, [left, top, width, height]: [u32; 4]) -> [u32; 4] {
        [left, top + 56, width, height]
    }

    /// What `text` adds to a layer that holds `lines`, when every word is read [`lower`] than its copy.
    fn new_when_lower(text: &str, lines: &[&str]) -> String {
        new_with_boxes(text, lines, lower)
    }

    /// What `text` adds to a layer that holds `lines`, on a page that prints `output`.
    fn new_beside(output: &str, text: &str, lines: &[&str]) -> String {
        let (layer, _) = layer(lines);
        new_text(text, &boxes(text), &layer, &without_boxes(&layer.on_page, output))
    }

    /// The same as [`new_beside`], with a box for `output` that holds the first of `lines`.
    fn new_beside_block(output: &str, text: &str, lines: &[&str]) -> String {
        let (layer, _) = layer(lines);
        let first_row = BoundingBox {
            x0: 0.0,
            y0: 90.0,
            x1: 100.0,
            y1: 100.0,
        };
        let block = (Some(first_row), word_counts(std::iter::once(output)));
        new_text(
            text,
            &boxes(text),
            &layer,
            &printed_in_blocks(&layer.on_page, vec![block]),
        )
    }

    /// The lines of `count` words in rows of eight, as the read and the layer of a page hold them.
    fn rows_of(count: usize, word: impl Fn(usize) -> String) -> Vec<String> {
        let words: Vec<String> = (0..count).map(word).collect();
        words.chunks(8).map(|row| row.join(" ")).collect()
    }

    /// A way to find the copy of each word of a read, or nothing for too much work.
    type Matching = fn(&[runs::ReadWord<'_>], &[&LayerWord]) -> Option<Vec<Option<usize>>>;

    /// Whether `matching` ends for `count` words in rows of fifty, each with the box of `place` in the read
    /// and in the layer.
    fn is_matched(
        matching: Matching,
        count: usize,
        word: impl Fn(usize) -> String,
        place: impl Fn(usize) -> Extent,
    ) -> bool {
        let layer: Vec<LayerWord> = (0..count)
            .map(|index| LayerWord {
                key: word(index),
                place: place(index),
                along: 0,
                line: index / 50,
                on_page: index,
            })
            .collect();
        let read: Vec<runs::ReadWord<'_>> = layer
            .iter()
            .map(|word| runs::ReadWord {
                key: &word.key,
                place: word.place,
                line: Some(word.line),
            })
            .collect();
        let copies: Vec<&LayerWord> = layer.iter().collect();
        matching(&read, &copies).is_some()
    }

    /// The box of a word that no other word of the page overlaps.
    fn apart(index: usize) -> Extent {
        let (left, top) = ((index % 50) as f64, (index / 50) as f64);
        [left + 0.1, top + 0.1, left + 0.9, top + 0.9]
    }

    /// Without the count of one kind of work, one of these reads is matched.
    #[test]
    fn a_read_with_too_many_equal_words_is_not_matched() {
        let in_runs = runs::copies_of;
        let one_box = |_: usize| -> Extent { [0.1, 0.1, 0.9, 0.9] };
        let total = |_: usize| "total".to_string();
        let of_twenty_signs = |index: usize| ["%", "$", "+", "<", ">"][index % 5].repeat(index / 5 % 4 + 1);
        assert!(is_matched(in_runs, 800, total, apart), "a table with 800 equal values");
        assert!(is_matched(in_runs, 800, total, one_box), "800 equal words in one box");
        assert!(
            !is_matched(in_runs, 5_000, total, apart),
            "the pairs of a word and a copy"
        );
        assert!(!is_matched(in_runs, 2_000, total, one_box), "the steps back over a run");
        assert!(
            !is_matched(in_runs, 8_000, of_twenty_signs, apart),
            "the pairs that can follow each other"
        );
    }

    /// The matching by the boxes of whole lines has the same limit on the pairs of a word and a copy.
    #[test]
    fn a_read_in_line_boxes_with_too_many_equal_words_is_not_matched() {
        fn in_line_boxes(read: &[runs::ReadWord<'_>], layer: &[&LayerWord]) -> Option<Vec<Option<usize>>> {
            runs::copies_in_line_boxes_allowed(read, layer, &vec![true; layer.len()])
        }
        let total = |_: usize| "total".to_string();
        assert!(is_matched(in_line_boxes, 800, total, apart), "800 equal values");
        assert!(!is_matched(in_line_boxes, 5_000, total, apart), "5,000 equal values");
    }

    /// The middle of each word lies below its copy, and a read with too many equal words has no runs. Its
    /// words and signs then leave where they overlap a copy.
    #[test]
    fn a_read_with_too_many_equal_words_repeats_no_row_and_loses_no_new_word_or_sign() {
        let word = |index: usize| {
            if index % 8 == 1 {
                "%".to_string()
            } else {
                "0".to_string()
            }
        };
        let mut lines = rows_of(5_600, word);
        lines[300] = "left 5 40 right".to_string();
        let held = lines.join("\n");
        let held: Vec<&str> = held.lines().collect();
        let low = |_: usize, [left, top, width, _]: [u32; 4]| [left, top + 60, width, 28];
        assert_eq!(new_with_boxes(&held.join("\n"), &held, low), "");
        for (read, new) in [("left 5 61 right", "61"), ("< 5 40 %", "< 5 40 %")] {
            lines[300] = read.to_string();
            assert_eq!(new_with_boxes(&lines.join("\n"), &held, low), new);
        }
    }

    /// What `text`, read without boxes, adds to a layer that holds `lines`.
    fn new_by_line(text: &str, lines: &[&str]) -> String {
        let (layer, printed) = layer(lines);
        new_text(text, &[], &layer, &printed)
    }

    #[test]
    fn text_that_loses_no_word_stays_byte_for_byte() {
        let read = "  Gate   B\n\n\n\nopen — late  \n";
        assert_eq!(new_by_place(read, &["Closed on Monday"]), read);
    }

    #[test]
    fn a_word_leaves_only_where_the_layer_holds_it() {
        let read = "The Harbor Company\nThe gate opens";
        assert_eq!(new_by_place(read, &["The", "The gate opens"]), "Harbor Company");
        assert_eq!(new_by_place(read, &["closed", "gate The"]), read);
    }

    #[test]
    fn a_read_without_boxes_loses_only_a_whole_line_of_the_layer() {
        let read = "The gate opens\nThe Harbor Company";
        assert_eq!(
            new_by_line(read, &["The Harbor", "The gate opens."]),
            "The Harbor Company"
        );
        assert_eq!(new_by_line("Gate\nGate", &["Gate"]), "Gate");
    }

    #[test]
    fn a_layer_word_that_the_page_does_not_print_stays_in_the_read() {
        let (layer, _) = layer(&["Gate open"]);
        let printed = without_boxes(&layer.on_page, "open");
        assert_eq!(new_text("Gate open", &boxes("Gate open"), &layer, &printed), "Gate");
    }

    /// The output prints one of the two copies of "Gate", and nothing says which.
    #[test]
    fn a_line_with_a_word_of_unknown_output_stays_whole() {
        let (layer, _) = layer(&["Gate open", "Gate shut", "Late shift"]);
        let printed = without_boxes(&layer.on_page, "open Gate shut Late shift");
        let read = "Gate open\nGate shut\nLate shift";
        assert_eq!(new_text(read, &boxes(read), &layer, &printed), "Gate open\nGate shut");
        assert_eq!(new_text(read, &[], &layer, &printed), "Gate open\nGate shut");
    }

    /// The read holds "Gate" beside both copies of unknown output, so this one is new.
    #[test]
    fn a_word_away_from_the_copies_of_unknown_output_is_new() {
        let (layer, _) = layer(&["Gate open", "Gate shut", "Late shift"]);
        let printed = without_boxes(&layer.on_page, "open Gate shut Late shift");
        let read = "\n\nLate Gate";
        assert_eq!(new_text(read, &boxes(read), &layer, &printed), "Gate");
    }

    /// Three rows of three copies, and a block around the middle one whose text holds two.
    #[test]
    fn a_block_prints_only_the_words_that_lie_in_it() {
        let (layer, _) = layer(&["Gate Gate Gate"; 3]);
        let middle = BoundingBox {
            x0: 10.0,
            y0: 80.0,
            x1: 20.0,
            y1: 90.0,
        };
        let block = (Some(middle), word_counts(std::iter::once("Gate Gate")));
        let mut expected = [Printed::Unknown; 9];
        expected[4] = Printed::Yes;
        assert_eq!(printed_in_blocks(&layer.on_page, vec![block]), expected);
    }

    #[test]
    fn an_element_without_a_page_prints_on_every_page() {
        use crate::types::internal::{ElementKind, InternalElement};

        let (layer, _) = layer(&["Gate open"]);
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "Gate open", 0));
        for image_index in [0, 1] {
            doc.images.push(ExtractedImage {
                image_index,
                page_number: Some(image_index + 1),
                ..Default::default()
            });
        }
        let printed = printed_words(&doc, &HashMap::from([(0, layer.clone()), (1, layer)]));
        for page in [1, 2] {
            assert_eq!(printed[&page], [Printed::Yes, Printed::Yes], "page {page}");
        }
    }

    /// The header "Harbor notes" and the body "Gate Harbor", each with its box where `with_boxes`.
    fn page_with_a_dropped_header(with_boxes: bool) -> (LayerWords, Vec<Printed>) {
        use crate::types::ContentLayer;
        use crate::types::internal::{ElementKind, InternalElement};

        let (layer, _) = layer(&["Harbor notes", "Gate Harbor"]);
        let mut doc = InternalDocument::new("pdf");
        for (text, content_layer, y0) in [
            ("Harbor notes", ContentLayer::Header, 90.0),
            ("Gate Harbor", ContentLayer::Body, 80.0),
        ] {
            let mut element = InternalElement::text(ElementKind::Paragraph, text, 0).with_page(1);
            element.bbox = with_boxes.then_some(BoundingBox {
                x0: 0.0,
                y0,
                x1: 100.0,
                y1: y0 + 10.0,
            });
            doc.push_element(element.with_layer(content_layer));
        }
        doc.images.push(ExtractedImage {
            page_number: Some(1),
            ..Default::default()
        });
        let layers = HashMap::from([(0, layer.clone())]);
        let printed = printed_words(&doc, &layers).remove(&1).expect("the page");
        (layer, printed)
    }

    #[test]
    fn a_word_of_a_dropped_header_is_not_printed_by_its_copy_in_the_body() {
        let (layer, printed) = page_with_a_dropped_header(true);
        let read = "Harbor notes\nGate Harbor";
        assert_eq!(printed, [Printed::No, Printed::No, Printed::Yes, Printed::Yes]);
        assert_eq!(new_text(read, &boxes(read), &layer, &printed), "Harbor notes");
        assert_eq!(new_text(read, &[], &layer, &printed), "Harbor notes");
    }

    #[test]
    fn a_dropped_header_beside_text_without_boxes_stays_whole() {
        let (layer, printed) = page_with_a_dropped_header(false);
        let read = "Harbor notes\nGate Harbor";
        assert_eq!(new_text(read, &boxes(read), &layer, &printed), read);
    }

    #[test]
    fn signs_separators_and_parentheses_of_numbers_are_part_of_the_word() {
        let read = "(300), -300 12.50 1250. (300";
        assert_eq!(new_by_place(read, &["300 300 1250 1250 300"]), "(300), -300 12.50");
        assert_eq!(new_by_place("(300).", &["(300)"]), "");
    }

    #[test]
    fn a_table_that_is_mostly_new_stays_whole() {
        let table = "| Item | Crates |\n| --- | --- |\n| Pears | 40 |\n| Plums | 25 |";
        assert_eq!(new_by_place(table, &["x Item"]), table);
    }

    #[test]
    fn a_table_that_the_layer_mostly_holds_leaves_only_its_new_words() {
        let table = "| Item | Crates |\n| Pears | 40 |\n| Plums | 25 |";
        let layer = ["x Item x Crates", "x Pears x 40", "x Plums"];
        assert_eq!(new_by_place(table, &layer), "25");
    }

    #[test]
    fn a_line_with_only_marks_left_leaves() {
        assert_eq!(
            new_by_place("| Gate • open |\nLate shift", &["x Gate x open"]),
            "Late shift"
        );
    }

    /// The layer prints the row above with its sign, and this row without it.
    #[test]
    fn a_line_with_a_sign_that_the_layer_lacks_at_its_place_stays_whole() {
        for sign in [
            "+", "<", ">", "±", "≤", "≥", "%", "$", "€", "£", "¥", "¢", "-", "−", "–",
        ] {
            let (above, row) = (format!("Willow {sign} 22.1"), format!("Granite {sign} 21.0"));
            let read = format!("{above}\n{row}");
            assert_eq!(new_by_place(&read, &[&above, "Granite x 21.0"]), row);
            assert_eq!(new_by_line(&read, &[&above, "Granite 21.0"]), row);
            assert_eq!(new_by_place(&read, &[&above, &row]), "");
            assert_eq!(new_by_line(&read, &[&above, &row]), "");
        }
    }

    /// The box of the third word of the read reaches the same word in the next row or column of the
    /// layer: it touches that word, or it spans both rows.
    #[test]
    fn a_word_does_not_take_the_place_of_the_same_word_beside_it() {
        let touching = [220, 20, 60, 95];
        let both_rows = [220, 20, 60, 150];
        for (read, layer, third, new) in [
            (
                "Novak 26.5 %\nPereira 27.6 %",
                ["Novak 26.5", "Pereira 27.6 %"],
                touching,
                "Novak 26.5 %",
            ),
            (
                "Novak 26.5 %\nPereira 27.6%",
                ["Novak 26.5", "Pereira 27.6 %"],
                touching,
                "Novak 26.5 %\n27.6%",
            ),
            (
                "Novak 26.5 %\nPereira 27.6%",
                ["Novak 26.5", "Pereira 27.6 %"],
                both_rows,
                "Novak 26.5 %\n27.6%",
            ),
            (
                "Novak 26.5 %\nPereira 27.6 %",
                ["Novak 26.5 %", "Pereira 27.6 %"],
                touching,
                "",
            ),
            (
                "Pears ripe 40\nPlums ripe",
                ["Pears ripe", "Plums ripe 40"],
                touching,
                "40",
            ),
            (
                "Pears ripe 40\nPlums",
                ["Pears ripe x 40", "Plums"],
                [220, 20, 95, 60],
                "40",
            ),
        ] {
            assert_eq!(new_with_third_box(read, &layer, third), new, "{read:?} {third:?}");
        }
    }

    /// What `text` adds to a layer that holds `line`, whose one word spans `copy` along the row, when
    /// the words of `text` span `read`, all in thousandths of the raster.
    fn new_at(text: &str, line: &str, copy: (u32, u32), read: &[(u32, u32)]) -> String {
        let (mut layer, printed) = layer(&[line]);
        layer.under_picture[0].place[0] = f64::from(copy.0) / 1000.0;
        layer.under_picture[0].place[2] = f64::from(copy.1) / 1000.0;
        let mut elements = boxes(text);
        for (element, (left, right)) in elements.iter_mut().zip(read) {
            element.geometry = OcrBoundingGeometry::Rectangle {
                left: *left,
                top: 20,
                width: right - left,
                height: 60,
            };
        }
        new_text(text, &elements, &layer, &printed)
    }

    /// What `text`, read as one line box that spans `read` along the row, adds to a layer that holds
    /// `line`, whose first word spans `copy`, all in thousandths of the raster.
    fn new_in_line_box(text: &str, line: &str, copy: (u32, u32), read: (u32, u32)) -> String {
        let (mut layer, printed) = layer(&[line]);
        layer.under_picture[0].place[0] = f64::from(copy.0) / 1000.0;
        layer.under_picture[0].place[2] = f64::from(copy.1) / 1000.0;
        let geometry = OcrBoundingGeometry::Rectangle {
            left: read.0,
            top: 20,
            width: read.1 - read.0,
            height: 60,
        };
        let element =
            OcrElement::new(text, geometry, OcrConfidence::from_tesseract(95.0)).with_level(OcrElementLevel::Line);
        new_text(text, &[element], &layer, &printed)
    }

    #[test]
    fn a_word_that_barely_overlaps_a_copy_is_new() {
        for token in ["40", "1", "<", "%", "$", "the"] {
            assert_eq!(new_at(token, token, (366, 391), &[(390, 415)]), token);
            assert_eq!(new_at(token, token, (366, 391), &[(342, 367)]), token);
        }
        // The layer's own print is misread, and an equal value stands beside it.
        assert_eq!(new_at("4O 40", "40", (366, 400), &[(366, 391), (395, 420)]), "4O 40");
        assert_eq!(new_at("4O 40", "40", (366, 400), &[(366, 391), (390, 415)]), "4O 40");
        assert_eq!(new_in_line_box("Total 40", "40", (366, 400), (390, 415)), "Total 40");
        assert_eq!(new_in_line_box("Total 40", "40", (495, 520), (100, 500)), "Total 40");
    }

    #[test]
    fn a_line_box_that_overlaps_a_narrow_copy_in_part_is_that_copy() {
        assert_eq!(new_in_line_box("Total 40", "40", (485, 525), (100, 500)), "Total");
        assert_eq!(new_in_line_box("40", "40", (485, 525), (100, 500)), "40");
        assert_eq!(new_in_line_box("B(I);", "B(I)", (366, 391), (381, 420)), "");
    }

    /// Boxes of equal width, on each side of the least share of a quarter.
    #[test]
    fn a_read_is_its_copy_from_a_quarter_of_the_narrower_box() {
        assert_eq!(new_at("B(I)", "B(I)", (400, 500), &[(474, 574)]), "");
        assert_eq!(new_at("B(I)", "B(I)", (400, 500), &[(476, 576)]), "B(I)");
        assert_eq!(new_at("B(I)", "B(I)", (400, 500), &[(326, 426)]), "");
        assert_eq!(new_at("B(I)", "B(I)", (400, 500), &[(324, 424)]), "B(I)");
        assert_eq!(new_at("40", "40", (400, 500), &[(474, 574)]), "40");
        assert_eq!(new_at("40", "40", (400, 500), &[(326, 426)]), "40");
    }

    /// A box with no width shares no part of the row with another box.
    #[test]
    fn a_box_with_no_width_is_no_copy() {
        assert_eq!(new_at("40", "40", (380, 380), &[(366, 391)]), "40");
        assert_eq!(new_at("40", "40", (366, 391), &[(380, 380)]), "40");
    }

    /// The boxes of `B(I)` as measured on a public page: they share little more than a quarter of
    /// the narrower one.
    #[test]
    fn a_wide_read_box_that_shares_a_part_of_its_copy_is_that_copy() {
        assert_eq!(new_at("B(I);", "B(I)", (54, 417), &[(314, 963)]), "");
    }

    /// The layer can give a word narrower than the print, so that neither box holds the middle of the
    /// other.
    #[test]
    fn a_read_whose_box_overlaps_its_copy_is_that_copy() {
        assert_eq!(new_at("B(I);", "B(I)", (366, 391), &[(381, 420)]), "");
        assert_eq!(new_at("B(I);", "B(I)", (381, 420), &[(366, 391)]), "");
    }

    #[test]
    fn a_word_beside_its_copy_does_not_take_its_place() {
        // The boxes only touch.
        assert_eq!(new_at("40", "40", (366, 391), &[(391, 416)]), "40");
        assert_eq!(new_at("40", "40", (391, 416), &[(366, 391)]), "40");
        // The layer holds one of two equal words that stand close together.
        assert_eq!(new_at("40 40", "40", (366, 391), &[(366, 391), (391, 416)]), "40");
        assert_eq!(new_at("40 40", "40", (366, 391), &[(366, 391), (390, 415)]), "40");
        assert_eq!(new_at("40 40", "40", (390, 415), &[(366, 391), (390, 415)]), "40");
    }

    /// What `text` adds to a layer that holds `line`, when word `i` of the layer spans `copies[i]`
    /// along the row and word `i` of `text` spans `read[i]`, all in thousandths of the raster. With
    /// `in_line_boxes`, each word of `text` is a line of its own with one box.
    fn new_in_row(text: &str, line: &str, copies: &[(u32, u32)], read: &[(u32, u32)], in_line_boxes: bool) -> String {
        let (mut layer, printed) = layer(&[line]);
        for (word, copy) in layer.under_picture.iter_mut().zip(copies) {
            word.place[0] = f64::from(copy.0) / 1000.0;
            word.place[2] = f64::from(copy.1) / 1000.0;
        }
        let mut elements = boxes(text);
        for (element, (left, right)) in elements.iter_mut().zip(read) {
            element.geometry = OcrBoundingGeometry::Rectangle {
                left: *left,
                top: 20,
                width: right - left,
                height: 60,
            };
            if in_line_boxes {
                element.level = OcrElementLevel::Line;
            }
        }
        let text = if in_line_boxes {
            text.replace(' ', "\n")
        } else {
            text.to_string()
        };
        new_text(&text, &elements, &layer, &printed).replace('\n', " ")
    }

    /// The print of the word of the layer is read in another way, and an equal word beside it shares
    /// a part of the box of the layer. The misread shares more of that box, so the word is new. A value
    /// needs no such look: it is a copy only at the middle of a box.
    #[test]
    fn a_word_beside_the_misread_print_of_a_copy_is_new() {
        for in_line_boxes in [false, true] {
            let new = |text: &str, copy: (u32, u32), read: &[(u32, u32)]| {
                new_in_row(text, "Total", &[copy], read, in_line_boxes)
            };
            assert_eq!(new("Tota1 Total", (366, 400), &[(366, 391), (390, 415)]), "Tota1 Total");
            assert_eq!(new("Total Tota1", (390, 424), &[(375, 400), (399, 424)]), "Total Tota1");
            // A misread can have another length.
            assert_eq!(new("Tot Total", (366, 400), &[(366, 391), (390, 415)]), "Tot Total");
        }
    }

    /// The same in a raster whose rows run down.
    #[test]
    fn a_word_beside_the_misread_print_of_a_copy_is_new_in_rows_that_run_down() {
        for in_line_boxes in [false, true] {
            let (mut layer, printed) = layer(&["Total"]);
            layer.under_picture[0].place = [0.02, 0.366, 0.08, 0.4];
            layer.under_picture[0].along = 1;
            let mut elements = boxes("Tota1 Total");
            for (element, top) in elements.iter_mut().zip([366, 390]) {
                element.geometry = OcrBoundingGeometry::Rectangle {
                    left: 20,
                    top,
                    width: 60,
                    height: 25,
                };
                if in_line_boxes {
                    element.level = OcrElementLevel::Line;
                }
            }
            let text = if in_line_boxes { "Tota1\nTotal" } else { "Tota1 Total" };
            assert_eq!(
                new_text(text, &elements, &layer, &printed).replace('\n', " "),
                "Tota1 Total"
            );
        }
    }

    /// A read over a part of the word of the layer does not take the word from its own read, which
    /// shares more of it.
    #[test]
    fn a_stray_read_that_shares_less_of_a_copy_than_its_word_changes_nothing() {
        for in_line_boxes in [false, true] {
            for stray in ["l", "1", "x"] {
                let text = format!("{stray} B(I);");
                let new = new_in_row(&text, "B(I)", &[(366, 391)], &[(375, 382), (381, 420)], in_line_boxes);
                assert_eq!(new, stray);
            }
        }
    }

    /// A read at the middle of the word of the layer that shares as much of it as the equal word does
    /// not take the word from its own read: only a larger share does.
    #[test]
    fn a_stray_read_that_shares_as_much_of_a_copy_as_its_word_changes_nothing() {
        for in_line_boxes in [false, true] {
            let new = new_in_row(
                "Total xx",
                "Total",
                &[(250, 750)],
                &[(0, 375), (375, 500)],
                in_line_boxes,
            );
            assert_eq!(new, "xx");
        }
    }

    /// A sign over one end of a wide word of the layer shares a little more of it than its own read,
    /// which lies off the layer by most of the word. The sign does not reach the middle of the word of
    /// the layer, so it is not the print of that word.
    #[test]
    fn a_sign_over_one_end_of_a_copy_leaves_it_to_its_word() {
        for in_line_boxes in [false, true] {
            let new = new_in_row("- B(I);", "B(I)", &[(54, 417)], &[(53, 159), (314, 963)], in_line_boxes);
            assert!(!new.contains("B(I)"), "{new}");
        }
    }

    /// A line of three words lies off its copies by most of a row, and its first word lies over the
    /// word `delta` of the next row of the layer. That word has its copy through the run, so the layer
    /// does not lack it, and the read of `delta` keeps its copy.
    #[test]
    fn a_word_of_a_run_over_a_copy_leaves_it_to_its_word() {
        let (mut layer, printed) = layer(&["alpha beta gamma", "delta"]);
        layer.under_picture[3].place[2] = 0.08;
        let text = "alpha beta gamma\ndelta";
        let mut elements = boxes(text);
        for (element, (left, top)) in elements.iter_mut().zip([(20, 85), (120, 85), (220, 85), (60, 120)]) {
            element.geometry = OcrBoundingGeometry::Rectangle {
                left,
                top,
                width: 60,
                height: 60,
            };
        }
        assert_eq!(new_text(text, &elements, &layer, &printed), "");
    }

    /// A read in another row shares nothing of the word of the layer, however much of the row it spans.
    #[test]
    fn a_read_in_another_row_leaves_a_copy_to_its_word() {
        let (mut layer, printed) = layer(&["B(I)"]);
        layer.under_picture[0].place[0] = 0.366;
        layer.under_picture[0].place[2] = 0.391;
        let mut elements = boxes("l B(I);");
        for (element, (left, top, width)) in elements.iter_mut().zip([(366, 220, 25), (381, 20, 39)]) {
            element.geometry = OcrBoundingGeometry::Rectangle {
                left,
                top,
                width,
                height: 60,
            };
        }
        assert_eq!(new_text("l B(I);", &elements, &layer, &printed), "l");
    }

    /// A word at the middle of its copy is at its copy, whatever else the picture holds there. So is
    /// a word whose own middle lies in its copy, and a word that only holds the middle of its copy.
    #[test]
    fn a_word_at_the_middle_of_its_copy_keeps_it_beside_a_wider_read() {
        for in_line_boxes in [false, true] {
            for (copy, read) in [
                ((366, 466), [(366, 440), (400, 425)]),
                ((366, 466), [(366, 440), (370, 395)]),
                ((366, 400), [(366, 400), (380, 480)]),
            ] {
                let new = new_in_row("xx 40", "40", &[copy], &read, in_line_boxes);
                assert_eq!(new, "xx", "{copy:?} {read:?}");
            }
        }
    }

    /// The word that shares more of a moved word of the layer is the next word of the line. The layer
    /// holds that word at its own place, so it is no misread of the word before it.
    #[test]
    fn a_short_line_that_lies_off_its_copy_by_most_of_a_word_is_not_repeated() {
        let read = [(100, 160), (164, 224)];
        for in_line_boxes in [false, true] {
            for by in [36, 42, 45] {
                let copies = read.map(|(left, right)| (left + by, right + by));
                for text in ["Annual Report", "to to"] {
                    assert_eq!(
                        new_in_row(text, text, &copies, &read, in_line_boxes),
                        "",
                        "{text} by {by}"
                    );
                }
            }
        }
    }

    /// The looks at the words that the layer lacks are work of the matching.
    #[test]
    fn a_read_with_too_many_words_that_the_layer_lacks_is_not_matched() {
        // Each word lies off its copy by 0.6 of its width, and as many other words have no copy. The
        // names hold no digit: a value is a copy only at the middle of a box.
        let name = |first: char, index: usize| {
            let digits = index.to_string();
            std::iter::once(first)
                .chain(digits.bytes().map(|digit| char::from(digit + 49)))
                .collect::<String>()
        };
        let is_matched = |count: usize, in_line_boxes: bool| {
            let layer: Vec<LayerWord> = (0..count)
                .map(|index| {
                    let [left, top, right, bottom] = apart(index);
                    LayerWord {
                        key: name('w', index),
                        place: [left + 0.48, top, right + 0.48, bottom],
                        along: 0,
                        line: index / 50,
                        on_page: index,
                    }
                })
                .collect();
            let new: Vec<String> = (0..count).map(|index| name('n', index)).collect();
            let held = layer.iter().enumerate().map(|(index, word)| runs::ReadWord {
                key: &word.key,
                place: apart(index),
                line: None,
            });
            let lacked = new.iter().enumerate().map(|(index, key)| runs::ReadWord {
                key,
                place: apart(count + index),
                line: None,
            });
            let read: Vec<runs::ReadWord<'_>> = held.chain(lacked).collect();
            let copies: Vec<&LayerWord> = layer.iter().collect();
            let allowed = vec![true; copies.len()];
            let found = if in_line_boxes {
                runs::copies_in_line_boxes_allowed(&read, &copies, &allowed)
            } else {
                runs::copies_of_allowed(&read, &copies, &allowed)
            };
            found.map(|found| found.iter().flatten().count())
        };
        for in_line_boxes in [false, true] {
            assert_eq!(is_matched(1_000, in_line_boxes), Some(1_000));
            assert_eq!(is_matched(5_000, in_line_boxes), None);
        }
    }

    /// Every word of a turned line of the layer has the box of the whole line, so one copy can overlap
    /// more than one word of the read.
    #[test]
    fn a_wide_copy_of_the_layer_stands_for_one_word_of_a_run() {
        let new = |text: &str, line: &str| {
            let (mut layer, printed) = layer(&[line]);
            layer.under_picture[0].place[2] = 0.41;
            new_text(text, &boxes(text), &layer, &printed)
        };
        let cases = [
            ("5 5", "5", "5"),
            ("5 5 5", "5", "5 5"),
            ("5 7 5", "5 7", "5"),
            ("5 7 8 5", "5 7 8", "5"),
            ("5 7 5", "5 7 5", ""),
            // A line in which a sign stands alone leaves whole or stays whole.
            ("$ 5 $ 5", "$ 5", "$ 5 $ 5"),
            ("$ 5 $ 5", "$ 5 $ 5", ""),
            ("< < 5", "< 5", "< < 5"),
        ];
        assert_eq!(
            cases.map(|(text, line, _)| new(text, line)),
            cases.map(|(_, _, new)| new)
        );
    }

    /// The words of a slanted line all have the box of the line, which can reach over the next line. The
    /// copies of one line then overlap both prints of it.
    #[test]
    fn a_line_that_the_picture_prints_twice_stays_once_when_the_layer_holds_it_once() {
        let (mut layer, printed) = layer(&["Gate 3 is closed"]);
        for copy in &mut layer.under_picture {
            copy.place = [0.01, 0.01, 0.39, 0.39];
        }
        let text = "Gate 3 is closed\nGate 3 is closed";
        assert_eq!(
            new_text(text, &boxes(text), &layer, &printed).trim(),
            "Gate 3 is closed"
        );
    }

    /// What `text` adds to a layer of slanted lines: every word of a line has one box, which ends at the
    /// last word of the line or at `right`.
    fn new_beside_slanted(text: &str, lines: &[&str], right: f64) -> String {
        let (mut layer, printed) = layer(lines);
        for words in layer.under_picture.chunk_by_mut(|left, right| left.line == right.line) {
            let end = words.last().map_or(0.0, |word| word.place[2]).min(right);
            for word in words {
                (word.place[0], word.place[2]) = (0.01, end);
            }
        }
        new_text(text, &boxes(text), &layer, &printed)
    }

    /// The box of a slanted line does not tell beside which value its sign stands, so the words beside
    /// the sign decide.
    #[test]
    fn a_sign_beside_another_value_of_a_slanted_line_is_not_the_sign_of_the_layer() {
        for (line, other) in [
            ("Granite 21.0 % 14.2", "Granite 21.0 14.2 %"),
            ("Granite % 21.0 14.2", "Granite 21.0 % 14.2"),
            // Too short for a run: each word takes the copy at its own place.
            ("21.0 % 14.2", "21.0 14.2 %"),
        ] {
            assert_eq!(new_beside_slanted(line, &[line], 1.0), "", "{line:?}");
            assert_eq!(new_beside_slanted(other, &[line], 1.0), other, "{line:?}");
        }
        // The box of the layer ends before the sign of the read.
        let (line, other) = ("Granite 21.0 % 14.2", "Granite 21.0 14.2 %");
        assert_eq!(new_beside_slanted(other, &[line], 0.3), other);
    }

    /// A slanted line of the layer stands under the read. The output prints its sign, and not the values.
    #[test]
    fn a_sign_beside_words_that_the_output_lacks_is_not_the_sign_of_the_layer() {
        let (mut layer, _) = layer(&["21.0 % 7.5", "14.2"]);
        for word in &mut layer.under_picture[..3] {
            (word.place[0], word.place[2]) = (0.01, 0.29);
        }
        layer.under_picture[3].place = [0.11, 0.01, 0.19, 0.09];
        let printed = [Printed::No, Printed::Yes, Printed::No, Printed::Yes];
        let read = "% 14.2";
        assert_eq!(new_text(read, &boxes(read), &layer, &printed), read);
    }

    /// The line above is new, so its last word stands before no copy of the sign.
    #[test]
    fn a_sign_at_the_start_of_a_slanted_line_has_no_word_before_it() {
        let read = "Pier open\n< 5 late";
        assert_eq!(new_beside_slanted(read, &["Gate", "< 5 late"], 1.0), "Pier open");
    }

    /// The layer holds the last cell of the row after another row. The box of the sign tells its place,
    /// so the words beside it in the layer do not count.
    #[test]
    fn a_sign_with_a_box_of_its_own_needs_no_words_beside_it() {
        let (mut layer, printed) = layer(&["Novak 26.5 %", "Total", "40"]);
        layer.under_picture[4].place = [0.31, 0.01, 0.39, 0.09];
        let read = "Novak 26.5 % 40";
        assert_eq!(new_text(read, &boxes(read), &layer, &printed), "");
    }

    /// A box over two whole rows does not show which row holds its sign, so the line prints twice. A
    /// repeat is better than a value without its sign.
    #[test]
    fn a_line_with_a_sign_whose_box_spans_two_rows_is_repeated() {
        let rows = ["Novak 26.5 %", "Pereira 27.6 %"];
        assert_eq!(new_with_third_box(&rows.join("\n"), &rows, [220, 20, 60, 150]), rows[0]);
    }

    /// The layer gives a sign the height of its line, and the engine gives it the height of its ink.
    /// The widths can differ in both directions.
    #[test]
    fn a_word_whose_box_differs_from_the_box_of_the_layer_is_at_its_place() {
        let row = "Granite at - 21.0";
        for third in [[220, 25, 60, 6], [215, 20, 10, 60], [240, 20, 110, 60]] {
            assert_eq!(new_with_third_box(row, &[row], third), "", "{third:?}");
        }
    }

    /// The words of a row that all lie the same distance from their copies are those copies. A row that
    /// the layer lacks, less than one height below an equal row that it holds, looks the same and
    /// leaves too.
    #[test]
    fn a_row_that_lies_lower_than_its_copy_in_the_layer_is_not_repeated() {
        for rows in [
            &["Olivine fine 72.4"][..],
            &["Olivine fine 72.4", "Quartz dark 26.5", "Feldspar pale 21.0"],
        ] {
            assert_eq!(new_when_lower(&rows.join("\n"), rows), "", "{rows:?}");
        }
    }

    /// The box of the sign does not touch its copy, but the sign stands between the same words.
    #[test]
    fn a_lone_sign_in_a_row_that_lies_lower_does_not_bring_the_row_back() {
        let row = "Novak 26.5 % late";
        let place = |index, own| {
            if index == 2 {
                [220, 92, 60, 40]
            } else {
                lower(index, own)
            }
        };
        assert_eq!(new_with_boxes(row, &[row], place), "");
    }

    /// The box of the last word takes in a mark behind it: its middle moves along the row, and its
    /// start does not.
    #[test]
    fn a_wide_last_box_in_a_row_that_lies_lower_does_not_bring_the_word_back() {
        let row = "Gate open late";
        let place = |index, own| {
            if index == 2 {
                [220, 76, 140, 60]
            } else {
                lower(index, own)
            }
        };
        assert_eq!(new_with_boxes(row, &[row], place), "");
    }

    /// The first three words lie to the right of their copies, and the number lies to the left of the
    /// number of the layer. So it is another number.
    #[test]
    fn a_number_that_did_not_move_with_the_words_beside_it_is_new() {
        let row = "Olivine fine grain 72.4";
        let place = |index, [left, top, width, height]: [u32; 4]| {
            let left = if index == 3 { left - 30 } else { left + 30 };
            [left, top, width, height]
        };
        assert_eq!(new_with_boxes(row, &[row], place), "72.4");
    }

    /// The same with a word between them that the layer does not have.
    #[test]
    fn a_number_that_did_not_move_with_the_words_before_a_misread_word_is_new() {
        let place = |index, [left, top, width, height]: [u32; 4]| {
            let left = if index == 4 { left - 35 } else { left + 40 };
            [left, top, width, height]
        };
        let layer = ["Olivine fine grain iron 72.4"];
        assert_eq!(
            new_with_boxes("Olivine fine grain lron 72.4", &layer, place),
            "lron 72.4"
        );
    }

    /// The rows lie to the right of their copies, and the word between them does not. A word of another
    /// row says nothing about it, so its own place decides.
    #[test]
    fn a_word_that_did_not_move_with_the_rows_beside_it_is_not_repeated() {
        let read = "Iron ore dust\nTotal\nZinc ore sand";
        let place = |index, [left, top, width, height]: [u32; 4]| {
            let left = if index == 3 { left - 20 } else { left + 30 };
            [left, top, width, height]
        };
        assert_eq!(
            new_with_boxes(read, &["Iron ore dust", "Total", "Zinc ore sand"], place),
            ""
        );
    }

    /// The layer has a column of `%` in other rows. Signs that touch none of their copies are no run, so
    /// each value keeps its sign.
    #[test]
    fn a_column_of_signs_does_not_take_the_copies_of_a_column_in_other_rows() {
        let read = "Iron 5 %\nZinc 6 %\nLead 7 %";
        let layer = [
            "Iron 5",
            "Zinc 6",
            "Lead 7",
            "",
            "Clay ore %",
            "Salt ore %",
            "Coal ore %",
        ];
        assert_eq!(new_by_place(read, &layer), read);
    }

    /// The layer lacks the first of three equal values. Two of them in a row fit the values of the layer
    /// one row off, so two words are no run.
    #[test]
    fn two_equal_words_do_not_take_the_copies_of_the_rows_beside_them() {
        let read = "72.4 new\n72.4\n72.4";
        assert_eq!(new_when_lower(read, &["", "72.4", "72.4"]), read);
    }

    /// The layer lacks the second of four rows with one value. The rows below it have copies of their
    /// own, and the value of the second row fits the copy of the third only with another distance down.
    /// The first row stands alone and is repeated.
    #[test]
    fn a_value_does_not_take_the_copy_of_the_next_row_from_another_distance_down() {
        let read = "Iron 72.4\nZinc 72.4\nLead 72.4\nGold 72.4";
        let layer = ["Iron 72.4", "", "Lead 72.4", "Gold 72.4"];
        assert_eq!(new_when_lower(read, &layer), "Iron 72.4\nZinc 72.4");
    }

    /// The rows below lie to the left of their copies, and the number lies to the right of the number of
    /// the layer. So it is another number. OCR misreads the label beside it.
    #[test]
    fn a_number_that_did_not_move_with_the_next_row_is_new() {
        let layer = ["Iron 72.4", "Zinc 3.5", "Lead 4.5"];
        let place = |index, own| {
            let [left, top, width, height] = lower(index, own);
            let left = if index == 1 { left + 40 } else { left.saturating_sub(30) };
            [left, top, width, height]
        };
        assert_eq!(
            new_with_boxes("lron 72.4\nZinc 3.5\nLead 4.5", &layer, place),
            "lron 72.4"
        );
    }

    #[test]
    fn rows_of_two_words_that_lie_lower_than_their_copies_are_not_repeated() {
        let rows = ["Iron 1.5", "Zinc 2.5", "Lead 3.5"];
        assert_eq!(new_when_lower(&rows.join("\n"), &rows), "");
    }

    #[test]
    fn a_row_that_lies_lower_adds_only_the_words_that_the_picture_reads_differently() {
        let layer = ["Harbour open late shift gate crane 72.4"];
        let read = "Harbour open 1ate sh1ft gate crame 72.4";
        assert_eq!(new_when_lower(read, &layer), "1ate sh1ft crame");
    }

    #[test]
    fn a_value_that_the_layer_lacks_stays_once_among_equal_values_in_rows_that_lie_lower() {
        let read = "Iron 72.4\nZinc 72.4\nLead 72.4\nGold 72.4";
        assert_eq!(
            new_when_lower(read, &["Iron 72.4", "Zinc", "Lead 72.4", "Gold 72.4"]),
            "72.4"
        );
    }

    #[test]
    fn a_list_of_one_column_that_lies_lower_than_its_copy_is_not_repeated() {
        let rows = ["5.1", "7.2", "8.3", "9.4"];
        assert_eq!(new_when_lower(&rows.join("\n"), &rows), "");
    }

    /// A known limit: the two copies that are left do not show which rows they are, so the list prints
    /// twice. No value is lost.
    #[test]
    fn a_short_list_that_lies_lower_is_repeated_when_the_layer_lacks_one_of_two_equal_values() {
        let read = "5.1\n72.4\n72.4";
        assert_eq!(new_when_lower(read, &["5.1", "", "72.4"]), read);
    }

    /// The rows of the raster run down, and the engine reports one box for the line.
    #[test]
    fn a_line_read_on_a_raster_with_a_quarter_turn_loses_the_words_that_the_layer_holds() {
        let (mut layer, printed) = layer(&["Gate open"]);
        for word in &mut layer.under_picture {
            word.place = turned_back(word.place, Some(90));
            word.along = 1;
        }
        let mut read = ExtractedDocument::default();
        let facts = &mut read.metadata.additional;
        facts.insert(OCR_AUTO_ROTATED_METADATA_KEY.into(), true.into());
        facts.insert(OCR_ORIENTATION_DEGREES_METADATA_KEY.into(), 90.into());
        for (text, new) in [("Gate open late", "late"), ("Gate open Gate", "Gate")] {
            let geometry = OcrBoundingGeometry::Rectangle {
                left: 20,
                top: 20,
                width: 260,
                height: 60,
            };
            let line =
                OcrElement::new(text, geometry, OcrConfidence::from_tesseract(95.0)).with_level(OcrElementLevel::Line);
            assert_eq!(new_text_of(&read, text, &[line], &layer, &printed), new);
        }
    }

    /// A scan that is stored on its side and shown upright: the words of the read of the page take the axis of
    /// their rows from the read of the picture.
    #[test]
    fn a_line_of_the_page_read_leaves_a_picture_that_is_stored_on_its_side() {
        let (mut layer, printed) = layer(&["Gate open"]);
        for word in &mut layer.under_picture {
            word.place = turned_back(word.place, Some(90));
        }
        layer.of_page_read = true;
        let mut read = ExtractedDocument::default();
        let facts = &mut read.metadata.additional;
        facts.insert(OCR_AUTO_ROTATED_METADATA_KEY.into(), true.into());
        facts.insert(OCR_ORIENTATION_DEGREES_METADATA_KEY.into(), 90.into());
        let geometry = OcrBoundingGeometry::Rectangle {
            left: 20,
            top: 20,
            width: 260,
            height: 60,
        };
        let text = "Gate open late";
        let line =
            OcrElement::new(text, geometry, OcrConfidence::from_tesseract(95.0)).with_level(OcrElementLevel::Line);
        assert_eq!(new_text_of(&read, text, &[line], &layer, &printed), "late");
    }

    #[test]
    fn a_sign_at_a_word_without_a_digit_is_part_of_the_word() {
        for word in ["<LOD", ">LOQ", "≤LOD", "≥MDL"] {
            let (read, bare) = (format!("Lead {word}"), format!("Lead {}", &word[word.len() - 3..]));
            assert_eq!(new_by_place(&read, &[&bare]), word);
            assert_eq!(new_by_line(&read, &[&bare]), read);
            assert_eq!(new_by_place(&read, &[&read]), "");
            assert_eq!(new_by_line(&read, &[&read]), "");
        }
        assert_eq!(new_by_place("Lead < LOD", &["Lead x LOD"]), "Lead < LOD");
        assert_eq!(new_by_place("-Lead ~zinc", &["Lead zinc"]), "");
    }

    #[test]
    fn a_dash_or_an_almost_sign_in_a_word_does_not_make_it_another_word() {
        let spellings = ["waterlevel", "water-level", "water~level", "water≈level"];
        for (read, layer) in spellings.iter().flat_map(|read| spellings.map(|layer| (read, layer))) {
            let (read, layer) = (format!("Deep {read}"), format!("Deep {layer}"));
            assert_eq!(new_by_place(&read, &[&layer]), "", "{read:?} over {layer:?}");
            assert_eq!(new_by_line(&read, &[&layer]), "", "{read:?} over {layer:?}");
        }
    }

    #[test]
    fn an_almost_sign_of_a_value_is_not_lost() {
        for sign in ["~", "≈"] {
            let (apart, joined) = (format!("Granite {sign} 21.0"), format!("Granite {sign}21.0"));
            assert_eq!(new_by_place(&apart, &["Granite x 21.0"]), apart);
            assert_eq!(new_by_line(&apart, &["Granite 21.0"]), apart);
            assert_eq!(new_by_place(&joined, &["Granite 21.0"]), format!("{sign}21.0"));
            assert_eq!(new_by_line(&joined, &["Granite 21.0"]), joined);
            for read in [&apart, &joined] {
                assert_eq!(new_by_place(read, &[read]), "");
                assert_eq!(new_by_line(read, &[read]), "");
            }
        }
    }

    #[test]
    fn a_currency_sign_at_a_country_code_is_not_lost() {
        let read = "Pay US$ 5,000";
        assert_eq!(new_by_place(read, &["Pay US 5,000"]), "US$");
        assert_eq!(new_by_line(read, &["Pay US 5,000"]), read);
        assert_eq!(new_by_place(read, &[read]), "");
        assert_eq!(new_by_line(read, &[read]), "");
    }

    #[test]
    fn a_word_that_the_output_prints_in_a_formula_is_not_repeated() {
        let (read, layer) = ("A(I) = A(I) + B(I);", ["A(I) = A(I) + B(I) ;"]);
        for output in ["$A(I) = A(I) + B(I)$ ;", "$A(I)$ = $A(I) + B(I)$ ;"] {
            assert_eq!(new_beside(output, read, &layer), "", "{output:?}");
            assert_eq!(new_beside_block(output, read, &layer), "", "{output:?}");
        }
        let (output, layer) = ("Rate $I$ costs $5", ["Rate I costs $5"]);
        assert_eq!(new_beside(output, layer[0], &layer), "");
        assert_eq!(new_beside(output, "Rate I costs $7", &layer), "$7");
    }

    /// The names are those of the formulas that the PDF reader writes.
    #[test]
    fn a_sign_that_the_output_spells_in_a_formula_does_not_bring_its_line_back() {
        for (sign, name) in [('≤', "leq"), ('≥', "geq"), ('±', "pm"), ('≈', "approx")] {
            let (output, read) = (format!("$a \\{name} b$"), format!("a {sign} b"));
            assert_eq!(new_beside(&output, &read, &[&read]), "", "{read:?}");
            assert_eq!(new_beside_block(&output, &read, &[&read]), "", "{read:?}");
        }
        assert_eq!(new_beside("$a \\sim$ 5 g", "a ~ 5 g", &["a ~ 5 g"]), "");
    }

    #[test]
    fn a_sign_that_the_output_lacks_keeps_its_line_beside_a_formula() {
        assert_eq!(new_beside("a b", "a ≤ b", &["a ≤ b"]), "a ≤ b");
        assert_eq!(new_beside_block("a b", "a ≤ b", &["a ≤ b"]), "a ≤ b");
        // One name stands for one sign.
        let read = "a ≤ b ≤ c";
        assert_eq!(new_beside("$a \\leq b$ c", read, &[read]), read);
        assert_eq!(new_beside_block("$a \\leq b$ c", read, &[read]), read);
    }

    /// The formula holds one of the two copies of `I`, and the output leaves the other row out.
    #[test]
    fn a_word_in_a_formula_does_not_stand_for_its_copy_in_another_row() {
        let read = "I = J\nI agree";
        assert_eq!(new_beside_block("$I = J$", read, &["I = J", "I agree"]), "I agree");
    }

    /// The output leaves out one of two words that differ only in the `$`.
    #[test]
    fn a_word_that_the_output_lacks_prints_beside_the_same_word_with_a_dollar_sign() {
        let read = "Pay US$ or US";
        for (output, missing) in [("Pay US or", "US$"), ("Pay US$ or", "US")] {
            assert_eq!(new_beside_block(output, read, &[read]), missing, "{output:?}");
            assert_eq!(new_beside(output, read, &[read]), read, "{output:?}");
        }
    }

    #[test]
    fn a_dollar_sign_of_an_amount_is_not_the_mark_of_a_formula() {
        for (read, layer, new) in [
            ("Fee $5", "Fee 5", "$5"),
            ("Fee 5", "Fee $5", "5"),
            ("Fee $1,200", "Fee 1,200", "$1,200"),
            ("Fee $5 and $7", "Fee $5 and 7", "$7"),
            ("Fee $5 and $7", "Fee $5 and $7", ""),
            ("Fee 5 $", "Fee 5 x", "Fee 5 $"),
            ("Fee $TBD", "Fee TBD", "$TBD"),
            ("Fee $TBD", "Fee $TBD", ""),
        ] {
            assert_eq!(new_by_place(read, &[layer]), new, "{read:?} over {layer:?}");
        }
        assert_eq!(new_beside("Fee 5", "Fee $5", &["Fee $5"]), "$5");
    }

    /// The layer has the sign in the same row, but beside another value.
    #[test]
    fn a_sign_that_the_layer_has_at_another_place_is_not_printed() {
        let read = "Granite < 21.0 14.2";
        for layer in [
            "Granite x 21.0 14.2 <",
            "< Granite 21.0 14.2",
            "Granite x 21.0 x < 14.2",
        ] {
            assert_eq!(new_by_place(read, &[layer]), read, "{layer:?}");
        }
        for layer in ["Granite 21.0 14.2 <", "< Granite 21.0 14.2", "Granite 21.0 < 14.2"] {
            assert_eq!(new_by_line(read, &[layer]), read, "{layer:?}");
        }
    }

    #[test]
    fn a_new_value_keeps_the_sign_that_the_layer_prints() {
        let read = "Granite < 21.0";
        assert_eq!(new_by_place(read, &["Granite < 27.0"]), read);
        assert_eq!(new_by_place("Granite • 21.0", &["Granite x 27.0"]), "• 21.0");
    }

    #[test]
    fn a_sign_of_which_the_output_is_not_known_keeps_its_line_whole() {
        let read = "Granite < 21.0\nWillow < 22.1";
        let (layer, _) = layer(&["Granite < 21.0", "Willow < 22.1"]);
        let printed = without_boxes(&layer.on_page, "Granite 21.0 Willow < 22.1");
        assert_eq!(new_text(read, &boxes(read), &layer, &printed), read);
        assert_eq!(new_text(read, &[], &layer, &printed), read);
    }

    #[test]
    fn a_dash_that_is_no_minus_does_not_keep_a_line() {
        for (read, layer) in [
            ("- Gate open", "x Gate open"),
            ("Gate - open", "Gate x open"),
            ("Gate open -", "Gate open"),
        ] {
            assert_eq!(new_by_place(read, &[layer]), "", "{read:?}");
            assert_eq!(new_by_line(read, &["Gate open"]), "", "{read:?}");
        }
    }

    /// The output prints one of the two dashes, and which of them does not matter.
    #[test]
    fn a_list_dash_of_unknown_output_does_not_keep_a_line() {
        let read = "- Gate open\n- Late shift";
        let (layer, _) = layer(&["- Gate open", "- Late shift"]);
        let printed = without_boxes(&layer.on_page, "- Gate open Late shift");
        assert_eq!(new_text(read, &boxes(read), &layer, &printed), "");
    }

    #[test]
    fn a_table_row_of_a_sign_alone_stays_when_its_table_leaves() {
        let table = "| Item | Crates |\n|  | < |\n| Pears | 40 |";
        let layer = ["x Item x Crates", "x", "x Pears x 40"];
        assert_eq!(new_by_place(table, &layer), "|  | < |");
    }

    #[test]
    fn a_line_of_a_sign_alone_leaves_when_the_layer_holds_the_sign_at_its_place() {
        assert_eq!(new_by_place("<\nGate open late", &["<", "Gate open"]), "late");
        assert_eq!(
            new_by_place("|  | < |\nGate open late", &["x y <", "Gate open"]),
            "late"
        );
        assert_eq!(
            new_by_place("|  | < |\nGate open late", &["x <", "Gate open"]),
            "|  | < |\nlate"
        );
        assert_eq!(new_by_place("<\nGate open late", &["x", "Gate open"]), "<\nlate");
    }

    /// Without boxes, the place of a sign alone is not known, so the sign of the layer can be another.
    #[test]
    fn a_line_without_words_takes_no_line_of_the_layer() {
        for mark in ["<", "•"] {
            assert_eq!(new_by_line(&format!("{mark}\nGate open"), &["<", "Gate open"]), mark);
        }
    }

    const PANEL_READ: &str = "Records are ready\nMonday service desk";
    const RECOVERED_LINE: &str = "Relay service starts Monday";
    const PANEL_WITH_RECOVERED_LINE: &str = "Records are ready\nRelay service starts Monday\nMonday service desk";

    /// The layer holds the read of the panel, and with it two words of the recovered line.
    #[test]
    fn a_recovered_line_shows_whole_and_once_beside_the_layer() {
        use crate::types::internal::{ElementKind, InternalElement};

        let (layer, _) = layer(&PANEL_READ.lines().collect::<Vec<_>>());
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, PANEL_READ, 0).with_page(1));
        let read = ExtractedDocument {
            content: PANEL_READ.to_string(),
            ocr_elements: boxes(PANEL_READ),
            ..Default::default()
        };
        let mut image = ExtractedImage {
            page_number: Some(1),
            width: Some(1000),
            height: Some(1000),
            bounding_box: Some(BoundingBox {
                x0: 0.0,
                y0: 0.0,
                x1: 100.0,
                y1: 100.0,
            }),
            ..Default::default()
        };
        let mut word_boxes = WordBoxes::wanted_of(std::iter::once(0));
        word_boxes.keep(&image, &read);
        image.ocr_result = Some(Box::new(read));
        doc.images.push(image);

        let mut shown = PANEL_WITH_RECOVERED_LINE.to_string();
        let whole = show_only_new_text(&mut doc, &HashMap::from([(0, layer)]), &word_boxes, Some(&mut shown));
        assert_eq!(shown, RECOVERED_LINE);

        whole.put_back(Some(&mut doc.images));
        let read = doc.images[0].ocr_result.as_ref().expect("a read");
        assert_eq!(read.content, PANEL_READ);
    }

    /// The engine turned the raster upright. The box of its first word then lies at the start of a
    /// row, and in the stored raster at one end of a column.
    #[test]
    fn a_box_of_a_turned_read_goes_back_to_the_stored_raster() {
        let near = |one: Extent, other: Extent| one.iter().zip(other).all(|(a, b)| (a - b).abs() < 1e-9);
        let first_word = [0.0, 0.0, 0.2, 0.1];
        assert!(near(turned_back(first_word, None), first_word));
        assert!(near(turned_back(first_word, Some(90)), [0.9, 0.0, 1.0, 0.2]));
        assert!(near(turned_back(first_word, Some(180)), [0.8, 0.9, 1.0, 1.0]));
        assert!(near(turned_back(first_word, Some(270)), [0.0, 0.8, 0.1, 1.0]));
    }

    #[test]
    fn the_cells_of_a_table_print_their_words() {
        let (layer, _) = layer(&["Gate open", "Late shift"]);
        let mut doc = InternalDocument::new("pdf");
        doc.tables.push(crate::types::Table {
            cells: vec![vec!["Gate".into(), "open".into()]],
            page_number: 1,
            ..Default::default()
        });
        doc.images.push(ExtractedImage {
            page_number: Some(1),
            ..Default::default()
        });
        let printed = printed_words(&doc, &HashMap::from([(0, layer)]));
        assert_eq!(printed[&1], [Printed::Yes, Printed::Yes, Printed::No, Printed::No]);
    }

    /// A word on the edge of the picture lies under it when half of its box does.
    #[test]
    fn a_word_on_the_edge_lies_under_the_picture_by_half() {
        assert!(lies_in_raster(&[-0.04, 0.4, 0.06, 0.5]));
        assert!(!lies_in_raster(&[-0.06, 0.4, 0.04, 0.5]));
        assert!(lies_in_raster(&[0.4, 0.94, 0.5, 1.04]));
        assert!(!lies_in_raster(&[0.4, 0.96, 0.5, 1.06]));
    }

    /// The engine read an enlarged copy of the picture, so its boxes are in the pixels of that copy.
    #[test]
    fn the_boxes_of_an_enlarged_read_are_in_its_own_pixels() {
        let (layer, printed) = layer(&["Gate open early", "Late shift starts"]);
        let text = "Gate open early\nLate shift starts now";
        let mut elements = boxes(text);
        for element in &mut elements {
            if let OcrBoundingGeometry::Rectangle {
                left,
                top,
                width,
                height,
            } = &mut element.geometry
            {
                for side in [left, top, width, height] {
                    *side *= 4;
                }
            }
        }
        let mut read = ExtractedDocument::default();
        let facts = &mut read.metadata.additional;
        facts.insert(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(), 4000.into());
        facts.insert(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(), 4000.into());
        assert_eq!(new_text_of(&read, text, &elements, &layer, &printed), "now");
    }

    /// Some engines report one box for a line and none for its words.
    #[test]
    fn a_read_with_boxes_of_lines_loses_the_words_that_the_layer_holds() {
        let (layer, printed) = layer(&["Gate open"]);
        let text = "Gate open late";
        let geometry = OcrBoundingGeometry::Rectangle {
            left: 20,
            top: 20,
            width: 260,
            height: 60,
        };
        let line =
            OcrElement::new(text, geometry, OcrConfidence::from_tesseract(95.0)).with_level(OcrElementLevel::Line);
        assert_eq!(new_text(text, &[line], &layer, &printed), "late");
    }

    /// What `text` adds to a layer that holds `lines`, when the engine gives one box for each line.
    fn new_by_line_box(text: &str, lines: &[&str]) -> String {
        let (layer, printed) = layer(lines);
        let elements: Vec<OcrElement> = text
            .lines()
            .enumerate()
            .map(|(line, text)| {
                let geometry = OcrBoundingGeometry::Rectangle {
                    left: 20,
                    top: line as u32 * 100 + 20,
                    width: 860,
                    height: 60,
                };
                OcrElement::new(text, geometry, OcrConfidence::from_tesseract(95.0)).with_level(OcrElementLevel::Line)
            })
            .collect();
        new_text(text, &elements, &layer, &printed)
    }

    #[test]
    fn a_line_box_does_not_print_the_words_of_the_layer_again() {
        let lines = [
            "The bridge on Harbor Street closes on Monday",
            "Drivers use Maple Avenue",
            "Total < 21 kg",
        ];
        assert_eq!(new_by_line_box(&lines.join("\n"), &lines), "");
        assert_eq!(new_by_line_box("Total 21 kg late", &["Total 21 kg"]), "late");
        // A line with a sign alone leaves whole or stays whole.
        assert_eq!(
            new_by_line_box("Total < 21 kg late", &["Total < 21 kg"]),
            "Total < 21 kg late"
        );
        assert_eq!(new_by_line_box("Fresh\n< 21 kg", &["Gate open", "< 21 kg"]), "Fresh");
    }

    #[test]
    fn a_line_box_keeps_a_word_that_the_layer_holds_in_another_row_or_only_once() {
        assert_eq!(new_by_line_box("Fresh\nGate", &["Gate open"]), "Fresh\nGate");
        assert_eq!(new_by_line_box("Gate Gate", &["Gate open"]), "Gate");
        assert_eq!(new_by_line_box("5 7 5", &["5 7"]), "5");
        assert_eq!(new_by_line_box("5 7 5", &["5 7 5"]), "");
    }

    /// All words of the line have one box, so a sign of another value of the row lies in it too.
    #[test]
    fn a_sign_elsewhere_in_a_line_box_is_not_the_sign_of_the_line() {
        for (read, layer) in [
            ("Total < 21", "< 40 Total 21"),
            ("Total < 21", "Total < 40 21"),
            ("Rate 21 % paid", "Rate 21 40 % paid"),
        ] {
            assert_eq!(new_by_line_box(read, &[layer]), read, "the layer holds {layer:?}");
        }
    }

    /// The page prints the sign but not the amount behind it, so the sign is not beside the next amount.
    #[test]
    fn a_sign_before_an_amount_that_the_page_lacks_is_not_the_sign_of_the_next_one() {
        let (layer, _) = layer(&["Total < 40 21"]);
        let printed = without_boxes(&layer.on_page, "Total < 21");
        let geometry = OcrBoundingGeometry::Rectangle {
            left: 20,
            top: 20,
            width: 860,
            height: 60,
        };
        let read = "Total < 21";
        let line =
            OcrElement::new(read, geometry, OcrConfidence::from_tesseract(95.0)).with_level(OcrElementLevel::Line);
        assert_eq!(new_text(read, &[line], &layer, &printed), read);
    }

    /// The engine turned the raster by half a turn, so its boxes start at the opposite corner.
    #[test]
    fn a_turned_read_loses_the_words_that_the_layer_holds() {
        let (layer, printed) = layer(&["Gate open"]);
        let text = "Gate open late";
        let mut elements = boxes(text);
        for element in &mut elements {
            if let OcrBoundingGeometry::Rectangle {
                left,
                top,
                width,
                height,
            } = &mut element.geometry
            {
                *left = 1000 - *left - *width;
                *top = 1000 - *top - *height;
            }
        }
        let mut read = ExtractedDocument::default();
        let facts = &mut read.metadata.additional;
        facts.insert(OCR_AUTO_ROTATED_METADATA_KEY.into(), true.into());
        facts.insert(OCR_ORIENTATION_DEGREES_METADATA_KEY.into(), 180.into());
        assert_eq!(new_text_of(&read, text, &elements, &layer, &printed), "late");
    }

    /// A picture painted with a quarter turn holds the top of the page at one side of its raster.
    #[test]
    fn a_word_on_the_page_has_its_place_in_a_turned_raster() {
        let upright = RasterFrame::new((0.0, 100.0), (200.0, 100.0), (0.0, 0.0)).expect("a frame");
        let turned = RasterFrame::new((200.0, 100.0), (200.0, 0.0), (0.0, 100.0)).expect("a frame");
        let word = Rect::new(20.0, 80.0, 40.0, 10.0);
        let near = |one: Extent, other: Extent| one.iter().zip(other).all(|(a, b)| (a - b).abs() < 1e-6);
        assert!(near(upright.place_of(&word), [0.1, 0.1, 0.3, 0.2]));
        assert!(near(turned.place_of(&word), [0.1, 0.7, 0.2, 0.9]));
        assert!(RasterFrame::new((0.0, 0.0), (1.0, 1.0), (2.0, 2.0)).is_none());
        for (runs_up, axes) in [(false, [0, 1]), (true, [1, 0])] {
            assert_eq!([&upright, &turned].map(|frame| frame.axis_of_row(runs_up)), axes);
        }
    }
}
