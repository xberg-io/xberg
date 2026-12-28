//! Tests of the section-sign label rules: the label shape, a label that is one cell of a row,
//! and a label that is a running head or a page number.

use super::tests::{outline_para, seg_at};
use super::*;
use crate::pdf::structure::types::PdfLine;

/// One input for each clause of the label rule: removing a clause turns one of these lines red. A
/// label is one section number, or numbers that a dash, an em dash, a comma or a slash join.
#[test]
fn a_section_sign_label_is_numbers_joined_by_a_dash_a_comma_or_a_slash() {
    for label in [
        "\u{a7} 12",
        "\u{b6} 12",
        "\u{a7}\u{a7} 12",
        "\u{a7}\u{b6} 12",
        "\u{a7}12",
        "\u{a7} 2.1",
        "\u{a7} 1.2.3",
        "\u{a7} 2:1",
        "\u{a7} 2.",
        "\u{a7} 12 (1)",
        "\u{a7} 1.1(2)",
        "\u{a7} 12(1)(2)",
        "\u{a7} 12 (iv)",
        "\u{a7} 12 (aa1)",
        "\u{a7} 2-3",
        "\u{a7} 2\u{2013}3",
        "\u{a7} 2\u{2014}3",
        "\u{a7} 2, 3",
        "\u{a7} 12, 13, 14",
        "\u{a7} 2-3-4",
        "\u{a7} 2/3",
        "\u{a7} 2 - 3",
        "\u{a7} 2 -3",
        "\u{a7} 2- 3",
        "\u{a7} 2.1\u{2013}2.3",
        "\u{a7} 12(1)-14(2)",
    ] {
        assert!(is_sign_led_section_label(label), "{label:?} is one label");
    }
    for refused in [
        "12",
        "1.204",
        "\u{a7}",
        "\u{a7} .",
        "\u{a7} ,",
        "\u{a7} *",
        "\u{a7} 2 *",
        "\u{a7} 2:",
        "\u{a7} 2.x",
        "\u{a7} 2 3",
        "\u{a7} 12 14 16 18",
        "\u{a7} 2-3 4",
        "\u{a7} 12, 13 14",
        "\u{a7} 2..",
        "\u{a7} 2..3",
        "\u{a7} 2-",
        "\u{a7} 2 -a",
        "\u{a7} 12 (",
        "\u{a7} 12 ()",
        "\u{a7} 12 (1234)",
        "\u{a7} 12 (1-)",
        "\u{a7} 12 (1",
    ] {
        assert!(!is_sign_led_section_label(refused), "{refused:?} is no label");
    }
}

/// A label with a letter in it is told apart from a letterless one, because only the second has
/// nothing but its sign and number to show a reader that it is a heading.
#[test]
fn a_letterless_section_label_holds_no_letter() {
    assert!(is_letterless_section_label("\u{a7} 2.1"));
    assert!(!is_letterless_section_label("\u{a7} 12(a)"));
    assert!(!is_letterless_section_label("Section 2.1"));
}

/// A table set without ruling lines gives one paragraph for each cell. A cell in a heading's
/// font that holds only a section sign and a number is a value of its row, not a section.
#[test]
fn a_section_sign_cell_in_a_row_of_cells_is_not_a_heading() {
    let heading_map = vec![(14.0, Some(2)), (11.0, None)];
    let cell = |text: &str, x: f32, y: f32, label: bool| {
        let mut segment = seg_at(text, x, y, if label { 14.0 } else { 11.0 }, false);
        segment.width = 50.0;
        segment.is_bold = label;
        segment
    };
    let mut segments = Vec::new();
    for (row, (item, reference, note)) in [("A", "\u{a7} 12", "Filed"), ("B", "\u{a7} 13", "Open")]
        .into_iter()
        .enumerate()
    {
        let y = 498.0 - 22.0 * row as f32;
        segments.push(cell(item, 72.0, y, false));
        segments.push(cell(reference, 200.0, y, true));
        segments.push(cell(note, 330.0, y, false));
    }
    let gaps = compute_paragraph_gap_ys(&segments);
    let in_a_row = blocks_to_paragraphs(segments, &heading_map, &gaps);
    assert!(
        in_a_row
            .iter()
            .any(|paragraph| paragraph_text_raw(paragraph).trim() == "\u{a7} 12"),
        "the cell keeps its text"
    );
    assert!(
        in_a_row.iter().all(|paragraph| paragraph.heading_level.is_none()),
        "no cell of the row is a heading"
    );

    let lettered = blocks_to_paragraphs(
        vec![
            cell("A", 72.0, 498.0, false),
            cell("\u{a7} 12(a)", 200.0, 498.0, true),
            cell("Filed", 330.0, 498.0, false),
        ],
        &heading_map,
        &[],
    );
    let sub_paragraph = lettered
        .iter()
        .find(|paragraph| paragraph_text_raw(paragraph).trim() == "\u{a7} 12(a)")
        .expect("lettered label paragraph");
    assert_eq!(
        sub_paragraph.heading_level,
        Some(2),
        "control: a label with a letter in a row of cells keeps its heading level"
    );

    let mut stacked = vec![
        cell("A", 72.0, 498.0, false),
        cell("\u{a7} 12\u{2013}", 200.0, 498.0, true),
        cell("14", 200.0, 482.0, true),
        cell("Filed", 330.0, 498.0, false),
        cell("B", 72.0, 460.0, false),
        cell("\u{a7} 15", 200.0, 460.0, true),
        cell("Open", 330.0, 460.0, false),
    ];
    stacked[2].width = 20.0;
    let gaps = compute_paragraph_gap_ys(&stacked);
    let stacked = blocks_to_paragraphs(stacked, &heading_map, &gaps);
    let two_lines = stacked
        .iter()
        .find(|paragraph| paragraph_text_raw(paragraph).trim().starts_with("\u{a7} 12"))
        .expect("label paragraph");
    assert_eq!(two_lines.lines.len(), 2, "the label runs over two lines");
    assert_eq!(
        two_lines.heading_level, None,
        "a label of two lines is a cell of the row by its first line"
    );

    let alone = blocks_to_paragraphs(vec![cell("\u{a7} 12", 72.0, 498.0, true)], &heading_map, &[]);
    assert_eq!(alone.len(), 1);
    assert_eq!(
        alone[0].heading_level,
        Some(2),
        "control: the same label alone is a heading"
    );

    let beside_one = blocks_to_paragraphs(
        vec![cell("\u{a7} 12", 72.0, 498.0, true), cell("Filed", 330.0, 498.0, false)],
        &heading_map,
        &[],
    );
    let label = beside_one
        .iter()
        .find(|paragraph| paragraph_text_raw(paragraph).trim() == "\u{a7} 12")
        .expect("label paragraph");
    assert_eq!(
        label.heading_level,
        Some(2),
        "control: one neighbour does not make a row"
    );
}

fn running_page(label: &str, with_label: bool, page: usize) -> Vec<PdfParagraph> {
    let mut body = outline_para(&format!(
        "The committee shall publish the summary tables each quarter and keep a copy of every report on page {page}."
    ));
    body.block_bbox = Some((50.0, 400.0, 500.0, 420.0));
    if !with_label {
        return vec![body];
    }
    let mut head = outline_para(label);
    head.heading_level = Some(2);
    head.block_bbox = Some((50.0, 740.0, 400.0, 760.0));
    vec![head, body]
}

/// A section label that repeats on every page in the top margin is a running head. The heading
/// test used to refuse any paragraph with a heading level, so the label stayed in the content.
#[test]
fn a_repeated_section_sign_label_in_the_margin_is_a_running_head() {
    for label in ["\u{a7} 2.1", "\u{b6} 3"] {
        let mut pages: Vec<Vec<PdfParagraph>> = (0..4).map(|page| running_page(label, true, page)).collect();
        classify_running_margin_regions(&mut pages, &[PageBandFrame::from_height(792.0); 4], false, false, None);
        for (index, page) in pages.iter().enumerate() {
            let head = &page[0];
            assert_eq!(
                head.layout_class,
                Some(LayoutHintClass::PageHeader),
                "{label:?} page {index}"
            );
            assert!(head.is_page_furniture, "{label:?} page {index} is furniture");
            assert_eq!(
                head.heading_level, None,
                "{label:?} page {index} keeps no heading level"
            );
        }
    }
}

#[test]
fn a_section_sign_label_that_does_not_repeat_stays_a_heading() {
    let mut pages: Vec<Vec<PdfParagraph>> = (0..4).map(|page| running_page("\u{a7} 2.1", page != 2, page)).collect();
    classify_running_margin_regions(&mut pages, &[PageBandFrame::from_height(792.0); 4], false, false, None);
    for page in [0, 1, 3] {
        let head = &pages[page][0];
        assert_eq!(
            head.heading_level,
            Some(2),
            "page {page}: a label that skips a page is no running head"
        );
        assert!(!head.is_page_furniture, "page {page}");
    }
    let mut lettered: Vec<Vec<PdfParagraph>> = (0..4).map(|page| running_page("\u{a7} 12(a)", true, page)).collect();
    classify_running_margin_regions(
        &mut lettered,
        &[PageBandFrame::from_height(792.0); 4],
        false,
        false,
        None,
    );
    assert_eq!(
        lettered[0][0].heading_level,
        Some(2),
        "control: a label with a letter is a heading"
    );
    assert!(!lettered[0][0].is_page_furniture);
}

/// A page of a statute opens with its own section label. The labels differ from page to page, so
/// no label repeats and none is a running head: each is the title of its section.
#[test]
fn a_section_label_that_opens_each_page_with_another_number_is_a_heading() {
    let mut pages: Vec<Vec<PdfParagraph>> = (0..4)
        .map(|page| running_page(&format!("\u{a7} 2.{}", page + 1), true, page))
        .collect();
    classify_running_margin_regions(&mut pages, &[PageBandFrame::from_height(792.0); 4], true, true, None);
    for (index, page) in pages.iter().enumerate() {
        assert_eq!(page[0].heading_level, Some(2), "page {index}");
        assert!(!page[0].is_page_furniture, "page {index} keeps its words");
        assert_eq!(page[0].layout_class, None, "page {index}");
    }
}

/// A head that repeats word for word on two pages is a running head on each of them. A label
/// that heads one page only is the title of its section, however many other labels repeat.
#[test]
fn a_section_label_that_repeats_in_the_head_of_two_pages_is_a_running_head() {
    let cases: [(&[&str], &[bool]); 3] = [
        (&["\u{a7} 2.1", "\u{a7} 2.1", "\u{a7} 2.2"], &[true, true, false]),
        (&["\u{a7} 2.1", "\u{a7} 2.2", "\u{a7} 2.1"], &[true, false, true]),
        (
            &["\u{a7} 2.1", "\u{a7} 2.2", "\u{a7} 2.3", "\u{a7} 2.2", "\u{a7} 2.5"],
            &[false, true, false, true, false],
        ),
    ];
    for (labels, dropped) in cases {
        let mut pages: Vec<Vec<PdfParagraph>> = labels
            .iter()
            .enumerate()
            .map(|(page, label)| running_page(label, true, page))
            .collect();
        let frames = vec![PageBandFrame::from_height(792.0); labels.len()];
        classify_running_margin_regions(&mut pages, &frames, false, false, None);
        for (index, page) in pages.iter().enumerate() {
            let head = &page[0];
            if dropped[index] {
                assert_eq!(
                    head.layout_class,
                    Some(LayoutHintClass::PageHeader),
                    "{labels:?} page {index}"
                );
                assert_eq!(head.heading_level, None, "{labels:?} page {index}");
            } else {
                assert_eq!(head.heading_level, Some(2), "{labels:?} page {index} is a title");
                assert_eq!(head.layout_class, None, "{labels:?} page {index}");
            }
        }
    }
}

/// Run the margin pass over pages that open with the given labels, `None` meaning no head, and
/// return each page's head: `Some(true)` when it was dropped as furniture, `Some(false)` when it
/// stays a heading, `None` for a page without a head.
fn head_outcomes(labels: &[Option<&[&str]>]) -> Vec<Option<bool>> {
    let mut pages: Vec<Vec<PdfParagraph>> = labels
        .iter()
        .enumerate()
        .map(|(page, heads)| {
            let mut paragraphs = running_page("", false, page);
            for (offset, label) in heads.iter().flat_map(|heads| heads.iter()).enumerate() {
                let mut head = outline_para(label);
                head.heading_level = Some(2);
                let top = 740.0 - 15.0 * offset as f32;
                head.block_bbox = Some((50.0, top, 400.0, top + 10.0));
                paragraphs.insert(offset, head);
            }
            paragraphs
        })
        .collect();
    let frames = vec![PageBandFrame::from_height(792.0); labels.len()];
    classify_running_margin_regions(&mut pages, &frames, false, false, None);
    pages
        .iter()
        .zip(labels)
        .map(|(page, heads)| heads.map(|_| page[0].is_page_furniture))
        .collect()
}

/// A label that twice heads one page is one page of evidence, not two: it repeats on no other page,
/// so it is the title of its section and stays a heading.
#[test]
fn a_section_label_twice_on_one_page_is_not_a_repeat() {
    let twice: &[&str] = &["\u{a7} 2.1", "\u{a7} 2.1"];
    let outcomes = head_outcomes(&[
        Some(twice),
        Some(&["\u{a7} 2.2"]),
        Some(&["\u{a7} 2.3"]),
        Some(&["\u{a7} 2.4"]),
    ]);
    assert_eq!(outcomes, [Some(false), Some(false), Some(false), Some(false)]);
    let control = head_outcomes(&[
        Some(&["\u{a7} 2.1"]),
        Some(&["\u{a7} 2.1"]),
        Some(&["\u{a7} 2.3"]),
        Some(&["\u{a7} 2.4"]),
    ]);
    assert_eq!(
        control,
        [Some(true), Some(true), Some(false), Some(false)],
        "control: the same label on two pages is a repeat"
    );
}

/// Two labels that differ only in the spacing between their words are the same label.
#[test]
fn a_section_label_with_irregular_spacing_repeats_the_label_with_regular_spacing() {
    let outcomes = head_outcomes(&[Some(&["\u{a7} 2.1"]), Some(&["\u{a7}  2.1"]), Some(&["\u{a7} 2.2"])]);
    assert_eq!(outcomes, [Some(true), Some(true), Some(false)]);
}

/// A label on two of four pages is a running head only when it stands on every body page: the
/// pages without a head show no running line, so the label stays the title of its section.
#[test]
fn a_section_label_on_two_of_four_pages_stays_a_heading() {
    let outcomes = head_outcomes(&[Some(&["\u{a7} 2.1"]), Some(&["\u{a7} 2.1"]), None, None]);
    assert_eq!(outcomes, [Some(false), Some(false), None, None]);
}

/// A head label that the same page repeats in its body is dropped from the head: the body still
/// holds the words. A label that another page's body repeats is no reason to drop this head.
#[test]
fn a_section_label_in_the_head_is_dropped_when_the_page_body_repeats_it() {
    let mut pages: Vec<Vec<PdfParagraph>> = (0..4)
        .map(|page| {
            let label = format!("\u{a7} 2.{}", page + 1);
            let mut paragraphs = running_page(&label, true, page);
            if page != 2 {
                let mut body_label = outline_para(&label);
                body_label.heading_level = Some(2);
                body_label.block_bbox = Some((50.0, 300.0, 200.0, 320.0));
                paragraphs.push(body_label);
            }
            paragraphs
        })
        .collect();
    classify_running_margin_regions(&mut pages, &[PageBandFrame::from_height(792.0); 4], false, false, None);
    for page in [0, 1, 3] {
        assert_eq!(
            pages[page][0].layout_class,
            Some(LayoutHintClass::PageHeader),
            "page {page}"
        );
        assert_eq!(
            pages[page][2].heading_level,
            Some(2),
            "page {page}: the body label stays"
        );
    }
    assert_eq!(
        pages[2][0].heading_level,
        Some(2),
        "page 2: no body label repeats this head"
    );
    assert_eq!(pages[2][0].layout_class, None);
}

/// Each line of a column of text continues into the lines above and below it. A heading that
/// shares a baseline with a line of each of two such columns is a heading, not one cell of a row.
#[test]
fn a_section_sign_heading_beside_columns_of_text_stays_a_heading() {
    let heading_map = vec![(14.0, Some(2)), (11.0, None)];
    let text = |text: &str, x: f32, y: f32| {
        let mut segment = seg_at(text, x, y, 11.0, false);
        segment.width = 150.0;
        segment
    };
    let mut label = seg_at("\u{a7} 12", 72.0, 498.0, 14.0, false);
    label.width = 50.0;
    label.is_bold = true;
    let segments = vec![
        label,
        text("The committee shall publish the summary", 250.0, 498.0),
        text("tables each quarter and keep a copy.", 250.0, 484.0),
        text("Members may inspect every report held", 430.0, 498.0),
        text("by the office during working hours.", 430.0, 484.0),
    ];
    let gaps = compute_paragraph_gap_ys(&segments);
    let paragraphs = blocks_to_paragraphs(segments, &heading_map, &gaps);
    let columns: Vec<usize> = paragraphs
        .iter()
        .filter(|paragraph| !paragraph_text_raw(paragraph).contains('\u{a7}'))
        .map(|paragraph| paragraph.lines.len())
        .collect();
    assert_eq!(columns, [2, 2], "each column is one paragraph of two lines");
    let heading = paragraphs
        .iter()
        .find(|paragraph| paragraph_text_raw(paragraph).trim() == "\u{a7} 12")
        .expect("label paragraph");
    assert_eq!(heading.heading_level, Some(2), "a heading beside two columns of text");
}

/// A line of body text in an 11 pt font, as wide as its letters.
fn text_at(text: &str, x: f32, y: f32) -> SegmentData {
    let mut segment = seg_at(text, x, y, 11.0, false);
    segment.width = 5.5 * text.chars().count() as f32;
    segment
}

/// A section label in the 14 pt bold font of a heading.
fn label_at(text: &str, x: f32, y: f32) -> SegmentData {
    let mut segment = seg_at(text, x, y, 14.0, false);
    segment.width = 7.0 * text.chars().count() as f32;
    segment.is_bold = true;
    segment
}

/// The bold header row of a table: one cell for each `(x, text)`.
fn header_row(cells: &[(f32, &str)], y: f32) -> Vec<SegmentData> {
    cells
        .iter()
        .map(|&(x, text)| {
            let mut segment = text_at(text, x, y);
            segment.is_bold = true;
            segment
        })
        .collect()
}

/// A justified column of lines 14 pt apart whose first line stands on `top`, indented by `indent`.
fn column(lines: &[&str], x: f32, top: f32, indent: f32) -> Vec<SegmentData> {
    let width = lines
        .iter()
        .map(|text| 5.5 * text.chars().count() as f32)
        .fold(0.0, f32::max);
    lines
        .iter()
        .enumerate()
        .map(|(row, text)| {
            let indent = if row == 0 { indent } else { 0.0 };
            let mut segment = text_at(text, x + indent, top - 14.0 * row as f32);
            segment.width = width - indent;
            segment
        })
        .collect()
}

fn section_sign_paragraphs(segments: Vec<SegmentData>) -> Vec<PdfParagraph> {
    let heading_map = vec![(14.0, Some(2)), (11.0, None)];
    let gaps = compute_paragraph_gap_ys(&segments);
    blocks_to_paragraphs(segments, &heading_map, &gaps)
}

fn paragraph_with_text<'a>(paragraphs: &'a [PdfParagraph], text: &str) -> &'a PdfParagraph {
    paragraphs
        .iter()
        .find(|paragraph| paragraph_text_whitespace_collapsed(paragraph) == text)
        .unwrap_or_else(|| {
            let texts: Vec<String> = paragraphs.iter().map(paragraph_text_whitespace_collapsed).collect();
            panic!("no paragraph reads {text:?}: {texts:?}")
        })
}

/// Two columns of text, set at x 250 and x 430 so that one gutter parts them.
const LEFT_COLUMN: [&str; 4] = [
    "The committee shall publish",
    "the tables each quarter",
    "and keep a copy of it",
    "for the period set out",
];
const RIGHT_COLUMN: [&str; 4] = [
    "Members may inspect every",
    "report held by the office",
    "during the working hours",
    "of the day on request",
];

/// The cells of a table hold whole phrases as often as single words. A label between two cells of
/// five words or more is one cell of its row all the same: no cell continues into a column.
#[test]
fn a_section_sign_cell_beside_cells_of_many_words_is_not_a_heading() {
    let mut segments = header_row(&[(72.0, "Item"), (250.0, "Section"), (400.0, "Date")], 520.0);
    for (y, item, label, note) in [
        (
            506.0,
            "Notice of intent to file",
            "\u{a7} 12",
            "Filed on the fourth of May",
        ),
        (
            492.0,
            "Notice of final closing day",
            "\u{a7} 13",
            "Closed on the ninth of June",
        ),
    ] {
        segments.extend([
            text_at(item, 72.0, y),
            label_at(label, 250.0, y),
            text_at(note, 330.0, y),
        ]);
    }
    let paragraphs = section_sign_paragraphs(segments);
    for label in ["\u{a7} 12", "\u{a7} 13"] {
        assert_eq!(
            paragraph_with_text(&paragraphs, label).heading_level,
            None,
            "{label:?} is a cell of its row"
        );
    }
}

/// A table without ruling lines can arrive with the last cell of one row and the first cell of the
/// next row in one paragraph. Its two lines stand at different places across the page, so each is
/// a row line, and the label of the middle row, whose two neighbours are such paragraphs, is a cell.
#[test]
fn a_section_sign_cell_between_rows_joined_across_the_page_is_not_a_heading() {
    let mut segments = header_row(&[(72.0, "Item"), (200.0, "Reference"), (330.0, "Note")], 520.0);
    for (row, (item, label, note)) in [
        ("A", "\u{a7} 12", "Filed"),
        ("B", "\u{a7} 13", "Open"),
        ("C", "\u{a7} 14", "Closed"),
    ]
    .into_iter()
    .enumerate()
    {
        let y = 498.0 - 22.0 * row as f32;
        segments.extend([
            text_at(item, 72.0, y),
            label_at(label, 200.0, y),
            text_at(note, 330.0, y),
        ]);
    }
    let paragraphs = section_sign_paragraphs(segments);
    for joined in ["Filed B", "Open C"] {
        assert_eq!(
            paragraph_with_text(&paragraphs, joined).lines.len(),
            2,
            "{joined:?} joins two rows in one paragraph"
        );
    }
    for label in ["\u{a7} 12", "\u{a7} 13", "\u{a7} 14"] {
        assert_eq!(
            paragraph_with_text(&paragraphs, label).heading_level,
            None,
            "{label:?} is a cell of its row"
        );
    }
}

/// A note cell that wraps over two lines is a column of its own, but the item cell on the other
/// side of the label stands as a row line, and one row line beside the label makes it a cell.
#[test]
fn a_section_sign_cell_beside_a_wrapped_cell_is_not_a_heading() {
    let mut segments = header_row(&[(72.0, "Item"), (200.0, "Section"), (330.0, "Note")], 520.0);
    for (y, item, label, note) in [
        (
            498.0,
            "A",
            "\u{a7} 12",
            ["Filed on the fourth of May", "after the second hearing"],
        ),
        (
            462.0,
            "B",
            "\u{a7} 13",
            ["Closed on the ninth of June", "after the final hearing"],
        ),
    ] {
        segments.extend([text_at(item, 72.0, y), label_at(label, 200.0, y)]);
        segments.extend(column(&note, 330.0, y, 0.0));
    }
    let paragraphs = section_sign_paragraphs(segments);
    assert_eq!(
        paragraph_with_text(&paragraphs, "Filed on the fourth of May after the second hearing")
            .lines
            .len(),
        2,
        "the note wraps over two lines"
    );
    for label in ["\u{a7} 12", "\u{a7} 13"] {
        assert_eq!(
            paragraph_with_text(&paragraphs, label).heading_level,
            None,
            "{label:?} is a cell of its row"
        );
    }
}

/// The first line of a paragraph is often indented. It still overlaps the line under it across the
/// page, so it continues into its column and the heading beside it stays a heading.
#[test]
fn a_section_sign_heading_beside_columns_with_an_indented_first_line_stays_a_heading() {
    let mut segments = vec![label_at("\u{a7} 12", 72.0, 498.0)];
    segments.extend(column(&LEFT_COLUMN, 250.0, 498.0, 12.0));
    segments.extend(column(&RIGHT_COLUMN, 430.0, 498.0, 12.0));
    let paragraphs = section_sign_paragraphs(segments);
    assert_eq!(
        paragraph_with_text(&paragraphs, &LEFT_COLUMN.join(" ")).lines.len(),
        4,
        "the left column is one paragraph"
    );
    assert_eq!(
        paragraph_with_text(&paragraphs, &RIGHT_COLUMN.join(" ")).lines.len(),
        4,
        "the right column is one paragraph"
    );
    assert_eq!(
        paragraph_with_text(&paragraphs, "\u{a7} 12").heading_level,
        Some(2),
        "a heading beside two indented columns"
    );
}

/// A heading can stand on the baseline of the last line of two columns that start above it. That
/// line has no line after it, and the line before it continues the column.
#[test]
fn a_section_sign_heading_on_the_last_line_of_two_columns_stays_a_heading() {
    let mut segments = column(&LEFT_COLUMN, 250.0, 540.0, 0.0);
    segments.extend(column(&RIGHT_COLUMN, 430.0, 540.0, 0.0));
    segments.push(label_at("\u{a7} 12", 72.0, 498.0));
    let paragraphs = section_sign_paragraphs(segments);
    assert_eq!(
        paragraph_with_text(&paragraphs, &LEFT_COLUMN.join(" ")).lines.len(),
        4,
        "the left column is one paragraph"
    );
    assert_eq!(
        paragraph_with_text(&paragraphs, &RIGHT_COLUMN.join(" ")).lines.len(),
        4,
        "the right column is one paragraph"
    );
    assert_eq!(
        paragraph_with_text(&paragraphs, "\u{a7} 12").heading_level,
        Some(2),
        "a heading on the last line of two columns"
    );
}

/// A paragraph whose lines stand at `(x, width, baseline)`, each line one segment of `text`.
fn placed_paragraph(text: &str, lines: &[(f32, f32, f32)]) -> PdfParagraph {
    let mut paragraph = outline_para(text);
    paragraph.lines = lines
        .iter()
        .map(|&(x, width, baseline)| {
            let mut segment = seg_at(text, x, baseline, 11.0, false);
            segment.width = width;
            PdfLine {
                segments: vec![segment],
                native_scripts: Vec::new(),
                baseline_y: Some(baseline),
                dominant_font_size: 11.0,
                is_bold: false,
                is_monospace: false,
                end: Default::default(),
            }
        })
        .collect();
    paragraph
}

/// The heading level a label at x 200 on baseline 498 keeps among the given paragraphs.
fn label_level_among(others: Vec<PdfParagraph>) -> Option<u8> {
    label_level_at(200.0, others)
}

/// The heading level a label at `x` on baseline 498 keeps among the given paragraphs.
fn label_level_at(x: f32, others: Vec<PdfParagraph>) -> Option<u8> {
    let mut label = placed_paragraph("\u{a7} 12", &[(x, 30.0, 498.0)]);
    label.heading_level = Some(2);
    let mut paragraphs = vec![label];
    paragraphs.extend(others);
    demote_section_label_cells(&mut paragraphs);
    paragraphs[0].heading_level
}

/// One cell of a row on `baseline` for each `(x, text)`.
fn placed_row(cells: &[(f32, &str)], baseline: f32) -> Vec<PdfParagraph> {
    cells
        .iter()
        .map(|&(x, text)| placed_paragraph(text, &[(x, 30.0, baseline)]))
        .collect()
}

/// The heading level the label keeps beside the given paragraphs, under a header row whose
/// columns start at x 72, 200 and 330.
fn label_level_beside(neighbours: Vec<PdfParagraph>) -> Option<u8> {
    let mut others = placed_row(&[(72.0, "Item"), (200.0, "Section"), (330.0, "Note")], 520.0);
    others.extend(neighbours);
    label_level_among(others)
}

/// A line on the label's baseline is one within the baseline tolerance on either side, and one
/// paragraph counts once however many of its lines stand there.
#[test]
fn a_section_sign_cell_counts_each_paragraph_on_its_baseline_once() {
    let tolerance = INLINE_STYLE_BASELINE_TOLERANCE;
    assert_eq!(
        label_level_beside(vec![
            placed_paragraph("A", &[(72.0, 10.0, 498.0 - tolerance)]),
            placed_paragraph("Filed", &[(330.0, 30.0, 498.0 + tolerance)]),
        ]),
        None,
        "a cell on each edge of the tolerance"
    );
    assert_eq!(
        label_level_beside(vec![
            placed_paragraph("A", &[(72.0, 10.0, 498.0 - 2.0 * tolerance)]),
            placed_paragraph("Filed", &[(330.0, 30.0, 498.0 + tolerance)]),
        ]),
        Some(2),
        "control: a line past the tolerance is on another baseline"
    );
    assert_eq!(
        label_level_beside(vec![placed_paragraph(
            "A Filed",
            &[(72.0, 10.0, 498.0), (330.0, 30.0, 498.0)]
        )]),
        Some(2),
        "one paragraph with two lines on the baseline is one neighbour"
    );
}

/// A row line has no line next to it in its paragraph that overlaps it across the page. Lines that
/// only touch do not overlap.
#[test]
fn a_row_line_has_no_overlapping_line_before_or_after_it() {
    let lines = |spans: &[(f32, f32)]| {
        let rows: Vec<(f32, f32, f32)> = spans
            .iter()
            .enumerate()
            .map(|(row, &(x, width))| (x, width, 498.0 - 14.0 * row as f32))
            .collect();
        placed_paragraph("cell", &rows).lines
    };
    assert!(is_row_line(&lines(&[(72.0, 40.0)]), 0), "a line alone");
    assert!(
        is_row_line(&lines(&[(330.0, 40.0), (72.0, 40.0)]), 1),
        "the next row's first cell after the last cell of a row"
    );
    assert!(
        is_row_line(&lines(&[(72.0, 40.0), (112.0, 40.0)]), 0),
        "a line that ends where the next one starts"
    );
    assert!(
        !is_row_line(&lines(&[(162.0, 100.0), (150.0, 120.0)]), 0),
        "the indented first line of a column"
    );
    assert!(
        !is_row_line(&lines(&[(150.0, 120.0), (150.0, 100.0)]), 1),
        "the last line of a column"
    );
    assert!(
        !is_row_line(&lines(&[(150.0, 120.0), (150.0, 120.0), (150.0, 120.0)]), 1),
        "a middle line of a column"
    );
}

/// The heading level the label keeps between the cells `A` at x 72 and `Filed` at x 330 on its
/// baseline, with one placed row for each `(cells, baseline)`.
fn label_level_with_rows(rows: &[(&[(f32, &str)], f32)]) -> Option<u8> {
    let mut others = placed_row(&[(72.0, "A"), (330.0, "Filed")], 498.0);
    for &(cells, baseline) in rows {
        others.extend(placed_row(cells, baseline));
    }
    label_level_among(others)
}

/// A cell stands in a column of rows: the nearest row above or below in the label's column holds
/// a line that starts where one of the label's neighbours starts. Without such a row the label
/// stays a heading.
#[test]
fn a_section_sign_cell_needs_a_row_that_lines_up_with_it_and_its_neighbours() {
    let with_rows = label_level_with_rows;
    // Left edges within one point start one column; the cases below pin that width. ~keep
    let tolerance = 1.0;
    let columns_of_text = vec![
        placed_paragraph(
            "Left column",
            &[
                (72.0, 100.0, 512.0),
                (72.0, 100.0, 498.0),
                (72.0, 100.0, 484.0),
                (72.0, 100.0, 470.0),
            ],
        ),
        placed_paragraph(
            "Right column",
            &[
                (330.0, 100.0, 512.0),
                (330.0, 100.0, 498.0),
                (330.0, 100.0, 484.0),
                (330.0, 100.0, 470.0),
            ],
        ),
        placed_paragraph("Text under the heading", &[(200.0, 100.0, 470.0)]),
    ];
    assert_eq!(
        label_level_among(columns_of_text),
        Some(2),
        "lines of text columns that line up with the row below are not cells"
    );
    assert_eq!(
        with_rows(&[(&[(200.0, "Section"), (72.0, "Item")], 520.0)]),
        None,
        "a row above"
    );
    assert_eq!(
        with_rows(&[(&[(200.0, "\u{a7} 13"), (330.0, "Open")], 476.0)]),
        None,
        "a row below"
    );
    assert_eq!(with_rows(&[]), Some(2), "no other row");
    let contents_rows = |rows: &[(&[(f32, &str)], f32)]| {
        let mut others = placed_row(&[(330.0, "Filed"), (520.0, "14")], 498.0);
        for &(cells, baseline) in rows {
            others.extend(placed_row(cells, baseline));
        }
        label_level_among(others)
    };
    assert_eq!(
        contents_rows(&[]),
        Some(2),
        "a contents row whose title and page number stand as one line each"
    );
    assert_eq!(
        contents_rows(&[(&[(72.0, "Contents")], 540.0)]),
        Some(2),
        "a contents row under a title that starts in no column of the row"
    );
    assert_eq!(
        contents_rows(&[(&[(200.0, "\u{a7} 13"), (330.0, "Closed"), (520.0, "18")], 476.0)]),
        None,
        "control: a second row of the same columns makes the rows a table"
    );
    assert_eq!(
        with_rows(&[(&[(200.0, "Section")], 520.0)]),
        Some(2),
        "a row with no line under a neighbour"
    );
    assert_eq!(
        with_rows(&[(&[(72.0, "Item"), (330.0, "Note")], 520.0)]),
        Some(2),
        "a row with no line under the label"
    );
    assert_eq!(
        with_rows(&[(&[(200.0 + tolerance, "Section"), (72.0 - tolerance, "Item")], 520.0)]),
        None,
        "edges within the tolerance start one column"
    );
    assert_eq!(
        with_rows(&[(&[(200.0 + 2.0 * tolerance, "Section"), (72.0, "Item")], 520.0)]),
        Some(2),
        "control: a line past the tolerance from the label"
    );
    assert_eq!(
        with_rows(&[(&[(200.0 + 1.5 * tolerance, "Section"), (72.0, "Item")], 520.0)]),
        Some(2),
        "control: a line in the next bucket of the column index but past the tolerance"
    );
    assert_eq!(
        with_rows(&[(&[(200.0, "Section"), (72.0 + 2.0 * tolerance, "Item")], 520.0)]),
        Some(2),
        "control: a line past the tolerance from the neighbour"
    );
}

/// Only the nearest row on each side of the label in its column confirms a cell. A row farther
/// away that lines up with the neighbours does not, whether it sits in the same bucket of the
/// column index as the nearer row or in the bucket next to it.
#[test]
fn a_section_sign_cell_is_confirmed_by_the_nearest_row_above_or_below_only() {
    let with_rows = label_level_with_rows;
    let aligned: &[(f32, &str)] = &[(200.0, "Section"), (72.0, "Item")];
    for (far, side) in [(542.0, "above"), (454.0, "below")] {
        assert_eq!(
            with_rows(&[(aligned, far)]),
            None,
            "control: the far row {side} alone makes the label a cell"
        );
    }
    for (near, far, side) in [(520.0, 542.0, "above"), (476.0, 454.0, "below")] {
        for (x, bucket) in [(200.0, "the same bucket"), (199.5, "the next bucket")] {
            assert_eq!(
                with_rows(&[(&[(x, "Title")], near), (aligned, far)]),
                Some(2),
                "a near row {side} in {bucket} that does not line up decides"
            );
        }
    }
}

/// Scaling fixture: many labels share one baseline with many lines of text columns and no line
/// that stands as a row. The running count of row lines tells each label from a cell with two
/// binary searches. With a scan of the baseline for each label and a list of every neighbour,
/// this page costs labels times lines times neighbours: 400 × 4,400 × 4,400 steps.
#[test]
fn many_section_labels_on_a_baseline_of_text_columns_stay_headings() {
    const COLUMNS: usize = 4000;
    const LABELS: usize = 400;
    let column_lines = |x: f32| [(x, 30.0, 498.0), (x, 30.0, 484.0)];
    let mut paragraphs: Vec<PdfParagraph> = (0..LABELS)
        .map(|label| {
            let x = -40.0 * (label as f32 + 1.0);
            let mut paragraph = placed_paragraph("\u{a7} 12", &column_lines(x));
            paragraph.heading_level = Some(2);
            paragraph
        })
        .collect();
    paragraphs.extend((0..LABELS).map(|label| {
        let x = -40.0 * (label as f32 + 1.0);
        placed_paragraph("The text below the label", &[(x, 30.0, 440.0)])
    }));
    paragraphs
        .extend((0..COLUMNS).map(|column| placed_paragraph("text of a column", &column_lines(40.0 * column as f32))));
    demote_section_label_cells(&mut paragraphs);
    assert!(
        paragraphs[..LABELS]
            .iter()
            .all(|paragraph| paragraph.heading_level == Some(2)),
        "no label beside text columns is a cell"
    );
}

/// Scaling fixture for the search of the rows beside a label: 100,000 first lines of other
/// paragraphs stand on the label's baseline in the label's column, half a little above it and half
/// a little below, with one row far below and one far above. Both scans must start past the whole
/// run, so a page of labels on that baseline does not read the run once for each label.
#[test]
fn the_scans_for_the_rows_beside_a_label_start_past_the_run_on_its_baseline() {
    const RUN: usize = 100_000;
    let tolerance = INLINE_STYLE_BASELINE_TOLERANCE;
    let left = 200.0_f32;
    let mut bucket: Vec<(i64, f32, f32)> = (0..RUN)
        .map(|entry| {
            let offset = 0.5 * tolerance * (entry % 3) as f32;
            let baseline = if entry % 2 == 0 { 498.0 - offset } else { 498.0 + offset };
            (column_key(left), baseline, left)
        })
        .collect();
    bucket.push((column_key(left), 520.0, left));
    bucket.push((column_key(left), 476.0, left));
    bucket.sort_by(|a, b| a.1.total_cmp(&b.1));
    let (below, above) = row_scan_bounds(&bucket, 498.0);
    assert_eq!(
        below, 1,
        "the backward scan starts below the whole run: only the row at 476 is left"
    );
    assert_eq!(
        above,
        RUN + 1,
        "the forward scan starts above the whole run: only the row at 520 is left"
    );
    assert_eq!(
        rows_beside_in_column(&bucket, left, 498.0),
        [Some(476.0), Some(520.0)],
        "the nearest rows past the run"
    );
}

/// Scaling fixture for the reading of a baseline: a row of 2,000 section labels, each in the
/// column of one cell above it and one cell below it. All labels share their baseline and their
/// rows, so the lines of the baseline are read once for all of them, not once for each label.
#[test]
fn the_labels_of_one_row_share_one_reading_of_their_baseline() {
    const LABELS: usize = 2_000;
    let x = |column: usize| 40.0 * column as f32;
    let mut paragraphs: Vec<PdfParagraph> = (0..LABELS)
        .map(|column| {
            let mut label = placed_paragraph("\u{a7} 12", &[(x(column), 30.0, 498.0)]);
            label.heading_level = Some(2);
            label
        })
        .collect();
    paragraphs.extend((0..LABELS).map(|column| placed_paragraph("Above", &[(x(column), 30.0, 520.0)])));
    paragraphs.extend((0..LABELS).map(|column| placed_paragraph("Below", &[(x(column), 30.0, 476.0)])));
    let mut readings = RowReadings::default();
    demote_section_label_cells_with(&mut paragraphs, &mut readings);
    assert!(
        paragraphs[..LABELS]
            .iter()
            .all(|paragraph| paragraph.heading_level.is_none()),
        "every label of the row is one cell of it"
    );
    assert_eq!(
        (readings.row_lefts.len(), readings.readings.len()),
        (2, 1),
        "two lists of row edges and one reading of the baseline serve all {LABELS} labels"
    );
}

#[test]
fn shared_row_with_distinct_opposite_rows_retains_linear_space() {
    const LABELS: usize = 128;
    let x = |column: usize| 40.0 * column as f32;
    for spacing in [2.0, 0.01] {
        let mut paragraphs: Vec<_> = (0..LABELS)
            .map(|column| label_at_baseline("\u{a7} 12", x(column), 498.0))
            .collect();
        paragraphs.extend((0..LABELS).map(|column| placed_paragraph("Below", &[(x(column), 30.0, 476.0)])));
        paragraphs.extend((0..LABELS).map(|column| {
            let above = 520.0 + spacing * column as f32;
            placed_paragraph("Above", &[(x(column), 30.0, above)])
        }));
        let mut readings = RowReadings::default();
        demote_section_label_cells_with(&mut paragraphs, &mut readings);
        assert!(paragraphs[..LABELS].iter().all(|label| label.heading_level.is_none()));
        assert_eq!(readings.readings.len(), LABELS);
        let retained: usize = readings.row_lefts.values().map(|edges| edges.len()).sum();
        assert_eq!(retained, readings.retained_edges);
        let overflow: usize = readings.overflow.iter().map(|(_, edges)| edges.len()).sum();
        assert!(readings.overflow.len() <= 2);
        assert!(retained + overflow <= 3 * paragraphs.len());
        if spacing == 2.0 {
            assert_eq!(retained, 2 * LABELS);
        }
        assert!(
            retained <= paragraphs.len(),
            "retained {retained} edges for {} lines at spacing {spacing}",
            paragraphs.len()
        );
    }
}

#[test]
fn saturated_cache_sorts_repeated_neighbour_windows_only_once() {
    let mut lines = Vec::new();
    for baseline in [10.0, 10.4, 10.8, 14.0, 16.0, 18.0, 20.0, 20.4, 20.8] {
        let count = if (14.0..=18.0).contains(&baseline) { 3 } else { 128 };
        for column in 0..count {
            lines.push(CellRuleLine {
                baseline,
                left: (count - column) as f32 * 40.0,
                paragraph: lines.len(),
                is_row: true,
                starts_paragraph: true,
            });
        }
    }
    let mut readings = RowReadings::default();
    let first = baseline_window(&lines, 14.0);
    readings.read(&lines, first, [Some(10.4), Some(20.4)]);
    assert_eq!(lines.len() - readings.retained_edges, 9);
    for baseline in [14.0, 16.0, 18.0] {
        let window = baseline_window(&lines, baseline);
        let label = window.start;
        let reading = readings.read(&lines, window, [Some(10.8), Some(20.0)]);
        assert!(reading.is_cell_beside(label));
    }
    assert_eq!(readings.readings.len(), 4);
    assert_eq!(readings.overflow.len(), 2);
    assert_eq!(readings.sorted_windows, 4, "each distinct neighbour window sorts once");
}

/// A label whose first line stands at `x` and whose later lines stand at `later`, all on `baseline`.
/// Each line holds one piece of the label, so the paragraph reads `\u{a7} 2 -3` and is one label.
fn label_of_lines(x: f32, later: &[f32], baseline: f32) -> PdfParagraph {
    let mut lines = vec![(x, 30.0, baseline)];
    lines.extend(later.iter().map(|&x| (x, 30.0, baseline)));
    let mut label = placed_paragraph("\u{a7} 2", &lines);
    for line in label.lines.iter_mut().skip(1) {
        line.segments[0].text = "-3".to_string();
    }
    label.heading_level = Some(2);
    label
}

fn heading_levels(mut paragraphs: Vec<PdfParagraph>, count: usize) -> Vec<Option<u8>> {
    demote_section_label_cells(&mut paragraphs);
    paragraphs[..count]
        .iter()
        .map(|paragraph| paragraph.heading_level)
        .collect()
}

fn label_at_baseline(text: &str, x: f32, baseline: f32) -> PdfParagraph {
    let mut label = placed_paragraph(text, &[(x, 30.0, baseline)]);
    label.heading_level = Some(2);
    label
}

/// Two labels on one baseline share the baseline and the cells beside it, but each has the rows of
/// its own column. The rows above the first one hold lines that start where the cell `Section`
/// starts, and the rows above the second hold none, so only the first is one cell of a row.
#[test]
fn labels_on_one_baseline_read_the_rows_of_their_own_column() {
    let mut paragraphs = vec![
        label_at_baseline("\u{a7} 1", 100.0, 500.0),
        label_at_baseline("\u{a7} 2", 300.0, 500.0),
    ];
    paragraphs.extend(placed_row(&[(200.0, "Section"), (400.0, "Filed")], 500.0));
    paragraphs.extend(placed_row(&[(100.0, "Item"), (200.0, "Section")], 520.0));
    paragraphs.extend(placed_row(&[(300.0, "Item"), (350.0, "Section")], 540.0));
    assert_eq!(
        heading_levels(paragraphs, 2),
        vec![None, Some(2)],
        "the first label has a line of its row beside its neighbour, the second has none"
    );
}

/// Two labels whose baselines differ by less than the tolerance read the lines of their own
/// windows: the line at 500.8 is within the tolerance of the second label only. The first label
/// has one neighbour, so it stays a heading.
#[test]
fn labels_on_baselines_that_reach_different_lines_read_their_own_window() {
    let mut paragraphs = vec![
        label_at_baseline("\u{a7} 1", 100.0, 500.0),
        label_at_baseline("\u{a7} 2", 100.3, 500.4),
        placed_paragraph("Filed", &[(400.0, 30.0, 500.8)]),
    ];
    paragraphs.extend(placed_row(&[(100.0, "Item")], 520.0));
    assert_eq!(
        heading_levels(paragraphs, 2),
        vec![Some(2), None],
        "the second label has two neighbours and the first label has one"
    );
}

/// The paragraphs on the baseline come in the order of the page. The label's own lines start the
/// order, so a cell beside it that comes last must still be read, and the label's own paragraph
/// counts once however many lines of it line up with the rows.
#[test]
fn a_label_with_two_lines_that_line_up_still_reads_the_cell_after_it() {
    let rows = || placed_row(&[(100.0, "Item"), (200.0, "Section"), (250.0, "Note")], 520.0);
    let build = |last_cell_at: f32| {
        let mut paragraphs = vec![label_of_lines(100.0, &[200.0], 500.0)];
        paragraphs.extend(placed_row(&[(300.0, "A"), (400.0, "B"), (last_cell_at, "C")], 500.0));
        paragraphs.extend(rows());
        paragraphs
    };
    assert_eq!(
        heading_levels(build(250.0), 1),
        vec![None],
        "the last cell lines up with a row and makes the label one cell"
    );
    assert_eq!(
        heading_levels(build(270.0), 1),
        vec![Some(2)],
        "no neighbour lines up with a row: the two lines of the label do not make it a cell"
    );
}

/// A line without glyphs has no left edge and takes no part in the rule, also when it belongs to
/// the label: it must not cancel a row line of a neighbour in the count of row lines.
#[test]
fn a_label_line_without_glyphs_does_not_hide_a_row_line_beside_the_label() {
    let mut label = placed_paragraph("\u{a7} 12", &[(200.0, 30.0, 498.0)]);
    let mut empty = label.lines[0].clone();
    empty.segments.clear();
    label.lines.push(empty);
    label.heading_level = Some(2);
    let mut paragraphs = vec![label];
    paragraphs.extend(placed_row(&[(72.0, "A")], 498.0));
    paragraphs.push(placed_paragraph(
        "Filed and kept",
        &[(330.0, 60.0, 498.0), (330.0, 60.0, 484.0)],
    ));
    paragraphs.extend(placed_row(&[(72.0, "B"), (200.0, "\u{a7} 13")], 476.0));
    demote_section_label_cells(&mut paragraphs);
    assert_eq!(paragraphs[0].heading_level, None);
}

/// A heading can stand between two side notes on its baseline. No other row of the page lines up
/// with the heading and the notes, so it stays a heading, also above a column of text that starts
/// where the heading starts. When a row below repeats the notes' column, the label is a cell.
#[test]
fn a_section_sign_heading_between_side_notes_stays_a_heading() {
    let with_text_below = |x: f32, below: Vec<PdfParagraph>| {
        let mut others = placed_row(&[(20.0, "Amended"), (530.0, "Note 4")], 498.0);
        others.push(placed_paragraph(
            "The committee shall publish the tables each quarter and keep a copy",
            &[(x, 300.0, 470.0), (x, 300.0, 456.0), (x, 300.0, 442.0)],
        ));
        others.extend(below);
        label_level_at(x, others)
    };
    for x in [150.0, 72.0] {
        assert_eq!(
            with_text_below(x, Vec::new()),
            Some(2),
            "a heading at x {x} between side notes"
        );
    }
    assert_eq!(
        with_text_below(150.0, placed_row(&[(20.0, "Repealed")], 470.0)),
        None,
        "control: a row below that starts under a note and under the label makes the label a cell"
    );
}

/// A label that heads one page and that the body of the page repeats is dropped from the head only
/// as a running head: the shape must head every page with body text. When the other pages show no
/// head, the label is the title of its section and keeps its place.
#[test]
fn a_head_label_that_its_page_repeats_stays_when_the_other_pages_have_no_head() {
    let mut pages: Vec<Vec<PdfParagraph>> = (0..4).map(|page| running_page("\u{a7} 2.1", page == 0, page)).collect();
    let mut body_label = outline_para("\u{a7} 2.1");
    body_label.heading_level = Some(2);
    body_label.block_bbox = Some((50.0, 300.0, 200.0, 320.0));
    pages[0].push(body_label);
    classify_running_margin_regions(&mut pages, &[PageBandFrame::from_height(792.0); 4], false, false, None);
    assert_eq!(pages[0][0].heading_level, Some(2), "the head stays a heading");
    assert!(!pages[0][0].is_page_furniture);
    assert_eq!(pages[0][0].layout_class, None);
    assert_eq!(pages[0][2].heading_level, Some(2), "the body label stays");
}

fn page_with_foot_label(label: &str, with_label: bool, page: usize) -> Vec<PdfParagraph> {
    let mut paragraphs = running_page("", false, page);
    if with_label {
        let mut foot = outline_para(label);
        foot.heading_level = Some(2);
        foot.block_bbox = Some((50.0, 20.0, 400.0, 40.0));
        paragraphs.push(foot);
    }
    paragraphs
}

/// A label in the bottom margin is a page number when one stands in the bottom margin of every page
/// with body text, whatever its digits. A page that lacks one keeps the labels of the other pages.
#[test]
fn a_section_label_in_the_bottom_margin_is_a_page_number_only_when_every_page_has_one() {
    let mut numbered: Vec<Vec<PdfParagraph>> = (0..4)
        .map(|page| page_with_foot_label(&format!("\u{a7} {}", page + 3), true, page))
        .collect();
    classify_running_margin_regions(
        &mut numbered,
        &[PageBandFrame::from_height(792.0); 4],
        false,
        false,
        None,
    );
    for (index, page) in numbered.iter().enumerate() {
        assert_eq!(page[1].layout_class, Some(LayoutHintClass::PageFooter), "page {index}");
        assert_eq!(page[1].heading_level, None, "page {index}");
        assert!(page[1].is_page_furniture, "page {index}");
    }
    let mut gap: Vec<Vec<PdfParagraph>> = (0..4)
        .map(|page| page_with_foot_label(&format!("\u{a7} {}", page + 3), page != 2, page))
        .collect();
    classify_running_margin_regions(&mut gap, &[PageBandFrame::from_height(792.0); 4], false, false, None);
    for page in [0, 1, 3] {
        assert_eq!(
            gap[page][1].heading_level,
            Some(2),
            "page {page}: a label that skips a page stays"
        );
        assert!(!gap[page][1].is_page_furniture, "page {page}");
    }
}
