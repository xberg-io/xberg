//! The lines of an OCR page that one of its tables prints leave the text, and every line in doubt stays.

use super::*;
use crate::pdf::structure::assembly::ocr_table_lines::without_printed_lines;
use crate::types::internal::InternalElement;
use crate::types::{OcrTableRead, Table, TableOcrRead};
use std::collections::HashSet;
use std::sync::Arc;

const NOTE: &str = "Posted at the lock house door";

/// A table in the box x 40 to 560, y 720 to 800, with the read behind it.
fn table(rows: &[&[&str]], inside: &[&str], outside: &[&str]) -> Table {
    let texts = |lines: &[&str]| lines.iter().map(|line| line.to_string()).collect();
    Table {
        cells: rows
            .iter()
            .map(|row| row.iter().map(|cell| cell.to_string()).collect())
            .collect(),
        ocr_read: TableOcrRead(Some(Arc::new(OcrTableRead {
            inside: texts(inside),
            outside: texts(outside),
            strays: Vec::new(),
            ..Default::default()
        }))),
        ..make_table_in_box("", 40.0, 560.0, 800.0)
    }
}

/// A block of an OCR page: its box runs from the table to the foot of the page, so the check of the
/// whole paragraph keeps it.
fn block(lines: &[&str]) -> PdfParagraph {
    let mut paragraph = make_paragraph_in_box("", 0.0, 40.0, 560.0);
    let line = paragraph.lines.remove(0);
    paragraph.lines = lines
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let mut line = line.clone();
            let y = 780.0 - 100.0 * index as f32;
            line.baseline_y = Some(y);
            let segment = &mut line.segments[0];
            (segment.x, segment.y, segment.baseline_y) = (50.0, y, y);
            (segment.width, segment.text) = (400.0, text.to_string());
            line
        })
        .collect();
    paragraph.block_bbox = Some((40.0, 20.0, 560.0, 790.0));
    paragraph.word_count = PdfParagraph::compute_word_count("", &paragraph.lines);
    paragraph
}

/// The page as the result prints it: the lines of the tables leave when the result is derived.
fn assemble(page: Vec<PdfParagraph>, tables: &[Table], frame: Option<Option<f32>>) -> InternalDocument {
    let mut document = assemble_until_the_result(page, tables, frame);
    crate::extraction::derive::take_out_table_lines(&mut document);
    document
}

/// The page as every step before the result reads it.
fn assemble_until_the_result(
    page: Vec<PdfParagraph>,
    tables: &[Table],
    frame: Option<Option<f32>>,
) -> InternalDocument {
    assemble_internal_document_with_inline_math(
        vec![page],
        tables,
        &[],
        None,
        &[],
        &Default::default(),
        false,
        &[frame],
        &[],
    )
}

/// The words that the page prints beside its tables.
fn text_beside(page: Vec<PdfParagraph>, tables: &[Table]) -> String {
    let document = assemble(page, tables, None);
    let printed = document
        .elements
        .iter()
        .filter(|element| !matches!(element.kind, ElementKind::Table { .. }));
    let words: Vec<&str> = printed.flat_map(|element| element.text.split_whitespace()).collect();
    words.join(" ")
}

const DUTY: &[&[&str]] = &[&["Name", "Hours\nworked", "Shift"], &["Ada", "38", "early"]];
const DUTY_LINES: &[&str] = &["Name Hours Shift", "worked", "Ada 38 early"];

const DUTY_OF_TWO: &[&[&str]] = &[
    &["Name", "Hours\nworked", "Shift"],
    &["Ada", "38", "early"],
    &["Ben", "40", "late"],
];
const DUTY_OF_TWO_LINES: &[&str] = &["Name Hours Shift", "worked", "Ada 38 early", "Ben 40 late"];

fn duty_block() -> PdfParagraph {
    block(&["Name Hours Shift", "worked", "Ada 38 early", NOTE])
}

/// The place of a word of the read, `length` bytes long, that stands at `destination` in a text.
fn source_span(occurrence: usize, length: usize, destination: usize) -> crate::types::internal::OcrSourceSpan {
    crate::types::internal::OcrSourceSpan {
        owner: InternalElement::text(ElementKind::Paragraph, "Ada", 0).id,
        occurrence,
        replacement: None,
        insertion: None,
        panel_order: None,
        source: 0..length,
        destination,
    }
}

#[test]
fn both_lines_of_a_two_line_title_cell_leave() {
    assert_eq!(
        text_beside(vec![duty_block()], &[table(DUTY, DUTY_LINES, &[NOTE])]),
        NOTE
    );
}

/// The check of a rebuilt page compares with this assembly of the page. It reads the page as without
/// the read of the table, so its answer is the same with and without the lines of the table.
#[test]
fn a_step_before_the_result_reads_the_page_with_every_line() {
    let page = vec![block(DUTY_LINES), block(&[NOTE])];
    let read = table(DUTY, DUTY_LINES, &[NOTE]);
    let unread = Table {
        ocr_read: TableOcrRead(None),
        ..read.clone()
    };
    let baseline = |table: Table| {
        crate::pdf::structure::assemble_internal_document_ref(
            std::slice::from_ref(&page),
            &[table],
            None,
            &[],
            &Default::default(),
        )
    };
    let (mut with_read, without) = (baseline(read), baseline(unread));
    let mut read_by_a_step = with_read.elements.clone();
    for element in &mut read_by_a_step {
        element.without_table_lines = None;
    }
    assert_eq!(read_by_a_step, without.elements);
    assert_eq!(
        crate::rendering::render_plain(&with_read),
        crate::rendering::render_plain(&without)
    );
    crate::extraction::derive::take_out_table_lines(&mut with_read);
    let beside = |document: &InternalDocument| {
        let printed = document
            .elements
            .iter()
            .filter(|element| !matches!(element.kind, ElementKind::Table { .. }));
        printed.map(|element| element.text.clone()).collect::<Vec<_>>()
    };
    assert_eq!(beside(&with_read), [NOTE]);
    assert_eq!(beside(&without).len(), 2);
}

/// A step that changed the text of a block or a table of the page keeps every line of the block.
#[test]
fn a_block_or_a_table_that_a_later_step_changed_keeps_its_lines() {
    let tables = [table(DUTY, DUTY_LINES, &[NOTE])];
    let untouched = assemble_until_the_result(vec![duty_block()], &tables, None);
    let block = untouched
        .elements
        .iter()
        .position(|element| !matches!(element.kind, ElementKind::Table { .. }))
        .expect("the page has a block");
    let text = |document: &InternalDocument| document.elements[block].text.clone();

    let mut other_text = untouched.clone();
    other_text.elements[block].text.push_str(" today");
    crate::extraction::derive::take_out_table_lines(&mut other_text);
    assert_eq!(text(&other_text), format!("{} today", text(&untouched)));

    let mut other_table = untouched.clone();
    other_table.tables[0].cells[1][1] = "83".to_string();
    crate::extraction::derive::take_out_table_lines(&mut other_table);
    assert_eq!(text(&other_table), text(&untouched));

    let mut no_table = untouched.clone();
    no_table.tables.clear();
    crate::extraction::derive::take_out_table_lines(&mut no_table);
    assert_eq!(text(&no_table), text(&untouched));

    let mut same = untouched.clone();
    crate::extraction::derive::take_out_table_lines(&mut same);
    assert_eq!(text(&same), NOTE);
}

/// The assembly decided with every table of the page, so one changed table of two keeps the lines.
#[test]
fn one_changed_table_of_two_keeps_the_lines() {
    let tables = [
        table(DUTY, DUTY_LINES, &[NOTE]),
        table(&[&["Pump", "7"], &["Valve", "9"]], &["Pump 7", "Valve 9"], &[NOTE]),
    ];
    let untouched = assemble_until_the_result(vec![duty_block()], &tables, None);
    let text = |mut document: InternalDocument| {
        crate::extraction::derive::take_out_table_lines(&mut document);
        let mut elements = document.elements.into_iter();
        let block = elements.find(|element| !matches!(element.kind, ElementKind::Table { .. }));
        block.expect("the page has a block").text
    };
    assert_eq!(text(untouched.clone()), NOTE);
    assert_eq!(untouched.tables.len(), 2);
    for changed in 0..2 {
        let mut document = untouched.clone();
        document.tables[changed].cells[1][1] = "83".to_string();
        let printed = text(document);
        assert!(
            printed.contains("Ada 38 early"),
            "table {changed} changed, but the lines left: {printed}"
        );
    }
}

/// The rule asks only the tables with a read. A later change of another table says nothing about the lines.
#[test]
fn a_changed_table_without_a_read_does_not_keep_the_lines() {
    let mut other = table(&[&["Pump", "7"], &["Valve", "9"]], &[], &[]);
    other.ocr_read = TableOcrRead::default();
    let tables = [table(DUTY, DUTY_LINES, &[NOTE]), other];
    let mut document = assemble_until_the_result(vec![duty_block()], &tables, None);
    assert_eq!(document.tables.len(), 2);
    document.tables[1].cells[1][1] = "83".to_string();
    crate::extraction::derive::take_out_table_lines(&mut document);
    let mut elements = document.elements.iter();
    let block = elements.find(|element| !matches!(element.kind, ElementKind::Table { .. }));
    assert_eq!(block.expect("the page has a block").text, NOTE);
}

/// A line that ends hard cuts its block into several elements. The block keeps its lines: the lines
/// left stand in the later elements already, so they would print twice.
#[test]
fn a_block_that_a_line_end_cuts_in_two_prints_each_line_once() {
    let page = |hard: Option<usize>| {
        let mut paragraph = duty_block();
        if let Some(line) = hard {
            paragraph.lines[line].end = crate::pdf::structure::types::LineEnd::Hard;
        }
        text_beside(vec![paragraph], &[table(DUTY, DUTY_LINES, &[NOTE])])
    };
    assert_eq!(page(None), NOTE);
    let all = format!("{} {NOTE}", DUTY_LINES.join(" "));
    for hard in 0..DUTY_LINES.len() {
        assert_eq!(page(Some(hard)), all, "line {hard} ends hard");
    }
}

/// The marks and the box of a block describe the lines left, not the lines that a table prints.
#[test]
fn a_block_that_loses_lines_gets_the_marks_the_box_and_the_word_places_of_the_lines_left() {
    let mut paragraph = duty_block();
    paragraph.text = "Name Hours Shift\nworked\nAda 38 early\nPosted at the lock house door".to_string();
    paragraph.is_bold = true;
    let posted = paragraph.text.find("Posted").expect("the word is there");
    paragraph.ocr_source_spans = vec![source_span(0, "Posted".len(), posted)];
    let tables = [table(DUTY, DUTY_LINES, &[NOTE])];
    let (kept, _) = checked(std::slice::from_ref(&paragraph), &tables, HashSet::new());
    let left = kept.expect("the block has lines of the table")[0].block_bbox;
    let (x0, y0, x1, y1) = left.expect("the line left has a box");

    let document = assemble(vec![paragraph], &tables, None);
    let mut elements = document.elements.iter();
    let block = elements.find(|element| !matches!(element.kind, ElementKind::Table { .. }));
    let block = block.expect("the page has a block");
    assert_eq!(block.text, NOTE);
    let marks: Vec<_> = block.annotations.iter().map(|mark| (mark.start, mark.end)).collect();
    assert_eq!(marks, [(0, NOTE.len() as u32)]);
    assert_eq!(block.ocr_source_spans, [source_span(0, "Posted".len(), 0)]);
    let printed = block.bbox.expect("the block has a box");
    assert_eq!(
        [printed.x0, printed.y0, printed.x1, printed.y1],
        [x0, y0, x1, y1].map(f64::from)
    );
}

#[test]
fn the_relationships_follow_the_elements_when_a_block_goes() {
    use crate::types::document_structure::RelationshipKind;
    use crate::types::internal::{Relationship, RelationshipTarget};
    let page = vec![block(DUTY_LINES), block(&[NOTE])];
    let mut document = assemble_until_the_result(page, &[table(DUTY, DUTY_LINES, &[NOTE])], None);
    let at = |document: &InternalDocument, is_it: &dyn Fn(&InternalElement) -> bool| {
        let found = document.elements.iter().position(is_it);
        found.expect("the page has the block") as u32
    };
    let goes = |element: &InternalElement| {
        let note = element.without_table_lines.as_ref();
        note.is_some_and(|note| note.rest.is_none())
    };
    let is_note = |element: &InternalElement| element.text == NOTE;
    let (gone, note) = (at(&document, &goes), at(&document, &is_note));
    assert!(gone < note, "the block that goes stands before the note");
    let link = |source, target| Relationship {
        source,
        target: RelationshipTarget::Index(target),
        kind: RelationshipKind::InternalLink,
    };
    document.relationships = vec![link(note, note), link(gone, note), link(note, gone)];
    crate::extraction::derive::take_out_table_lines(&mut document);
    let note = at(&document, &is_note);
    let kept: Vec<(u32, u32)> = document
        .relationships
        .iter()
        .map(|relationship| match relationship.target {
            RelationshipTarget::Index(target) => (relationship.source, target),
            RelationshipTarget::Key(_) => unreachable!("the test makes no key"),
        })
        .collect();
    assert_eq!(kept, [(note, note)]);
}
#[test]
fn a_block_with_no_line_left_is_not_printed() {
    let page = vec![block(DUTY_LINES), block(&[NOTE])];
    assert_eq!(text_beside(page, &[table(DUTY, DUTY_LINES, &[NOTE])]), NOTE);
}

#[test]
fn the_text_of_a_block_loses_the_same_lines() {
    let mut paragraph = duty_block();
    paragraph.text = "Name Hours Shift\nworked\nAda 38 early\nPosted at the lock house door".to_string();
    assert_eq!(text_beside(vec![paragraph], &[table(DUTY, DUTY_LINES, &[NOTE])]), NOTE);
}

#[test]
fn a_word_that_only_a_dropped_table_held_stays() {
    let printed = table(
        &[&["Pump", "7"], &["Valve", "9"]],
        &["Pump 7 checked", "Valve 9"],
        &[NOTE],
    );
    let page = vec![block(&["Pump 7 checked", "Valve 9", NOTE])];
    assert_eq!(text_beside(page, &[printed]), format!("Pump 7 checked {NOTE}"));
}

#[test]
fn a_table_that_holds_only_its_title_lines_keeps_the_rows_below() {
    let lines = &["Name Hours Shift", "worked", "Ada 38 early", "Ben 40 late"];
    let printed = table(&[&["Name", "Hours\nworked", "Shift"]], lines, &[NOTE]);
    let page = vec![block(&[
        "Name Hours Shift",
        "worked",
        "Ada 38 early",
        "Ben 40 late",
        NOTE,
    ])];
    assert_eq!(
        text_beside(page, &[printed]),
        format!("Ada 38 early Ben 40 late {NOTE}")
    );
}

#[test]
fn a_line_printed_twice_leaves_once_for_one_row() {
    // The words stand twice in the table, but only one row holds the line.
    let rows: &[&[&str]] = &[&["Ada", "38", "early"], &["Ada", "late"], &["38", "early"]];
    let printed = table(rows, &["Ada 38 early", "Ada 38 early", "late"], &[NOTE]);
    let page = vec![block(&["Ada 38 early", "Ada 38 early", NOTE])];
    assert_eq!(text_beside(page, &[printed]), format!("Ada 38 early {NOTE}"));
}

#[test]
fn a_line_that_reads_across_two_whole_rows_leaves() {
    let rows: &[&[&str]] = &[&["Ada", "38"], &["Ben", "40"], &["Cleo", "42"]];
    let printed = table(rows, &["Ada 38 Ben 40", "Cleo 42"], &[NOTE]);
    let page = vec![block(&["Ada 38 Ben 40", "Cleo 42", NOTE])];
    assert_eq!(text_beside(page, &[printed]), NOTE);
}

#[test]
fn a_line_that_holds_only_the_start_of_the_second_row_stays() {
    let rows: &[&[&str]] = &[&["Ada", "38"], &["Ben", "40"], &["Cleo", "42"]];
    let printed = table(rows, &["Ada 38 Ben", "40", "Cleo 42"], &[NOTE]);
    let page = vec![block(&["Ada 38 Ben", "Cleo 42", NOTE])];
    assert_eq!(text_beside(page, &[printed]), format!("Ada 38 Ben {NOTE}"));
}

#[test]
fn a_line_across_two_rows_that_is_printed_twice_leaves_once() {
    // The words stand twice in the table, but only the first two rows hold the line.
    let rows: &[&[&str]] = &[
        &["Ada", "38"],
        &["Ben", "40"],
        &["Ada", "Ben"],
        &["spare"],
        &["38", "40"],
    ];
    let across = "Ada 38 Ben 40";
    let printed = table(rows, &[across, across], &[NOTE]);
    let page = vec![block(&[across, across, NOTE])];
    assert_eq!(text_beside(page, &[printed]), format!("{across} {NOTE}"));
}

#[test]
fn a_line_of_one_row_pays_before_a_line_across_that_row_and_the_next() {
    let rows: &[&[&str]] = &[&["Ada", "38"], &["Ben", "40"], &["Ada", "38", "spare"]];
    let across = "Ada 38 Ben 40";
    let printed = table(rows, &[across, "Ada 38"], &[NOTE]);
    let page = vec![block(&[across, "Ada 38", NOTE])];
    assert_eq!(text_beside(page, &[printed]), format!("{across} {NOTE}"));
}

#[test]
fn a_long_line_pays_before_a_short_one() {
    let rows: &[&[&str]] = &[&["Ben", "42"], &["Ada", "38", "early"], &["Ada", "40"]];
    let printed = table(rows, &["Ben 42", "Ada", "Ada 38 early"], &[NOTE]);
    let page = vec![block(&["Ben 42", "Ada", "Ada 38 early", NOTE])];
    assert_eq!(text_beside(page, &[printed]), NOTE);
}

#[test]
fn a_line_with_a_word_the_table_prints_less_often_than_the_read_stays() {
    let rows: &[&[&str]] = &[&["Total", "7"], &["Valve", "3"]];
    let printed = table(rows, &["Total 7", "Valve 3", "Total due"], &[NOTE]);
    let page = vec![block(&["Total 7", "Valve 3", NOTE])];
    assert_eq!(text_beside(page, &[printed]), format!("Total 7 {NOTE}"));
}

#[test]
fn a_line_with_a_sign_that_the_table_dropped_stays() {
    for (line, bare, whole) in [
        ("Ada < 21.0", "21.0", "< 21.0"),
        ("Ada + 21.0", "21.0", "+21.0"),
        ("Ada 21 %", "21", "21%"),
        ("Ada $ 21", "21", "$21"),
        ("Ada - 21.0", "21.0", "-21.0"),
        ("Ada −$21", "$21", "-$21"),
        ("Ada ~ 21.0", "21.0", "~21.0"),
        ("Ada ≈ 21.0", "21.0", "≈21.0"),
        ("Ada > 21.0", "21.0", "> 21.0"),
        ("Ada ± 21.0", "21.0", "± 21.0"),
        ("Ada ≤ 21.0", "21.0", "≤ 21.0"),
        ("Ada ≥ 21.0", "21.0", "≥ 21.0"),
        ("Ada (21.0)", "21.0", "(21.0)"),
        ("Ada ( 21.0)", "21.0", "(21.0)"),
        ("Ada ($21)", "$21", "($21)"),
        ("Ada 21.0-", "21.0", "21.0-"),
        ("Ada 21−", "21", "21–"),
    ] {
        let beside = |cell: &str| {
            let printed = table(&[&["Name", "Pay"], &["Ada", cell]], &["Name Pay", line], &[NOTE]);
            text_beside(vec![block(&["Name Pay", line, NOTE])], &[printed])
        };
        assert_eq!(beside(bare), format!("{line} {NOTE}"), "the table has {bare}");
        assert_eq!(beside(whole), NOTE, "the table has {whole}");
    }
}

#[test]
fn a_table_that_dropped_one_sign_of_two_keeps_the_line_of_that_sign() {
    let lines = &["Name Pay", "Ada < 21", "Ben < 22"];
    let printed = table(&[&["Name", "Pay"], &["Ada", "< 21"], &["Ben", "22"]], lines, &[NOTE]);
    let page = vec![block(&["Name Pay", "Ada < 21", "Ben < 22", NOTE])];
    let printed = [printed];
    let document = assemble(page.clone(), &printed, None);
    assert_eq!(
        document.tables[0].cells[1],
        ["Ada", "< 21"],
        "the other copy of the line"
    );
    assert_eq!(text_beside(page, &printed), format!("Ben < 22 {NOTE}"));
}

#[test]
fn a_sign_of_an_outer_line_in_the_box_does_not_stand_for_a_dropped_sign() {
    let printed = Table {
        ocr_read: TableOcrRead(Some(Arc::new(OcrTableRead {
            inside: vec!["Name Pay".to_string(), "Ada < 21".to_string()],
            outside: vec![NOTE.to_string()],
            strays: vec!["<".to_string()],
            ..Default::default()
        }))),
        ..table(&[&["Name", "Pay", "<"], &["Ada", "21", ""]], &[], &[])
    };
    let page = vec![block(&["Name Pay", "Ada < 21", NOTE])];
    assert_eq!(text_beside(page, &[printed]), format!("Ada < 21 {NOTE}"));
}

#[test]
fn a_sign_that_only_the_page_has_keeps_its_line() {
    for line in [
        "Ada < 21",
        "Ada -21",
        "Ada −21",
        "Ada –21",
        "Ada (21)",
        "Ada 21-",
        "Ada 21−",
    ] {
        let printed = table(&[&["Name", "Pay"], &["Ada", "21"]], &["Name Pay", "Ada 21"], &[NOTE]);
        let page = vec![block(&["Name Pay", line, NOTE])];
        assert_eq!(text_beside(page, &[printed]), format!("{line} {NOTE}"));
    }
}

#[test]
fn a_hyphen_after_a_letter_and_a_tilde_before_a_word_do_not_keep_a_line() {
    let line = "Ada-7 on-site early- ~ off";
    let printed = table(
        &[&["Name", "Hours", "Shift"], &["Ada 7", "on site", "early off"]],
        &["Name Hours Shift", line],
        &[NOTE],
    );
    let page = vec![block(&["Name Hours Shift", line, NOTE])];
    assert_eq!(text_beside(page, &[printed]), NOTE);
}

#[test]
fn a_line_without_a_word_stays() {
    let printed = table(DUTY, &["Name Hours Shift", "worked", "-----", "Ada 38 early"], &[NOTE]);
    let page = vec![block(&["Name Hours Shift", "worked", "-----", "Ada 38 early", NOTE])];
    assert_eq!(text_beside(page, &[printed]), format!("----- {NOTE}"));
}

#[test]
fn a_section_label_that_the_table_dropped_stays() {
    let lines = ["Revenues", "Taxes 1200 1350", "Grants 400 420"];
    let table = table(
        &[&["Taxes", "1200", "1350"], &["Grants", "400", "420"]],
        &lines,
        &[NOTE],
    );
    let page = vec![block(&[lines[0], lines[1], lines[2], NOTE])];
    assert_eq!(text_beside(page, &[table]), format!("Revenues {NOTE}"));
}

/// The read of the table can hold a title line that no cell prints. The line stays, and so does a row
/// that has a word of it.
#[test]
fn a_title_line_that_only_the_read_of_the_table_holds_stays() {
    for (title, kept) in [
        ("Crew list", "Crew list"),
        ("Early crew", "Early crew Ada 38 early"),
        ("Ada crew", "Ada crew Ada 38 early"),
    ] {
        let lines = [&[title], DUTY_LINES].concat();
        let page = vec![block(&[title, DUTY_LINES[0], DUTY_LINES[1], DUTY_LINES[2], NOTE])];
        let printed = text_beside(page, &[table(DUTY, &lines, &[NOTE])]);
        assert_eq!(printed, format!("{kept} {NOTE}"), "{title}");
    }
}

#[test]
fn a_word_of_an_outer_line_in_the_box_counts_as_read_there() {
    let rows: &[&[&str]] = &[&["Total", "7"], &["Valve", "3"]];
    let mut printed = table(rows, &["Total 7", "Valve 3"], &[NOTE]);
    let page = || vec![block(&["Total 7", "Valve 3", NOTE])];
    assert_eq!(text_beside(page(), std::slice::from_ref(&printed)), NOTE);
    let read = Arc::make_mut(printed.ocr_read.0.as_mut().unwrap());
    read.strays.push("Total".to_string());
    assert_eq!(text_beside(page(), &[printed]), format!("Total 7 {NOTE}"));
}

/// OCR misses the `<` of the first row, and the page prints it from the text layer. ~keep
#[test]
fn a_sign_of_one_row_does_not_pay_for_a_line_of_another_row() {
    let rows: &[&[&str]] = &[&["Ada", "21.0"], &["Ben", "< 5.0"]];
    let printed = table(rows, &["Ada 21.0", "Ben < 5.0"], &[NOTE]);
    let page = vec![block(&["Ada < 21.0", "Ben < 5.0", NOTE])];
    assert_eq!(text_beside(page, &[printed]), format!("Ada < 21.0 {NOTE}"));
}

#[test]
fn a_line_that_also_stands_outside_the_box_stays() {
    let printed = table(DUTY, DUTY_LINES, &["Ada 38 early", NOTE]);
    assert_eq!(
        text_beside(vec![duty_block()], &[printed]),
        format!("Ada 38 early {NOTE}")
    );
}

#[test]
fn a_line_the_page_has_more_often_than_the_read_has_in_the_box_stays() {
    let page = vec![block(&["Ada 38 early", "Ada 38 early", NOTE])];
    let printed = table(DUTY, DUTY_LINES, &[NOTE]);
    assert_eq!(
        text_beside(page, &[printed]),
        format!("Ada 38 early Ada 38 early {NOTE}")
    );
}

#[test]
fn a_line_that_the_read_does_not_have_in_the_box_stays() {
    let printed = table(DUTY_OF_TWO, &["Name Hours Shift", "worked", "Ben 40 late"], &[NOTE]);
    let page = vec![block(&[
        "Name Hours Shift",
        "worked",
        "Ben 40 late",
        "Ada 38 early",
        NOTE,
    ])];
    assert_eq!(text_beside(page, &[printed]), format!("Ada 38 early {NOTE}"));
}

/// The box of a block that is built again from evenly spread lines can end below the table, or be
/// missing. The read alone says which lines are in the table. ~keep
#[test]
fn the_box_of_a_block_does_not_decide() {
    for block_bbox in [Some((40.0, 20.0, 560.0, 700.0)), None] {
        let page = || {
            let mut paragraph = duty_block();
            paragraph.block_bbox = block_bbox;
            vec![paragraph]
        };
        assert_eq!(text_beside(page(), &[table(DUTY, DUTY_LINES, &[NOTE])]), NOTE);
        let beside = table(DUTY, &[], &["Name Hours Shift", "worked", "Ada 38 early", NOTE]);
        let all = format!("Name Hours Shift worked Ada 38 early {NOTE}");
        assert_eq!(text_beside(page(), &[beside]), all);
    }
}

#[test]
fn nothing_leaves_without_a_record_or_a_box() {
    let all = format!("Name Hours Shift worked Ada 38 early {NOTE}");
    let no_record = Table {
        ocr_read: Default::default(),
        ..table(DUTY, &[], &[])
    };
    let no_box = Table {
        bounding_box: None,
        ..table(DUTY, DUTY_LINES, &[NOTE])
    };
    for printed in [no_record, no_box] {
        assert_eq!(text_beside(vec![duty_block()], &[printed]), all);
    }
}

#[test]
fn nothing_leaves_a_turned_page() {
    let document = assemble(
        vec![duty_block()],
        &[table(DUTY, DUTY_LINES, &[NOTE])],
        Some(Some(90.0)),
    );
    assert!(document.elements.iter().any(|element| element.text.contains("worked")));
}

#[test]
fn a_caption_and_the_block_it_belongs_to_keep_their_lines() {
    let mut caption = block(&["Ada 38 early", "Ben 40 late"]);
    caption.caption_for = Some(0);
    let page = vec![block(&["Name Hours Shift", "worked"]), caption];
    let text = text_beside(page, &[table(DUTY_OF_TWO, DUTY_OF_TWO_LINES, &[])]);
    assert_eq!(text, "Name Hours Shift worked Ada 38 early Ben 40 late");
}

/// The blocks of `page` after the line check, and the blocks that are gone with it.
fn checked(
    page: &[PdfParagraph],
    tables: &[Table],
    mut gone: HashSet<usize>,
) -> (Option<Vec<PdfParagraph>>, HashSet<usize>) {
    let covered: Vec<(&Table, TableTokenCoverage)> = tables
        .iter()
        .map(|table| (table, TableTokenCoverage::new(table, false)))
        .collect();
    let kept = without_printed_lines(page, &covered, &Default::default(), &mut gone);
    (kept.map(|result| result.paragraphs), gone)
}

#[test]
fn neither_a_caption_nor_its_block_loses_a_line() {
    let printed = [table(DUTY_OF_TWO, DUTY_OF_TWO_LINES, &[])];
    let mut caption = block(&["Ada 38 early", "Ben 40 late"]);
    caption.caption_for = Some(0);
    let page = [block(&["Name Hours Shift", "worked"]), caption];
    let (kept, gone) = checked(&page, &printed, HashSet::new());
    assert!(kept.is_none() && gone.is_empty());
}

#[test]
fn a_line_that_one_table_takes_is_not_open_for_the_next() {
    // The first table has the words of both lines, but only one row that holds a whole line. ~keep
    let rows: &[&[&str]] = &[&["Ada", "38", "early"], &["Ada", "late"], &["38", "early"]];
    let first = table(rows, &["Ada 38 early", "Ada 38 early", "late"], &[NOTE]);
    // The second read has the line once: it can take a line only after the first table took one. ~keep
    let second = table(DUTY_OF_TWO, &["Ada 38 early", "Ben 40 late"], &[NOTE]);
    let page = vec![block(&["Ada 38 early", "Ada 38 early", "Ben 40 late", NOTE])];
    assert_eq!(text_beside(page, &[first, second]), NOTE);
}

#[test]
fn a_line_whose_twin_left_with_its_block_stays() {
    let page = [block(DUTY_LINES), block(&["Ada 38 early", "Ben 40 late", NOTE])];
    let printed = [table(DUTY_OF_TWO, DUTY_OF_TWO_LINES, &[NOTE])];
    let (kept, gone) = checked(&page, &printed, HashSet::from([0]));
    let left = &kept.expect("the second row leaves")[1];
    let texts: Vec<&str> = left.lines.iter().map(|line| line.segments[0].text.as_str()).collect();
    assert_eq!(texts, ["Ada 38 early", NOTE]);
    assert_eq!(gone, HashSet::from([0]));
}

/// The block that left holds words that this table lacks, so another table took it. That table prints the
/// line of the block, and this one prints the same line of the other block. ~keep
#[test]
fn a_line_leaves_when_its_twin_left_with_a_block_of_another_table() {
    let stock: &[&[&str]] = &[&["Ada", "38", "early"], &["Zinc", "7", "spare"]];
    let other = Table {
        ocr_read: TableOcrRead(None),
        ..table(stock, &[], &[])
    };
    let printed = [table(DUTY_OF_TWO, DUTY_OF_TWO_LINES, &[NOTE]), other];
    let page = [
        block(&["Ada 38 early", "Zinc 7 spare"]),
        block(&["Ada 38 early", "Ben 40 late", NOTE]),
    ];
    let (kept, _) = checked(&page, &printed, HashSet::from([0]));
    let left = &kept.expect("the table prints two lines of the block")[1];
    let texts: Vec<&str> = left.lines.iter().map(|line| line.segments[0].text.as_str()).collect();
    assert_eq!(texts, [NOTE]);
}

/// A block that is gone counts as a copy of its lines, so a block that lost its last line must be named. ~keep
#[test]
fn a_block_that_loses_all_its_lines_is_gone() {
    let page = [block(DUTY_LINES), block(&[NOTE])];
    let (kept, gone) = checked(&page, &[table(DUTY, DUTY_LINES, &[NOTE])], HashSet::new());
    assert!(kept.is_some());
    assert_eq!(gone, HashSet::from([0]));
}

#[test]
fn a_line_stays_when_its_twin_with_a_sign_left_with_its_block() {
    for twin in ["Ada < 38 early", "Ada (38) early", "Ada 38- early"] {
        let page = [
            block(&["Name Hours Shift", "worked", twin, "Ben 40 late"]),
            block(&["Ada 38 early", "Ben 40 late", NOTE]),
        ];
        let printed = [table(DUTY_OF_TWO, DUTY_OF_TWO_LINES, &[NOTE])];
        let (kept, _) = checked(&page, &printed, HashSet::from([0]));
        assert!(kept.is_none(), "the block that left has {twin}");
    }
}

/// The read has the number twice, once with a sign. The table must hold both, or the line can be the only
/// print of the second one. The sign can be on the line or on its twin. ~keep
#[test]
fn a_line_stays_when_the_table_lost_the_number_of_its_twin() {
    for (twin, hours) in [("< 38", "38"), ("38", "< 38")] {
        let text = |hours: &str| format!("Ada {hours} early");
        let page = [
            block(&[&text(twin), "Ben 40 late"]),
            block(&[&text(hours), "Ben 40 late", NOTE]),
        ];
        for (cell, leaves) in [("", false), (twin, true)] {
            let rows: &[&[&str]] = &[
                &["Ada", cell, "early"],
                &["Ada", hours, "early"],
                &["Ben", "40", "late"],
            ];
            let printed = [table(rows, &[&text(twin), &text(hours), "Ben 40 late"], &[NOTE])];
            // The block of the twin can be there or can have left as a whole. ~keep
            for gone in [HashSet::new(), HashSet::from([0])] {
                let (kept, left) = checked(&page, &printed, gone.clone());
                let case = format!("the twin has {twin:?}, its cell {cell:?}, blocks that left {gone:?}");
                assert_eq!(kept.is_some(), leaves, "{case}");
                // The output is the text that is left and the rows of the table. ~keep
                let paragraphs = kept.as_deref().unwrap_or(&page).iter().enumerate();
                let mut output: Vec<String> = rows.iter().map(|row| row.join(" ")).collect();
                output.extend(
                    paragraphs
                        .filter(|(index, _)| !left.contains(index))
                        .flat_map(|(_, paragraph)| &paragraph.lines)
                        .map(|line| line.segments[0].text.clone()),
                );
                let count = |text: &str| output.iter().filter(|line| line.contains(text)).count();
                assert!(count("38") >= 2, "a number of the page is lost: {case}");
                assert!(
                    count("40") >= 1 && count(NOTE) == 1,
                    "a line of the page is lost: {case}"
                );
                // Without its cell, the sign is gone only when its own block left. ~keep
                let left_with_the_sign = gone.contains(&0) && twin == "< 38" && cell.is_empty();
                assert_eq!(count("< 38") >= 1, !left_with_the_sign, "the sign of the page: {case}");
            }
        }
    }
}

/// The block that left holds the number of the line once, and the line holds it twice. So the block is no
/// copy of the line. ~keep
#[test]
fn a_line_that_holds_a_number_twice_leaves_beside_a_block_that_holds_it_once() {
    let rows: &[&[&str]] = &[&["Ada", "5", "5"], &["Ada", "5", ""], &["Ben", "7", ""]];
    let printed = [table(rows, &["Ada 5 5", "Ada 5", "Ben 7"], &[NOTE])];
    let page = [block(&["Ada 5"]), block(&["Ada 5 5", "Ben 7", NOTE])];
    let (kept, _) = checked(&page, &printed, HashSet::from([0]));
    let left = &kept.expect("the block has lines of the table")[1];
    let texts: Vec<&str> = left.lines.iter().map(|line| line.segments[0].text.as_str()).collect();
    assert_eq!(texts, [NOTE]);
}

/// The rule in every case: a line leaves only when the output still holds, for each time that its words
/// stand on the page, one copy with every sign. A page has the line and at most one twin. Each has the sign
/// or not, OCR misses it or reads it with or without the sign, and its cell has the sign or not. The block
/// of the twin has left as a whole or not: which blocks leave is the answer of another check. ~keep
#[test]
fn a_line_leaves_only_when_the_output_holds_each_copy_with_every_sign() {
    /// Whether the sign is there: on the page, and in the read and in the cell unless OCR missed the line.
    type Print = (bool, Option<(bool, bool)>);
    let both = [false, true];
    let mut copies: Vec<Print> = Vec::new();
    for on_page in both {
        copies.push((on_page, None));
        copies.extend(both.map(|read| both.map(|cell| (on_page, Some((read, cell))))).concat());
    }
    let mut twins: Vec<Option<(Print, bool)>> = vec![None];
    twins.extend(
        copies
            .iter()
            .flat_map(|&twin| both.map(|has_left| Some((twin, has_left)))),
    );
    let (mut blocks_taken, mut signs_lost_before) = (0, 0);
    for signed in ["< 38", "-38", "−38", "–38", "(38)", "38-", "38−", "38 %", "$38"] {
        let hours = |sign: bool| if sign { signed } else { "38" };
        let text = |sign: bool| format!("Ada {} early", hours(sign));
        for &line in &copies {
            for &twin in &twins {
                let on_page: Vec<Print> = twin.iter().map(|(twin, _)| *twin).chain([line]).collect();
                let mut rows = vec![vec!["Ben", "40", "late"], vec!["Cleo", "41", "noon"]];
                let mut inside = vec!["Ben 40 late".to_string(), "Cleo 41 noon".to_string()];
                for (read, cell) in on_page.iter().filter_map(|copy| copy.1) {
                    rows.push(vec!["Ada", hours(cell), "early"]);
                    inside.push(text(read));
                }
                let rows: Vec<&[&str]> = rows.iter().map(Vec::as_slice).collect();
                let inside: Vec<&str> = inside.iter().map(String::as_str).collect();
                let printed = [table(&rows, &inside, &[NOTE])];
                let first = twin.map_or("Dan 42 night".to_string(), |(twin, _)| text(twin.0));
                let page = [
                    block(&[&first, "Cleo 41 noon"]),
                    block(&[&text(line.0), "Ben 40 late", NOTE]),
                ];
                // A block leaves as a whole only when the table has its words. ~keep
                let has_row = on_page.iter().any(|copy| copy.1.is_some());
                let has_left = has_row && twin.is_some_and(|(_, has_left)| has_left);
                let gone_before: HashSet<usize> = has_left.then_some(0).into_iter().collect();
                let case = format!("{signed}: line {line:?}, twin and whether its block has left {twin:?}");
                blocks_taken += gone_before.len();
                let (kept, gone) = checked(&page, &printed, gone_before.clone());
                let left: Vec<String> = kept
                    .as_deref()
                    .unwrap_or(&page)
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| !gone.contains(index))
                    .flat_map(|(_, paragraph)| &paragraph.lines)
                    .map(|line| line.segments[0].text.clone())
                    .collect();
                let count = |lines: &[String], sign: bool| lines.iter().filter(|line| **line == text(sign)).count();
                let line_left = kept
                    .as_ref()
                    .is_some_and(|kept| kept[1].lines.iter().all(|kept| kept.segments[0].text != text(line.0)));
                // A block that left without a copy took its words before the rule ran. Each other word and sign of
                // the page is in the output. ~keep
                if line_left || !has_left {
                    let cells = |sign: bool| {
                        on_page
                            .iter()
                            .filter(|copy| copy.1.is_some_and(|(_, cell)| cell == sign))
                            .count()
                    };
                    let with_sign = count(&left, true) + cells(true);
                    // The block that left had the only copy with the sign, and this line has none: the sign is not
                    // printed, with or without the line. ~keep
                    let is_lost_before =
                        gone_before.contains(&0) && twin.is_some_and(|(twin, _)| twin.0) && !line.0 && cells(true) == 0;
                    if is_lost_before {
                        assert_eq!(
                            with_sign, 0,
                            "the sign prints again, so this case is no exception: {case}"
                        );
                        signs_lost_before += 1;
                    } else {
                        assert!(
                            with_sign >= on_page.iter().filter(|copy| copy.0).count(),
                            "a sign is lost: {case}"
                        );
                    }
                    assert!(
                        with_sign + count(&left, false) + cells(false) >= on_page.len(),
                        "a copy is lost: {case}"
                    );
                }
                let exact = on_page.iter().all(|&(sign, read)| read == Some((sign, sign)));
                assert!(
                    line_left || !exact,
                    "the table holds each copy, but the line prints again: {case}"
                );
            }
        }
    }
    // For each of the nine signs, 96 of the 100 pairs: OCR read at least one of the two copies. ~keep
    assert_eq!((blocks_taken, signs_lost_before), (864, 27));
}

/// A known limit: a bracket before a word is often a note. When the table drops it, the line leaves without
/// it. ~keep
#[test]
fn a_bracket_before_a_word_is_no_sign() {
    let line = "Ada (EUR 21)";
    let printed = table(&[&["Name", "Pay"], &["Ada", "EUR 21"]], &["Name Pay", line], &[NOTE]);
    let page = vec![block(&["Name Pay", line, NOTE])];
    assert_eq!(text_beside(page, &[printed]), NOTE);
}

/// Each case is a line, the row of the table with its words, and whether the line leaves. A dash can be the
/// value of a cell or stand between two values, so the row must have it at the same place. ~keep
#[test]
fn a_line_leaves_only_when_its_row_has_its_dashes_at_the_same_places() {
    let mut wrong = Vec::new();
    for (line, row, leaves) in [
        // A dash as the value of a cell: in the middle, at the end and at the start. ~keep
        ("Ada - 38 late", ["Ada", "", "38", "late"], false),
        ("Ada - 38 late", ["Ada", "-", "38", "late"], true),
        ("Ada 38 - -", ["Ada", "38", "-", ""], false),
        ("Ada 38 - -", ["Ada", "38", "-", "-"], true),
        ("— Ada 38 late", ["", "Ada", "38", "late"], false),
        ("— Ada 38 late", ["—", "Ada", "38", "late"], true),
        // A dash between two values. ~keep
        ("Ada 12-14 late", ["Ada", "12", "14", "late"], false),
        ("Ada 12-14 late", ["Ada", "12-14", "", "late"], true),
        ("Ada 12-14 late", ["Ada", "12—14", "late", ""], true),
        // With spaces the dash can be the minus of the second number, so the line stays. ~keep
        ("Ada 12-14 late", ["Ada", "12 - 14", "late", ""], false),
        ("Ada early - late", ["Ada", "early", "late", ""], false),
        ("Ada early - late", ["Ada", "early - late", "", ""], true),
        ("Ada early—late", ["Ada", "early", "late", ""], false),
        // The row has the dash, but at another place. ~keep
        ("9 w Ada - early", ["9 - w", "Ada", "early", ""], false),
        // Every kind of dash is a dash, and a run is one. ~keep
        ("Ada – late", ["Ada", "−", "late", ""], true),
        ("Ada --- late", ["Ada", "—", "late", ""], true),
        ("Ada 12\u{2010}14 late", ["Ada", "12", "14", "late"], false),
        ("Ada 12\u{2011}14 late", ["Ada", "12", "14", "late"], false),
        ("Ada 12\u{2012}14 late", ["Ada", "12", "14", "late"], false),
        ("Ada 12\u{2015}14 late", ["Ada", "12", "14", "late"], false),
        // One hyphen after a letter is part of the word, two are a dash. ~keep
        ("Ada early-late", ["Ada", "early", "late", ""], true),
        ("Ada early--late", ["Ada", "early", "late", ""], false),
        // A dash that only the row has is no loss. ~keep
        ("Ada 38 late", ["Ada", "38 - late", "", ""], true),
        ("Ada - late", ["Ada", "-", "38", "late"], true),
    ] {
        let printed = table(&[&["Name", "A", "B", "C"], &row], &["Name A B C", line], &[NOTE]);
        let page = vec![block(&["Name A B C", line, NOTE])];
        let text = text_beside(page, &[printed]);
        if text.contains(line) == leaves {
            wrong.push((line, row, text));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A known limit: a mark that is no sign of a value and no dash is not compared, because it is often noise. When
/// OCR read it in the line and not in the table, the line leaves and the mark is not printed, also when the
/// page shows it. ~keep
#[test]
fn a_line_leaves_without_a_mark_that_changes_no_value() {
    for line in [
        "Ada; early",
        "Ada: early",
        "Ada / early",
        "Ada & early",
        "Ada = early",
        "Ada ” early",
    ] {
        let printed = table(&[&["Name", "Shift"], &["Ada", "early"]], &["Name Shift", line], &[NOTE]);
        let page = vec![block(&["Name Shift", line, NOTE])];
        assert_eq!(text_beside(page, &[printed]), NOTE, "line {line:?}");
    }
}

/// A dash at the end of a line can join it to the next line, and only this line prints it when the table
/// lacks it. ~keep
#[test]
fn a_line_that_ends_in_a_dash_stays_when_the_table_lacks_the_dash() {
    for (dash, next, cell, leaves) in [
        ("-", "30 xx 123", "$12,345", false),
        ("–", "30 xx 123", "$12,345", false),
        ("—", "$30 xx 123", "$12,345", false),
        ("-", "30 xx 123", "$12,345 -", true),
        ("-", "30 xx 123", "$12,345 – 30", true),
        ("-", "30 xx 123", "$12,345 per - week", false),
        ("-", "per week", "$12,345", false),
    ] {
        let line = format!("Heading $12,345 {dash}");
        let printed = table(
            &[&["Name", "Pay"], &["Heading", cell]],
            &["Name Pay", &line],
            &[next, NOTE],
        );
        let page = vec![block(&["Name Pay", &line, next, NOTE])];
        let rest = format!("{next} {NOTE}");
        let expected = if leaves { rest } else { format!("{line} {rest}") };
        assert_eq!(
            text_beside(page, &[printed]),
            expected,
            "{line:?}, {next:?}, cell {cell:?}"
        );
    }
}

/// The last number can have a sign of its own, in the line and in the row.
#[test]
fn a_dash_after_a_number_with_a_sign_is_the_dash_of_the_row() {
    let line = "Heading $12 -";
    for (cell, leaves) in [("$12", false), ("$12 -", true)] {
        let printed = table(
            &[&["Name", "Pay"], &["Heading", cell]],
            &["Name Pay", line],
            &["30 xx 123", NOTE],
        );
        let page = vec![block(&["Name Pay", line, "30 xx 123", NOTE])];
        let text = text_beside(page, &[printed]);
        assert_eq!(!text.contains(line), leaves, "cell {cell:?}: {text:?}");
    }
}

/// Whole neighbouring rows can be the line as well. Their dashes count together.
#[test]
fn a_line_with_a_dash_leaves_for_two_rows_only_when_they_have_the_dash() {
    for (line, last, leaves) in [
        ("Heading 12 -", "12", false),
        ("Heading 12 -", "12 -", true),
        ("Heading 12", "12", true),
    ] {
        let printed = table(
            &[&["Name"], &["Heading"], &[last]],
            &["Name", line],
            &["30 xx 123", NOTE],
        );
        let page = vec![block(&["Name", line, "30 xx 123", NOTE])];
        let text = text_beside(page, &[printed]);
        assert_eq!(!text.contains(line), leaves, "{line:?}, last row {last:?}: {text:?}");
    }
}

/// A line takes the first rows that hold it. Rows that stand twice are then still there for the next line. ~keep
#[test]
fn a_line_of_two_rows_leaves_the_later_rows_for_the_next_line() {
    let lines = ["Name Hours", "Ada 38 late duty", "Bob 12 Ada 38"];
    let printed = table(
        &[
            &["Name", "Hours"],
            &["Ada", "38"],
            &["late", "duty"],
            &["Bob", "12"],
            &["Ada", "38"],
            &["late", "duty"],
        ],
        &lines,
        &[NOTE],
    );
    let page = vec![block(&[lines[0], lines[1], lines[2], NOTE])];
    assert_eq!(text_beside(page, &[printed]), NOTE);
}

/// A known limit: a dash alone in a row is in no row with words, so the line stays and prints twice. ~keep
#[test]
fn a_line_stays_when_its_dash_stands_alone_in_a_row() {
    let line = "Heading - late";
    for (rows, leaves) in [
        ([["Name"], ["Heading"], ["-"], ["late"]], false),
        ([["Name"], ["Heading -"], ["late"], ["spare"]], true),
    ] {
        let rows: Vec<&[&str]> = rows.iter().map(|row| row.as_slice()).collect();
        let printed = table(&rows, &["Name", line], &["30 xx 123", NOTE]);
        let page = vec![block(&["Name", line, "30 xx 123", NOTE])];
        let text = text_beside(page, &[printed]);
        assert_eq!(!text.contains(line), leaves, "rows {rows:?}: {text:?}");
    }
}

/// Each row with the words of the line must have the dash: the row that pays can be the one without it.
#[test]
fn a_dash_in_another_row_does_not_pay_for_a_line_that_ends_in_a_dash() {
    let line = "Heading 12 -";
    for (first, leaves) in [("12", false), ("12 -", true)] {
        let rows: &[&[&str]] = &[&["Heading", first], &["Heading", "12 -"]];
        let printed = table(rows, &[line, line], &["30 xx 123", NOTE]);
        let page = vec![block(&[line, line, "30 xx 123", NOTE])];
        let text = text_beside(page, &[printed]);
        assert_eq!(!text.contains(line), leaves, "the first row has {first:?}: {text:?}");
    }
}

/// A minus is a sign of its number and a dash at its place too. One minus in the row answers for both, and
/// a dash elsewhere in the row does not answer for it. ~keep
#[test]
fn a_minus_before_a_number_stays_in_a_row_with_a_lone_dash() {
    let line = "Ada -38 —";
    for (cells, text) in [
        (["Ada", "-38", "—"], NOTE.to_string()),
        (["Ada", "-38", ""], format!("{line} {NOTE}")),
        (["Ada", "38", "—"], format!("{line} {NOTE}")),
    ] {
        let printed = table(&[&["Name", "Pay", "Note"], &cells], &["Name Pay Note", line], &[NOTE]);
        let page = vec![block(&["Name Pay Note", line, NOTE])];
        assert_eq!(text_beside(page, &[printed]), text);
    }
}

#[test]
fn a_line_stays_when_its_sign_stands_on_another_value_of_the_row() {
    let mut lost = Vec::new();
    for (row, line) in [
        (&["Ada", "38", "< 40"], "Ada < 38 40"),
        (&["Ada", "< 35", "38"], "Ada < 38"),
        (&["Ada", "-35", "38"], "Ada -38"),
        // A money sign or a percent sign belongs to the number before it, but not to a word before it, and
        // not to a number from which another sign parts it. ~keep
        (&["Ada", "38", "40 €"], "Ada 38 €"),
        (&["Ada", "38", "($40)"], "Ada 38 $"),
        (&["Ada", "early", "$ 40"], "Ada early $"),
        (&["Ada", "B12", "$ 40"], "Ada B12 $"),
    ] {
        let printed = table(&[row, &["Ben", "41", "42"]], &[line, "Ben 41 42"], &[NOTE]);
        let text = text_beside(vec![block(&["Ben 41 42", line, NOTE])], &[printed]);
        if text != format!("{line} {NOTE}") {
            lost.push(format!("row {row:?}, line {line:?}: only {text:?} is left"));
        }
    }
    assert!(lost.is_empty(), "{lost:#?}");
}

/// A row does not say to which of two numbers the money sign between them belongs, so it is on both.
#[test]
fn a_line_leaves_with_a_money_sign_that_stands_between_two_numbers_of_the_row() {
    for (row, line) in [
        (&["Ada", "38", "$ 40"], "Ada $ 40"),
        (&["Ada", "38 $", "40"], "Ada 38 $"),
    ] {
        let printed = table(&[row, &["Ben", "41", "42"]], &[line, "Ben 41 42"], &[NOTE]);
        let page = vec![block(&["Ben 41 42", line, NOTE])];
        assert_eq!(text_beside(page, &[printed]), NOTE, "row {row:?}, line {line:?}");
    }
}

/// A percent sign and the minus of `5-` belong only to the number before them, so the number of the next cell
/// has no sign. ~keep
#[test]
fn a_line_leaves_when_the_cell_before_its_number_ends_in_a_sign() {
    for (cell, first) in [("12 %", "Ada 12 %"), ("5-", "Ada 5-")] {
        let printed = table(&[&["Ada", cell, "15", "late"]], &[first, "15 late"], &[NOTE]);
        let page = vec![block(&[first, "15 late", NOTE])];
        assert_eq!(text_beside(page, &[printed]), NOTE, "cell {cell:?}");
    }
}

#[test]
fn a_line_with_a_sign_before_a_word_stays_when_the_table_lacks_the_sign() {
    let rows: &[&[&str]] = &[&["Ada", "LOD"], &["Ben", "41"]];
    let printed = table(rows, &["Ada < LOD", "Ben 41"], &[NOTE]);
    let page = vec![block(&["Ben 41", "Ada < LOD", NOTE])];
    assert_eq!(text_beside(page, &[printed]), format!("Ada < LOD {NOTE}"));
}

#[test]
fn a_line_stays_when_its_values_stand_in_another_order_in_the_row() {
    let rows: &[&[&str]] = &[&["Ada", "38", "40"], &["Ben", "41", "42"]];
    let printed = table(rows, &["Ada 38 40", "Ben 41 42"], &[NOTE]);
    let page = vec![block(&["Ben 41 42", "Ada 40 38", NOTE])];
    assert_eq!(text_beside(page, &[printed]), format!("Ada 40 38 {NOTE}"));
}

#[test]
fn a_line_stays_when_its_twin_that_left_has_other_line_breaks() {
    let rows: &[&[&str]] = &[&["Ada", "38", "early"], &["Ben", "40", "late"], &["Cleo", "41", "noon"]];
    let inside = &["Ada 38 early", "Ben 40 late", "Cleo 41 noon"];
    let mut lost = Vec::new();
    for twin in [
        vec!["Ada 38 early", "Ben 40 late"],
        vec!["Ada 38 early Ben 40 late"],
        vec!["Ada 38", "early", "Ben 40", "late"],
        vec!["Ada < 38 early Ben 40 late"],
        vec!["Ada < 38", "early", "Ben 40", "late"],
    ] {
        let gone: Vec<&str> = [vec!["Cleo 41 noon"], twin.clone()].concat();
        let page = [block(&gone), block(&["Ada 38 early", "Ben 40 late", NOTE])];
        let (kept, _) = checked(&page, &[table(rows, inside, &[NOTE])], HashSet::from([0]));
        if let Some(kept) = kept {
            let left: Vec<&str> = kept[1]
                .lines
                .iter()
                .map(|line| line.segments[0].text.as_str())
                .collect();
            lost.push(format!("twin {twin:?}: only {left:?} is left"));
        }
    }
    assert!(lost.is_empty(), "{lost:#?}");
}

#[test]
fn a_line_stays_when_its_twin_left_with_a_block_of_rows_that_share_words() {
    let rows: &[&[&str]] = &[&["Ada", "38"], &["Ben", "40"], &["Ada", "40"], &["Ben", "38"]];
    let inside = &["Ada 38", "Ben 40", "Ada 40", "Ben 38"];
    let mut lost = Vec::new();
    for twin in [
        vec!["Ada 38 Ben 40"],
        vec!["Ada Ben", "38 40"],
        vec!["Ada", "Ben", "38", "40"],
        vec!["40 Ben 38 Ada"],
    ] {
        for below in [["Ada 40", "Ada 38"], ["Ada 38", "Ada 40"]] {
            let page = [block(&twin), block(&[below[0], below[1], NOTE])];
            let (kept, _) = checked(&page, &[table(rows, inside, &[NOTE])], HashSet::from([0]));
            let Some(kept) = kept else { continue };
            let left: Vec<&str> = kept[1]
                .lines
                .iter()
                .map(|line| line.segments[0].text.as_str())
                .collect();
            if !left.contains(&"Ada 38") {
                lost.push(format!("twin {twin:?}, below {below:?}: only {left:?} is left"));
            }
        }
    }
    assert!(lost.is_empty(), "{lost:#?}");
}

/// The page prints the row twice, once with a sign that the table dropped, and the read has it once. The line
/// with the sign left with its block, so the table is its copy, and the other line has no copy. ~keep
#[test]
fn a_line_stays_when_its_twin_with_a_sign_left_with_a_block() {
    let table = table(&[&["Zinc", "5"], &["Lead", "9"]], &["Zinc 5", "Lead 9"], &[NOTE]);
    let page = [block(&["Zinc 5%"]), block(&["Zinc 5", "Lead 9", NOTE])];

    let (kept, _) = checked(&page, &[table], HashSet::from([0]));

    let kept = kept.expect("the other row of the table leaves");
    let left: Vec<&str> = kept[1]
        .lines
        .iter()
        .map(|line| line.segments[0].text.as_str())
        .collect();
    assert_eq!(left, ["Zinc 5", NOTE]);
}

/// The table step mixes the heading above the table with the first title. The clean heading is then the only
/// one, so it stays, and so does the line of the titles. ~keep
#[test]
fn a_heading_stays_when_a_title_cell_puts_a_word_between_its_words() {
    let rows: &[&[&str]] = &[
        &["Academic Name Honors or Other Achievements Yr", "Yr", "Description"],
        &["09", "10", "was earned"],
    ];
    let lines = &[
        "Academic Honors or Other Achievements",
        "Name Yr Yr Description",
        "09 10 was earned",
    ];
    let page = vec![block(&[lines[0], lines[1], lines[2], NOTE])];
    let kept = format!("{} {} {NOTE}", lines[0], lines[1]);
    assert_eq!(text_beside(page, &[table(rows, lines, &[NOTE])]), kept);
}

#[test]
fn both_lines_leave_when_several_titles_take_two_lines() {
    let rows: &[&[&str]] = &[&["Station", "Morning\nreading", "Noon\nreading"], &["Dock", "38", "40"]];
    let lines = &["Station Morning Noon", "reading reading", "Dock 38 40"];
    let page = vec![block(&[lines[0], lines[1], lines[2], NOTE])];
    assert_eq!(text_beside(page, &[table(rows, lines, &[NOTE])]), NOTE);
}

/// A known limit: a heading that stands whole in a title cell leaves, and only the cell prints it. ~keep
#[test]
fn a_heading_that_stands_whole_in_a_title_cell_leaves() {
    let rows: &[&[&str]] = &[&["Honors or Other Achievements Name", "Yr"], &["Ada", "10"]];
    let lines = &["Honors or Other Achievements", "Name Yr", "Ada 10"];
    let page = vec![block(&[lines[0], lines[1], lines[2], NOTE])];
    assert_eq!(text_beside(page, &[table(rows, lines, &[NOTE])]), NOTE);
}

#[test]
fn a_line_beside_the_table_stays_when_the_read_has_it_outside() {
    let rows: &[&[&str]] = &[&["TOTAL", "7"], &["maintenance", "9"], &["Valve", "3"]];
    let inside = &["TOTAL 7", "maintenance 9", "Valve 3"];
    // The same words, also in another order, the same letters in other words, and a word that wraps. ~keep
    for (line, outside) in [
        ("TOTAL 7", vec!["TOTAL 7", NOTE]),
        ("TOTAL 7", vec!["7 TOTAL", NOTE]),
        ("TOTAL 7", vec!["T O T A L 7", NOTE]),
        ("maintenance 9", vec!["See main-", "tenance 9", NOTE]),
    ] {
        let page = || vec![block(&[line, "Valve 3", NOTE])];
        assert_eq!(text_beside(page(), &[table(rows, inside, &[NOTE])]), NOTE);
        assert_eq!(
            text_beside(page(), &[table(rows, inside, &outside)]),
            format!("{line} {NOTE}")
        );
    }
}

/// One of the two prints of a line can lack a sign, and OCR can read its words in another order. ~keep
#[test]
fn a_line_outside_the_table_keeps_its_words_with_or_without_a_sign() {
    let rows: &[&[&str]] = &[&["Ada", "< 21"], &["Ben", "22"], &["Cleo", "23"]];
    let inside = &["Ada < 21", "Ben 22", "Cleo 23"];
    for (line, outside) in [("Ben 22", "22 < Ben"), ("Ada < 21", "21 Ada")] {
        let page = || vec![block(&[line, "Cleo 23", NOTE])];
        assert_eq!(text_beside(page(), &[table(rows, inside, &[NOTE])]), NOTE);
        assert_eq!(
            text_beside(page(), &[table(rows, inside, &[outside, NOTE])]),
            format!("{line} {NOTE}")
        );
    }
}

#[test]
fn two_lines_of_the_read_join_only_at_a_hyphen() {
    let rows: &[&[&str]] = &[&["Ada", "38"], &["Ben", "40"]];
    let printed = table(rows, &["Ada 38", "Ben 40"], &["Canada", "38 days", NOTE]);
    let page = vec![block(&["Ada 38", "Ben 40", NOTE])];
    assert_eq!(text_beside(page, &[printed]), NOTE);
}

#[test]
fn a_block_that_loses_lines_describes_the_lines_left() {
    let mut paragraph = duty_block();
    paragraph.text = "Name Hours Shift\nworked\nAda 38 early\nPosted at the lock house door".to_string();
    paragraph.ocr_source_spans = vec![source_span(0, 4, 0), source_span(1, 6, 37)];
    for other_text in [
        paragraph.text.replace("door", "yard"),
        format!("{} again", paragraph.text),
    ] {
        let mut other = paragraph.clone();
        other.text = other_text;
        let (kept, _) = checked(&[other], &[table(DUTY, DUTY_LINES, &[NOTE])], HashSet::new());
        let left = &kept.expect("the block has lines of the table")[0];
        assert!(
            left.ocr_source_spans.is_empty(),
            "a text that is not its lines gives no place"
        );
    }
    let (kept, _) = checked(&[paragraph], &[table(DUTY, DUTY_LINES, &[NOTE])], HashSet::new());
    let left = &kept.expect("the block has lines of the table")[0];
    assert_eq!((left.text.as_str(), left.word_count), (NOTE, 6));
    assert_eq!(left.ocr_source_spans, [source_span(1, 6, 0)]);
    let (_, bottom, _, _) = left.block_bbox.expect("the line left has a box");
    let (_, line_bottom, _, _) = positioned_line_rect(&left.lines[0]).expect("the line has a box");
    assert_eq!(bottom, line_bottom);
}

/// The place of a word counts from the start of the lines left, with one byte between two lines.
#[test]
fn a_word_on_the_second_line_left_keeps_its_place() {
    let second = "Ask at the night office";
    let lines = ["Name Hours Shift", "worked", "Ada 38 early", NOTE, second];
    let mut paragraph = block(&lines);
    paragraph.text = lines.join("\n");
    let destination = paragraph.text.find("night").expect("the word is there");
    paragraph.ocr_source_spans = vec![source_span(0, 5, destination)];
    let (kept, _) = checked(
        &[paragraph],
        &[table(DUTY, DUTY_LINES, &[NOTE, second])],
        HashSet::new(),
    );
    let left = &kept.expect("the block has lines of the table")[0];
    assert_eq!(left.text, format!("{NOTE}\n{second}"));
    let [span] = left.ocr_source_spans.as_slice() else {
        panic!("the word keeps one place: {:?}", left.ocr_source_spans);
    };
    assert_eq!(left.text.get(span.destination..span.destination + 5), Some("night"));
}

/// The word starts in the line that stays and ends in a line that leaves, so it has no place any more.
#[test]
fn a_word_that_ends_in_a_line_that_leaves_loses_its_place() {
    let lines = [NOTE, "Name Hours Shift", "worked", "Ada 38 early"];
    let mut paragraph = block(&lines);
    paragraph.text = lines.join("\n");
    let destination = paragraph.text.find("door").expect("the word is there");
    let span = |length| source_span(0, length, destination);
    paragraph.ocr_source_spans = vec![span("door".len()), span("door\nName".len())];
    let (kept, _) = checked(&[paragraph], &[table(DUTY, DUTY_LINES, &[NOTE])], HashSet::new());
    let left = &kept.expect("the block has lines of the table")[0];
    assert_eq!(left.text, NOTE);
    assert_eq!(left.ocr_source_spans, [span("door".len())]);
}

#[test]
fn a_line_leaves_for_one_of_two_tables_only() {
    let printed = || table(DUTY, DUTY_LINES, &[NOTE]);
    let page = vec![block(&["Ada 38 early", "Ada 38 early", NOTE])];
    // Each read has the line once, so neither table can tell which of the two it prints.
    assert_eq!(
        text_beside(page, &[printed(), printed()]),
        format!("Ada 38 early Ada 38 early {NOTE}")
    );
}

/// OCR misses the number below the table, and the page prints it from the text layer. The read has the
/// number in the box only. ~keep
#[test]
fn a_line_with_no_line_of_the_read_beside_it_in_its_block_stays() {
    let rows: &[&[&str]] = &[&["Ada", "early", "33.2"], &["Ben", "late", "34.3"]];
    let printed = || table(rows, &["Ada early", "33.2", "Ben late 34.3"], &[NOTE]);
    for page in [
        vec![block(&["33.2"]), block(&[NOTE])],
        vec![block(&["33.2", NOTE])],
        vec![block(&["Ada early", "Ben late 34.3"]), block(&["33.2", NOTE])],
        vec![block(&["33.2"]), block(&["Ada early", "Ben late 34.3", NOTE])],
    ] {
        assert_eq!(text_beside(page, &[printed()]), format!("33.2 {NOTE}"));
    }
}

#[test]
fn a_line_of_one_word_leaves_only_between_two_lines_of_the_read() {
    let rows: &[&[&str]] = &[&["Ada", "early", "33.2"], &["Ben", "late", "34.3"]];
    let (first, last) = ("Ada early", "Ben late 34.3");
    for (lines, left) in [
        ([first, last, "33.2", NOTE], format!("33.2 {NOTE}")),
        ([NOTE, "33.2", first, last], format!("{NOTE} 33.2")),
        // A known limit: this can be a line beside the table that OCR missed. ~keep
        ([first, "33.2", last, NOTE], NOTE.to_string()),
    ] {
        let printed = table(rows, &[first, "33.2", last], &[NOTE]);
        assert_eq!(text_beside(vec![block(&lines)], &[printed]), left);
    }
}

#[test]
fn a_sign_does_not_make_a_line_of_one_word_longer() {
    let (first, last) = ("Ada early", "Ben late 34 %");
    // The sign is part of a number, but it stands alone before a word. ~keep
    for word in ["33 %", "< LOD", "-33", "< 33", "+33", "~33"] {
        let rows: &[&[&str]] = &[&["Ada", "early", word], &["Ben", "late", "34 %"]];
        let printed = || table(rows, &[first, word, last], &[NOTE]);
        let below = vec![block(&[first, last, word, NOTE])];
        assert_eq!(text_beside(below, &[printed()]), format!("{word} {NOTE}"));
        let between = vec![block(&[first, word, last, NOTE])];
        assert_eq!(text_beside(between, &[printed()]), NOTE, "{word:?}");
    }
}

/// The rows of a table of negative numbers leave the text, and a line whose minus the table lost stays. ~keep
#[test]
fn the_lines_of_a_table_with_negative_numbers_leave() {
    let lines = ["Ada -5 early", "Ben -29,037 late", "-12", "Cleo < 7 noon"];
    let cells: &[&[&str]] = &[
        &["Ada", "-5", "early"],
        &["Ben", "-29,037", "late"],
        &["", "-12", ""],
        &["Cleo", "< 7", "noon"],
    ];
    let page = || vec![block(&[&lines[..], &[NOTE]].concat())];
    assert_eq!(text_beside(page(), &[table(cells, &lines, &[NOTE])]), NOTE);
    let mut without_minus = cells.to_vec();
    without_minus[1] = &["Ben", "29,037", "late"];
    let printed = table(&without_minus, &lines, &[NOTE]);
    assert_eq!(text_beside(page(), &[printed]), format!("{} {NOTE}", lines[1]));
}

/// A known limit: OCR can miss the two words below the table, and then they leave with its lines. ~keep
#[test]
fn a_line_of_two_words_leaves_beside_one_line_of_the_read() {
    let rows: &[&[&str]] = &[&["El Fontaine", "33.2"], &["Ben Haddad", "34.3"]];
    let printed = table(rows, &["El Fontaine", "33.2", "Ben Haddad 34.3"], &[NOTE]);
    let page = vec![block(&["Ben Haddad 34.3", "El Fontaine", NOTE])];
    assert_eq!(text_beside(page, &[printed]), NOTE);
}

/// The same limit when OCR also missed the sign of the line beside it: that line is still a line of the
/// read, so the two words leave and the line with the sign stays. ~keep
#[test]
fn a_line_of_two_words_leaves_beside_a_line_of_which_the_read_lacks_the_sign() {
    let rows: &[&[&str]] = &[&["El Fontaine", "33.2"], &["Ben Haddad", "34.3"]];
    let printed = table(rows, &["El Fontaine", "33.2", "Ben Haddad 34.3"], &[NOTE]);
    let page = vec![block(&["Ben Haddad < 34.3", "El Fontaine", NOTE])];
    assert_eq!(text_beside(page, &[printed]), format!("Ben Haddad < 34.3 {NOTE}"));
}

#[test]
fn a_line_of_the_read_in_another_block_is_not_beside_a_line() {
    let rows: &[&[&str]] = &[&["El Fontaine", "33.2"], &["Ben Haddad", "34.3"]];
    let printed = table(rows, &["El Fontaine", "33.2", "Ben Haddad 34.3"], &[NOTE]);
    let page = vec![block(&["33.2", "Ben Haddad 34.3"]), block(&["El Fontaine", NOTE])];
    assert_eq!(text_beside(page, &[printed]), format!("33.2 El Fontaine {NOTE}"));
}

/// The table of the layout model with the cells `rows`. Its record holds the words of `lines`, one line for
/// each row of the page image, at the place where [`block_in_box`] prints the line of that number. ~keep
fn of_the_layout_model(rows: &[&[&str]], lines: &[&str]) -> Table {
    let words_of = |(index, line): (usize, &&str)| -> Vec<crate::types::tables::LayoutOcrWord> {
        let bottom = 781.0 - 5.0 * index as f64;
        let words = line.split_whitespace().enumerate();
        let placed = words.map(|(at, word)| crate::types::tables::LayoutOcrWord {
            text: word.into(),
            bounds: crate::types::BoundingBox {
                x0: 60.0 + 30.0 * at as f64,
                y0: bottom,
                x1: 80.0 + 30.0 * at as f64,
                y1: bottom + 3.0,
            },
        });
        placed.collect()
    };
    Table {
        ocr_read: TableOcrRead(Some(Arc::new(OcrTableRead {
            layout_words: Some(lines.iter().enumerate().map(words_of).collect()),
            ..Default::default()
        }))),
        ..table(rows, &[], &[])
    }
}

/// Beside a table of the layout model that stays on the page, a line leaves once when the table prints its
/// words at its place, and a line that ends in a dash before a number stays when the table lacks the dash. ~keep
#[test]
fn a_layout_table_that_stays_takes_a_line_only_with_its_dash() {
    for (cell, leaves) in [("$12,345", false), ("$12,345 -", true)] {
        let line = "Heading $12,345 -";
        let of_the_cells = format!("Heading {cell}");
        let rows: &[&[&str]] = &[&["Name", "Pay"], &["Heading", cell]];
        let printed = of_the_layout_model(rows, &["Name Pay", of_the_cells.as_str()]);
        let page = vec![block_in_box(&["Name Pay", line, "30 xx 123", NOTE])];
        let rest = format!("30 xx 123 {NOTE}");
        let expected = if leaves { rest } else { format!("{line} {rest}") };
        assert_eq!(text_beside(page, &[printed]), expected, "cell {cell:?}");
    }
}

const PAY_LIST: &[&[&str]] = &[
    &["Family name", "Pay"],
    &["Lindqvist", "21.0"],
    &["Early crew total", "43.1"],
];
const PAY_LIST_LINES: &[&str] = &["Family name Pay", "Lindqvist 21.0", "Early crew total 43.1"];

/// The table of the layout model for [`PAY_LIST`], with the words of its rows and without lines of the read.
fn layout_table() -> Table {
    of_the_layout_model(PAY_LIST, PAY_LIST_LINES)
}

/// The words beside `tables` on a page with one block of `line` in the box of the tables, at the place of
/// row `row` of [`of_the_layout_model`], and a note below.
fn text_beside_with_a_block_in_the_box(line: &str, row: usize, tables: &[Table]) -> String {
    let mut page = vec![block_in_box(&[line]), block(&[NOTE])];
    let y = 780.0 - 5.0 * row as f32;
    page[0].lines[0].baseline_y = Some(y);
    let segment = &mut page[0].lines[0].segments[0];
    (segment.y, segment.baseline_y) = (y, y);
    page[0].block_bbox = Some((40.0, y, 560.0, y + 5.0));
    page[1].block_bbox = Some((40.0, 20.0, 560.0, 40.0));
    text_beside(page, tables)
}

/// A table of the layout model shows no line that OCR read in its box, and it takes a line of the page only
/// when it prints the whole line at its place. A block in its box that holds a part of a cell stays, so the
/// page prints these words twice. Beside a table without a record the same block leaves. ~keep
#[test]
fn a_part_of_a_cell_stays_beside_a_layout_table_and_leaves_beside_a_table_without_a_record() {
    let printed = layout_table();
    let read_lines = crate::pdf::structure::assembly::ocr_table_lines::printed_read_lines(&printed);
    assert!(read_lines.is_empty(), "{read_lines:?}");
    let without_a_record = Table {
        ocr_read: TableOcrRead(None),
        ..layout_table()
    };
    assert_eq!(
        text_beside_with_a_block_in_the_box("Early crew", 2, &[without_a_record]),
        NOTE
    );
    assert_eq!(
        text_beside_with_a_block_in_the_box("Early crew", 2, &[printed]),
        format!("Early crew {NOTE}")
    );
}

/// The page read can drop the table of the OCR engine and keep the table of the layout model. A block with
/// a word that no cell holds stays as beside both tables, and a block that is one whole row of the table
/// leaves as beside both tables. A block that is a part of a cell left beside both tables, where the table
/// of the layout model had no record; beside the table of the layout model alone it stays. ~keep
#[test]
fn a_layout_table_that_stays_alone_keeps_the_blocks_that_both_tables_kept() {
    let of_the_engine = table(PAY_LIST, PAY_LIST_LINES, &[]);
    let without_a_record = Table {
        ocr_read: TableOcrRead(None),
        ..layout_table()
    };
    let stays = |line: &str| format!("{line} {NOTE}");
    for (line, row, beside_both, beside_one) in [
        ("Late crew", 2, stays("Late crew"), stays("Late crew")),
        ("Early crew bonus", 2, stays("Early crew bonus"), stays("Early crew bonus")),
        ("Early crew", 2, NOTE.to_string(), stays("Early crew")),
        ("Lindqvist 21.0", 1, NOTE.to_string(), NOTE.to_string()),
    ] {
        let both = [of_the_engine.clone(), without_a_record.clone()];
        assert_eq!(
            text_beside_with_a_block_in_the_box(line, row, &both),
            beside_both,
            "{line}: both tables"
        );
        assert_eq!(
            text_beside_with_a_block_in_the_box(line, row, &[layout_table()]),
            beside_one,
            "{line}: the layout table alone"
        );
    }
}

/// The table of the layout model holds more words of the page than the table of the engine, and the last row
/// of the table of the engine stands in no other table. Both tables stay, and the page prints each word of
/// that row once, in its tables and in the text beside them together.
#[test]
fn a_row_that_only_the_engine_table_holds_is_printed_once_beside_a_layout_table_with_more_words() {
    let lines = [
        "Family name Pay",
        "Berg 19.5",
        "Holm 22.4",
        "Lindqvist 21.0",
        "Early crew total 43.1",
    ];
    let of_the_engine = table(PAY_LIST, &lines, &[NOTE]);
    let of_the_layout = of_the_layout_model(
        &[
            &["Family name", "Pay"],
            &["Berg", "19.5"],
            &["Holm", "22.4"],
            &["Lindqvist", "21.0"],
        ],
        &lines[..4],
    );
    let mut on_the_page = lines.to_vec();
    on_the_page.push(NOTE);

    let document = assemble(vec![block(&on_the_page)], &[of_the_engine, of_the_layout], None);
    assert_eq!(document.tables.len(), 2);
    let beside = document
        .elements
        .iter()
        .filter(|element| !matches!(element.kind, ElementKind::Table { .. }))
        .flat_map(|element| element.text.split_whitespace());
    let cells = document.tables.iter().flat_map(|table| table.cells.iter().flatten());
    let printed: Vec<&str> = beside.chain(cells.flat_map(|cell| cell.split_whitespace())).collect();
    let count = |token: &str| printed.iter().filter(|word| **word == token).count();
    for token in ["Early", "crew", "total", "43.1"] {
        assert_eq!(count(token), 1, "{token}: {printed:?}");
    }
    for token in ["Berg", "19.5", "Holm", "22.4", "Lindqvist", "21.0"] {
        assert!(count(token) >= 1, "{token}: {printed:?}");
    }
}

/// A record with the words of a table and without a line of the read shows the place of no line. A block in
/// the box of such a table keeps its lines in the line check, also on a page where another table has lines. ~keep
#[test]
fn a_table_with_words_and_without_lines_of_the_read_takes_no_block_in_the_line_check() {
    let page = [block_in_box(&["Lindqvist 21.0"])];
    let with_lines = table(DUTY, DUTY_LINES, &[NOTE]);
    let (kept, gone) = checked(&page, &[with_lines, layout_table()], HashSet::new());
    assert!(kept.is_none() && gone.is_empty(), "{gone:?}");
}

/// A record with lines in the box of its table and with no line beside it is a record of lines. ~keep
#[test]
fn a_table_with_lines_in_its_box_and_none_beside_it_takes_its_block_in_the_line_check() {
    let page = [block_in_box(&["Lindqvist 21.0"])];
    let (_, gone) = checked(&page, &[table(PAY_LIST, PAY_LIST_LINES, &[])], HashSet::new());
    assert_eq!(gone, HashSet::from([0]));
}

/// The check of the whole block takes no block for a table of the layout model: such a table takes only a
/// whole line that it prints at its place. A block in its box with a part of a cell, or with one value of a
/// cell with two values, stays and prints twice. A word that no cell holds keeps its block. ~keep
#[test]
fn the_check_of_the_whole_block_takes_no_block_for_a_layout_table() {
    let rows: &[&[&str]] = &[
        &["Family name", "Pay"],
        &["Lindqvist", "21 22"],
        &["Early crew total", "43"],
    ];
    let lines = ["Family name Pay", "Lindqvist 21 22", "Early crew total 43"];
    let printed = of_the_layout_model(rows, &lines);
    let coverage = TableTokenCoverage::new(&printed, false);
    let leaves = |line: &str| {
        let block = block_in_box(&[line]);
        paragraph_is_covered_and_carried_by_table(&block, line, &printed, &coverage, &Default::default())
    };
    assert!(!leaves("Early crew"), "a part of a cell");
    assert!(!leaves("21"), "one value of two in a cell");
    assert!(!leaves("Late crew"), "a word that no cell holds");
}

/// A block whose lines stand in the box of `table`, 10 points apart.
fn block_in_box(lines: &[&str]) -> PdfParagraph {
    let mut paragraph = block(lines);
    for (index, line) in paragraph.lines.iter_mut().enumerate() {
        let y = 780.0 - 5.0 * index as f32;
        line.baseline_y = Some(y);
        let segment = &mut line.segments[0];
        (segment.y, segment.baseline_y, segment.height) = (y, y, 5.0);
    }
    paragraph.block_bbox = Some((40.0, 780.0 - 5.0 * (lines.len() - 1) as f32, 560.0, 785.0));
    paragraph
}

const CREW: &[&[&str]] = &[
    &["Family\nname", "Start\ntime", "Finish\ntime", "Pay"],
    &["Lindqvist", "6:00", "14:00", "< 21.0"],
    &["Okafor", "8:07", "15:11", "22.1"],
    &["Early crew total", "", "", "43.1"],
];

/// The page of these blocks and a note below the table, as the result prints it. The check of the whole
/// paragraph runs first, then the lines that a table prints leave. ~keep
fn crew_page(blocks: &[&[&str]]) -> String {
    let mut page: Vec<PdfParagraph> = blocks.iter().map(|lines| block_in_box(lines)).collect();
    page.push(block(&[NOTE]));
    page[blocks.len()].block_bbox = Some((40.0, 20.0, 560.0, 40.0));
    text_beside(page, &[table(CREW, &[], &[NOTE])])
}

#[test]
fn a_block_of_whole_cells_leaves_when_its_lines_hold_parts_of_a_cell() {
    let columns: &[&[&str]] = &[
        &["Family", "name", "Lindqvist", "Okafor"],
        &["Start", "time"],
        &["Finish", "time"],
        &["6:00", "8:07"],
        &["14:00", "15:11"],
    ];
    assert_eq!(crew_page(columns), NOTE);
    // The lines of the titles can hold a part of several cells. ~keep
    assert_eq!(crew_page(&[&["Family Start Finish", "name time time"]]), NOTE);
}

/// The titles of the page stay, and a label whose words stand in two rows stays, with both checks. ~keep
#[test]
fn a_title_and_a_label_that_the_table_does_not_print_stay_on_the_page() {
    for label in ["Early crew", "Lindqvist Okafor"] {
        assert_eq!(crew_page(&[&[label], &["Start", "time"]]), format!("{label} {NOTE}"));
    }
}

/// The words alone do not show that a longer cell printed the line above it. ~keep
#[test]
fn a_label_a_date_or_a_time_inside_a_longer_cell_stays_on_the_page() {
    for (line, cell) in [
        ("Early crew", "Early crew total"),
        ("2025-12-27", "Due 2025-12-27 noon"),
        ("10:30", "From 10:30 on"),
    ] {
        let mut page = vec![block_in_box(&[line]), block(&[NOTE])];
        page[1].block_bbox = Some((40.0, 20.0, 560.0, 40.0));
        let rows: &[&[&str]] = &[&["Family name", "Pay"], &["Lindqvist", "21.0"], &[cell, "43.1"]];
        assert_eq!(
            text_beside(page, &[table(rows, &[], &[NOTE])]),
            format!("{line} {NOTE}")
        );
    }
}

/// A line that a cell of two lines printed leaves, also when it stands in a block of its own (#5264). ~keep
#[test]
fn a_wrapped_line_of_a_cell_leaves_in_a_block_of_its_own() {
    const STOP: &[&str] = &["The bus stops in front of the", "Ecole du nord"];
    let cell = STOP.join("\n");
    let rows: &[&[&str]] = &[&["Line", "Place"], &["12", &cell]];
    let printed = [table(
        rows,
        &["Line Place", "12 The bus stops in front of the", "Ecole du nord"],
        &[NOTE],
    )];
    let mut page = vec![block_in_box(&STOP[..1]), block_in_box(&STOP[1..]), block(&[NOTE])];
    page[2].block_bbox = Some((40.0, 20.0, 560.0, 40.0));
    assert_eq!(text_beside(page, &printed), NOTE);
}

const LONG_CELL: &[&[&str]] = &[
    &["Family name", "Pay"],
    &["Lindqvist", "21.0"],
    &["Early crew total\nof the lock house", "43.1"],
];

/// A cell of a table of the text layer can hold a line of the page and more words. A line of two or more
/// words leaves then. ~keep
#[test]
fn a_part_of_a_cell_line_leaves_beside_a_table_of_the_text_layer() {
    let of_the_text_layer = Table {
        ocr_read: TableOcrRead(None),
        ..table(LONG_CELL, &[], &[])
    };
    for line in ["Early crew", "the lock house"] {
        let mut page = vec![block_in_box(&[line]), block(&[NOTE])];
        page[1].block_bbox = Some((40.0, 20.0, 560.0, 40.0));
        assert_eq!(
            text_beside(page, std::slice::from_ref(&of_the_text_layer)),
            NOTE,
            "{line}"
        );
    }
}

/// Beside a table read with OCR, a part of a line of a cell is not enough, and the signs of the line count
/// too. ~keep
#[test]
fn a_line_that_is_no_whole_line_of_the_cell_stays_beside_a_table_read_with_ocr() {
    for (line, cell) in [
        ("Early crew", "Early crew total\nof the lock house"),
        ("the lock house", "Early crew total\nof the lock house"),
        ("3.2 net", "-3.2 net\nof the lock house"),
    ] {
        let mut page = vec![block_in_box(&[line]), block(&[NOTE])];
        page[1].block_bbox = Some((40.0, 20.0, 560.0, 40.0));
        let rows: &[&[&str]] = &[&["Family name", "Pay"], &["Lindqvist", "21.0"], &[cell, "43.1"]];
        assert_eq!(
            text_beside(page, &[table(rows, &[], &[NOTE])]),
            format!("{line} {NOTE}")
        );
    }
}

/// The table that OCR read as `inside`, with one cell that holds `line` and more words, and `line` on the page.
fn page_with_a_part_of_a_cell(line: &str, cell: &str, inside: &[&str], strays: &[&str]) -> String {
    let rows: &[&[&str]] = &[&["Family name", "Pay"], &["Lindqvist", "21.0"], &[cell, "43.1"]];
    let mut printed = table(rows, inside, &[NOTE]);
    let read = Arc::make_mut(printed.ocr_read.0.as_mut().unwrap());
    read.strays = strays.iter().map(|word| word.to_string()).collect();
    let mut page = vec![block_in_box(&[line]), block(&[NOTE])];
    page[1].block_bbox = Some((40.0, 20.0, 560.0, 40.0));
    text_beside(page, &[printed])
}

/// OCR read the line in the box, and the table prints each word of the read, so its cell got the words from
/// this line. ~keep
#[test]
fn a_part_of_a_cell_leaves_when_the_table_prints_each_word_that_ocr_read_there() {
    for (line, cell, rest) in [
        ("-2", "7635 -2", "7635"),
        ("bad 3", "3134 bad 3", "3134"),
        // The next cell of the row starts with a number, and the sign is not the sign of that number. ~keep
        ("net <", "3646 net <", "3646"),
        ("(For joint owners)", "Appendix (For joint owners)", "Appendix"),
    ] {
        let inside = ["Family name Pay", "Lindqvist 21.0", rest, line, "43.1"];
        assert_eq!(page_with_a_part_of_a_cell(line, cell, &inside, &[]), NOTE, "{line}");
    }
}

/// A line is the only print when the table dropped it, when OCR did not read it in the box, or when its order or
/// its sign is not what OCR read. ~keep
#[test]
fn a_part_of_a_cell_stays_when_the_read_does_not_show_that_the_cell_printed_it() {
    let rows = ["Family name Pay", "Lindqvist 21.0"];
    let cases: [(&str, &str, &[&str], &[&str]); 5] = [
        (
            "Early crew",
            "Early crew total",
            &["Early crew", "Early crew total 43.1"],
            &[],
        ),
        ("Early crew", "Early crew total", &["Early crew total 43.1"], &[]),
        // The same words in another order are another line. ~keep
        ("Early crew", "Early crew total", &["crew Early", "total 43.1"], &[]),
        (
            "Early crew",
            "Early crew total",
            &["Early crew", "total 43.1"],
            &["crew"],
        ),
        ("3.2 net", "-3.2 net pay", &["-3.2 net", "pay 43.1"], &[]),
    ];
    for (line, cell, read, strays) in cases {
        let inside: Vec<&str> = rows.iter().chain(read).copied().collect();
        assert_eq!(
            page_with_a_part_of_a_cell(line, cell, &inside, strays),
            format!("{line} {NOTE}"),
            "{read:?} {strays:?}"
        );
    }
}

/// The rule for lines of a cell reads only cells of several lines. A line break at the end of a cell does
/// not make a second line. Other rules compare a line with a whole cell. ~keep
#[test]
fn only_a_cell_of_several_lines_has_whole_lines() {
    for (cell, expected) in [
        ("Early crew\nof the lock house", true),
        ("Early crew", false),
        ("Early crew\n", false),
    ] {
        let printed = table(&[&["Family name", "Pay"], &[cell, "43.1"]], &[], &[]);
        assert_eq!(is_a_whole_line_of_a_cell("Early crew", &printed), expected, "{cell:?}");
    }
}

/// A turned line is not a line of a cell, also when it has the words of one (#5295). ~keep
#[test]
fn a_turned_line_with_the_words_of_a_cell_line_stays_beside_each_kind_of_table() {
    let read = table(LONG_CELL, &[], &[NOTE]);
    let of_the_text_layer = Table {
        ocr_read: TableOcrRead(None),
        ..read.clone()
    };
    for printed in [read, of_the_text_layer] {
        for (turn, expected) in [(0.0, NOTE.to_string()), (90.0, format!("Early crew total {NOTE}"))] {
            let mut page = vec![block_in_box(&["Early crew total"]), block(&[NOTE])];
            page[0].lines[0].segments[0].rotation_degrees = turn;
            page[1].block_bbox = Some((40.0, 20.0, 560.0, 40.0));
            assert_eq!(
                text_beside(page, std::slice::from_ref(&printed)),
                expected,
                "turned by {turn}, read with OCR: {}",
                printed.ocr_read.0.is_some()
            );
        }
    }
}

/// A turned label beside a table read with OCR stays (#5295). ~keep
#[test]
fn a_turned_label_beside_a_table_read_with_ocr_stays() {
    let mut label = block_in_box(&["Early crew"]);
    label.lines[0].segments[0].rotation_degrees = 90.0;
    let mut page = vec![label, block(&[NOTE])];
    page[1].block_bbox = Some((40.0, 20.0, 560.0, 40.0));
    assert_eq!(
        text_beside(page, &[table(CREW, &[], &[NOTE])]),
        format!("Early crew {NOTE}")
    );
}

#[test]
fn a_block_that_is_no_whole_cells_of_one_row_stays() {
    let blocks: &[&[&str]] = &[
        // A title that the table has only inside a longer cell. ~keep
        &["Early crew"],
        // One word of the cell is missing between the two. ~keep
        &["Early total"],
        // The words stand in two rows, and in parts of two cells of one row. ~keep
        &["Lindqvist Okafor"],
        &["Start 15:11"],
        &["Family time"],
        // No sign, another separator, and the numbers of `6:00` and `14:00` in one word. ~keep
        &["21.0"],
        &["6.00"],
        &["6:14"],
    ];
    for lines in blocks {
        let (kept, gone) = checked(&[block_in_box(lines)], &[table(CREW, &[], &[NOTE])], HashSet::new());
        assert!(kept.is_none() && gone.is_empty(), "{lines:?}");
    }
}

#[test]
fn each_cell_stands_for_one_block() {
    let title: &[&str] = &["Start", "time"];
    assert_eq!(crew_page(&[title, title]), format!("Start time {NOTE}"));
    // The check of a whole paragraph took a block that is no whole cells: its words pay as well. ~keep
    let page = [block_in_box(&["Start, time"]), block_in_box(title)];
    let printed = [table(CREW, &[], &[NOTE])];
    let (kept, gone) = checked(&page, &printed, HashSet::from([0]));
    assert!(kept.is_none() && gone == HashSet::from([0]));
    let (kept, gone) = checked(&page, &printed, HashSet::new());
    assert!(kept.is_some() && gone == HashSet::from([1]));
}

#[test]
fn a_block_that_holds_a_title_twice_stays_when_the_table_prints_it_once() {
    let twice = [block_in_box(&["Start", "time", "Start", "time"])];
    let (kept, gone) = checked(&twice, &[table(CREW, &[], &[NOTE])], HashSet::new());
    assert!(kept.is_none() && gone.is_empty());
}

/// The words of the short cell stand in the long cell as well, and the short cell comes first in the row.
#[test]
fn a_block_leaves_for_the_long_cell_when_a_short_cell_holds_a_part_of_it() {
    let titles = table(&[&["Start", "Start time"], &["6:00", "7:15"]], &[], &[NOTE]);
    let (kept, gone) = checked(&[block_in_box(&["Start time"])], &[titles], HashSet::new());
    assert!(kept.is_some() && gone == HashSet::from([0]));
}

/// Two tables with the same cells: the block that left beside one of them uses no cell of the other.
#[test]
fn a_block_that_left_beside_one_table_leaves_the_cells_of_its_twin() {
    let title = block_in_box(&["Start", "time"]);
    let mut lower_title = title.clone();
    for line in &mut lower_title.lines {
        line.baseline_y = line.baseline_y.map(|y| y - 400.0);
        let segment = &mut line.segments[0];
        (segment.y, segment.baseline_y) = (segment.y - 400.0, segment.baseline_y - 400.0);
    }
    lower_title.block_bbox = Some((40.0, 375.0, 560.0, 385.0));
    let upper = table(CREW, &[], &[NOTE]);
    let mut lower = upper.clone();
    let bbox = lower.bounding_box.as_mut().expect("the table has a box");
    (bbox.y0, bbox.y1) = (bbox.y0 - 400.0, bbox.y1 - 400.0);
    let (kept, gone) = checked(&[title, lower_title], &[upper, lower], HashSet::from([0]));
    assert!(kept.is_some() && gone == HashSet::from([0, 1]));
}

#[test]
fn a_block_of_whole_cells_stays_outside_the_box_and_beside_a_table_without_a_read() {
    let title = block_in_box(&["Start", "time"]);
    let mut below = title.clone();
    below.lines[1].segments[0].y = 700.0;
    let mut captioned = title.clone();
    captioned.caption_for = Some(0);
    let read = table(CREW, &[], &[NOTE]);
    let unread = Table {
        ocr_read: TableOcrRead(None),
        ..read.clone()
    };
    let no_box = Table {
        bounding_box: None,
        ..read.clone()
    };
    // Another table of the page is read with OCR, so the page is asked in each case. ~keep
    let other = table(&[&["Zinc", "7"]], &[], &[NOTE]);
    for (page, printed, leaves) in [
        (&title, &read, true),
        (&below, &read, false),
        (&captioned, &read, false),
        (&title, &unread, false),
        (&title, &no_box, false),
    ] {
        let (kept, gone) = checked(
            std::slice::from_ref(page),
            &[printed.clone(), other.clone()],
            HashSet::new(),
        );
        assert_eq!((kept.is_some(), gone.contains(&0)), (leaves, leaves));
    }
}
