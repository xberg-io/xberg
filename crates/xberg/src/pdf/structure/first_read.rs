//! The second read of a merged scan page stays out of the page assembly (#3984).
//!
//! A merged scan page holds lines of two OCR reads. The structure pipeline runs on the lines of the first
//! read alone, each with the text, the place and the size the first read gave it, as it does on a page that
//! keeps its first read. The paragraphs, the headings and the heading levels are therefore the first read's.
//! The second read goes in after the last decision of the pipeline:
//!
//! 1. A body line takes the words the second read gave it.
//! 2. A heading line keeps the first read's words. The words the second read added to it follow the heading
//!    as body text.
//! 3. A line the first read does not hold becomes body text, before the first paragraph that lies below it.

use std::collections::HashMap;

use super::types::PdfParagraph;
use crate::pdf::hierarchy::{FirstLineId, MergeRead, SegmentData};

/// What the second read holds of one page.
#[derive(Debug, Default)]
pub(super) struct SecondRead {
    /// The merged line of each first-read line the second read reworded, by the identity of the line.
    reworded: HashMap<FirstLineId, SegmentData>,
    /// The lines the first read does not hold, in page order.
    lines: Vec<SegmentData>,
}

/// The identity of a first-read line and the line as the first read alone placed and sized it, with the
/// first read's text. `None` for a line the first read does not hold.
fn as_first_read_line(segment: &SegmentData) -> Option<(FirstLineId, SegmentData)> {
    let Some(MergeRead::First(first)) = segment.merge_read.as_deref() else {
        return None;
    };
    let mut line = segment.clone();
    line.text = first.text.to_string();
    (line.x, line.y, line.baseline_y) = (first.x, first.y, first.y);
    (line.width, line.height, line.font_size) = (first.width, first.height, first.font_size);
    Some((first.id, line))
}

/// Takes the second read out of each merged page. `pages` then holds the lines of the first read, each as
/// the first read placed it and with its identity. A page that is not merged stays and gives `None`.
pub(super) fn take_second_reads(pages: &mut [Vec<SegmentData>]) -> Vec<Option<SecondRead>> {
    pages.iter_mut().map(take_second_read).collect()
}

fn take_second_read(page: &mut Vec<SegmentData>) -> Option<SecondRead> {
    if page.iter().all(|segment| segment.merge_read.is_none()) {
        return None;
    }
    let mut second = SecondRead::default();
    let mut first_read = Vec::with_capacity(page.len());
    for segment in std::mem::take(page) {
        match as_first_read_line(&segment) {
            Some((id, line)) => {
                if line.text != segment.text {
                    second.reworded.insert(id, segment);
                }
                first_read.push(line);
            }
            // A line only the second read holds, or a line whose first-read text the noise prune removes. ~keep
            None if segment.merge_read.is_some() => second.lines.push(segment),
            None => first_read.push(segment),
        }
    }
    *page = first_read;
    Some(second)
}

/// The words of `merged` that `first` lacks, in order. A word is its letters and digits in lower case, and
/// each word of `first` stands for one word of `merged`.
fn words_beyond(merged: &str, first: &str) -> String {
    let key = |word: &str| {
        word.chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
            .to_lowercase()
    };
    let mut held: HashMap<String, usize> = HashMap::new();
    for word in first.split_whitespace() {
        *held.entry(key(word)).or_default() += 1;
    }
    let mut beyond: Vec<&str> = Vec::new();
    for word in merged.split_whitespace() {
        let key = key(word);
        if key.is_empty() {
            continue;
        }
        match held.get_mut(&key) {
            Some(count) if *count > 0 => *count -= 1,
            _ => beyond.push(word),
        }
    }
    beyond.join(" ")
}

/// The words the second read added to a line that keeps the first read's words, as a line of the second
/// read. `merged` is the line as the merge made it, `first_text` the first read's text of the line and
/// `line` the line on the page. The new line takes the part of the merged box that the box of `line`
/// leaves, on the side where more of it lies.
fn added_words_line(mut merged: SegmentData, first_text: &str, line: &SegmentData) -> Option<SegmentData> {
    let text = words_beyond(&merged.text, first_text);
    if text.is_empty() {
        return None;
    }
    let line_right = line.x + line.width;
    let left = (line.x - merged.x).max(0.0);
    let right = (merged.x + merged.width - line_right).max(0.0);
    if left >= right && left > 0.0 {
        merged.width = left;
    } else if right > 0.0 {
        merged.x = line_right;
        merged.width = right;
    }
    merged.text = text;
    merged.merge_read = Some(Box::new(MergeRead::SecondOnly));
    Some(merged)
}

/// Gives the lines of `paragraph` the words of the second read, and returns the lines of second-read words
/// that follow the paragraph. A body line takes the merged words. A heading line keeps the first read's
/// words, and so does a line whose text a stage of the pipeline changed and a line of a paragraph that
/// carries its own text: the words the second read added to such a line follow the paragraph.
fn take_second_read_words(
    paragraph: &mut PdfParagraph,
    reworded: &mut HashMap<FirstLineId, SegmentData>,
) -> Vec<SegmentData> {
    let keeps_its_words = paragraph.heading_level.is_some() || !paragraph.text.is_empty();
    let mut added = Vec::new();
    let mut took_words = false;
    for segment in paragraph.lines.iter_mut().flat_map(|line| line.segments.iter_mut()) {
        let Some(MergeRead::First(first)) = segment.merge_read.as_deref() else {
            continue;
        };
        let Some(merged) = reworded.remove(&first.id) else {
            continue;
        };
        if keeps_its_words || *first.text != *segment.text {
            added.extend(added_words_line(merged, &first.text, segment));
        } else {
            segment.text = merged.text;
            took_words = true;
        }
    }
    if took_words {
        paragraph.word_count = PdfParagraph::compute_word_count(&paragraph.text, &paragraph.lines);
    }
    added
}

/// The top edge of a paragraph on its page, or `None` for a paragraph with no line.
fn top_of(paragraph: &PdfParagraph) -> Option<f32> {
    paragraph
        .lines
        .iter()
        .flat_map(|line| &line.segments)
        .map(|segment| segment.y + segment.height)
        .reduce(f32::max)
}

/// Puts the second read of each merged page into the paragraphs the pipeline made of the first read.
/// `paragraphs_of` makes paragraphs of lines of the second read of the page with the given index. Every
/// paragraph it makes is body text: the second read makes no heading.
pub(super) fn weave_second_reads(
    pages: &mut [Vec<PdfParagraph>],
    second_reads: Vec<Option<SecondRead>>,
    mut paragraphs_of: impl FnMut(usize, Vec<SegmentData>) -> Vec<PdfParagraph>,
) {
    for (index, (page, second)) in pages.iter_mut().zip(second_reads).enumerate() {
        let Some(SecondRead { mut reworded, lines }) = second else {
            continue;
        };
        let mut body_text = |lines: Vec<SegmentData>| {
            let mut paragraphs = if lines.is_empty() {
                Vec::new()
            } else {
                paragraphs_of(index, lines)
            };
            for paragraph in &mut paragraphs {
                paragraph.heading_level = None;
            }
            paragraphs
        };
        let mut second_only = body_text(lines);
        let mut woven = Vec::with_capacity(page.len() + second_only.len());
        for mut paragraph in std::mem::take(page) {
            let added = take_second_read_words(&mut paragraph, &mut reworded);
            if let Some(top) = top_of(&paragraph) {
                let (above, below): (Vec<_>, Vec<_>) = second_only
                    .into_iter()
                    .partition(|made| top_of(made).is_some_and(|made| made > top));
                woven.extend(above);
                second_only = below;
            }
            woven.push(paragraph);
            woven.extend(body_text(added));
        }
        woven.extend(second_only);
        *page = woven;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::hierarchy::FirstRead;

    fn segment(text: &str, y: f32, merge_read: Option<MergeRead>) -> SegmentData {
        SegmentData {
            text: text.to_string(),
            x: 10.0,
            y,
            width: 100.0,
            height: 10.0,
            font_size: 10.0,
            is_bold: false,
            is_italic: false,
            is_monospace: false,
            baseline_y: y,
            rotation_degrees: 0.0,
            assigned_role: None,
            ocr_heading_spans: None,
            merge_read: merge_read.map(Box::new),
            ink_extent: None,
        }
    }

    /// The record of first-read line `index`: the text `first text`, 20 points lower for each index.
    fn first(index: u32) -> MergeRead {
        MergeRead::First(FirstRead {
            id: FirstLineId {
                block: [0, 0, 100, 100],
                index,
            },
            text: Box::from("first text"),
            x: 20.0,
            y: 500.0 - index as f32 * 20.0,
            width: 80.0,
            height: 12.0,
            font_size: 12.0,
        })
    }

    fn paragraph(segments: Vec<SegmentData>, heading_level: Option<u8>) -> PdfParagraph {
        let lines = segments
            .into_iter()
            .map(|segment| super::super::types::PdfLine {
                native_scripts: Vec::new(),
                baseline_y: None,
                dominant_font_size: 10.0,
                is_bold: false,
                is_monospace: false,
                segments: vec![segment],
            })
            .collect();
        PdfParagraph {
            text: String::new(),
            lines,
            dominant_font_size: 10.0,
            heading_level,
            is_bold: false,
            is_list_item: false,
            is_code_block: false,
            is_formula: false,
            is_page_furniture: false,
            layout_class: None,
            layout_region_path: None,
            ocr_source_spans: Vec::new(),
            caption_for: None,
            block_bbox: None,
            word_count: 0,
        }
    }

    /// One paragraph for each line, as a heading: the weave must take the level away.
    fn one_heading_for_each_line(_: usize, lines: Vec<SegmentData>) -> Vec<PdfParagraph> {
        lines.into_iter().map(|line| paragraph(vec![line], Some(1))).collect()
    }

    fn texts(page: &[PdfParagraph]) -> Vec<(String, Option<u8>)> {
        page.iter()
            .map(|paragraph| {
                let text: Vec<&str> = paragraph
                    .lines
                    .iter()
                    .flat_map(|line| &line.segments)
                    .map(|segment| segment.text.as_str())
                    .collect();
                (text.join(" | "), paragraph.heading_level)
            })
            .collect()
    }

    /// The pipeline's part in these tests: one paragraph of all the lines of the first read, at `level`.
    fn woven(mut page: Vec<SegmentData>, level: Option<u8>) -> Vec<(String, Option<u8>)> {
        let second = take_second_read(&mut page);
        let mut pages = vec![vec![paragraph(page, level)]];
        weave_second_reads(&mut pages, vec![second], one_heading_for_each_line);
        texts(&pages[0])
    }

    #[test]
    fn a_page_that_is_not_merged_stays_as_it_is() {
        let mut pages = vec![vec![segment("a", 700.0, None), segment("b", 680.0, None)]];
        let second = take_second_reads(&mut pages);
        assert!(second[0].is_none());
        assert_eq!(pages[0].len(), 2);
        assert_eq!((pages[0][0].text.as_str(), pages[0][0].y), ("a", 700.0));
    }

    #[test]
    fn the_page_assembly_gets_each_line_as_the_first_read_placed_it_and_no_line_of_the_second_read() {
        let mut pruned = first(1);
        pruned.leave_first_read();
        let mut page = vec![
            segment("merged words", 700.0, Some(first(0))),
            segment("second only", 680.0, Some(MergeRead::SecondOnly)),
            segment("word", 660.0, Some(pruned)),
            segment("first text", 640.0, Some(first(2))),
        ];
        let second = take_second_read(&mut page).expect("the page is merged");
        let lines: Vec<_> = page
            .iter()
            .map(|line| (line.text.as_str(), line.x, line.y, line.baseline_y, line.height))
            .collect();
        assert_eq!(
            lines,
            [
                ("first text", 20.0, 500.0, 500.0, 12.0),
                ("first text", 20.0, 460.0, 460.0, 12.0)
            ],
            "the first read's text and place, and no line the first read does not show"
        );
        let held: Vec<&str> = second.lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(held, ["second only", "word"]);
        assert_eq!(second.reworded.len(), 1, "only the reworded line has a merged line");
    }

    #[test]
    fn a_body_line_takes_the_words_of_the_second_read_and_keeps_its_place() {
        let mut page = vec![segment("merged words here", 700.0, Some(first(0)))];
        let second = take_second_read(&mut page);
        let mut pages = vec![vec![paragraph(page, None)]];
        weave_second_reads(&mut pages, vec![second], one_heading_for_each_line);
        assert_eq!(texts(&pages[0]), [("merged words here".to_owned(), None)]);
        assert_eq!(pages[0][0].word_count, 3);
        assert_eq!(pages[0][0].lines[0].segments[0].y, 500.0, "the first read's place");
    }

    #[test]
    fn a_heading_keeps_the_first_reads_words_and_the_added_words_follow_it_in_line_order() {
        let mut one = segment("left first text one", 700.0, Some(first(0)));
        (one.x, one.width) = (10.0, 210.0);
        let two = segment("first text two", 680.0, Some(first(1)));
        assert_eq!(
            woven(vec![one, two], Some(2)),
            [
                ("first text | first text".to_owned(), Some(2)),
                ("left one".to_owned(), None),
                ("two".to_owned(), None),
            ],
            "the heading is the first read's, and the second read's words are body text after it"
        );
    }

    #[test]
    fn the_added_words_lie_where_the_merged_line_is_wider_than_the_first_reads_line() {
        let mut merged = segment("left first text added words", 123.0, Some(first(0)));
        (merged.x, merged.width) = (10.0, 210.0);
        let mut page = vec![merged];
        let second = take_second_read(&mut page);
        let mut pages = vec![vec![paragraph(page, Some(1))]];
        weave_second_reads(&mut pages, vec![second], one_heading_for_each_line);
        let added = &pages[0][1].lines[0].segments[0];
        assert_eq!(
            (added.text.as_str(), added.x, added.width),
            ("left added words", 100.0, 120.0)
        );
    }

    #[test]
    fn a_line_a_stage_changed_keeps_its_words_and_the_added_words_follow_it() {
        let mut page = vec![segment("first text more", 700.0, Some(first(0)))];
        let second = take_second_read(&mut page);
        page[0].text = "first-text".to_owned();
        let mut pages = vec![vec![paragraph(page, None)]];
        weave_second_reads(&mut pages, vec![second], one_heading_for_each_line);
        assert_eq!(
            texts(&pages[0]),
            [("first-text".to_owned(), None), ("more".to_owned(), None)]
        );
    }

    #[test]
    fn a_paragraph_that_carries_its_own_text_keeps_it() {
        let mut page = vec![segment("first text more", 700.0, Some(first(0)))];
        let second = take_second_read(&mut page);
        let mut carried = paragraph(page, None);
        carried.text = "first text".to_owned();
        let mut pages = vec![vec![carried]];
        weave_second_reads(&mut pages, vec![second], one_heading_for_each_line);
        assert_eq!(
            texts(&pages[0]),
            [("first text".to_owned(), None), ("more".to_owned(), None)]
        );
    }

    #[test]
    fn a_line_of_the_second_read_is_body_text_before_the_first_paragraph_below_it() {
        let mut page = vec![
            segment("first text", 0.0, Some(first(0))),
            segment("first text", 0.0, Some(first(5))),
            segment("between", 450.0, Some(MergeRead::SecondOnly)),
            segment("above", 600.0, Some(MergeRead::SecondOnly)),
            segment("below", 100.0, Some(MergeRead::SecondOnly)),
        ];
        let second = take_second_read(&mut page);
        let lower = page.split_off(1);
        let mut pages = vec![vec![paragraph(page, Some(1)), paragraph(lower, None)]];
        weave_second_reads(&mut pages, vec![second], one_heading_for_each_line);
        assert_eq!(
            texts(&pages[0]),
            [
                ("above".to_owned(), None),
                ("first text".to_owned(), Some(1)),
                ("between".to_owned(), None),
                ("first text".to_owned(), None),
                ("below".to_owned(), None),
            ]
        );
    }

    #[test]
    fn words_beyond_takes_each_word_of_the_first_read_once() {
        assert_eq!(words_beyond("Total total (8) due", "total 8"), "total due");
        assert_eq!(words_beyond("first text", "First, TEXT"), "");
        assert_eq!(words_beyond("a - b", "a"), "b", "a mark alone is no word");
    }
}
