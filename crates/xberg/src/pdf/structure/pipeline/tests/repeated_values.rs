//! A table takes no more copies of a value than it prints: an equal value in a row the grid
//! missed stays in the text.

use super::*;

fn coverage(rows: Vec<Vec<&'static str>>) -> Vec<TableCoverage> {
    vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 30.0,
            y0: 300.0,
            x1: 560.0,
            y1: 420.0,
        },
        rows,
    )]
}

/// One printed line, one segment per cell, 130pt apart from x 40.
fn line(cells: &[&str], baseline_y: f32) -> Vec<SegmentData> {
    cells
        .iter()
        .enumerate()
        .map(|(index, cell)| column_seg(cell, 40.0 + index as f32 * 130.0, 100.0, baseline_y))
        .collect()
}

fn kept(segments: Vec<SegmentData>, coverage: &[TableCoverage]) -> Vec<String> {
    filter_segments_by_table_bboxes(segments, coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect()
}

/// A statement whose grid holds every other row. The rows it missed repeat a date, a
/// description and an amount of the rows it holds, and are printed above them.
#[test]
fn a_value_equal_to_one_of_another_row_is_kept() {
    let coverage = coverage(vec![
        vec!["01/03/2026", "Card payment", "1,118.11", "5,120.11"],
        vec!["02/03/2026", "Water rates", "88.20", "3,913.80"],
    ]);
    let mut segments = line(&["01/03/2026", "Card payment", "45.00", "5,075.11"], 400.0);
    segments.extend(line(&["01/03/2026", "Card payment", "1,118.11", "5,120.11"], 385.0));
    segments.extend(line(&["02/03/2026", "Bank charges", "1,118.11", "3,825.60"], 370.0));
    segments.extend(line(&["02/03/2026", "Water rates", "88.20", "3,913.80"], 355.0));

    assert_eq!(
        kept(segments, &coverage),
        [
            "01/03/2026",
            "Card payment",
            "45.00",
            "5,075.11",
            "02/03/2026",
            "Bank charges",
            "1,118.11",
            "3,825.60"
        ]
    );
}

/// A missed row that shares more words with a row than a shorter row holds does not take the
/// shorter row's date.
#[test]
fn a_whole_row_goes_before_a_longer_likeness() {
    let coverage = coverage(vec![
        vec!["01/03/2026", "Card payment London UK", "45.00", "5,120.11"],
        vec!["01/03/2026", "Fee", "5.00", "5,115.11"],
    ]);
    let mut segments = line(&["01/03/2026", "Card payment London UK", "99.00", "5,016.11"], 400.0);
    segments.extend(line(&["01/03/2026", "Fee", "5.00", "5,115.11"], 385.0));
    segments.extend(line(
        &["01/03/2026", "Card payment London UK", "45.00", "5,120.11"],
        370.0,
    ));

    assert_eq!(
        kept(segments, &coverage),
        ["01/03/2026", "Card payment London UK", "99.00", "5,016.11"]
    );
}

/// The first word of a cell printed again beside it does not take the cell's words.
#[test]
fn a_cell_goes_before_one_of_its_words() {
    let coverage = coverage(vec![vec!["Check the ignition pin", "Yes"]]);
    let segments = line(&["Check", "Check the ignition pin", "Yes"], 400.0);

    assert_eq!(kept(segments, &coverage), ["Check"]);
}

/// Two equal rows, each printed as one run, of which the grid holds one.
#[test]
fn a_repeated_row_printed_as_one_run_is_kept_once() {
    let coverage = coverage(vec![vec!["Fee", "45.00"]]);
    let mut segments = line(&["Fee 45.00"], 400.0);
    segments.extend(line(&["Fee 45.00"], 385.0));

    assert_eq!(kept(segments, &coverage), ["Fee 45.00"]);
}

/// A kerning pair splits `New York` into two runs: they use up the cell's `New`, and only that.
#[test]
fn a_split_word_takes_the_copy_it_spells() {
    let coverage = coverage(vec![vec!["New York", "Y", "100"]]);
    let mut segments = line(&["New", "Jersey", "N", "90"], 400.0);
    segments.extend([
        column_seg("New Y", 40.0, 30.0, 385.0),
        column_seg("ork", 70.0, 15.0, 385.0),
        column_seg("Y", 170.0, 8.0, 385.0),
        column_seg("100", 300.0, 15.0, 385.0),
    ]);

    assert_eq!(kept(segments, &coverage), ["New", "Jersey", "N", "90"]);
}

/// A row that holds a run only inside a longer cell word is where the run is printed, whatever
/// another row holds.
#[test]
fn a_piece_of_a_cell_word_is_no_copy_of_a_word_elsewhere() {
    let coverage = coverage(vec![vec!["10", "π", "0.0882", "PASS"], vec!["11", "0.2092 π1", "PASS"]]);
    let mut segments = line(&["10", "π", "0.0882", "PASS"], 400.0);
    segments.extend(line(&["11", "π", "0.2092", "PASS"], 385.0));

    assert!(kept(segments, &coverage).is_empty());
}

/// A turned label that starts where an equal upright value does is a print of its own.
#[test]
fn a_turned_label_over_an_equal_value_is_kept() {
    let coverage = coverage(vec![vec!["4", "30"]]);
    let mut segments = line(&["4", "30"], 400.0);
    segments.push(SegmentData {
        rotation_degrees: 90.0,
        ..column_seg("4", 40.0, 10.0, 400.0)
    });

    assert_eq!(kept(segments, &coverage), ["4"]);
}

/// A bold face drawn as the same run twice in one place is one print of its cell.
#[test]
fn a_run_drawn_twice_in_one_place_is_one_copy() {
    let coverage = coverage(vec![vec!["01/03/2026", "88.20"]]);
    let mut segments = line(&["01/03/2026", "88.20"], 400.0);
    segments.extend(line(&["01/03/2026", "88.20"], 400.2));

    assert!(kept(segments, &coverage).is_empty());
}

/// Digits inside another number are no copy of a word: the table prints neither `10` of the first row.
#[test]
fn digits_inside_another_number_are_no_copy() {
    let coverage = coverage(vec![vec!["Fee", "100"], vec!["Tax", "10"]]);
    let mut segments = line(&["Fee", "10"], 400.0);
    segments.extend(line(&["Fee", "100"], 385.0));
    segments.extend(line(&["Tax", "10"], 370.0));
    assert_eq!(kept(segments, &coverage), ["Fee", "10"]);
}

#[test]
fn a_quantity_equal_to_a_part_of_the_rows_date_is_kept() {
    let coverage = coverage(vec![vec!["24/03/2026", "Hinges", "9.50"]]);
    let segments = line(&["24/03/2026", "Hinges", "24", "9.50"], 400.0);
    assert_eq!(kept(segments, &coverage), ["24"]);
}

#[test]
fn a_year_is_no_copy_of_a_range_that_holds_it() {
    let coverage = coverage(vec![vec!["Term", "2019-2020"], vec!["Paid", "2020"]]);
    let mut segments = line(&["Due", "2020"], 400.0);
    segments.extend(line(&["Term", "2019-2020"], 385.0));
    segments.extend(line(&["Paid", "2020"], 370.0));
    assert_eq!(kept(segments, &coverage), ["Due", "2020"]);
}

#[test]
fn a_negative_amount_is_no_copy_of_the_positive_one() {
    let coverage = coverage(vec![vec!["Fee", "45.00"]]);
    let mut segments = line(&["Refund", "-45.00"], 400.0);
    segments.extend(line(&["Fee", "45.00", "see the note"], 385.0));
    assert_eq!(kept(segments, &coverage), ["Refund", "-45.00", "see the note"]);
}

/// A country code is a value however short it is.
#[test]
fn a_repeated_two_letter_value_is_kept() {
    let coverage = coverage(vec![vec!["US", "45.00"]]);
    let mut segments = line(&["US", "45.00"], 400.0);
    segments.extend(line(&["US", "45.00"], 385.0));
    assert_eq!(kept(segments, &coverage), ["US", "45.00"]);
}

#[test]
fn a_number_in_three_runs_takes_one_copy() {
    let coverage = coverage(vec![vec!["Rate", "8.63%"]]);
    let printed = |baseline_y: f32| {
        let mut segments = line(&["Rate"], baseline_y);
        segments.extend([
            column_seg("8", 170.0, 5.0, baseline_y),
            column_seg(".", 175.0, 3.0, baseline_y),
            column_seg("63%", 178.0, 18.0, baseline_y),
        ]);
        segments
    };
    assert!(kept(printed(400.0), &coverage).is_empty());
    let segments = [printed(400.0), printed(385.0)].concat();
    assert_eq!(kept(segments, &coverage), ["Rate", "8", ".", "63%"]);
}

/// Neither run is a row's print: one holds more copies than the table, the other parts of two rows.
#[test]
fn a_run_no_row_prints_is_kept() {
    let twice = coverage(vec![vec!["Qty", "100"]]);
    assert_eq!(kept(line(&["100 100"], 400.0), &twice), ["100 100"]);
    let apart = coverage(vec![vec!["Fee", "2.00"], vec!["Tax", "1.00"]]);
    assert_eq!(kept(line(&["Fee 1.00"], 400.0), &apart), ["Fee 1.00"]);
}

/// A note mark and a power are printed apart from the word that the cell joins them to.
#[test]
fn a_script_is_a_part_of_the_word_it_hangs_on() {
    let coverage = coverage(vec![vec!["Total6", "29", "30"]]);
    let script = |text: &str, x: f32| SegmentData {
        font_size: 6.0,
        ..column_seg(text, x, 4.0, 404.0)
    };
    let segments = vec![
        column_seg("Total", 40.0, 24.0, 400.0),
        script("6", 64.0),
        column_seg("2", 170.0, 5.0, 400.0),
        script("9", 175.0),
        column_seg("30", 300.0, 10.0, 400.0),
    ];
    assert!(kept(segments, &coverage).is_empty());
}

#[test]
fn an_amount_is_no_copy_of_the_same_one_below_zero() {
    let coverage = coverage(vec![vec!["01/03/2026", "Card payment", "-45.00"]]);
    let mut segments = line(&["01/03/2026", "Card payment", "45.00"], 400.0);
    segments.extend(line(&["01/03/2026", "Card payment", "-45.00"], 385.0));
    assert_eq!(kept(segments, &coverage), ["01/03/2026", "Card payment", "45.00"]);
}

#[test]
fn a_turned_number_is_no_copy_of_the_same_one_below_zero() {
    let coverage = coverage(vec![vec!["-4", "30"]]);
    let mut segments = line(&["-4", "30"], 400.0);
    segments.push(SegmentData {
        rotation_degrees: 90.0,
        ..column_seg("4", 40.0, 10.0, 350.0)
    });
    assert_eq!(kept(segments, &coverage), ["4"]);
}

/// A long number is compared whole and with its sign too.
#[test]
fn a_long_number_is_no_copy_of_one_that_holds_its_digits() {
    let coverage = coverage(vec![vec!["Account", "123456789"], vec!["Fee", "123,456.78"]]);
    let mut segments = line(&["Other", "12345678"], 400.0);
    segments.extend(line(&["Refund", "-123,456.78"], 385.0));
    segments.extend(line(&["Account", "123456789"], 370.0));
    segments.extend(line(&["Fee", "123,456.78"], 355.0));
    assert_eq!(
        kept(segments, &coverage),
        ["Other", "12345678", "Refund", "-123,456.78"]
    );
}

#[test]
fn a_quantity_equal_to_the_day_of_another_rows_date_is_kept() {
    let coverage = coverage(vec![vec!["24/03/2026", "Card payment", "9.50"]]);
    let mut segments = line(&["25/03/2026", "Card payment", "24", "9.50"], 400.0);
    segments.extend(line(&["24/03/2026", "Card payment", "9.50"], 385.0));
    assert_eq!(kept(segments, &coverage), ["25/03/2026", "Card payment", "24", "9.50"]);
}

/// `{x≤10}` is printed in three runs that part its number.
#[test]
fn a_number_parted_inside_a_word_with_letters_is_the_cells() {
    let coverage = coverage(vec![vec!["{x\u{2264}10}", "0.0882"], vec!["{x=11}", "0.2092"]]);
    let segments = vec![
        column_seg("{x\u{2264}", 40.0, 17.0, 400.0),
        column_seg("1", 57.0, 5.0, 400.0),
        column_seg("0} ", 62.0, 13.0, 400.0),
        column_seg("0.0882", 170.0, 30.0, 400.0),
    ];
    assert!(kept(segments, &coverage).is_empty());
}

/// Two numbers that touch are not one, though a cell elsewhere holds the digits of both.
#[test]
fn numbers_of_touching_columns_stay_two() {
    let coverage = coverage(vec![vec!["Rate", "59804"]]);
    let mut segments = line(&["Qty"], 400.0);
    segments.extend([
        column_seg("59", 170.0, 10.0, 400.0),
        column_seg("804", 180.0, 15.0, 400.0),
    ]);
    segments.extend(line(&["Rate", "59804"], 385.0));
    assert_eq!(kept(segments, &coverage), ["Qty", "59", "804"]);
}

/// A leading decimal separator does not establish that touching runs form a single value.
#[test]
fn decimal_leading_numbers_of_touching_columns_stay_two() {
    for (fraction, joined) in [(".804", "59.804"), (",804", "59,804")] {
        let coverage = coverage(vec![vec![joined]]);
        let mut segments = vec![
            column_seg("59", 170.0, 10.0, 400.0),
            column_seg(fraction, 180.0, 20.0, 400.0),
        ];
        segments.extend(line(&[joined], 385.0));
        assert_eq!(kept(segments, &coverage), ["59", fraction]);
    }
}

/// Figures printed without a space between them are in cells of their own.
#[test]
fn figures_set_without_spaces_are_the_cells_with_their_signs() {
    let coverage = coverage(vec![vec!["Term", "0.25", "-3.7591D+04", "5.0890D+02", "-1.1280D+00"]]);
    let printed = line(&["0.25 -3.7591D+04 5.0890D+02-1.1280D+00"], 400.0);
    assert!(kept(printed, &coverage).is_empty());
    let other = "0.25 -3.7591D+04-5.0890D+02-1.1280D+00";
    assert_eq!(kept(line(&[other], 400.0), &coverage), [other]);
}

/// The page hyphenates words that the cell holds whole. The number between them counts whole.
#[test]
fn a_line_that_starts_and_ends_inside_a_word_is_the_cells() {
    let coverage = coverage(vec![vec!["the population within 120 days of enrollment", "5"]]);
    let segments = line(&["ulation within 120 days of enroll-"], 400.0);
    assert!(kept(segments, &coverage).is_empty());
    let segments = line(&["ulation within 12 days of enroll-"], 400.0);
    assert_eq!(kept(segments, &coverage).len(), 1);
}

/// The page prints a minus as a dash.
#[test]
fn a_dash_before_a_number_is_its_minus() {
    let coverage = coverage(vec![vec!["Balance", "-67", "-60", "-1,234.50"]]);
    let segments = line(&["Balance", "\u{2013}67 \u{2013}60 \u{2013}1,234.50"], 400.0);
    assert!(kept(segments, &coverage).is_empty());
}
