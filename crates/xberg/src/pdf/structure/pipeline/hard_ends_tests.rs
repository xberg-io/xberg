//! Tests of the hard-end pass. Characters are 5 units wide at font size 10, and the widest line of each
//! page ends at 200.

use super::hard_ends::mark_hard_ends;
use super::{PdfLine, PdfParagraph};
use crate::pdf::hierarchy::SegmentData;

fn segment(text: &str, x: f32, width: f32, leading: Option<(f32, f32)>) -> SegmentData {
    let mut segment = SegmentData {
        text: text.to_string(),
        x,
        y: 0.0,
        width,
        height: 10.0,
        font_size: 10.0,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y: 0.0,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        heading_text: None,
        ink_extent: None,
        inferred_space_offsets: Vec::new(),
    };
    segment.set_leading_word(leading);
    segment
}

fn line(segments: Vec<SegmentData>) -> PdfLine {
    PdfLine {
        native_scripts: Vec::new(),
        segments,
        baseline_y: Some(0.0),
        dominant_font_size: 10.0,
        is_bold: false,
        is_monospace: false,
        hard_end: false,
    }
}

fn text_line(text: &str, width: f32, leading: Option<(f32, f32)>) -> PdfLine {
    line(vec![segment(text, 0.0, width, leading)])
}

fn paragraph(lines: Vec<PdfLine>) -> PdfParagraph {
    let word_count = PdfParagraph::compute_word_count("", &lines);
    PdfParagraph {
        text: String::new(),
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
        block_bbox: None,
        word_count,
    }
}

fn edge_line() -> PdfLine {
    text_line("An opening line that sets the edge of the column", 200.0, None)
}

fn marks(paragraphs: &[PdfParagraph]) -> Vec<bool> {
    paragraphs
        .iter()
        .flat_map(|paragraph| paragraph.lines.iter().map(|line| line.hard_end))
        .collect()
}

/// The page `edge`, `first`, `second`: the room on `first` is 50.
fn three_lines(first: &str, second: PdfLine) -> Vec<PdfParagraph> {
    vec![paragraph(vec![edge_line(), text_line(first, 150.0, None), second])]
}

#[test]
fn hard_end_splits_when_measured_word_and_space_fit() {
    let mut page = three_lines("Alpha.", text_line("Bravo.", 30.0, Some((40.0, 10.0))));
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, true, false]);
}

#[test]
fn hard_end_keeps_join_when_word_is_wider_than_room_by_a_glyph() {
    let mut page = three_lines("Alpha.", text_line("Bravo.", 30.0, Some((45.0, 10.0))));
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, false, false]);
}

#[test]
fn hard_end_keeps_pair_when_line_has_no_end_mark_and_next_word_is_lowercase() {
    let mut page = three_lines("Alpha beta", text_line("gamma delta", 55.0, Some((25.0, 5.0))));
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, false, false]);
    let mut capital = three_lines("Alpha beta", text_line("Gamma delta", 55.0, Some((25.0, 5.0))));
    mark_hard_ends(&mut capital);
    assert_eq!(marks(&capital), [false, true, false]);
}

#[test]
fn hard_end_reads_first_word_past_a_blank_segment() {
    let next = line(vec![
        segment("", 0.0, 0.0, Some((25.0, 5.0))),
        segment("gamma delta", 0.0, 55.0, None),
    ]);
    let mut page = three_lines("Alpha beta", next);
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, false, false]);
}

#[test]
fn hard_end_uses_region_edge_not_block_edge() {
    let mut page = vec![
        paragraph(vec![edge_line()]),
        paragraph(vec![
            text_line("Alpha.", 150.0, None),
            text_line("Bravo.", 30.0, Some((40.0, 10.0))),
        ]),
    ];
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, true, false]);
}

#[test]
fn hard_end_skips_line_that_begins_with_a_closing_mark() {
    let mut closing = three_lines("Alpha", text_line(") Bravo", 35.0, Some((5.0, 5.0))));
    mark_hard_ends(&mut closing);
    assert_eq!(marks(&closing), [false, false, false]);
    let mut marks_only = three_lines("Alpha.", text_line("* * *", 25.0, Some((5.0, 5.0))));
    mark_hard_ends(&mut marks_only);
    assert_eq!(marks(&marks_only), [false, false, false]);
}

#[test]
fn hard_end_marks_only_plain_paragraphs() {
    let mut page = three_lines("Alpha.", text_line("Bravo.", 30.0, Some((40.0, 10.0))));
    page[0].is_list_item = true;
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, false, false]);
}

#[test]
fn hard_end_estimates_first_word_when_no_advance_was_measured() {
    let mut fits = three_lines("Alpha.", text_line("Bravo.", 30.0, None));
    mark_hard_ends(&mut fits);
    assert_eq!(marks(&fits), [false, true, false]);
    let mut wide = three_lines("Alpha.", text_line("Bravoooooooo.", 65.0, None));
    mark_hard_ends(&mut wide);
    assert_eq!(marks(&wide), [false, false, false]);
}

#[test]
fn hard_end_reads_the_edge_from_a_line_below() {
    let mut page = vec![paragraph(vec![
        text_line("Alpha.", 150.0, None),
        text_line("Bravo.", 30.0, Some((40.0, 10.0))),
        edge_line(),
    ])];
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [true, true, false]);
}

#[test]
fn hard_end_marks_each_repeat_of_the_same_line() {
    let repeated = || text_line("Alpha.", 150.0, Some((40.0, 10.0)));
    let mut page = vec![paragraph(vec![edge_line(), repeated(), repeated(), repeated()])];
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, true, true, false]);
}

#[test]
fn hard_end_ignores_a_mark_inside_the_next_word() {
    let mut page = three_lines("Alpha.", text_line("e.g.x Bravo", 55.0, Some((25.0, 5.0))));
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, true, false]);
}
