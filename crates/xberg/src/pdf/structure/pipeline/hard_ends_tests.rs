//! Tests of the hard-end pass. Characters are 5 units wide at font size 10, and the widest line of each
//! page ends at 200.

use super::hard_ends::mark_hard_ends;
use super::{LineEnd, PdfLine, PdfParagraph};
use crate::pdf::hierarchy::SegmentData;

fn segment(text: &str, x: f32, width: f32, leading: Option<(f32, f32)>) -> SegmentData {
    let mut segment = SegmentData {
        vertical_writing: false,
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
        text_style: None,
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
        end: Default::default(),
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
        .flat_map(|paragraph| paragraph.lines.iter().map(|line| line.end == LineEnd::Hard))
        .collect()
}

/// The page `edge`, `first`, `second`: the room on `first` is 50, of which 5 must stay free.
fn three_lines(first: &str, second: PdfLine) -> Vec<PdfParagraph> {
    vec![paragraph(vec![edge_line(), text_line(first, 150.0, None), second])]
}

#[test]
fn hard_end_splits_when_measured_word_and_space_fit() {
    let mut page = three_lines("Alpha.", text_line("Bravo.", 30.0, Some((35.0, 10.0))));
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, true, false]);
}

#[test]
fn hard_end_keeps_join_when_word_is_wider_than_room_by_a_glyph() {
    let mut page = three_lines("Alpha.", text_line("Bravo.", 30.0, Some((45.0, 10.0))));
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, false, false]);
}

/// Hand-set and ragged prose leaves a line a little short of its next word.
#[test]
fn hard_end_keeps_join_when_the_word_fits_with_less_than_half_a_font_size_to_spare() {
    for leading in [(40.0, 10.0), (35.5, 10.0)] {
        let mut page = three_lines("Alpha.", text_line("Bravo.", 30.0, Some(leading)));
        mark_hard_ends(&mut page);
        assert_eq!(marks(&page), [false, false, false], "{leading:?}");
    }
}

#[test]
fn hard_end_keeps_a_sentence_that_goes_on_with_a_digit() {
    let next = text_line("6 at low speed.", 75.0, Some((5.0, 5.0)));
    let mut page = three_lines("measured in Experiments 2, 3 and", next);
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, false, false]);
}

#[test]
fn hard_end_keeps_a_sentence_that_goes_on_with_inline_math() {
    for math in ["M = 1.10, the data", "$M = 1.10$, the data"] {
        let mut page = three_lines(
            "no data exist at speeds beyond",
            text_line(math, 90.0, Some((10.0, 5.0))),
        );
        mark_hard_ends(&mut page);
        assert_eq!(marks(&page), [false, false, false], "{math:?}");
    }
}

#[test]
fn hard_end_keeps_pair_when_line_has_no_end_mark() {
    // The first letter of the next line does not tell a sentence that goes on from a new entry.
    for next in ["gamma delta", "Gamma delta"] {
        for first in ["Alpha beta", "Alpha beta,"] {
            let mut page = three_lines(first, text_line(next, 55.0, Some((25.0, 5.0))));
            mark_hard_ends(&mut page);
            assert_eq!(marks(&page), [false, false, false], "{first:?} before {next:?}");
        }
    }
}

#[test]
fn hard_end_splits_after_each_end_mark_whatever_the_next_line_starts_with() {
    for mark in [".", "?", "!", ":", ";", "\u{3002}", "\u{ff1f}", "\u{ff01}"] {
        for next in ["gamma delta", "Gamma delta", "6, and 8"] {
            let mut page = three_lines(&format!("Alpha beta{mark}"), text_line(next, 55.0, Some((25.0, 5.0))));
            mark_hard_ends(&mut page);
            assert_eq!(marks(&page), [false, true, false], "{mark:?} before {next:?}");
        }
    }
}

#[test]
fn hard_end_reads_the_line_past_its_blank_segments() {
    // A blank segment holds a wide advance and sits far from the column. Read as the first segment of the
    // next line, it would block the mark by its advance or its left edge. Read as the last segment of the
    // line that ends, it would leave no room on that line.
    let first = line(vec![
        segment("Alpha beta.", 0.0, 150.0, None),
        segment(" ", 195.0, 5.0, None),
    ]);
    let next = line(vec![
        segment(" ", 90.0, 5.0, Some((500.0, 5.0))),
        segment("Gamma delta", 0.0, 55.0, Some((25.0, 5.0))),
    ]);
    let mut page = vec![paragraph(vec![edge_line(), first, next])];
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, true, false]);
}

#[test]
fn hard_end_ignores_a_leading_word_measured_for_other_text() {
    let mut stale = segment("Gamma delta", 0.0, 55.0, Some((500.0, 5.0)));
    stale.text = "Delta gamma".to_string();
    let mut page = three_lines("Alpha beta.", line(vec![stale]));
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, true, false]);
}

#[test]
fn hard_end_leaves_a_lowercase_comma_list_joined() {
    // A comma is not an end mark: comma entries that share a paragraph with a wider line are not told from
    // prose that wraps after a comma. This is a known limit of the rule.
    let mut page = vec![paragraph(vec![
        edge_line(),
        text_line("apples,", 35.0, Some((30.0, 5.0))),
        text_line("pears,", 30.0, Some((30.0, 5.0))),
        text_line("plums,", 30.0, Some((30.0, 5.0))),
        text_line("figs,", 25.0, Some((30.0, 5.0))),
    ])];
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, false, false, false, false]);
}

/// A list set alone, one entry for each width, each ending in `mark`. Only the first line held the next
/// word, and with no room to spare: the edge is 103, and "Entry1" needs 23 of the 23 left.
fn lone_list(widths: &[f32], mark: &str) -> Vec<PdfParagraph> {
    let lines = widths.iter().enumerate().map(|(index, &width)| {
        let leading = if index == 1 { (18.0, 5.0) } else { (40.0, 5.0) };
        text_line(&format!("Entry{index}{mark}"), width, Some(leading))
    });
    vec![paragraph(lines.collect())]
}

#[test]
fn hard_end_splits_a_short_list_set_alone_after_each_end_mark() {
    for mark in [";", "."] {
        let mut page = lone_list(&[80.0, 103.0, 70.0, 75.0], mark);
        mark_hard_ends(&mut page);
        assert_eq!(marks(&page), [true, true, true, false], "{mark:?}");
    }
}

#[test]
fn hard_end_leaves_a_run_that_is_not_a_list_joined() {
    for (widths, mark, why) in [
        (&[80.0, 103.0, 70.0][..], ";", "three lines"),
        (&[80.0, 103.0, 70.0, 75.0][..], ",", "commas"),
        (&[80.0, 103.0, 70.0, 75.0][..], "", "no end mark"),
        (&[103.0, 103.0, 103.0, 103.0][..], ";", "no line held the next word"),
        (&[280.0, 303.0, 270.0, 275.0][..], ";", "long lines"),
    ] {
        let mut page = lone_list(widths, mark);
        mark_hard_ends(&mut page);
        assert_eq!(marks(&page), vec![false; widths.len()], "{why}");
    }
}

#[test]
fn hard_end_does_not_count_a_line_broken_inside_a_word_as_a_list_entry() {
    let mut page = lone_list(&[80.0, 103.0, 70.0, 75.0], ";");
    page[0].lines[3].end = LineEnd::InsideWord;
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, false, false, false]);
}

#[test]
fn hard_end_leaves_a_capitalised_list_with_no_end_marks_joined() {
    // By layout and capitals these lines equal a name that wraps under a line of prose. This is a known limit
    // of the rule.
    let mut page = vec![paragraph(vec![
        edge_line(),
        text_line("Alpha and Bravo", 75.0, Some((30.0, 5.0))),
        text_line("Charlie and Delta", 85.0, Some((35.0, 5.0))),
        text_line("Echo and Foxtrot", 80.0, Some((20.0, 5.0))),
    ])];
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, false, false, false]);
}

#[test]
fn hard_end_uses_region_edge_not_block_edge() {
    let mut page = vec![
        paragraph(vec![edge_line()]),
        paragraph(vec![
            text_line("Alpha.", 150.0, None),
            text_line("Bravo.", 30.0, Some((35.0, 10.0))),
        ]),
    ];
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, true, false]);
}

#[test]
fn hard_end_skips_line_that_begins_with_a_closing_mark() {
    let mut closing = three_lines("Alpha.", text_line(") Bravo", 35.0, Some((5.0, 5.0))));
    mark_hard_ends(&mut closing);
    assert_eq!(marks(&closing), [false, false, false]);
    let mut marks_only = three_lines("Alpha.", text_line("* * *", 25.0, Some((5.0, 5.0))));
    mark_hard_ends(&mut marks_only);
    assert_eq!(marks(&marks_only), [false, false, false]);
}

#[test]
fn hard_end_marks_only_plain_paragraphs() {
    let mut page = three_lines("Alpha.", text_line("Bravo.", 30.0, Some((35.0, 10.0))));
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
        text_line("Bravo.", 30.0, Some((35.0, 10.0))),
        edge_line(),
    ])];
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [true, true, false]);
}

#[test]
fn hard_end_reads_the_edge_from_the_nearest_500_lines_only() {
    // The line that sets the edge is the 500th line above "Alpha.", then the 501st. Past the cap, the room
    // on "Alpha." is read from nearer lines, which leave none, so it joins the next line as without the rule.
    for (distance, marked) in [(500, true), (501, false)] {
        let mut lines = vec![edge_line()];
        lines.extend((1..distance).map(|_| text_line("A line with no end mark", 150.0, None)));
        lines.push(text_line("Alpha.", 150.0, None));
        lines.push(text_line("Bravo.", 30.0, Some((35.0, 10.0))));
        let mut page = vec![paragraph(lines)];
        mark_hard_ends(&mut page);
        let mut expected = vec![false; distance + 2];
        expected[distance] = marked;
        assert_eq!(marks(&page), expected, "the edge is {distance} lines above");
    }
}

#[test]
fn hard_end_marks_each_repeat_of_the_same_line() {
    let repeated = || text_line("Alpha.", 150.0, Some((35.0, 10.0)));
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

/// A row of three runs, 40 units wide at the given left edges.
fn grid_row(lefts: [f32; 3]) -> PdfLine {
    line(lefts.map(|left| segment("cell", left, 40.0, None)).to_vec())
}

#[test]
fn rows_of_a_grid_end_hard_without_an_end_mark() {
    let rows = || grid_row([0.0, 100.0, 200.0]);
    let mut page = vec![paragraph(vec![rows(), rows(), rows()])];
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [true, true, false]);
}

#[test]
fn lines_whose_runs_do_not_form_one_grid_keep_their_join() {
    for second in [
        grid_row([0.0, 120.0, 200.0]),
        grid_row([0.0, 55.0, 110.0]),
        line(vec![
            segment("cell", 0.0, 40.0, None),
            segment("cell", 100.0, 40.0, None),
        ]),
    ] {
        let mut page = vec![paragraph(vec![grid_row([0.0, 100.0, 200.0]), second])];
        mark_hard_ends(&mut page);
        assert_eq!(marks(&page), [false, false]);
    }
}

#[test]
fn a_grid_row_printed_up_to_a_hyphen_inside_a_word_keeps_its_join() {
    let mut first = grid_row([0.0, 100.0, 200.0]);
    first.end = LineEnd::InsideWord;
    let mut page = vec![paragraph(vec![first, grid_row([0.0, 100.0, 200.0])])];
    mark_hard_ends(&mut page);
    assert_eq!(page[0].lines[0].end, LineEnd::InsideWord);
}

// Clause tests. Each test has an input that only one clause decides: removing that clause turns it red.

fn at(text: &str, x: f32, width: f32, leading: Option<(f32, f32)>) -> PdfLine {
    line(vec![segment(text, x, width, leading)])
}

fn paragraph_marks(paragraph: &PdfParagraph) -> Vec<bool> {
    paragraph.lines.iter().map(|line| line.end == LineEnd::Hard).collect()
}

/// A column that needs 20 units for its first word and a space.
const SHORT: Option<(f32, f32)> = Some((20.0, 5.0));

/// A left column: its lines end at 100, 70 and 30.
fn left_column() -> PdfParagraph {
    paragraph(vec![
        at("Left edge line of the column", 0.0, 100.0, None),
        at("Alpha.", 0.0, 70.0, None),
        at("Bravo.", 0.0, 30.0, SHORT),
    ])
}

/// A right column that starts at 130: with the left column it leaves a corridor from 100 to 130.
fn right_column() -> PdfParagraph {
    paragraph(vec![
        at("Right edge line of the column", 130.0, 100.0, None),
        at("Alpha.", 130.0, 70.0, None),
        at("Bravo.", 130.0, 30.0, SHORT),
    ])
}

#[test]
fn hard_end_marks_each_column_of_a_two_column_page() {
    let mut page = vec![left_column(), right_column()];
    mark_hard_ends(&mut page);
    assert_eq!(paragraph_marks(&page[0]), [false, true, false]);
    assert_eq!(paragraph_marks(&page[1]), [false, true, false]);
}

#[test]
fn hard_end_does_not_read_the_edge_from_a_line_across_the_corridor() {
    let wide = paragraph(vec![
        at("A line across both columns of the page", 0.0, 200.0, None),
        at("Left edge line of the column", 0.0, 100.0, None),
        at("Alpha.", 0.0, 95.0, None),
        at("Bravo.", 0.0, 30.0, SHORT),
    ]);
    let mut page = vec![wide, right_column()];
    mark_hard_ends(&mut page);
    assert_eq!(paragraph_marks(&page[0]), [false, false, false, false]);
}

#[test]
fn hard_end_never_marks_a_line_that_lies_across_the_corridor() {
    let across = paragraph(vec![
        at("A line across both columns of the page", 0.0, 200.0, None),
        at("Alpha.", 0.0, 140.0, None),
        at("Bravo.", 0.0, 135.0, Some((5.0, 2.0))),
    ]);
    let mut page = vec![across, left_column(), right_column()];
    mark_hard_ends(&mut page);
    assert_eq!(paragraph_marks(&page[0]), [false, false, false]);
}

#[test]
fn hard_end_never_marks_before_a_line_on_the_other_side_of_the_corridor() {
    let mixed = paragraph(vec![
        at("Left edge line of the column", 0.0, 100.0, None),
        at("Alpha.", 0.0, 90.0, None),
        at("Bravo.", 0.0, 135.0, Some((5.0, 2.0))),
    ]);
    let mut page = vec![mixed, right_column()];
    mark_hard_ends(&mut page);
    assert_eq!(paragraph_marks(&page[0]), [false, false, false]);
}

#[test]
fn hard_end_needs_the_next_line_to_share_the_left_edge() {
    let mut page = three_lines("Alpha.", at("Bravo.", 20.0, 30.0, SHORT));
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, false, false]);
}

#[test]
fn hard_end_needs_the_next_line_to_share_the_font_size() {
    let mut next = at("Bravo.", 0.0, 30.0, SHORT);
    next.segments[0].font_size = 14.0;
    let mut page = three_lines("Alpha.", next);
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, false, false]);
}

#[test]
fn hard_end_stops_reading_the_edge_at_a_line_with_no_upright_position() {
    let mut turned = at("Turned", 0.0, 150.0, None);
    turned.segments[0].rotation_degrees = 90.0;
    let mut page = vec![paragraph(vec![
        edge_line(),
        turned,
        text_line("Alpha.", 150.0, None),
        text_line("Bravo.", 30.0, Some((35.0, 10.0))),
    ])];
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, false, false, false]);
}

#[test]
fn hard_end_skips_lines_whose_font_size_is_not_a_positive_number() {
    for size in [0.0, f32::NAN, f32::INFINITY, -10.0] {
        let mut lines = vec![
            edge_line(),
            text_line("Alpha.", 150.0, None),
            text_line("Bravo.", 30.0, Some((35.0, 10.0))),
        ];
        for line in &mut lines {
            for segment in &mut line.segments {
                segment.font_size = size;
            }
        }
        let mut page = vec![paragraph(lines)];
        mark_hard_ends(&mut page);
        assert_eq!(marks(&page), [false, false, false], "font size {size}");
    }
}

#[test]
fn hard_end_does_not_read_the_edge_from_an_indented_line() {
    let mut page = vec![paragraph(vec![
        at("An indented line that ends at the edge", 20.0, 180.0, None),
        text_line("Alpha.", 150.0, None),
        text_line("Bravo.", 30.0, Some((35.0, 10.0))),
    ])];
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, false, false]);
}

#[test]
fn hard_end_stops_reading_the_edge_at_an_indented_line_of_running_text() {
    let mut page = vec![paragraph(vec![
        edge_line(),
        at("An indented line", 20.0, 100.0, None),
        text_line("Alpha.", 150.0, None),
        text_line("Bravo.", 30.0, Some((35.0, 10.0))),
    ])];
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, false, false, false]);
}

#[test]
fn hard_end_reads_the_edge_past_an_indented_heading() {
    let mut heading = paragraph(vec![at("An indented heading", 20.0, 100.0, None)]);
    heading.heading_level = Some(2);
    let mut page = vec![
        paragraph(vec![edge_line()]),
        heading,
        paragraph(vec![
            text_line("Alpha.", 150.0, None),
            text_line("Bravo.", 30.0, Some((35.0, 10.0))),
        ]),
    ];
    mark_hard_ends(&mut page);
    assert_eq!(paragraph_marks(&page[2]), [true, false]);
}

#[test]
fn hard_end_skips_every_paragraph_that_is_not_running_text() {
    type Mark = fn(&mut PdfParagraph);
    let kinds: [(&str, Mark); 6] = [
        ("heading", |paragraph| paragraph.heading_level = Some(2)),
        ("list item", |paragraph| paragraph.is_list_item = true),
        ("code", |paragraph| paragraph.is_code_block = true),
        ("formula", |paragraph| paragraph.is_formula = true),
        ("furniture", |paragraph| paragraph.is_page_furniture = true),
        ("ocr text", |paragraph| {
            paragraph.ocr_source_spans.push(crate::types::internal::OcrSourceSpan {
                owner: crate::types::internal::InternalElementId::generate("paragraph", "", None, 0),
                occurrence: 0,
                replacement: None,
                insertion: None,
                panel_order: None,
                source: 0..1,
                destination: 0,
            });
        }),
    ];
    for (kind, apply) in kinds {
        let mut page = three_lines("Alpha.", text_line("Bravo.", 30.0, Some((35.0, 10.0))));
        apply(&mut page[0]);
        mark_hard_ends(&mut page);
        assert_eq!(marks(&page), [false, false, false], "{kind}");
    }
}

#[test]
fn hard_end_numbers_the_lines_of_each_paragraph_from_its_own_first_line() {
    let page_paragraph = || {
        paragraph(vec![
            edge_line(),
            text_line("Alpha.", 150.0, Some((35.0, 10.0))),
            text_line("Bravo.", 30.0, Some((35.0, 10.0))),
        ])
    };
    let mut page = vec![page_paragraph(), page_paragraph()];
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false, true, false, false, true, false]);
}

#[test]
fn hard_end_adds_a_space_to_an_estimated_first_word() {
    let word = format!("Brav{}.", "o".repeat(5));
    let mut tight = three_lines("Alpha.", text_line(&word, 45.0, None));
    mark_hard_ends(&mut tight);
    assert_eq!(marks(&tight), [false, false, false]);
    let mut loose = three_lines("Alpha.", text_line(&word, 42.0, None));
    mark_hard_ends(&mut loose);
    assert_eq!(marks(&loose), [false, true, false]);
}

#[test]
fn hard_end_skips_a_line_that_begins_with_a_mark_of_the_word_before() {
    for mark in ['.', ',', ';', ':', '!', '?', '%', '\u{2026}', '\u{3001}', '\u{3002}'] {
        let mut page = three_lines("Alpha.", text_line(&format!("{mark} Bravo"), 35.0, Some((5.0, 5.0))));
        mark_hard_ends(&mut page);
        assert_eq!(marks(&page), [false, false, false], "{mark:?}");
    }
}

#[test]
fn hard_end_reads_a_sentence_end_before_a_closing_mark() {
    for closer in [")", "]", "}", "\"", "'", "\u{201d}", "\u{2019}", "\u{bb}", "\u{203a}"] {
        let first = format!("Alpha beta.{closer}");
        let mut page = three_lines(&first, text_line("gamma delta", 55.0, Some((25.0, 5.0))));
        mark_hard_ends(&mut page);
        assert_eq!(marks(&page), [false, true, false], "{closer:?}");
    }
}

/// The hyphen repair moves the rest of a word up to the line it began on. The end mark that comes with it
/// was printed inside the next line.
#[test]
fn hard_end_never_marks_a_line_printed_up_to_a_hyphen_inside_a_word() {
    use super::{TextRepairWitnesses, segments_to_paragraphs};

    let at_line = |text: &str, index: usize, width: f32| {
        let mut line = segment(text, 72.0, width, None);
        line.y = 700.0 - 14.0 * index as f32;
        line.baseline_y = line.y;
        line
    };
    let page = |second: &str, third: &str| {
        let segments = vec![
            at_line("A full opening line of the paragraph runs to the right edge.", 0, 300.0),
            at_line(second, 1, 265.0),
            at_line(third, 2, 200.0),
        ];
        let paragraphs = segments_to_paragraphs(segments, &[], &[], &TextRepairWitnesses::default());
        let lines: Vec<(String, LineEnd)> = paragraphs
            .iter()
            .flat_map(|paragraph| paragraph.lines.iter())
            .map(|line| (line.segments[0].text.clone(), line.end))
            .collect();
        lines[1..].to_vec()
    };
    assert_eq!(
        page(
            "The counts of all the species at the site were com-",
            "bined. At some sites the counts differ."
        ),
        [
            (
                "The counts of all the species at the site were combined.".to_string(),
                LineEnd::InsideWord
            ),
            ("At some sites the counts differ.".to_string(), LineEnd::Wrap),
        ]
    );
    // The same lines with the word printed whole: the room and the end mark make the end hard.
    assert_eq!(
        page(
            "The counts of all the species at the site were combined.",
            "At some sites the counts differ."
        )[0]
        .1,
        LineEnd::Hard
    );
}

/// The page built by the pipeline from segments carries the marks: the pass runs on every page.
#[test]
fn hard_end_marks_reach_the_paragraphs_the_pipeline_builds_from_segments() {
    use super::{TextRepairWitnesses, segments_to_paragraphs};
    use crate::pdf::structure::assembly::assemble_internal_document;
    use crate::types::internal::ElementKind;

    let list_line = |text: &str, index: usize, width: f32, leading: Option<(f32, f32)>| {
        let mut line = segment(text, 72.0, width, leading);
        let baseline = 700.0 - 14.0 * index as f32;
        line.y = baseline;
        line.baseline_y = baseline;
        line
    };
    let segments = vec![
        list_line(
            "A full opening line of the paragraph runs to the right edge.",
            0,
            300.0,
            None,
        ),
        list_line("Alpha one.", 1, 50.0, Some((25.0, 3.0))),
        list_line("Bravo two.", 2, 50.0, Some((30.0, 3.0))),
        list_line("Charlie three.", 3, 70.0, Some((35.0, 3.0))),
    ];
    let paragraphs = segments_to_paragraphs(segments, &[], &[], &TextRepairWitnesses::default());
    let flags: Vec<(String, bool)> = paragraphs
        .iter()
        .flat_map(|paragraph| paragraph.lines.iter())
        .map(|line| (line.segments[0].text.clone(), line.end == LineEnd::Hard))
        .collect();
    let opening = "A full opening line of the paragraph runs to the right edge.";
    assert_eq!(
        flags,
        [
            (opening.to_string(), false),
            ("Alpha one.".to_string(), true),
            ("Bravo two.".to_string(), true),
            ("Charlie three.".to_string(), false),
        ]
    );
    let document = assemble_internal_document(vec![paragraphs], &[], None, &[], &Default::default());
    let texts: Vec<&str> = document
        .elements
        .iter()
        .filter(|element| matches!(element.kind, ElementKind::Paragraph))
        .map(|element| element.text.as_str())
        .collect();
    assert_eq!(
        texts,
        [&format!("{opening} Alpha one.")[..], "Bravo two.", "Charlie three."]
    );
}

/// The one-column list of short lines from the list-comma and list-none pages: each entry with its width and
/// the advance of its first word as 11 point Helvetica sets them. Only the first and the sixth line held the
/// next word.
const SHORT_ENTRIES: [(&str, f32, f32); 8] = [
    ("washer and bolt", 77.6, 36.1),
    ("nut and split pin", 77.0, 15.3),
    ("bracket for the hinge", 100.3, 36.1),
    ("spare lamp glass", 83.1, 27.5),
    ("cotter and dowel", 80.7, 27.0),
    ("brass ferrule", 61.1, 26.9),
    ("rubber grommet", 78.2, 31.8),
    ("hasp and staple", 77.0, 23.2),
];

/// One paragraph of the lines `(text, width, first word advance)`, set alone, 14 points apart.
fn lone_paragraph(entries: &[(&str, f32, f32)]) -> Vec<PdfParagraph> {
    let lines = entries.iter().enumerate().map(|(index, &(text, width, word))| {
        let mut entry = segment(text, 0.0, width, Some((word, 3.0)));
        entry.baseline_y = 740.0 - 14.0 * index as f32;
        line(vec![entry])
    });
    vec![paragraph(lines.collect())]
}

fn short_entries(mark: &str) -> Vec<(String, f32, f32)> {
    SHORT_ENTRIES
        .iter()
        .map(|&(text, width, word)| (format!("{text}{mark}"), width, word))
        .collect()
}

fn borrowed(entries: &[(String, f32, f32)]) -> Vec<(&str, f32, f32)> {
    entries
        .iter()
        .map(|(text, width, word)| (text.as_str(), *width, *word))
        .collect()
}

#[test]
fn hard_end_splits_a_short_list_that_ends_in_commas_or_in_no_mark() {
    for mark in ["", ","] {
        let mut page = lone_paragraph(&borrowed(&short_entries(mark)));
        mark_hard_ends(&mut page);
        assert_eq!(
            marks(&page),
            [true, true, true, true, true, true, true, false],
            "{mark:?}"
        );
    }
}

#[test]
fn hard_end_keeps_paired_unmarked_panels_but_splits_disjoint_or_comma_lists() {
    for (mark, vertical_offset, expected_hard) in [("", 0.0, false), ("", 140.0, true), (",", 0.0, true)] {
        let entries = short_entries(mark);
        let mut page = lone_paragraph(&borrowed(&entries));
        let mut right = lone_paragraph(&borrowed(&entries));
        for line in &mut right[0].lines {
            let segment = &mut line.segments[0];
            let word = segment.leading_word_advance();
            segment.x = 300.0;
            segment.baseline_y -= vertical_offset;
            segment.set_leading_word(word);
        }
        page.append(&mut right);

        mark_hard_ends(&mut page);

        for panel in &page {
            let mut expected = [expected_hard; SHORT_ENTRIES.len()];
            expected[SHORT_ENTRIES.len() - 1] = false;
            assert_eq!(
                paragraph_marks(panel),
                expected,
                "{mark:?}, vertical offset {vertical_offset}"
            );
        }
    }
}

#[test]
fn hard_end_splits_a_bare_list_beside_aligned_numeric_or_wide_rows() {
    for entries in [
        [("1250", 44.0, 25.0); SHORT_ENTRIES.len()],
        [("a line from a longer unmarked text block", 150.0, 8.0); SHORT_ENTRIES.len()],
    ] {
        let mut page = lone_paragraph(&SHORT_ENTRIES);
        let mut right = lone_paragraph(&entries);
        for line in &mut right[0].lines {
            let segment = &mut line.segments[0];
            let word = segment.leading_word_advance();
            segment.x = 300.0;
            segment.set_leading_word(word);
        }
        page.append(&mut right);

        mark_hard_ends(&mut page);

        assert_eq!(
            paragraph_marks(&page[0]),
            [true, true, true, true, true, true, true, false],
            "adjacent entry {:?} must not suppress the left list",
            entries[0]
        );
        assert_eq!(paragraph_marks(&page[1]), [false; SHORT_ENTRIES.len()]);
    }
}

#[test]
fn hard_end_splits_a_comma_list_whose_last_entry_ends_in_a_stop() {
    let mut entries = short_entries(",");
    entries[7].0 = "hasp and staple.".to_string();
    let mut page = lone_paragraph(&borrowed(&entries));
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [true, true, true, true, true, true, true, false]);
}

#[test]
fn hard_end_leaves_a_short_wrapped_paragraph_joined() {
    // Each first word is wider than the room on the line above it, as where the measure broke the lines.
    let mut page = lone_paragraph(&[
        ("the crew checked every", 100.0, 20.0),
        ("valve on the lower deck", 104.0, 30.0),
        ("before the morning tide", 101.0, 32.0),
        ("turned and then they", 92.0, 25.0),
        ("reported to the master", 98.0, 45.0),
        ("at noon", 40.0, 12.0),
    ]);
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false; 6]);
}

#[test]
fn hard_end_leaves_an_address_in_running_text_joined() {
    let mut page = lone_paragraph(&[
        ("send the signed form to", 100.0, 20.0),
        ("Acme Supply, 12 Harbour", 104.0, 30.0),
        ("Road, Westport, before", 101.0, 32.0),
        ("the end of the month and", 103.0, 25.0),
        ("keep a copy", 55.0, 20.0),
    ]);
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false; 5]);
}

#[test]
fn hard_end_leaves_lines_broken_at_a_hyphen_joined() {
    let mut entries = short_entries("");
    entries[2].0 = "bracket for the hin-".to_string();
    let mut page = lone_paragraph(&borrowed(&entries));
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false; 8]);

    let mut page = lone_paragraph(&borrowed(&short_entries("")));
    page[0].lines[2].end = LineEnd::InsideWord;
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false; 8]);
}

#[test]
fn hard_end_leaves_lines_that_mix_commas_and_no_mark_joined() {
    let mut entries = short_entries("");
    entries[3].0 = "spare lamp glass,".to_string();
    let mut page = lone_paragraph(&borrowed(&entries));
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false; 8]);
}

#[test]
fn hard_end_needs_five_lines_and_two_held_words_for_a_list_without_end_marks() {
    let mut four = lone_paragraph(&borrowed(&short_entries(""))[..4]);
    mark_hard_ends(&mut four);
    assert_eq!(marks(&four), [false; 4]);

    let mut entries = short_entries("");
    entries[6].2 = 60.0;
    let mut one_held = lone_paragraph(&borrowed(&entries));
    mark_hard_ends(&mut one_held);
    assert_eq!(marks(&one_held), [false; 8]);
}

#[test]
fn hard_end_leaves_a_list_of_longer_lines_without_end_marks_joined() {
    let mut entries = short_entries("");
    entries[2].1 = 121.0;
    let mut page = lone_paragraph(&borrowed(&entries));
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [false; 8]);
}

/// Moves the lines from `first` on to a second column that starts at the top of the page.
fn move_to_second_column(page: &mut [PdfParagraph], first: usize) {
    for (row, line) in page[0].lines[first..].iter_mut().enumerate() {
        let segment = &mut line.segments[0];
        let word = segment.leading_word_advance();
        segment.x = 300.0;
        segment.baseline_y = 740.0 - 14.0 * row as f32;
        // The measured word counts only at the place it was measured at.
        segment.set_leading_word(word);
    }
}

#[test]
fn hard_end_keeps_entries_apart_when_a_list_goes_on_in_a_second_column() {
    for mark in ["", ",", ";"] {
        let mut entries = short_entries(mark);
        // The widest line of the second column is 80.7, so "rubber" must be short enough for the line above it.
        entries[6].2 = 15.0;
        let mut page = lone_paragraph(&borrowed(&entries));
        move_to_second_column(&mut page, 4);
        mark_hard_ends(&mut page);
        assert_eq!(
            marks(&page),
            [true, true, true, true, true, true, true, false],
            "{mark:?}"
        );
    }
}

#[test]
fn hard_end_counts_a_list_across_two_columns_when_neither_half_is_long_enough() {
    let mut page = lone_list(&[80.0, 103.0, 70.0, 75.0], ";");
    for (index, line) in page[0].lines.iter_mut().enumerate() {
        line.segments[0].baseline_y = 740.0 - 14.0 * index as f32;
    }
    move_to_second_column(&mut page, 2);
    mark_hard_ends(&mut page);
    assert_eq!(marks(&page), [true, true, true, false]);
}
