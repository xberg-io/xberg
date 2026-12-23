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
use crate::rendering::common::is_body_element;
use crate::types::internal::InternalDocument;
use crate::types::{BoundingBox, ExtractedDocument, ExtractedImage, OcrElement, OcrElementLevel};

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
    on_page: Arc<WordCounts>,
}

/// A word of the text layer under a picture.
#[derive(Debug, Clone)]
struct LayerWord {
    key: String,
    /// The box of the word in the raster of the picture, whose sides are 1 long.
    place: Extent,
    /// The line of the page that holds the word.
    line: usize,
}

/// The words of the text layer under each picture, by `image_index`. A picture with none has no
/// entry. A page whose words cannot be read has no entries, so its pictures keep their whole text.
pub(crate) fn words_under_pictures(doc: &PdfDocument, images: &[ExtractedImage]) -> HashMap<u32, LayerWords> {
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
        let handles = doc.page_image_handles(page_index).unwrap_or_default();
        let all = Arc::new(word_counts(words.iter().map(|word| word.text.as_str())));
        for image in on_page {
            let Some(place) = &image.bounding_box else { continue };
            let matrix = handles
                .iter()
                .find(|handle| box_of(&handle.bbox) == *place)
                .map_or_else(|| upright_matrix(place), |handle| handle.matrix().map(f64::from));
            let Some((in_user_space, as_displayed)) = raster_frames(doc, page_index, matrix) else {
                continue;
            };
            let under_picture: Vec<LayerWord> = words
                .iter()
                .flat_map(|word| {
                    let frame = if word.displayed { &as_displayed } else { &in_user_space };
                    let place = frame.place_of(&word.place);
                    let keys = word.text.split_whitespace().filter_map(key_of);
                    keys.filter(move |_| lies_in_raster(&place)).map(move |key| LayerWord {
                        key,
                        place,
                        line: word.line,
                    })
                })
                .collect();
            if !under_picture.is_empty() {
                let on_page = Arc::clone(&all);
                under.insert(image.image_index, LayerWords { under_picture, on_page });
            }
        }
    }
    under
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

    fn area(&self) -> f64 {
        self.across.0 * self.down.1 - self.across.1 * self.down.0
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

/// The raster of a picture painted with `matrix`, in user space and in the frame that the page
/// displays.
fn raster_frames(doc: &PdfDocument, page_index: usize, matrix: [f64; 6]) -> Option<(RasterFrame, RasterFrame)> {
    let [a, b, c, d, e, f] = matrix;
    // The first row of the raster is the top of the unit square. ~keep
    let corners = [(c + e, d + f), (a + c + e, b + d + f), (e, f)];
    let displayed = |(x, y): (f64, f64)| {
        let point = Rect::new(x as f32, y as f32, 0.0, 0.0);
        let shown = doc.rect_as_displayed(page_index, point).ok()?;
        Some((f64::from(shown.x), f64::from(shown.y)))
    };
    let [first, end_of_row, end_of_column] = corners;
    Some((
        RasterFrame::new(first, end_of_row, end_of_column)?,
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
        let (place, displayed) = if has_own_box(&word) {
            (word.bbox, false)
        } else {
            let Some(span) = spans.get(&word.sequence) else {
                continue;
            };
            (word_box_in_span(&word, span), span.page_rotation_applied != 0)
        };
        let line = placed.last().map_or(0, |previous| {
            let same_line = previous.displayed == displayed && share_a_line(&previous.place, &place);
            previous.line + usize::from(!same_line)
        });
        placed.push(PlacedWord {
            text: word.text,
            place,
            displayed,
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

fn word_box_in_span(word: &Word, span: &TextSpan) -> Rect {
    let filled = span.page_bbox();
    let direction = span.rotation_degrees.round() as i32 - span.page_rotation_applied;
    if direction.rem_euclid(360) != 0 {
        return filled;
    }
    let along = word.bbox.x - span.bbox.x;
    Rect::new(filled.x + along, filled.y, word.bbox.width, filled.height)
}

/// The words that `doc` prints on a page: its elements and tables, without the text of pictures and
/// without the headers and footers that the output leaves out. An element without a page counts for
/// every page.
fn printed_words(doc: &InternalDocument, page_number: u32) -> WordCounts {
    let texts = doc
        .elements
        .iter()
        .filter(|element| is_body_element(element) && element.page.is_none_or(|page| page == page_number))
        .map(|element| element.text.as_str());
    let cells = doc
        .tables
        .iter()
        .filter(|table| table.page_number == page_number)
        .flat_map(|table| table.cells.iter().flatten().map(String::as_str));
    word_counts(texts.chain(cells))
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
    let mut printed_by_page: HashMap<u32, WordCounts> = HashMap::new();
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
            let printed = printed_by_page.entry(page).or_insert_with(|| printed_words(doc, page));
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
/// A word leaves when the layer holds the same word at its place. A read without boxes loses a line
/// only when the layer holds the same whole line. The copies of a word that the layer holds and the
/// page does not print (`printed`) are taken off first: they can lie under any picture, so no
/// picture may count on them. A line that loses no word, and a line that `stays`, stay as they are,
/// and a line that loses all its words leaves. Rows of a Markdown table leave together when the
/// layer holds most of their words, and stay together when it does not. ~keep
fn text_new_to_layer<'a>(
    text: &'a str,
    stays: impl Fn(&str) -> bool,
    image: &ExtractedImage,
    read: &ExtractedDocument,
    elements: &[OcrElement],
    layer: &LayerWords,
    printed: &WordCounts,
) -> Cow<'a, str> {
    let lines: Vec<&str> = text.lines().collect();
    let mut held = if elements.is_empty() {
        Held::by_line(layer)
    } else {
        Held::by_place(elements, image, read, layer)
    };
    let mut left = printed_copies(layer, printed);
    let line_new_to_layer = |line: &&'a str| -> Cow<'a, str> {
        if stays(line) {
            return Cow::Borrowed(*line);
        }
        without_held_words(line, &mut held, &mut left)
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
        if added == all || (is_table_row(block[0]) && added * 2 > all) {
            kept.extend(block.iter().map(|line| Cow::Borrowed(*line)));
            continue;
        }
        changed = true;
        kept.extend(new.iter().filter(|line| count_of_words(line) > 0).cloned());
    }
    if !changed {
        return Cow::Borrowed(text);
    }
    Cow::Owned(without_repeated_blank_lines(&kept))
}

/// How many copies of each word under the picture the page prints for sure.
fn printed_copies(layer: &LayerWords, printed: &WordCounts) -> WordCounts {
    let count = |counts: &WordCounts, word: &str| counts.get(word).copied().unwrap_or(0);
    let mut copies = WordCounts::new();
    for word in &layer.under_picture {
        *copies.entry(word.key.clone()).or_insert(0) += 1;
    }
    for (word, copies) in &mut copies {
        let unprinted = count(&layer.on_page, word).saturating_sub(count(printed, word));
        *copies = copies.saturating_sub(unprinted);
    }
    copies
}

/// Which words of a read the layer holds.
enum Held {
    /// For each occurrence of a word in reading order, whether the layer holds it at its place.
    ByPlace(HashMap<String, VecDeque<bool>>),
    /// The lines of the layer that no line of the read has taken.
    ByLine(Vec<Vec<String>>),
}

impl Held {
    fn by_place(elements: &[OcrElement], image: &ExtractedImage, read: &ExtractedDocument, layer: &LayerWords) -> Self {
        let mut free: HashMap<&str, Vec<Extent>> = HashMap::new();
        for word in &layer.under_picture {
            free.entry(&word.key).or_default().push(word.place);
        }
        let has_words = elements.iter().any(|element| element.level == OcrElementLevel::Word);
        let level = if has_words {
            OcrElementLevel::Word
        } else {
            OcrElementLevel::Line
        };
        let mut held: HashMap<String, VecDeque<bool>> = HashMap::new();
        let Some(raster) = raster_size(&read.metadata).or_else(|| {
            let (width, height) = (f64::from(image.width?), f64::from(image.height?));
            (width > 0.0 && height > 0.0).then_some((width, height))
        }) else {
            return Self::ByPlace(held);
        };
        let scale = (raster.0.recip(), raster.1.recip());
        let turn = applied_turn(&read.metadata);
        for element in elements.iter().filter(|element| element.level == level) {
            let place = turned_back(extent(element, scale), turn);
            for key in element.text.split_whitespace().filter_map(key_of) {
                let is_held = takes_place(free.get_mut(key.as_str()), &place);
                held.entry(key).or_default().push_back(is_held);
            }
        }
        Self::ByPlace(held)
    }

    fn by_line(layer: &LayerWords) -> Self {
        let lines = layer.under_picture.chunk_by(|left, right| left.line == right.line);
        Self::ByLine(
            lines
                .map(|words| words.iter().map(|word| word.key.clone()).collect())
                .collect(),
        )
    }

    /// Whether the layer holds each of `keys`, the words of the next line of the read.
    fn take_line(&mut self, keys: &[Option<String>]) -> Vec<bool> {
        match self {
            Self::ByPlace(occurrences) => keys
                .iter()
                .map(|key| {
                    let of_word = key.as_ref().and_then(|key| occurrences.get_mut(key));
                    of_word.and_then(VecDeque::pop_front).unwrap_or(false)
                })
                .collect(),
            Self::ByLine(lines) => {
                let same = lines.iter().position(|line| line.iter().eq(keys.iter().flatten()));
                let found = same.map(|index| lines.remove(index)).is_some();
                keys.iter().map(|key| found && key.is_some()).collect()
            }
        }
    }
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

/// `line` without the words that the layer holds, each of which spends one of the copies `left` on
/// the page. What is left of a table row is no row any more, so its cell marks leave with the words.
/// ~keep
fn without_held_words<'a>(line: &'a str, held: &mut Held, left: &mut WordCounts) -> Cow<'a, str> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    let keys: Vec<Option<String>> = tokens.iter().map(|token| key_of(token)).collect();
    let is_held = held.take_line(&keys);
    let mut new = Vec::with_capacity(tokens.len());
    for ((token, key), is_held) in tokens.iter().zip(&keys).zip(is_held) {
        let copies = key.as_ref().and_then(|key| left.get_mut(key));
        match copies.filter(|copies| is_held && **copies > 0) {
            Some(copies) => *copies -= 1,
            None => new.push(*token),
        }
    }
    if new.len() == tokens.len() {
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

fn count_of_words(line: &str) -> usize {
    line.split_whitespace().filter(|token| key_of(token).is_some()).count()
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
/// `-100` nor `(100)` is `100`. ~keep
fn key_of(token: &str) -> Option<String> {
    let key = word_key(token);
    if key.is_empty() {
        return None;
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
    Some(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{OcrBoundingGeometry, OcrConfidence};

    const LINE_HEIGHT: f64 = 0.1;

    /// The words of `lines` as a layer that lies under the picture, and the page with those words.
    /// Every line has its own height in the raster, and every word its own place in the line.
    fn layer(lines: &[&str]) -> (LayerWords, WordCounts) {
        let mut under_picture = Vec::new();
        for (line, text) in lines.iter().enumerate() {
            for (column, token) in text.split_whitespace().enumerate() {
                let (left, top) = (column as f64 * 0.1, line as f64 * LINE_HEIGHT);
                under_picture.push(LayerWord {
                    key: key_of(token).expect("a word"),
                    place: [left + 0.01, top + 0.01, left + 0.09, top + 0.09],
                    line,
                });
            }
        }
        let on_page = word_counts(lines.iter().copied());
        let layer = LayerWords {
            under_picture,
            on_page: Arc::new(on_page.clone()),
        };
        (layer, on_page)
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

    fn new_text(text: &str, elements: &[OcrElement], layer: &LayerWords, printed: &WordCounts) -> String {
        let image = ExtractedImage {
            width: Some(1000),
            height: Some(1000),
            ..Default::default()
        };
        let read = ExtractedDocument::default();
        text_new_to_layer(text, |_| false, &image, &read, elements, layer, printed).into_owned()
    }

    /// What `text`, read with word boxes, adds to a layer that holds `lines`.
    fn new_by_place(text: &str, lines: &[&str]) -> String {
        let (layer, printed) = layer(lines);
        new_text(text, &boxes(text), &layer, &printed)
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
        let printed = word_counts(["open"].into_iter());
        assert_eq!(new_text("Gate open", &boxes("Gate open"), &layer, &printed), "Gate");
    }

    #[test]
    fn a_word_printed_elsewhere_does_not_stand_for_an_unprinted_copy() {
        let (mut layer, _) = layer(&["Gate open"]);
        layer.on_page = Arc::new(word_counts(["Gate open Gate"].into_iter()));
        let printed = word_counts(["open Gate"].into_iter());
        assert_eq!(new_text("Gate open", &boxes("Gate open"), &layer, &printed), "Gate");
    }

    #[test]
    fn a_header_that_the_output_leaves_out_is_not_printed() {
        use crate::types::ContentLayer;
        use crate::types::internal::{ElementKind, InternalElement};

        let mut doc = InternalDocument::new("pdf");
        for (text, layer) in [
            ("Harbor notes", ContentLayer::Header),
            ("Gate open", ContentLayer::Body),
        ] {
            let element = InternalElement::text(ElementKind::Paragraph, text, 0).with_page(1);
            doc.push_element(element.with_layer(layer));
        }
        assert_eq!(printed_words(&doc, 1), word_counts(["Gate open"].into_iter()));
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
            ocr_elements: Some(boxes(PANEL_READ)),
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
    }
}
