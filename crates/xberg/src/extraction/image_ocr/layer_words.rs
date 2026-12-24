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
use super::read_union::{Extent, applied_turn, extent, raster_size, word_key};
use crate::extraction::value_signs::{sign_of, value_signs};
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
    on_page: Arc<Vec<PageWord>>,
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
        let (sources, on_page_words): (Vec<&PlacedWord>, Vec<PageWord>) = words
            .iter()
            .flat_map(|word| {
                let keys = word.text.split_whitespace().filter_map(key_of);
                keys.map(move |key| (word, PageWord { key, place: word.place }))
            })
            .unzip();
        let on_page_words = Arc::new(on_page_words);
        for image in on_page {
            let Some(place) = &image.bounding_box else { continue };
            let matrix = handles
                .iter()
                .find(|handle| box_of(&handle.bbox) == *place)
                .map_or_else(|| upright_matrix(place), |handle| handle.matrix().map(f64::from));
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
/// for some. ~keep
fn printed_in_blocks(words: &[PageWord], blocks: Vec<Block>) -> Vec<Printed> {
    let middle = |word: &PageWord| {
        let Rect { x, y, width, height } = word.place;
        (f64::from(x + width / 2.0), f64::from(y + height / 2.0))
    };
    let mut by_height: Vec<(f64, usize)> = words.iter().map(|word| middle(word).1).zip(0..).collect();
    by_height.sort_by(|left, right| left.0.total_cmp(&right.0));

    let mut printed = vec![Printed::No; words.len()];
    let mut others = WordCounts::new();
    for (place, mut unplaced) in blocks {
        if let Some(place) = place {
            let start = by_height.partition_point(|(y, _)| *y < place.y0);
            let in_height = by_height[start..].iter().take_while(|(y, _)| *y <= place.y1);
            for &(_, index) in in_height {
                let word = &words[index];
                if printed[index] == Printed::No
                    && (place.x0..=place.x1).contains(&middle(word).0)
                    && let Some(copies) = unplaced.get_mut(&word.key).filter(|copies| **copies > 0)
                {
                    *copies -= 1;
                    printed[index] = Printed::Yes;
                }
            }
        }
        for (word, copies) in unplaced {
            *others.entry(word).or_insert(0) += copies;
        }
    }

    let mut without_place: HashMap<&str, usize> = HashMap::new();
    for (word, _) in words
        .iter()
        .zip(&printed)
        .filter(|(_, printed)| **printed == Printed::No)
    {
        *without_place.entry(&word.key).or_insert(0) += 1;
    }
    for (word, printed) in words.iter().zip(&mut printed) {
        if *printed == Printed::No {
            *printed = match others.get(&word.key).copied().unwrap_or(0) {
                0 => Printed::No,
                copies if copies >= without_place[word.key.as_str()] => Printed::Yes,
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
        Held::by_place(elements, image, read, layer, printed)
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
        if added == all || (is_table_row(block[0]) && added * 2 > all) {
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
    fn by_place(
        elements: &[OcrElement],
        image: &ExtractedImage,
        read: &ExtractedDocument,
        layer: &LayerWords,
        printed: &[Printed],
    ) -> Self {
        let mut on_paper: HashMap<&str, Vec<&LayerWord>> = HashMap::new();
        let mut unknown: HashMap<&str, Vec<&LayerWord>> = HashMap::new();
        for word in &layer.under_picture {
            let free = match printed[word.on_page] {
                Printed::No => continue,
                Printed::Yes => &mut on_paper,
                Printed::Unknown => &mut unknown,
            };
            free.entry(&word.key).or_default().push(word);
        }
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
        for element in elements.iter().filter(|element| element.level == level) {
            let place = turned_back(extent(element, scale), turn);
            for key in element.text.split_whitespace().filter_map(key_of) {
                let is_printed = if takes_layer_word(on_paper.get_mut(key.as_str()), &place) {
                    Printed::Yes
                } else if takes_layer_word(unknown.get_mut(key.as_str()), &place) {
                    Printed::Unknown
                } else {
                    Printed::No
                };
                held.entry(key).or_default().push_back(is_printed);
            }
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

/// Whether one of `copies`, the copies of a word in the layer, is the word read at `read`. That copy
/// is then used up.
///
/// The engine can give a sign a box that reaches over the next row, so boxes that only touch are no
/// evidence. The copy must hold the middle of the read across its row. A box that spans two rows has
/// its middle in neither of them, so its word stays. Along the row, the middle of either box may lie
/// in the other, because an engine can report one box for a whole line. The layer gives the direction
/// of the row: an engine can read a raster whose rows run down and report no turn. ~keep
fn takes_layer_word(copies: Option<&mut Vec<&LayerWord>>, read: &Extent) -> bool {
    let Some(copies) = copies else { return false };
    let holds = |one: &Extent, other: &Extent, axis: usize| {
        (one[axis]..=one[axis + 2]).contains(&((other[axis] + other[axis + 2]) / 2.0))
    };
    let is_same = |copy: &&LayerWord| {
        let (layer, along) = (&copy.place, copy.along);
        holds(layer, read, 1 - along) && (holds(layer, read, along) || holds(read, layer, along))
    };
    let found = copies.iter().position(is_same);
    found.map(|index| copies.swap_remove(index)).is_some()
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
/// `-100` nor `(100)` is `100`. A word without a digit keeps its signs too, except a dash or a
/// tilde: `<LOD` is not `LOD`. A token of marks alone is its signs, and nothing without one. ~keep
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
    signs.retain(|sign| !matches!(sign, '-' | '~'));
    Some(signs + &key)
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
                let key = key_of(token).expect("a word");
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
        (LayerWords { under_picture, on_page }, printed)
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
    fn a_currency_sign_at_a_country_code_is_not_lost() {
        let read = "Pay US$ 5,000";
        assert_eq!(new_by_place(read, &["Pay US 5,000"]), "US$");
        assert_eq!(new_by_line(read, &["Pay US 5,000"]), read);
        assert_eq!(new_by_place(read, &[read]), "");
        assert_eq!(new_by_line(read, &[read]), "");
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
