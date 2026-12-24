//! The OCR elements of a merged page.
//!
//! The engine that gives the elements holds the first read only. A later read of the page looks for
//! a line by the text of its element and skips the words that the elements hold, so the elements
//! must say what the merged page says.

use super::{Line, ReadPlan, Reading, Sharing, goes_before, is_right_to_left, sharing};
use crate::ocr::conversion::tesseract_elements_with_lines;
use crate::ocr::hocr_parser::WordReading;
use crate::types::{OcrBoundingGeometry, OcrConfidence, OcrElement, OcrElementLevel};
use std::collections::HashMap;

/// The words of each line of the merged page, in reading order: the kept lines of both reads with
/// the words that the merge gave them, and the lines of the first read that the dictionary filter
/// took off the page. `unfiltered` holds every line of the first read, or nothing without a filter.
/// Where a kept line covers the place of a dropped one, only the kept line is here: a later read that
/// matched the dropped line would add its words to a line that the page does not print.
///
/// A line of the second read goes before the first line of the first read that lies below it, or after it
/// on the same row.
pub(super) fn merged_lines(lines: [&[Line]; 2], plans: &[ReadPlan; 2], unfiltered: &[Line]) -> Vec<Vec<WordReading>> {
    let kept = |read: Reading| {
        let plan = &plans[read.index()];
        lines[read.index()]
            .iter()
            .filter(|line| plan.keep.contains(&line.key))
            .map(|line| {
                let words = plan.words.get(&line.key).unwrap_or(&line.words).clone();
                (place_of(line, &words), words)
            })
    };
    let printed: Vec<&Line> = [Reading::First, Reading::Second]
        .iter()
        .flat_map(|read| {
            let keep = &plans[read.index()].keep;
            lines[read.index()].iter().filter(|line| keep.contains(&line.key))
        })
        .collect();
    let dropped = unfiltered
        .iter()
        .filter(|line| !lines[Reading::First.index()].iter().any(|kept| kept.key == line.key))
        .filter(|line| !printed.iter().any(|kept| kept.aligned_with(line)))
        .map(|line| (place_of(line, &line.words), line.words.clone()));
    let mut page: Vec<([f64; 4], Vec<WordReading>)> = kept(Reading::First).chain(dropped).collect();
    for (place, words) in kept(Reading::Second) {
        let right_to_left = words.iter().any(|word| is_right_to_left(&word.text));
        let next = page
            .iter()
            .position(|(other, _)| goes_before(place, *other, right_to_left))
            .unwrap_or(page.len());
        page.insert(next, (place, words));
    }
    page.into_iter().map(|(_, words)| words).collect()
}

/// The place of a printed line: the width of its `words` and the height of the line in its own read.
fn place_of(line: &Line, words: &[WordReading]) -> [f64; 4] {
    let left = words.iter().map(|word| f64::from(word.bbox[0])).reduce(f64::min);
    let right = words.iter().map(|word| f64::from(word.bbox[2])).reduce(f64::max);
    [
        left.unwrap_or(line.left),
        line.top,
        right.unwrap_or(line.right),
        line.bottom,
    ]
}

/// The elements of a merged page: one for each of its `lines`, then one for each word. A word that
/// `first` holds at the same place keeps that element, with the font data the engine gave it. A word
/// under `min_confidence` gets no element, as on a page with one read.
pub(super) fn page_elements(
    first: Vec<OcrElement>,
    lines: &[Vec<WordReading>],
    page_number: u32,
    min_confidence: f64,
) -> Vec<OcrElement> {
    let mut known: HashMap<String, Vec<(WordReading, OcrElement)>> = HashMap::new();
    for element in first {
        if element.level == OcrElementLevel::Word {
            let (left, top, width, height) = element.geometry.to_aabb();
            let word = WordReading {
                bbox: [left, top, left.saturating_add(width), top.saturating_add(height)],
                text: element.text.clone(),
                confidence: element.confidence.recognition * 100.0,
            };
            known.entry(word.text.to_lowercase()).or_default().push((word, element));
        }
    }
    let mut words = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        for word in line {
            let held = known.get_mut(&word.text.to_lowercase()).and_then(|held| {
                let position = held
                    .iter()
                    .position(|(known, _)| sharing(known, word) == Sharing::SameWord)?;
                Some(held.swap_remove(position).1)
            });
            let element = match held {
                Some(mut element) => {
                    element.text.clone_from(&word.text);
                    element
                }
                None if word.confidence < min_confidence || word.text.trim().is_empty() => continue,
                None => word_element(word, page_number),
            };
            words.push((index, element));
        }
    }
    tesseract_elements_with_lines(words)
}

fn word_element(word: &WordReading, page_number: u32) -> OcrElement {
    let [left, top, right, bottom] = word.bbox;
    let geometry = OcrBoundingGeometry::Rectangle {
        left,
        top,
        width: right.saturating_sub(left),
        height: bottom.saturating_sub(top),
    };
    OcrElement::new(
        word.text.clone(),
        geometry,
        OcrConfidence::from_tesseract(word.confidence),
    )
    .with_level(OcrElementLevel::Word)
    .with_page_number(page_number)
    .with_metadata("backend", serde_json::json!("tesseract"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(bbox: [u32; 4], text: &str) -> WordReading {
        WordReading {
            bbox,
            text: text.to_owned(),
            confidence: 80.0,
        }
    }

    fn texts(elements: &[OcrElement], level: OcrElementLevel) -> Vec<&str> {
        elements
            .iter()
            .filter(|element| element.level == level)
            .map(|element| element.text.as_str())
            .collect()
    }

    #[test]
    fn a_word_of_the_second_read_joins_the_elements_and_a_first_read_word_keeps_its_font() {
        let first =
            vec![word_element(&word([10, 10, 110, 40], "alpha"), 3).with_metadata("is_bold", serde_json::json!(true))];
        // The second read puts the word it shares with the first in a slightly other box. ~keep
        let lines = [vec![
            word([12, 10, 112, 40], "alpha"),
            word([120, 10, 220, 40], "bravo"),
        ]];
        let elements = page_elements(first, &lines, 3, 0.0);
        assert_eq!(texts(&elements, OcrElementLevel::Line), ["alpha bravo"]);
        assert_eq!(texts(&elements, OcrElementLevel::Word), ["alpha", "bravo"]);
        assert_eq!(
            elements[1].backend_metadata.get("is_bold"),
            Some(&serde_json::json!(true))
        );
        assert!(elements.iter().all(|element| element.page_number == 3));
    }

    #[test]
    fn the_same_word_at_two_places_keeps_two_elements() {
        let boxes = [[10, 10, 110, 40], [10, 110, 110, 140]];
        let first = boxes.map(|bbox| word_element(&word(bbox, "alpha"), 1)).to_vec();
        let lines = [vec![word(boxes[1], "alpha")], vec![word(boxes[0], "alpha")]];
        let elements = page_elements(first, &lines, 1, 0.0);
        let tops: Vec<u32> = elements[2..]
            .iter()
            .map(|element| element.geometry.to_aabb().1)
            .collect();
        assert_eq!(tops, [110, 10]);
    }

    fn one_word_line(bbox: [u32; 4], text: &str) -> Line {
        Line {
            key: bbox,
            left: f64::from(bbox[0]),
            top: f64::from(bbox[1]),
            right: f64::from(bbox[2]),
            bottom: f64::from(bbox[3]),
            text: text.to_owned(),
            confidence: 80.0,
            words: vec![word(bbox, text)],
        }
    }

    #[test]
    fn a_filtered_line_leaves_the_elements_only_where_a_printed_line_covers_it() {
        let covered = one_word_line([10, 10, 110, 40], "aiqha");
        let alone = one_word_line([10, 110, 110, 140], "zzqx");
        let second = one_word_line([10, 12, 110, 40], "alpha");
        let mut plans = <[ReadPlan; 2]>::default();
        plans[Reading::Second.index()].keep.insert(second.key);
        let page = merged_lines([&[], &[second]], &plans, &[covered, alone]);
        let texts: Vec<&str> = page.iter().flatten().map(|word| word.text.as_str()).collect();
        assert_eq!(texts, ["alpha", "zzqx"]);
    }

    #[test]
    fn a_new_word_under_the_confidence_bar_gets_no_element() {
        let lines = [vec![
            word([10, 10, 110, 40], "alpha"),
            WordReading {
                confidence: 20.0,
                ..word([120, 10, 220, 40], "bravo")
            },
        ]];
        let elements = page_elements(Vec::new(), &lines, 1, 50.0);
        assert_eq!(texts(&elements, OcrElementLevel::Word), ["alpha"]);
    }
}
