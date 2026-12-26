#![cfg(feature = "pdf")]

//! The limits of the rule that reads the column of line numbers under a number in the top margin. A first number that
//! joins the column is kept in every mode; one that does not follows the header setting. The later numbers are read in
//! every mode. Every page is built from scratch.

mod helpers;

use helpers::pdf_artifact_pages::{
    LAYOUT, MODES, Page, TRANSCRIPT_STEP, cell_at, extract, numbered_page, numbers, pdf, stepped,
};

/// The numbers 1 to 24, one step apart. The 1 stands in the top margin.
fn full_column() -> Vec<(i32, String)> {
    stepped(50, TRANSCRIPT_STEP, 1..=24)
}

/// The 1 at the display row `row`, over the numbers 2 to 23 from the row 90. In line with them it stands at 64.
fn one_over_column(row: i32) -> Vec<(i32, String)> {
    let mut column = vec![(row, "1".to_string())];
    column.extend(stepped(90, TRANSCRIPT_STEP, 2..=23));
    column
}

fn assert_first_number(page: Page, column: &[(i32, String)], joins: bool) {
    let all: Vec<u32> = column.iter().map(|(_, number)| number.parse().unwrap()).collect();
    let bytes = pdf(&[page]);
    for mode in MODES {
        let content = extract(&bytes, mode);
        let want = &all[usize::from(!joins && !mode.0)..];
        assert_eq!(numbers(&content), want, "mode {mode:?}: {content}");
    }
}

#[test]
fn a_layout_line_number_more_than_a_point_off_the_edge_of_the_column_does_not_join_it() {
    let column = full_column();
    let mut page = numbered_page(&column);
    // The 1 stands 1.5 points to the right of the other numbers of one digit.
    page.lines[0].x += 1;
    page.lines[0].state = "1 0 0 1 0.5 0 cm";
    assert_first_number(page, &column, false);
}

#[test]
fn a_layout_line_number_a_third_of_a_row_off_its_place_does_not_join_the_column() {
    // 0.31 of a row above its place.
    let column = one_over_column(56);
    assert_first_number(numbered_page(&column), &column, false);
}

#[test]
fn a_layout_line_number_a_fifth_of_a_row_off_its_place_joins_the_column() {
    // 0.23 of a row above its place.
    let column = one_over_column(58);
    assert_first_number(numbered_page(&column), &column, true);
}

/// The page of `column` with layout words that start `below` points under the rows of the numbers 2 to 9.
fn words_under_rows(column: &[(i32, String)], below: i32) -> Page {
    let mut page = numbered_page(column);
    for (row, _) in &column[1..9] {
        let words = "Marlowe Finch Reporting";
        page.lines
            .push(cell_at(page.media_box, 0, Some(LAYOUT), row + below, 340, words));
    }
    page
}

#[test]
fn layout_words_that_barely_reach_the_rows_are_not_beside_a_line_number() {
    let column = full_column();
    // The words overlap the rows by less than a third of the height.
    assert_first_number(words_under_rows(&column, 8), &column, true);
}

#[test]
fn layout_words_that_reach_past_a_third_of_the_rows_are_beside_a_line_number() {
    let column = full_column();
    // The words overlap the rows by more than a third and less than a half of the height.
    assert_first_number(words_under_rows(&column, 6), &column, false);
}

#[test]
fn layout_time_stamps_beside_line_numbers_are_not_words_beside_them() {
    let column = full_column();
    let mut page = numbered_page(&column);
    // Each number is followed by its testimony. The 1 keeps its own.
    for beside in page.lines.iter_mut().skip(3).step_by(2) {
        beside.tag = Some(LAYOUT);
        beside.text = "10:30:05".to_string();
    }
    assert_first_number(page, &column, true);
}

#[test]
fn the_nearest_line_number_alone_does_not_place_the_column() {
    let mut column = full_column();
    // The 2, the nearest number to the 1, stands 8 points below its place.
    column[1].0 += 8;
    assert_first_number(numbered_page(&column), &column, true);
}
