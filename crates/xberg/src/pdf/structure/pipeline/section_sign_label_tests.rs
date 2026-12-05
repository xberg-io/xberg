//! Tests of the section-sign label rules: the label shape, a label that is one cell of a row,
//! and a label that is a running head or a page number.

use super::tests::{outline_para, seg_at};
use super::*;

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
    ];
    stacked[2].width = 20.0;
    let gaps = compute_paragraph_gap_ys(&stacked);
    let stacked = blocks_to_paragraphs(stacked, &heading_map, &gaps);
    let two_lines = stacked
        .iter()
        .find(|paragraph| paragraph_text_raw(paragraph).trim().starts_with('\u{a7}'))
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

/// The lines of a column of text hold many words. A heading that shares a baseline with a line of
/// each of two such columns is a heading, not one cell of a row.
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
