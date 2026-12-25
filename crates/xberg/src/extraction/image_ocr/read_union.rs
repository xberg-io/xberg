//! The union of two reads of one picture.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::ocr_metadata_keys::{
    OCR_AUTO_ROTATED_METADATA_KEY, OCR_BACKEND_ROTATION_UNDONE_METADATA_KEY, OCR_ORIENTATION_DEGREES_METADATA_KEY,
    OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY,
};
use crate::types::{ExtractedDocument, Metadata, OcrBoundingGeometry, OcrElement, OcrElementLevel};

/// The lowest recognition confidence, from 0 to 1, at which the engine is sure of a word.
///
/// The second read runs at the low resolution of the smallest text, where the engine also reads
/// diagram strokes and icons as letters. No value separates all of them from the labels: on the
/// measured pages most strokes score under 0.5 and most small labels and tick numbers score 0.77 or
/// more, but a few blurred labels score 0.46 or less. A word under this value joins the text only
/// when the engine is sure of the same word elsewhere and the first read does not hold it at its place.
const MIN_ADDED_WORD_CONFIDENCE: f64 = 0.5;

/// The part of the smaller box that two words at one place share at least. Words of neighbouring lines
/// touch at most, and a repeat lies almost whole on the word it repeats.
const MIN_SHARED_PART: f64 = 0.5;

/// A word that joins the first read, with the element that reports it when the read has one.
type AddedWord<'a> = (&'a str, Option<&'a OcrElement>);

/// The joined text, and the words added to it: one run for each line of the second read that adds any.
struct Union<'a> {
    content: String,
    added: Vec<Vec<AddedWord<'a>>>,
}

/// Add the words of `second` that `first` lacks to the text and to the elements of `first`.
///
/// The boxes of the added elements are in the raster of `first`. When the two reads do not share a
/// frame that a scale relates, the words join the text alone: an element in the wrong place is
/// worse than none.
pub(super) fn join_second_read(first: &mut ExtractedDocument, second: &ExtractedDocument) {
    join_read(first, second, Repeat::SameWord);
}

/// [`join_second_read`] for a read of the same raster on another background. Its boxes agree with
/// those of `first`, so letters that `first` prints at a place stay out however they are cut into words.
/// Another word joins at that place only when the engine is surer of it, and a second number never does.
pub(super) fn join_background_read(first: &mut ExtractedDocument, second: &ExtractedDocument) {
    join_read(first, second, Repeat::SameLetters);
}

/// What the second read must hold at a place of the first read to be a repeat.
#[derive(Clone, Copy, PartialEq)]
enum Repeat {
    SameWord,
    SameLetters,
}

fn join_read(first: &mut ExtractedDocument, second: &ExtractedDocument, repeat: Repeat) {
    let elements = second.ocr_elements.as_deref().unwrap_or_default();
    let scale = scale_between(&second.metadata, &first.metadata);
    let held = scale.map_or_else(HashMap::new, |(scale_x, scale_y)| {
        let words = first.ocr_elements.as_deref().unwrap_or_default();
        word_places(words, (scale_x.recip(), scale_y.recip()), &word_counts(&first.content))
    });
    let union = union_of_reads(
        &first.content,
        &second.content,
        Occurrences::new(elements, held, repeat),
    );
    if let Some(scale) = scale {
        let added = added_elements(&union.added, scale);
        if !added.is_empty() {
            first.ocr_elements.get_or_insert_default().extend(added);
        }
    }
    first.content = union.content;
}

/// A word counts by its lowercase alphanumerics, so punctuation and case do not make a word new.
pub(super) fn word_key(token: &str) -> String {
    token
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn line_keys(line: &str) -> HashSet<String> {
    line.split_whitespace()
        .map(word_key)
        .filter(|key| !key.is_empty())
        .collect()
}

/// How many times each word occurs in `text`.
fn word_counts(text: &str) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for key in text.split_whitespace().map(word_key).filter(|key| !key.is_empty()) {
        *counts.entry(key).or_insert(0) += 1;
    }
    counts
}

/// What the second read says about one occurrence of a word.
enum Occurrence<'a> {
    /// The first read holds this word at this place.
    Held,
    /// The engine is not sure of it. Either it is sure of no other occurrence of the word, or the
    /// first read holds the word at this place, or words there that leave no room for it.
    Doubtful,
    /// The engine is sure of it or of the same word elsewhere, or reports no confidence per word. The
    /// element reports it, if any.
    Credible(Option<&'a OcrElement>),
}

/// Every occurrence of every word of a read, in reading order.
struct Occurrences<'a> {
    by_key: HashMap<String, VecDeque<Occurrence<'a>>>,
    /// Whether the read reports words. A read that reports only lines has no confidence per word,
    /// so all its words stay in play.
    per_word: bool,
}

impl<'a> Occurrences<'a> {
    /// The occurrences in `elements`. `held` gives the words of the first read with their places, in the
    /// raster of `elements`.
    fn new(elements: &'a [OcrElement], mut held: HashMap<String, Vec<HeldWord>>, repeat: Repeat) -> Self {
        let per_word = elements.iter().any(|element| element.level == OcrElementLevel::Word);
        let level = if per_word {
            OcrElementLevel::Word
        } else {
            OcrElementLevel::Line
        };
        let words = || elements.iter().filter(|element| element.level == level);
        let sure_keys: HashSet<String> = words()
            .filter(|word| is_sure(word))
            .flat_map(|word| word.text.split_whitespace().map(word_key))
            .collect();
        let first_places = held.clone();
        let is_repeat_at = |key: &str, place: &Extent| {
            let mut same_word = first_places.get(key).into_iter().flatten();
            same_word.any(|other| overlaps(&other.place, place))
        };
        let printed = if repeat == Repeat::SameLetters {
            left_to_right(&first_places)
        } else {
            Vec::new()
        };
        let mut by_key: HashMap<String, VecDeque<Occurrence<'a>>> = HashMap::new();
        for element in words() {
            let place = extent(element, (1.0, 1.0));
            for key in element.text.split_whitespace().map(word_key) {
                let occurrence = if !per_word {
                    Occurrence::Credible(Some(element))
                } else if takes_place(held.get_mut(&key), &place) {
                    Occurrence::Held
                } else if is_taken(&words_at(&printed, &place), &key, element) {
                    Occurrence::Doubtful
                } else if is_sure(element) || (sure_keys.contains(&key) && !is_repeat_at(&key, &place)) {
                    Occurrence::Credible(Some(element))
                } else {
                    Occurrence::Doubtful
                };
                by_key.entry(key).or_default().push_back(occurrence);
            }
        }
        Self { by_key, per_word }
    }

    /// How many occurrences of `key` the first read holds at the same place.
    fn held(&self, key: &str) -> usize {
        let occurrences = self.by_key.get(key).into_iter().flatten();
        occurrences
            .filter(|occurrence| matches!(occurrence, Occurrence::Held))
            .count()
    }

    /// Use up the next occurrence of `key`.
    fn next(&mut self, key: &str) -> Occurrence<'a> {
        let next = self.by_key.get_mut(key).and_then(VecDeque::pop_front);
        next.unwrap_or(if self.per_word {
            Occurrence::Doubtful
        } else {
            Occurrence::Credible(None)
        })
    }
}

fn is_sure(word: &OcrElement) -> bool {
    !word.has_recognition_confidence() || word.confidence.recognition >= MIN_ADDED_WORD_CONFIDENCE
}

/// The left, top, right and bottom of a box.
pub(super) type Extent = [f64; 4];

/// The place of a word that the first read holds, and how sure the engine is of the word there.
#[derive(Clone, Copy)]
struct HeldWord {
    place: Extent,
    /// Without a measured confidence this is infinite: no other word is surer.
    confidence: f64,
}

impl std::borrow::Borrow<Extent> for HeldWord {
    fn borrow(&self) -> &Extent {
        &self.place
    }
}

pub(super) fn extent(element: &OcrElement, (scale_x, scale_y): (f64, f64)) -> Extent {
    let (left, top, width, height) = element.geometry.to_aabb();
    let (left, top) = (f64::from(left), f64::from(top));
    [
        left * scale_x,
        top * scale_y,
        (left + f64::from(width)) * scale_x,
        (top + f64::from(height)) * scale_y,
    ]
}

fn overlaps(one: &Extent, other: &Extent) -> bool {
    one[0] < other[2] && other[0] < one[2] && one[1] < other[3] && other[1] < one[3]
}

/// The part of the smaller of two boxes that the other box covers, from 0 to 1.
fn shared_part(one: &Extent, other: &Extent) -> f64 {
    let area = |of: &Extent| (of[2] - of[0]) * (of[3] - of[1]);
    let shared = [
        one[0].max(other[0]),
        one[1].max(other[1]),
        one[2].min(other[2]),
        one[3].min(other[3]),
    ];
    if !overlaps(one, other) {
        return 0.0;
    }
    area(&shared) / area(one).min(area(other))
}

/// Every word of `held`, from left to right.
fn left_to_right(held: &HashMap<String, Vec<HeldWord>>) -> Vec<(&str, HeldWord)> {
    let mut words: Vec<(&str, HeldWord)> = held
        .iter()
        .flat_map(|(key, words)| words.iter().map(move |word| (key.as_str(), *word)))
        .collect();
    words.sort_by(|(left_key, left), (right_key, right)| {
        left.place[0]
            .total_cmp(&right.place[0])
            .then(left.place[1].total_cmp(&right.place[1]))
            .then(left_key.cmp(right_key))
    });
    words
}

/// The words of `printed` at `place`. A word that only touches the place is not there.
fn words_at<'a>(printed: &[(&'a str, HeldWord)], place: &Extent) -> Vec<(&'a str, HeldWord)> {
    let there = printed
        .iter()
        .filter(|(_, held)| shared_part(&held.place, place) >= MIN_SHARED_PART);
    there.copied().collect()
}

/// Whether `there`, the words of the first read at the place of `word`, leave no room for its `key`.
///
/// They hold its letters, or the engine is not surer of `word` than of each of them. A number also stays
/// out at the place of a number: at least one of the two is wrong, and nothing in the text says which.
fn is_taken(there: &[(&str, HeldWord)], key: &str, word: &OcrElement) -> bool {
    let letters: String = there.iter().map(|&(key, _)| key).collect();
    let has_digit = |text: &str| text.contains(char::is_numeric);
    let is_surer = word.has_recognition_confidence()
        && there
            .iter()
            .all(|(_, held)| word.confidence.recognition > held.confidence);
    letters.contains(key) || (has_digit(&letters) && has_digit(key)) || !(there.is_empty() || is_surer)
}

/// Whether one of `places` overlaps `extent`. That place is then used up.
pub(super) fn takes_place<P: std::borrow::Borrow<Extent>>(places: Option<&mut Vec<P>>, extent: &Extent) -> bool {
    let Some(places) = places else { return false };
    let found = places.iter().position(|held| overlaps(held.borrow(), extent));
    found.map(|index| places.swap_remove(index)).is_some()
}

/// The places of the words that `elements` reports, by their key, with the boxes scaled by `scale`.
///
/// A word has at most as many places as `counts`, the words of the text, holds of it: a word that an
/// element reports and the text left out is not held.
fn word_places(
    elements: &[OcrElement],
    scale: (f64, f64),
    counts: &HashMap<String, usize>,
) -> HashMap<String, Vec<HeldWord>> {
    let mut places: HashMap<String, Vec<HeldWord>> = HashMap::new();
    for element in elements.iter().filter(|element| element.level == OcrElementLevel::Word) {
        let held = HeldWord {
            place: extent(element, scale),
            confidence: if element.has_recognition_confidence() {
                element.confidence.recognition
            } else {
                f64::INFINITY
            },
        };
        for key in element.text.split_whitespace().map(word_key) {
            let limit = counts.get(&key).copied().unwrap_or_default();
            let of_word = places.entry(key).or_default();
            if of_word.len() < limit {
                of_word.push(held);
            }
        }
    }
    places
}

/// The words of `line` that `available` no longer holds. A word that `available` holds is used up
/// once, so a word the second read repeats beyond the first read's count is missing.
fn missing_words<'a>(
    line: &'a str,
    available: &mut HashMap<String, usize>,
    occurrences: &mut Occurrences<'a>,
) -> Vec<AddedWord<'a>> {
    let mut missing = Vec::new();
    for token in line.split_whitespace() {
        let key = word_key(token);
        if key.is_empty() {
            continue;
        }
        let Occurrence::Credible(element) = occurrences.next(&key) else {
            continue;
        };
        match available.get_mut(&key) {
            Some(count) if *count > 0 => *count -= 1,
            _ => missing.push((token, element)),
        }
    }
    missing
}

/// The index of the line of the first read that shares most words with `line`, the line nearest
/// to `anchor` among ties, or `None` when no line shares a word.
fn best_line(first_keys: &[HashSet<String>], line: &HashSet<String>, anchor: usize) -> Option<usize> {
    first_keys
        .iter()
        .enumerate()
        .map(|(index, keys)| (index, keys.intersection(line).count()))
        .filter(|&(_, shared)| shared > 0)
        .max_by_key(|&(index, shared)| (shared, std::cmp::Reverse(index.abs_diff(anchor))))
        .map(|(index, _)| index)
}

/// The text of `first` with the words of `second` that it lacks added.
///
/// Each added run of words goes after the line of `first` that its line of `second` shares most
/// words with, so the added words stay near their neighbours. A word that `first` holds is not
/// added again, and the bytes of `first`, line ends included, are never changed or reordered. When
/// `occurrences` holds the words of `second`, a word joins only when that occurrence is credible and
/// `first` does not hold it at that place.
fn union_of_reads<'a>(first: &str, second: &'a str, mut occurrences: Occurrences<'a>) -> Union<'a> {
    let first_lines: Vec<&str> = first.split_inclusive('\n').collect();
    let first_keys: Vec<HashSet<String>> = first_lines.iter().map(|line| line_keys(line)).collect();
    let mut available = word_counts(first);
    for (key, count) in &mut available {
        *count = count.saturating_sub(occurrences.held(key));
    }
    let mut inserts: Vec<Vec<String>> = vec![Vec::new(); first_lines.len() + 1];
    let mut added = Vec::new();
    let mut anchor = 0;
    for line in second.lines() {
        let missing = missing_words(line, &mut available, &mut occurrences);
        if let Some(index) = best_line(&first_keys, &line_keys(line), anchor) {
            anchor = index + 1;
        }
        if !missing.is_empty() {
            let tokens: Vec<&str> = missing.iter().map(|&(token, _)| token).collect();
            inserts[anchor].push(tokens.join(" "));
            added.push(missing);
        }
    }
    Union {
        content: insert_lines(&first_lines, &inserts),
        added,
    }
}

/// `lines` with the lines of `inserts[index]` before line `index`, and the last ones at the end. An
/// inserted line ends as the lines of `lines` do, and the text ends with a line end only if it did.
fn insert_lines(lines: &[&str], inserts: &[Vec<String>]) -> String {
    let line_end = if lines.first().is_some_and(|line| line.ends_with("\r\n")) {
        "\r\n"
    } else {
        "\n"
    };
    let mut text = String::new();
    for (line, before) in lines.iter().zip(inserts) {
        for insert in before {
            text.push_str(insert);
            text.push_str(line_end);
        }
        text.push_str(line);
    }
    let ends_open = !text.ends_with('\n');
    for insert in &inserts[lines.len()] {
        if ends_open && !text.is_empty() {
            text.push_str(line_end);
        }
        text.push_str(insert);
        if !ends_open {
            text.push_str(line_end);
        }
    }
    text
}

/// The elements of the added words, with their boxes scaled by `scale`: one line for each run,
/// then its words, as a Tesseract read reports them. A read that reports only lines gives each line
/// cut down to its added words.
fn added_elements(added: &[Vec<AddedWord<'_>>], scale: (f64, f64)) -> Vec<OcrElement> {
    let mut words: Vec<(usize, OcrElement)> = Vec::new();
    let mut lines: Vec<OcrElement> = Vec::new();
    for (run, tokens) in added.iter().enumerate() {
        let mut previous: Option<&OcrElement> = None;
        for &(token, element) in tokens {
            let Some(element) = element else { continue };
            let repeats = previous.is_some_and(|previous| std::ptr::eq(previous, element));
            previous = Some(element);
            if element.level == OcrElementLevel::Word {
                if !repeats {
                    words.push((run, scaled(element, scale)));
                }
            } else if let Some(line) = lines.last_mut().filter(|_| repeats) {
                line.text.push(' ');
                line.text.push_str(token);
            } else {
                lines.push(OcrElement {
                    text: token.to_string(),
                    ..scaled(element, scale)
                });
            }
        }
    }
    let unmeasured: Vec<bool> = words
        .chunk_by(|(left, _), (right, _)| left == right)
        .map(|run| run.iter().any(|(_, word)| !word.has_recognition_confidence()))
        .collect();
    let mut elements = crate::ocr::conversion::tesseract_elements_with_lines(words);
    for (line, unmeasured) in elements.iter_mut().zip(unmeasured) {
        if unmeasured {
            line.mark_recognition_confidence_unavailable();
        }
    }
    elements.extend(lines);
    elements
}

/// `element` with its box scaled by `(scale_x, scale_y)`.
fn scaled(element: &OcrElement, (scale_x, scale_y): (f64, f64)) -> OcrElement {
    let x = |value: u32| (f64::from(value) * scale_x).round() as u32;
    let y = |value: u32| (f64::from(value) * scale_y).round() as u32;
    let mut element = element.clone();
    match &mut element.geometry {
        OcrBoundingGeometry::Rectangle {
            left,
            top,
            width,
            height,
        } => {
            let (right, bottom) = (x(left.saturating_add(*width)), y(top.saturating_add(*height)));
            (*left, *top) = (x(*left), y(*top));
            (*width, *height) = (right.saturating_sub(*left), bottom.saturating_sub(*top));
        }
        OcrBoundingGeometry::Quadrilateral { points } => {
            for point in points {
                (point.x, point.y) = (x(point.x), y(point.y));
            }
        }
    }
    element
}

/// The scale from the raster of the read `from` to the raster of the read `to`. Two reads that
/// report no raster size share the raster of the picture. There is no scale when only one read
/// reports its size, or when the engine turned the picture differently for each read.
fn scale_between(from: &Metadata, to: &Metadata) -> Option<(f64, f64)> {
    if applied_turn(from) != applied_turn(to) {
        return None;
    }
    match (raster_size(from), raster_size(to)) {
        (Some((from_width, from_height)), Some((to_width, to_height))) => {
            Some((to_width / from_width, to_height / from_height))
        }
        (None, None) => Some((1.0, 1.0)),
        _ => None,
    }
}

pub(super) fn raster_size(metadata: &Metadata) -> Option<(f64, f64)> {
    let side = |key: &str| {
        let value = metadata.additional.get(key).and_then(serde_json::Value::as_f64);
        value.filter(|side| *side > 0.0)
    };
    Some((
        side(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY)?,
        side(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY)?,
    ))
}

/// The turn, in degrees, that the boxes of a read still carry.
pub(super) fn applied_turn(metadata: &Metadata) -> Option<i64> {
    let is_set = |key: &str| metadata.additional.get(key).and_then(serde_json::Value::as_bool) == Some(true);
    if !is_set(OCR_AUTO_ROTATED_METADATA_KEY) || is_set(OCR_BACKEND_ROTATION_UNDONE_METADATA_KEY) {
        return None;
    }
    let degrees = metadata.additional.get(OCR_ORIENTATION_DEGREES_METADATA_KEY);
    degrees.and_then(serde_json::Value::as_i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::OcrConfidence;

    fn word(text: &str, recognition: f64) -> OcrElement {
        OcrElement {
            text: text.to_string(),
            level: OcrElementLevel::Word,
            geometry: OcrBoundingGeometry::Rectangle {
                left: 40,
                top: 80,
                width: 21,
                height: 10,
            },
            confidence: OcrConfidence {
                detection: None,
                recognition,
            },
            ..Default::default()
        }
    }

    fn line(text: &str) -> OcrElement {
        OcrElement {
            level: OcrElementLevel::Line,
            ..word(text, 0.0)
        }
    }

    fn joined(first: &str, second: &str, elements: &[OcrElement]) -> String {
        union_of_reads(
            first,
            second,
            Occurrences::new(elements, HashMap::new(), Repeat::SameWord),
        )
        .content
    }

    fn read(
        content: &str,
        elements: Vec<OcrElement>,
        metadata: &[(&'static str, serde_json::Value)],
    ) -> ExtractedDocument {
        let mut document = ExtractedDocument {
            content: content.to_string(),
            ocr_elements: Some(elements),
            ..Default::default()
        };
        for (key, value) in metadata {
            document.metadata.additional.insert((*key).into(), value.clone());
        }
        document
    }

    fn sized(width: u32, height: u32) -> [(&'static str, serde_json::Value); 2] {
        [
            (OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY, width.into()),
            (OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, height.into()),
        ]
    }

    fn texts(document: &ExtractedDocument) -> Vec<&str> {
        let elements = document.ocr_elements.iter().flatten();
        elements.map(|element| element.text.as_str()).collect()
    }

    #[test]
    fn the_union_of_two_reads_adds_only_the_words_the_first_lacks_in_reading_order() {
        let first = "SCHEMATIC\nSTART STOP\nOUTPUT";
        let second = "START STOP\nPROTECTION ACTIVE\nOUTPUT";
        assert_eq!(
            joined(first, second, &[]),
            "SCHEMATIC\nSTART STOP\nPROTECTION ACTIVE\nOUTPUT"
        );
    }

    #[test]
    fn the_union_of_two_equal_reads_is_the_first_read() {
        for first in ["one two\nthree", "one two\nthree\n", "one two\r\nthree\r\n\r\n", ""] {
            assert_eq!(joined(first, &first.to_uppercase(), &[]), first);
        }
    }

    #[test]
    fn the_union_keeps_a_word_the_first_read_holds_once_and_adds_a_repeat_the_second_holds_twice() {
        assert_eq!(joined("open valve", "valve open valve", &[]), "open valve\nvalve");
    }

    #[test]
    fn the_union_adds_the_words_of_a_second_read_to_a_first_read_with_no_text() {
        assert_eq!(joined("", "START STOP\nOUTPUT", &[]), "START STOP\nOUTPUT");
    }

    #[test]
    fn the_union_puts_a_line_that_shares_no_word_after_the_last_anchor() {
        assert_eq!(
            joined("alpha beta\ngamma", "alpha beta\nlonely", &[]),
            "alpha beta\nlonely\ngamma"
        );
    }

    #[test]
    fn the_union_puts_a_word_after_the_nearest_of_two_lines_that_share_as_many_words() {
        assert_eq!(
            joined("valve a\nmiddle\nvalve b", "middle\nvalve new", &[]),
            "valve a\nmiddle\nvalve b\nnew"
        );
    }

    #[test]
    fn an_added_line_ends_as_the_lines_of_the_first_read_do() {
        for (first, expected) in [
            ("one\ntwo", "one\nnew\ntwo\nlast"),
            ("one\ntwo\n", "one\nnew\ntwo\nlast\n"),
            ("one\r\ntwo", "one\r\nnew\r\ntwo\r\nlast"),
            ("one\r\ntwo\r\n", "one\r\nnew\r\ntwo\r\nlast\r\n"),
        ] {
            assert_eq!(joined(first, "one new\ntwo last", &[]), expected);
        }
    }

    #[test]
    fn the_union_adds_only_the_words_the_engine_read_with_confidence() {
        let elements = [
            word("START", 0.9),
            word("STOP", 0.9),
            word("noisy", 0.1),
            word("glyphs", MIN_ADDED_WORD_CONFIDENCE - 0.01),
            word("PROTECTION", MIN_ADDED_WORD_CONFIDENCE),
        ];
        assert_eq!(
            joined(
                "SCHEMATIC\nSTART STOP",
                "START STOP\nnoisy glyphs\nPROTECTION",
                &elements
            ),
            "SCHEMATIC\nSTART STOP\nPROTECTION"
        );
    }

    /// Without places, one sure occurrence speaks for every occurrence, and the count decides.
    #[test]
    fn a_sure_occurrence_speaks_for_the_unsure_ones_when_no_places_are_known() {
        for (confidences, expected) in [
            ([0.1, 0.9, 0.9], "valve\nvalve\nvalve"),
            ([0.9, 0.1, 0.1], "valve\nvalve\nvalve"),
            ([0.1, 0.1, 0.1], "valve"),
        ] {
            let elements = confidences.map(|recognition| word("valve", recognition));
            assert_eq!(
                joined("valve", "valve\nvalve\nvalve", &elements),
                expected,
                "{confidences:?}"
            );
        }
    }

    /// `text` read at `(left, top)` of a raster of 1000 x 1000 pixels.
    fn placed(text: &str, recognition: f64, (left, top): (u32, u32)) -> OcrElement {
        OcrElement {
            geometry: OcrBoundingGeometry::Rectangle {
                left,
                top,
                width: 80,
                height: 20,
            },
            ..word(text, recognition)
        }
    }

    /// The first read holds one label. The second read is unsure of that label or sure of it, and
    /// reads the same word at a second place, which is new when the engine is sure of either one. The
    /// second place is away from the first on both axes, below it, or beside it.
    #[test]
    fn a_word_at_a_place_the_first_read_lacks_joins_when_the_engine_is_sure_of_the_word() {
        for second_place in [(2000, 2000), (404, 2000), (2000, 390)] {
            assert_a_word_the_engine_is_sure_of_joins_at(second_place);
        }
    }

    fn assert_a_word_the_engine_is_sure_of_joins_at(second_place: (u32, u32)) {
        for (at_first_place, at_second_place, expected) in [
            (0.1, 0.9, "START\nSTART"),
            (0.9, 0.9, "START\nSTART"),
            (0.9, 0.1, "START\nSTART"),
            (0.1, 0.1, "START"),
        ] {
            let mut first = read("START", vec![placed("START", 0.9, (100, 100))], &sized(1000, 1000));
            let mut words = vec![
                placed("START", at_first_place, (404, 390)),
                placed("START", at_second_place, second_place),
            ];
            for reversed in [false, true] {
                let mut joined = first.clone();
                let second = read("START\nSTART", words.clone(), &sized(4000, 4000));
                join_second_read(&mut joined, &second);
                assert_eq!(
                    joined.content, expected,
                    "{at_first_place} {at_second_place} {second_place:?} {reversed}"
                );
                words.reverse();
            }
            first.ocr_elements = None;
            let second = read("START\nSTART", words, &sized(4000, 4000));
            join_second_read(&mut first, &second);
            assert_eq!(first.content, expected, "without places the count decides");
        }
    }

    /// Two sure words lie over one word of the first read: one of them is that word, the other is new.
    #[test]
    fn a_place_of_the_first_read_holds_one_word() {
        let mut first = read("START", vec![placed("START", 0.9, (100, 100))], &sized(1000, 1000));
        let words = vec![placed("START", 0.9, (404, 390)), placed("START", 0.9, (600, 390))];
        join_second_read(&mut first, &read("START\nSTART", words, &sized(4000, 4000)));
        assert_eq!(first.content, "START\nSTART");
    }

    /// The first read holds `48V`. A second reading of the same letters and digits at that place stays
    /// out, whatever its case and punctuation. One other letter makes another word: it joins when the
    /// engine is sure of it, here or elsewhere.
    #[test]
    fn only_a_second_reading_of_the_same_word_at_its_place_stays_out() {
        for (reading, recognition, sure_elsewhere, expected) in [
            ("48V", 0.1, Some("48V"), "48V\n48V"),
            ("|48v,", 0.1, Some("|48v,"), "48V\n|48v,"),
            ("4BV", 0.1, Some("4BV"), "48V\n4BV\n4BV"),
            ("4BV", 0.1, Some("48V"), "48V\n48V"),
            ("4BV", 0.9, None, "48V\n4BV"),
            ("4BV", 0.1, None, "48V"),
        ] {
            let mut first = read("48V", vec![placed("48V", 0.9, (100, 100))], &sized(1000, 1000));
            let mut words = vec![placed("48V", 0.9, (404, 390)), placed(reading, recognition, (420, 410))];
            words.extend(sure_elsewhere.map(|text| placed(text, 0.9, (2000, 2000))));
            let content: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
            let second = read(&content.join("\n"), words.clone(), &sized(4000, 4000));
            join_second_read(&mut first, &second);
            assert_eq!(first.content, expected, "{reading} {recognition} {sure_elsewhere:?}");
        }
    }

    /// `text` read with confidence 0.9 in the box `[left, top, right, bottom]`.
    fn boxed(text: &str, [left, top, right, bottom]: [u32; 4]) -> OcrElement {
        OcrElement {
            geometry: OcrBoundingGeometry::Rectangle {
                left,
                top,
                width: right - left,
                height: bottom - top,
            },
            ..word(text, 0.9)
        }
    }

    fn with_confidence(recognition: f64, of: OcrElement) -> OcrElement {
        OcrElement {
            confidence: OcrConfidence {
                detection: None,
                recognition,
            },
            ..of
        }
    }

    /// The text of `first` after the read `second` of the same raster on another background.
    fn joined_on_a_background(first: &[OcrElement], second: &[OcrElement]) -> String {
        let of = |words: &[OcrElement]| {
            let content: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
            read(&content.join("\n"), words.to_vec(), &sized(4000, 4000))
        };
        let mut joined = of(first);
        join_background_read(&mut joined, &of(second));
        joined.content
    }

    /// The boxes are those that Tesseract reports for three public documents.
    #[test]
    fn letters_that_the_first_read_prints_at_a_place_stay_out_however_they_are_cut_into_words() {
        let whole = [boxed("MECHANICALQUARTZ", [639, 852, 1102, 891])];
        let cut = [
            boxed("MECHANICAL", [639, 847, 896, 900]),
            boxed("QUARTZ", [953, 852, 1102, 891]),
        ];
        assert_eq!(joined_on_a_background(&whole, &cut), "MECHANICALQUARTZ");
        assert_eq!(joined_on_a_background(&cut, &whole), "MECHANICAL\nQUARTZ");
        let word = [boxed("diversion", [2001, 3478, 2304, 3539])];
        let piece = [boxed("iversion", [2047, 3494, 2303, 3537])];
        assert_eq!(joined_on_a_background(&word, &piece), "diversion");
        let letters = [boxed("supply", [2643, 3391, 2870, 3491])];
        let letter = [boxed("y", [2834, 3410, 2868, 3468])];
        assert_eq!(joined_on_a_background(&letters, &letter), "supply");
    }

    #[test]
    fn a_word_read_twice_over_one_word_of_the_first_read_stays_out_on_a_background() {
        let first = [boxed("START", [400, 400, 720, 480])];
        let twice = [
            boxed("START", [404, 390, 700, 470]),
            boxed("START", [410, 400, 720, 480]),
        ];
        assert_eq!(joined_on_a_background(&first, &twice), "START");
    }

    /// Tesseract reads each of these numbers in another way on another background. Two numbers for one
    /// place tell the reader nothing, so the number of the first read stands alone. The boxes are those
    /// it reports for four public documents.
    #[test]
    fn a_second_number_at_the_place_of_a_number_stays_out_on_a_background() {
        for (first, second) in [
            (boxed("1990", [402, 766, 497, 796]), boxed("1980", [401, 766, 497, 797])),
            (
                boxed("29", [3870, 1037, 3914, 1074]),
                boxed("25", [3870, 1037, 3914, 1074]),
            ),
            (
                boxed("ALC=0.7878", [1682, 96, 1930, 133]),
                boxed("ALC=0.7678", [1682, 96, 1930, 133]),
            ),
            (boxed("26", [1195, 529, 1248, 636]), boxed("2m", [1156, 606, 1245, 637])),
        ] {
            let expected = first.text.clone();
            let surer = with_confidence(0.95, second);
            assert_eq!(joined_on_a_background(&[first], &[surer]), expected);
        }
    }

    /// Only two numbers for one place exclude each other.
    #[test]
    fn a_number_joins_beside_a_word_and_at_a_place_of_its_own_on_a_background() {
        for (first, second) in [
            (boxed("3", [66, 430, 100, 509]), boxed("Speed", [66, 430, 106, 566])),
            (
                boxed("On-site", [401, 766, 497, 797]),
                boxed("1980", [401, 766, 497, 797]),
            ),
            (boxed("1990", [402, 766, 497, 796]), boxed("1980", [201, 766, 297, 796])),
        ] {
            let joined = joined_on_a_background(&[first], &[with_confidence(0.95, second)]);
            assert_eq!(joined.lines().count(), 2, "{joined:?}");
        }
    }

    /// Two different words for one place: the engine must be surer of the added one than of each word that
    /// the first read prints there. The boxes and confidences are those of three public documents.
    #[test]
    fn another_word_at_a_place_joins_only_when_the_engine_is_surer_of_it() {
        let place = [2036, 2561, 2311, 2636];
        let garbled = with_confidence(0.198, boxed("abelling", place));
        let label = with_confidence(0.968, boxed("labelling", [2037, 2561, 2310, 2635]));
        let joined = joined_on_a_background(&[garbled], &[label]);
        assert_eq!(joined.lines().count(), 2, "{joined:?}");

        let wo = with_confidence(0.689, boxed("wo", [335, 518, 367, 555]));
        let io = with_confidence(0.666, boxed("io", [335, 518, 367, 554]));
        assert_eq!(joined_on_a_background(&[wo], &[io]), "wo");

        let several = [
            with_confidence(0.908, boxed("min", [1278, 540, 1372, 636])),
            with_confidence(0.0, boxed("miles", [1208, 606, 1321, 637])),
        ];
        let nes = with_confidence(0.668, boxed("Nes", [1251, 607, 1321, 637]));
        assert_eq!(joined_on_a_background(&several, &[nes]), "min\nmiles");

        let as_sure = [boxed("valve", place), boxed("value", place)];
        assert_eq!(joined_on_a_background(&as_sure[..1], &as_sure[1..]), "valve");
    }

    /// A word without a measured confidence is neither surer than another word nor less sure.
    #[test]
    fn a_word_without_a_measured_confidence_keeps_another_word_from_its_place() {
        let place = [2036, 2561, 2311, 2636];
        let measured = with_confidence(0.968, boxed("labelling", place));
        let mut unmeasured = boxed("abelling", place);
        unmeasured.mark_recognition_confidence_unavailable();
        for (first, second) in [(&unmeasured, &measured), (&measured, &unmeasured)] {
            let joined = joined_on_a_background(std::slice::from_ref(first), std::slice::from_ref(second));
            assert_eq!(joined, first.text);
        }
    }

    /// A longer reading, another reading, and the same letters at another place are not repeats.
    #[test]
    fn a_word_whose_letters_the_first_read_does_not_print_at_its_place_joins_on_a_background() {
        for (first, second) in [
            (
                boxed("abelling", [2036, 2561, 2311, 2636]),
                boxed("labelling", [2037, 2561, 2310, 2635]),
            ),
            (
                boxed("darthou", [1885, 182, 2022, 210]),
                boxed("Northern", [1881, 182, 2023, 210]),
            ),
            (
                boxed("MECHANICALQUARTZ", [639, 852, 1102, 891]),
                boxed("QUARTZ", [953, 880, 1102, 919]),
            ),
        ] {
            let expected = format!("{}\n{}", first.text, second.text);
            let joined = joined_on_a_background(&[first], &[with_confidence(0.95, second)]);
            assert_eq!(joined.lines().count(), 2, "{joined:?} is not {expected:?}");
        }
    }

    /// The first read garbled the label: the second read of it joins beside the garbled word.
    #[test]
    fn an_unsure_repeat_of_a_sure_word_joins_over_another_word_of_the_first_read() {
        let mut first = read("4arade", vec![placed("4arade", 0.1, (100, 100))], &sized(1000, 1000));
        let words = vec![placed("Grade", 0.9, (3000, 400)), placed("Grade", 0.1, (404, 390))];
        join_second_read(&mut first, &read("Grade\nGrade", words, &sized(4000, 4000)));
        assert_eq!(first.content, "Grade\nGrade\n4arade");
    }

    #[test]
    fn a_word_of_the_text_that_no_element_reports_stays_out() {
        assert_eq!(joined("", "VALVE ghost VALVE", &[word("VALVE", 0.9)]), "VALVE");
    }

    /// The first read reports `START` as an element and its text lacks it: the second read adds it.
    #[test]
    fn a_word_the_text_of_the_first_read_left_out_still_joins() {
        let left_out = vec![placed("START", 0.2, (100, 100)), placed("STOP", 0.9, (300, 100))];
        let mut first = read("STOP", left_out, &sized(1000, 1000));
        let words = vec![placed("START", 0.9, (400, 400)), placed("STOP", 0.9, (1200, 400))];
        join_second_read(&mut first, &read("START\nSTOP", words, &sized(4000, 4000)));
        assert_eq!(first.content, "START\nSTOP");
    }

    #[test]
    fn a_word_without_a_measured_confidence_stays_credible() {
        let mut unmeasured = word("VALVE", 0.0);
        unmeasured.mark_recognition_confidence_unavailable();
        let second = read("VALVE junk", vec![unmeasured, word("junk", 0.0)], &[]);
        let mut first = read("", Vec::new(), &[]);
        join_second_read(&mut first, &second);
        assert_eq!(first.content, "VALVE");
        let elements = first.ocr_elements.expect("the word is an element");
        assert_eq!(elements.len(), 2, "a line and its word");
        assert!(elements.iter().all(|element| !element.has_recognition_confidence()));
    }

    #[test]
    fn a_read_that_reports_only_lines_adds_each_line_cut_down_to_its_added_words() {
        let second = read(
            "START valve open\nOUTPUT",
            vec![line("START valve open"), line("OUTPUT")],
            &[],
        );
        let mut first = read("START", vec![line("START")], &[]);
        join_second_read(&mut first, &second);
        assert_eq!(first.content, "START\nvalve open\nOUTPUT");
        assert_eq!(texts(&first), ["START", "valve open", "OUTPUT"]);
    }

    #[test]
    fn the_boxes_of_the_added_words_are_in_the_raster_of_the_first_read() {
        let quadrilateral = OcrElement {
            geometry: OcrBoundingGeometry::Quadrilateral {
                points: [(40, 80), (60, 80), (60, 90), (40, 90)].map(Into::into).to_vec(),
            },
            ..word("ACTIVE", 0.9)
        };
        let second = read(
            "VALVE\nACTIVE",
            vec![word("VALVE", 0.9), quadrilateral],
            &sized(400, 800),
        );
        let mut first = read("", Vec::new(), &sized(200, 200));
        join_second_read(&mut first, &second);
        let words: Vec<_> = first
            .ocr_elements
            .iter()
            .flatten()
            .filter(|element| element.level == OcrElementLevel::Word)
            .map(|element| element.geometry.to_aabb())
            .collect();
        assert_eq!(words, [(20, 20, 11, 3), (20, 20, 10, 3)]);
    }

    /// The word joins the text in each case; it is an element only when the two rasters are related.
    #[test]
    fn a_word_whose_box_has_no_place_in_the_first_raster_joins_the_text_alone() {
        let turned = |degrees: i64| {
            let [width, height] = sized(400, 800);
            let turn = (OCR_ORIENTATION_DEGREES_METADATA_KEY, degrees.into());
            vec![width, height, (OCR_AUTO_ROTATED_METADATA_KEY, true.into()), turn]
        };
        let undone = |degrees: i64| {
            let mut metadata = turned(degrees);
            metadata.push((OCR_BACKEND_ROTATION_UNDONE_METADATA_KEY, true.into()));
            metadata
        };
        let upright = sized(400, 800).to_vec();
        for (first, second, related) in [
            (upright.clone(), Vec::new(), false),
            (upright.clone(), turned(90), false),
            (turned(180), turned(90), false),
            (turned(90), turned(90), true),
            (upright, undone(90), true),
        ] {
            let mut document = read("START", vec![word("START", 0.9)], &first);
            join_second_read(&mut document, &read("VALVE", vec![word("VALVE", 0.9)], &second));
            assert!(document.content.contains("VALVE"));
            assert_eq!(texts(&document).contains(&"VALVE"), related, "{first:?} {second:?}");
        }
    }
}
