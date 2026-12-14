//! The first read of a merged scan page defines its heading blocks (#3984).
//!
//! The second read of a poor scan page rewords lines of the first read, moves their words and adds
//! lines of its own. Paragraph assembly on that page then sees other gaps, other line edges and other
//! neighbours than it sees on the first read alone, and a heading of the first read runs into the text
//! that follows it, or loses its level. The page keeps the heading blocks of the first read in four
//! steps:
//!
//! 1. The gaps between paragraphs come from the first read's lines, placed as the first read placed them.
//! 2. The assembly runs once on those lines. Each heading paragraph it makes is a heading block, and each
//!    line of the page that came from the first read knows its block by the identity of the line, never
//!    by its place or its words.
//! 3. The assembly of the merged page breaks where the line source changes (a line only the second read
//!    holds against a line of the first read) and where a heading block begins or ends. A line only the
//!    second read holds inside a heading block follows the block.
//! 4. A paragraph made of the lines of one heading block keeps the level of the block. A line of a
//!    heading block is the first read's line: its text, its place and its size. The words the second
//!    read added to it follow it as a line only the second read holds.
//!
//! Every function here does nothing on a page that has no merged segment.

use std::borrow::Cow;
use std::collections::HashMap;

use super::types::PdfParagraph;
use crate::pdf::hierarchy::{FirstLineId, HeadingBlock, MergeRead, SegmentData};

fn heading_block(segment: &SegmentData) -> Option<HeadingBlock> {
    match segment.merge_read.as_deref() {
        Some(MergeRead::First(first) | MergeRead::PrunedFirst(first)) => first.heading,
        _ => None,
    }
}

fn is_second_only(segment: &SegmentData) -> bool {
    matches!(segment.merge_read.as_deref(), Some(MergeRead::SecondOnly))
}

fn is_merged_page(segments: &[SegmentData]) -> bool {
    segments.iter().any(|segment| segment.merge_read.is_some())
}

/// The text the heading map counts for a segment. A line only the second read holds adds no font mass,
/// and a line the second read reworded counts the first read's text: the second read adds body text,
/// not headings. A line whose first-read text the noise prune removes counts no text.
pub(super) fn counted_text(segment: &SegmentData) -> &str {
    match segment.merge_read.as_deref() {
        Some(MergeRead::SecondOnly | MergeRead::PrunedFirst(_)) => "",
        Some(MergeRead::First(first)) => &first.text,
        None => &segment.text,
    }
}

/// The segment as the first read alone placed and sized it, with the text the heading map counts.
fn as_first_read_line(segment: &mut SegmentData) {
    let Some(MergeRead::First(first) | MergeRead::PrunedFirst(first)) = segment.merge_read.as_deref() else {
        return;
    };
    let text = counted_text(segment).to_owned();
    let (x, y, width, height, font_size) = (first.x, first.y, first.width, first.height, first.font_size);
    segment.text = text;
    segment.x = x;
    segment.y = y;
    segment.baseline_y = y;
    segment.width = width;
    segment.height = height;
    segment.font_size = font_size;
    segment.ink_extent = None;
}

/// Whether the second read made the line or reworded it: a line only the second read holds, a line whose
/// first-read text the noise prune removes, or a first-read line that holds words the first read lacks.
fn made_or_reworded_by_second_read(segment: &SegmentData) -> bool {
    match segment.merge_read.as_deref() {
        Some(MergeRead::SecondOnly | MergeRead::PrunedFirst(_)) => true,
        Some(MergeRead::First(first)) => *first.text != *segment.text,
        None => false,
    }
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

/// The words the second read added to a line of a heading block, as a line only the second read holds.
/// `merged` is the line as the merge made it and `line` the first read's line. The new line takes the part
/// of the merged box that the first read's box leaves, on the side where more of it lies.
fn added_words_line(mut merged: SegmentData, line: &SegmentData) -> Option<SegmentData> {
    let text = words_beyond(&merged.text, &line.text);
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
    merged.ink_extent = None;
    merged.merge_read = Some(Box::new(MergeRead::SecondOnly));
    Some(merged)
}

/// The lines of the first read, each as the first read alone placed it. The lines of a page that is not
/// merged are its own.
pub(super) fn first_read_view(segments: &[SegmentData]) -> Cow<'_, [SegmentData]> {
    if !is_merged_page(segments) {
        return Cow::Borrowed(segments);
    }
    Cow::Owned(
        segments
            .iter()
            .filter(|segment| !is_second_only(segment))
            .cloned()
            .map(|mut line| {
                as_first_read_line(&mut line);
                line
            })
            .collect(),
    )
}

/// The lines the paragraph gaps of a page come from: the lines of the first read, at the place the
/// merge gives them. A line only the second read holds adds no gap.
pub(super) fn gap_lines(segments: &[SegmentData]) -> Cow<'_, [SegmentData]> {
    if !is_merged_page(segments) {
        return Cow::Borrowed(segments);
    }
    Cow::Owned(
        segments
            .iter()
            .filter(|segment| !is_second_only(segment))
            .cloned()
            .collect(),
    )
}

/// Whether two lines belong to one heading block of the first read. A gap of the page does not cut a
/// heading block: the first read alone made it one paragraph.
pub(super) fn in_one_heading_block(above: &SegmentData, below: &SegmentData) -> bool {
    heading_block(above).is_some_and(|block| heading_block(below).is_some_and(|other| other.index == block.index))
}

/// Ties each line of the first read on the page to the heading paragraph the first read's own assembly
/// makes of it. `assemble` is the page's paragraph assembly. The tie is the identity of the line, so a
/// line the second read reworded or moved stays in its block. A line of a heading block becomes the first
/// read's line again: the second read changes no heading. The words the second read added to the line stay
/// on the page, as a line only the second read holds, after the line.
pub(super) fn tie_heading_blocks(
    mut segments: Vec<SegmentData>,
    assemble: impl FnOnce(Vec<SegmentData>) -> Vec<PdfParagraph>,
) -> Vec<SegmentData> {
    if !is_merged_page(&segments) {
        return segments;
    }
    let paragraphs = assemble(first_read_view(&segments).into_owned());
    let mut blocks: HashMap<FirstLineId, HeadingBlock> = HashMap::new();
    for (index, paragraph) in paragraphs.iter().enumerate() {
        let (Some(level), Ok(index)) = (paragraph.heading_level, u32::try_from(index)) else {
            continue;
        };
        for segment in paragraph.lines.iter().flat_map(|line| &line.segments) {
            if let Some(MergeRead::First(first) | MergeRead::PrunedFirst(first)) = segment.merge_read.as_deref() {
                blocks.insert(first.id, HeadingBlock { index, level });
            }
        }
    }
    let mut added: Vec<(usize, SegmentData)> = Vec::new();
    for (position, segment) in segments.iter_mut().enumerate() {
        let in_heading_block = match segment.merge_read.as_deref_mut() {
            Some(MergeRead::First(first)) => {
                first.heading = blocks.get(&first.id).copied();
                first.heading.is_some()
            }
            Some(MergeRead::PrunedFirst(first)) => {
                first.heading = blocks.get(&first.id).copied();
                false
            }
            _ => false,
        };
        if in_heading_block {
            let merged = segment.clone();
            as_first_read_line(segment);
            added.extend(added_words_line(merged, segment).map(|line| (position, line)));
        }
    }
    for (position, line) in added.into_iter().rev() {
        segments.insert(position + 1, line);
    }
    segments
}

/// A line only the second read holds, between two lines of one heading block in reading order, goes after
/// the last line of the block: the heading block stays whole, and the line is a paragraph of its own.
pub(super) fn hold_heading_blocks_whole(segments: Vec<SegmentData>) -> Vec<SegmentData> {
    let mut last_of: HashMap<u32, usize> = HashMap::new();
    let mut first_of: HashMap<u32, usize> = HashMap::new();
    for (position, segment) in segments.iter().enumerate() {
        if let Some(block) = heading_block(segment) {
            first_of.entry(block.index).or_insert(position);
            last_of.insert(block.index, position);
        }
    }
    let inside = |position: usize| {
        first_of
            .iter()
            .filter(|&(block, &first)| first < position && position < last_of[block])
            .map(|(block, _)| last_of[block])
            .max()
    };
    let mut after: HashMap<usize, Vec<SegmentData>> = HashMap::new();
    let mut held = Vec::with_capacity(segments.len());
    for (position, segment) in segments.into_iter().enumerate() {
        if is_second_only(&segment)
            && let Some(last) = inside(position)
        {
            after.entry(last).or_default().push(segment);
            continue;
        }
        held.push(segment);
        if let Some(waiting) = after.remove(&position) {
            held.extend(waiting);
        }
    }
    held
}

/// Whether the merge itself puts a paragraph break between two lines in reading order: the line source
/// changes, or a heading block of the first read begins or ends.
pub(super) fn breaks_between(above: &SegmentData, below: &SegmentData) -> bool {
    if is_second_only(above) != is_second_only(below) {
        return true;
    }
    let (above, below) = (heading_block(above), heading_block(below));
    (above.is_some() || below.is_some()) && above.map(|block| block.index) != below.map(|block| block.index)
}

/// Whether the merge puts a break between two paragraphs: the last line of the first and the first
/// line of the second meet where [`breaks_between`] cuts. Continuation merging must not undo the cut.
pub(super) fn paragraphs_break(current: &PdfParagraph, next: &PdfParagraph) -> bool {
    let last = current.lines.last().and_then(|line| line.segments.last());
    let first = next.lines.first().and_then(|line| line.segments.first());
    last.zip(first)
        .is_some_and(|(above, below)| breaks_between(above, below))
}

/// Whether a paragraph holds lines and the second read made or reworded each of them.
pub(super) fn holds_only_second_read_lines(paragraph: &PdfParagraph) -> bool {
    let mut segments = paragraph.lines.iter().flat_map(|line| &line.segments).peekable();
    segments.peek().is_some() && segments.all(made_or_reworded_by_second_read)
}

/// A paragraph made only of the lines of one heading block keeps the level of the block when a later
/// stage left it without one.
pub(super) fn keep_heading_levels(pages: &mut [Vec<PdfParagraph>]) {
    for paragraph in pages.iter_mut().flatten() {
        if paragraph.heading_level.is_some() {
            continue;
        }
        let mut blocks = paragraph
            .lines
            .iter()
            .flat_map(|line| &line.segments)
            .map(heading_block);
        if let Some(Some(block)) = blocks.next()
            && blocks.all(|other| other == Some(block))
        {
            paragraph.heading_level = Some(block.level);
        }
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

    fn first(index: u32, heading: Option<HeadingBlock>) -> MergeRead {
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
            heading,
        })
    }

    fn block(index: u32) -> HeadingBlock {
        HeadingBlock { index, level: 2 }
    }

    fn paragraph(segments: Vec<SegmentData>, heading_level: Option<u8>) -> PdfParagraph {
        let line = super::super::types::PdfLine {
            native_scripts: Vec::new(),
            baseline_y: None,
            dominant_font_size: 10.0,
            is_bold: false,
            is_monospace: false,
            segments,
        };
        PdfParagraph {
            text: String::new(),
            lines: vec![line],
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

    #[test]
    fn a_page_that_is_not_merged_is_its_own_first_read() {
        let page = [segment("a", 700.0, None), segment("b", 680.0, None)];
        assert!(matches!(first_read_view(&page), Cow::Borrowed(_)));
        assert!(!breaks_between(&page[0], &page[1]));
        assert_eq!(counted_text(&page[0]), "a");
    }

    #[test]
    fn the_first_read_view_places_each_line_as_the_first_read_did_and_drops_the_second_only_lines() {
        let page = [
            segment("merged words", 700.0, Some(first(0, None))),
            segment("second only", 680.0, Some(MergeRead::SecondOnly)),
        ];
        let view = first_read_view(&page);
        assert_eq!(view.len(), 1);
        assert_eq!(
            (
                view[0].text.as_str(),
                view[0].x,
                view[0].y,
                view[0].baseline_y,
                view[0].height
            ),
            ("first text", 20.0, 500.0, 500.0, 12.0)
        );
        assert_eq!(counted_text(&page[0]), "first text");
        assert_eq!(counted_text(&page[1]), "");
    }

    #[test]
    fn the_merge_breaks_where_the_line_source_changes_and_at_the_edge_of_a_heading_block() {
        let heading = segment("h", 700.0, Some(first(0, Some(block(0)))));
        let heading_again = segment("h2", 690.0, Some(first(1, Some(block(0)))));
        let body = segment("b", 680.0, Some(first(2, None)));
        let added = segment("s", 670.0, Some(MergeRead::SecondOnly));
        assert!(!breaks_between(&heading, &heading_again), "one heading block");
        assert!(breaks_between(&heading_again, &body), "the block ends");
        assert!(breaks_between(&body, &heading), "the block begins");
        assert!(breaks_between(&body, &added), "the second read begins");
        assert!(breaks_between(&added, &body), "the second read ends");
        assert!(!breaks_between(&body, &body), "no heading block, one source");
    }

    #[test]
    fn a_line_only_the_second_read_holds_inside_a_heading_block_follows_the_block() {
        let page = vec![
            segment("h1", 700.0, Some(first(0, Some(block(0))))),
            segment("added", 690.0, Some(MergeRead::SecondOnly)),
            segment("h2", 680.0, Some(first(1, Some(block(0))))),
            segment("body", 670.0, Some(first(2, None))),
            segment("added after", 660.0, Some(MergeRead::SecondOnly)),
        ];
        let order: Vec<String> = hold_heading_blocks_whole(page).into_iter().map(|s| s.text).collect();
        assert_eq!(order, ["h1", "h2", "added", "body", "added after"]);
    }

    #[test]
    fn heading_blocks_come_from_the_assembly_of_the_first_read_and_tie_by_identity() {
        // The merged line sits elsewhere and holds other words than the first read's line: only its
        // identity says it is the heading.
        let mut page = vec![
            segment("reworded words", 123.0, Some(first(0, None))),
            segment("a body line", 90.0, Some(first(1, None))),
        ];
        page[0].x = 400.0;
        let tied = tie_heading_blocks(page, |lines| {
            assert_eq!(lines[0].text, "first text", "the assembly gets the first read's text");
            assert_eq!(lines[0].x, 20.0, "and the place the first read gave it");
            vec![
                paragraph(vec![lines[0].clone()], Some(3)),
                paragraph(vec![lines[1].clone()], None),
            ]
        });
        assert_eq!(heading_block(&tied[0]), Some(HeadingBlock { index: 0, level: 3 }));
        assert_eq!(heading_block(&tied[1]), None);
    }

    #[test]
    fn a_line_that_left_the_first_read_counts_no_text_and_keeps_its_place_and_its_heading_block() {
        let mut pruned = first(0, None);
        pruned.leave_first_read();
        let page = vec![
            segment("word", 700.0, Some(pruned)),
            segment("a body line", 680.0, Some(first(1, None))),
        ];
        assert_eq!(counted_text(&page[0]), "", "the first read's text is not counted");
        let view = first_read_view(&page);
        assert_eq!(
            (view[0].text.as_str(), view[0].x, view[0].y),
            ("", 20.0, 500.0),
            "the line keeps the place the first read gave it, with no text"
        );
        let tied = tie_heading_blocks(page, |lines| {
            vec![paragraph(vec![lines[0].clone(), lines[1].clone()], Some(2))]
        });
        assert_eq!(
            heading_block(&tied[0]),
            Some(HeadingBlock { index: 0, level: 2 }),
            "the line keeps its block"
        );
        assert!(in_one_heading_block(&tied[0], &tied[1]));
    }

    #[test]
    fn a_paragraph_of_one_heading_block_keeps_the_level_a_later_stage_took() {
        let heading = |index| segment("h", 700.0, Some(first(index, Some(block(4)))));
        let mut pages = vec![vec![
            paragraph(vec![heading(0), heading(1)], None),
            paragraph(vec![heading(0), segment("b", 600.0, Some(first(2, None)))], None),
            paragraph(vec![heading(0)], Some(5)),
        ]];
        keep_heading_levels(&mut pages);
        let levels: Vec<Option<u8>> = pages[0].iter().map(|p| p.heading_level).collect();
        assert_eq!(levels, [Some(2), None, Some(5)]);
    }

    #[test]
    fn a_line_of_a_heading_block_takes_the_first_reads_text_place_and_size() {
        let page = vec![
            segment("First, TEXT", 123.0, Some(first(0, None))),
            segment("a body line reworded", 90.0, Some(first(1, None))),
        ];
        let tied = tie_heading_blocks(page, |lines| {
            vec![
                paragraph(vec![lines[0].clone()], Some(6)),
                paragraph(vec![lines[1].clone()], None),
            ]
        });
        assert_eq!(tied.len(), 2, "the second read added no word to the heading line");
        assert_eq!(
            (tied[0].text.as_str(), tied[0].x, tied[0].y, tied[0].font_size),
            ("first text", 20.0, 500.0, 12.0),
            "the heading line is the first read's line"
        );
        assert_eq!(
            tied[1].text, "a body line reworded",
            "a body line keeps the merged words"
        );
    }

    #[test]
    fn the_words_the_second_read_added_to_a_heading_line_follow_it_as_a_line_of_the_second_read() {
        let mut heading = segment("left first text added words", 123.0, Some(first(0, None)));
        (heading.x, heading.width) = (10.0, 210.0);
        let page = vec![heading, segment("a body line reworded", 90.0, Some(first(1, None)))];
        let tied = tie_heading_blocks(page, |lines| {
            vec![
                paragraph(vec![lines[0].clone()], Some(6)),
                paragraph(vec![lines[1].clone()], None),
            ]
        });
        let texts: Vec<&str> = tied.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, ["first text", "left added words", "a body line reworded"]);
        assert!(heading_block(&tied[0]).is_some(), "the heading line stays in its block");
        assert!(
            is_second_only(&tied[1]),
            "the added words are a line only the second read holds"
        );
        assert_eq!(
            (tied[1].x, tied[1].width),
            (100.0, 120.0),
            "the line lies where the merged line is wider than the first read's line"
        );
    }

    #[test]
    fn words_beyond_takes_each_word_of_the_first_read_once() {
        assert_eq!(words_beyond("Total total (8) due", "total 8"), "total due");
        assert_eq!(words_beyond("first text", "First, TEXT"), "");
        assert_eq!(words_beyond("a - b", "a"), "b", "a mark alone is no word");
    }

    #[test]
    fn a_paragraph_holds_only_second_read_lines_when_the_second_read_made_or_reworded_each() {
        let reworded = segment("merged words", 700.0, Some(first(0, None)));
        let kept = segment("first text", 680.0, Some(first(1, None)));
        let mut pruned = first(2, None);
        pruned.leave_first_read();
        let only = |segments: Vec<SegmentData>| holds_only_second_read_lines(&paragraph(segments, None));
        assert!(only(vec![reworded.clone()]), "a reworded line");
        assert!(only(vec![segment("w", 660.0, Some(pruned))]), "a pruned line");
        assert!(
            only(vec![segment("s", 640.0, Some(MergeRead::SecondOnly))]),
            "a second-only line"
        );
        assert!(!only(vec![kept.clone()]), "a line the first read holds as is");
        assert!(!only(vec![reworded, kept]), "a paragraph with one first-read line");
        assert!(!only(vec![segment("plain", 620.0, None)]), "a page that is not merged");
        assert!(!only(Vec::new()), "an empty paragraph");
    }
}
