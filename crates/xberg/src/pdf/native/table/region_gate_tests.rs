use super::*;

use crate::pdf::table_reconstruct::HocrWord;

const WORD_HEIGHT: u32 = 10;

fn word(text: &str, left: u32, top: u32) -> HocrWord {
    HocrWord {
        text: text.to_string(),
        left,
        top,
        width: 5 * text.chars().count() as u32,
        height: WORD_HEIGHT,
        confidence: 95.0,
    }
}

fn token_rows(region: &[HocrWord]) -> Vec<Vec<(HocrWord, Vec<&HocrWord>)>> {
    crate::table_core::multi_cell_token_rows(region, REGION_ROW_THRESHOLD_RATIO)
}

/// One line of running text: words three units apart, well inside the cell-merge gap of
/// `0.6 * WORD_HEIGHT`.
fn prose_line(words: &mut Vec<HocrWord>, text: &str, left: u32, top: u32) {
    let mut x = left;
    for token in text.split_whitespace() {
        let next = word(token, x, top);
        x = next.left + next.width + 3;
        words.push(next);
    }
}

fn indented_paragraph() -> Vec<HocrWord> {
    let mut words = Vec::new();
    prose_line(&mut words, "The committee met on the fourth day", 60, 100);
    prose_line(&mut words, "of the month and reviewed the budget for", 40, 112);
    prose_line(&mut words, "the coming year before it adjourned and", 40, 124);
    prose_line(&mut words, "agreed to publish the minutes in full.", 40, 136);
    words
}

/// A header and two complete rows over four rows that fill only their label column.
fn sparse_table(with_header: bool) -> Vec<HocrWord> {
    let columns = [40, 160, 260, 360];
    let mut words = Vec::new();
    if with_header {
        for (left, label) in columns.iter().zip(["Name", "Qty", "Price", "Note"]) {
            words.push(word(label, *left, 100));
        }
    }
    for row in 0..6u32 {
        let top = 120 + row * 20;
        words.push(word(&format!("Item{row}"), columns[0], top));
        if row < 2 {
            words.push(word(&format!("{}", row + 3), columns[1], top));
            words.push(word(&format!("{row}.50"), columns[2], top));
            words.push(word("boxed", columns[3], top));
        }
    }
    words
}

#[test]
fn an_indented_paragraph_reaches_reconstruction_but_fails_the_cell_gate() {
    let paragraph = indented_paragraph();

    let regions = cluster_words_into_vertical_regions_with_rules(&paragraph, &[]);
    assert_eq!(
        regions.len(),
        1,
        "the shape filter keeps the paragraph as a candidate region, got {regions:?}"
    );
    assert_eq!(token_rows(&regions[0]).len(), 0);
    assert!(!has_multi_cell_rows(&token_rows(&regions[0])));
}

#[test]
fn a_sparse_table_with_three_multi_cell_rows_passes_the_cell_gate() {
    let table = sparse_table(true);

    assert_eq!(token_rows(&table).len(), 3);
    assert!(has_multi_cell_rows(&token_rows(&table)));
}

#[test]
fn a_region_with_two_multi_cell_rows_fails_the_cell_gate() {
    let table = sparse_table(false);

    assert_eq!(token_rows(&table).len(), 2);
    assert!(!has_multi_cell_rows(&token_rows(&table)));
}

/// The eight-column grid of `preserves_grouped_eight_column_table_without_descriptors`, moved
/// below the paragraph: every word 30 wide, a heading row, six numeric rows.
fn eight_column_grid(top: u32) -> Vec<HocrWord> {
    let columns = [20, 100, 180, 260, 320, 400, 480, 560];
    let fixed = |text: &str, left: u32, word_top: u32| HocrWord {
        width: 30,
        ..word(text, left, word_top)
    };
    let mut words: Vec<HocrWord> = columns.iter().map(|&left| fixed("Heading", left, top)).collect();
    for row in 0..6u32 {
        for (column, &left) in columns.iter().enumerate() {
            words.push(fixed(&format!("{}.{column}", row + 1), left, top + 30 + row * 12));
        }
    }
    words
}

fn reconstruct_page(regions: &[Vec<HocrWord>], region_rules: &[usize]) -> Vec<RegionTable> {
    reconstruct_page_region_tables(
        regions,
        792.0,
        1,
        false,
        region_rules,
        &source_columns::PageRules::new(&[], true),
    )
    .0
}

#[test]
fn a_paragraph_region_never_enters_generic_reconstruction() {
    take_region_path_log();
    let regions = vec![indented_paragraph(), eight_column_grid(300)];

    let tables = reconstruct_page(&regions, &[0, 0]);

    let log = take_region_path_log();
    assert!(
        !log.contains(&("generic", 100)),
        "the paragraph must be skipped before generic reconstruction, got {log:?}"
    );
    assert!(
        log.contains(&("generic", 300)),
        "the grid must still be reconstructed, got {log:?}"
    );
    assert_eq!(tables.len(), 1, "only the grid reconstructs");
    assert_eq!(tables[0].0.cells[0].len(), 8);
}

#[test]
fn a_ruled_region_with_two_multi_cell_rows_still_enters_generic_reconstruction() {
    let sparse = sparse_table(false);
    assert!(!has_multi_cell_rows(&token_rows(&sparse)));
    take_region_path_log();

    reconstruct_page(std::slice::from_ref(&sparse), &[2]);

    let log = take_region_path_log();
    assert!(
        log.contains(&("generic", 120)),
        "a region with its own rules keeps the generic path, got {log:?}"
    );
}

#[test]
fn a_gated_region_still_reaches_the_definition_grid_fallback() {
    let sparse = sparse_table(false);
    take_region_path_log();

    reconstruct_page(std::slice::from_ref(&sparse), &[0]);

    let log = take_region_path_log();
    assert!(
        !log.contains(&("generic", 120)),
        "an unruled region with two multi-cell rows skips generic reconstruction, got {log:?}"
    );
    assert!(
        log.contains(&("definition_grid", 120)),
        "the definition-grid fallback must still see the region, got {log:?}"
    );
}

/// One row of cells, each cell's words three units apart and the cells far enough apart that the
/// cell merge keeps them separate.
fn cell_row(words: &mut Vec<HocrWord>, cells: &[(&str, u32)], top: u32) {
    for &(text, left) in cells {
        prose_line(words, text, left, top);
    }
}

/// A one-cell section title over two dense numeric rows, as budget-fy1997-historical-tables p190
/// sets "Assistance to students:" above its two programme rows: a label with leader dots, then
/// value columns where a missing value is a run of leader dots.
fn titled_numeric_section() -> Vec<HocrWord> {
    let mut words = Vec::new();
    cell_row(&mut words, &[("Assistance to students:", 40)], 100);
    cell_row(
        &mut words,
        &[
            ("Veterans education benefits ..........", 50),
            ("1,564", 260),
            ("1,564", 300),
            ("........", 340),
            ("1,352", 400),
            ("1,352", 440),
            ("........", 480),
        ],
        114,
    );
    cell_row(
        &mut words,
        &[
            ("Student assistance and other ..........", 50),
            ("7,036", 260),
            ("6,966", 300),
            ("70", 350),
            ("7,800", 400),
            ("7,724", 440),
            ("76", 490),
        ],
        128,
    );
    words
}

#[test]
fn a_titled_section_of_two_numeric_rows_passes_the_gate() {
    let section = titled_numeric_section();
    let rows = token_rows(&section);

    assert_eq!(rows.len(), 2, "the title is one cell, got {rows:?}");
    assert!(!has_multi_cell_rows(&rows));
    assert!(has_numeric_data_rows(&rows));
    assert!(admits_generic_reconstruction(&section, 0, false, &[]));
}

#[test]
fn numeric_cell_words_strip_grouping_sign_and_currency_marks() {
    for word in ["1,564", "(44.0)", "$12", "3.5%", "-7", "12*", "1.5-"] {
        assert!(is_numeric_cell_word(word), "{word} is numeric");
    }
    for word in ["5x", "d", "=", ".", "m", "\u{2212}1"] {
        assert!(!is_numeric_cell_word(word), "{word} is not numeric");
    }
    assert!(is_leader_placeholder("........"));
    assert!(!is_leader_placeholder("."));
}

/// gutenberg-38769-p123: a display formula whose prose row and denominator row split into cells.
#[test]
fn a_formula_with_one_numeric_row_fails_the_gate() {
    let mut words = Vec::new();
    cell_row(
        &mut words,
        &[
            ("we find that (\u{3b2} \u{2212} \u{3b3})( \u{3b2}", 40),
            ("\u{2212} \u{3b3} ) + (\u{3b3} \u{2212} \u{3b1})( \u{3b3}", 220),
            ("\u{2212} \u{3b1} )", 400),
        ],
        100,
    );
    cell_row(
        &mut words,
        &[("i cot \u{3c9} =", 40), ("0 0", 220), ("0 0", 300), ("0 0", 400)],
        114,
    );
    let rows = token_rows(&words);

    assert_eq!(rows.len(), 2);
    assert_eq!(numeric_data_row_count(&rows), 1);
    assert!(!has_numeric_data_rows(&rows));
    assert!(!admits_generic_reconstruction(&words, 0, false, &[]));
}

/// nist-sp800-22r1a-p49: a worked example row and the subscripts under it, two numerals at most.
#[test]
fn a_subscript_row_with_two_numerals_fails_the_gate() {
    let mut words = Vec::new();
    cell_row(
        &mut words,
        &[
            ("For the example in \u{2207}\u{3c8} = 2.8 \u{2212} 1.2", 40),
            ("this", 300),
            ("section,", 360),
        ],
        100,
    );
    cell_row(
        &mut words,
        &[("m", 80), ("m", 140), ("m \u{2212} 1", 200), ("3", 280), ("2", 340)],
        114,
    );

    assert!(!has_numeric_data_rows(&token_rows(&words)));
    assert!(!admits_generic_reconstruction(&words, 0, false, &[]));
}

/// nasa-naca-report-1135-p53: OCR'd chart tick labels beside curve labels, one numeral per row.
#[test]
fn chart_tick_rows_fail_the_gate() {
    let mut words = Vec::new();
    cell_row(&mut words, &[("1.5-", 40), ("d 2.6", 200)], 100);
    cell_row(&mut words, &[("14-", 40), (": 2.4", 200)], 114);
    cell_row(&mut words, &[("13-", 40), (": 2.2", 200)], 128);
    let three_rows = token_rows(&words);
    assert_eq!(three_rows.len(), 3);
    assert_eq!(numeric_data_row_count(&three_rows), 0);

    let two_rows: Vec<HocrWord> = words.into_iter().filter(|word| word.top < 128).collect();
    assert!(!has_numeric_data_rows(&token_rows(&two_rows)));
    assert!(!admits_generic_reconstruction(&two_rows, 0, false, &[]));
}

fn boxed(text: &str, left: u32, top: u32, right: u32, bottom: u32) -> HocrWord {
    HocrWord {
        width: right - left,
        height: bottom - top,
        ..word(text, left, top)
    }
}

/// Boxes 7 and 8 of ntrs-20040081236 p50's report documentation form, at the page's own word
/// positions: a heading row across both boxes, a wrapped second heading line in box 8, and an
/// address in box 7 with box 8's single value beside its second line.
fn form_boxes_seven_and_eight() -> Vec<HocrWord> {
    let mut words = Vec::new();
    for (text, left, right) in [
        ("7.", 52, 58),
        ("PERFORMING", 64, 115),
        ("ORGANIZATION", 117, 176),
        ("NAME(S)", 179, 211),
        ("AND", 214, 230),
        ("ADDRESS(ES)", 233, 285),
        ("8.", 410, 416),
        ("PERFORMING", 421, 472),
        ("ORGANIZATION", 475, 534),
    ] {
        words.push(boxed(text, left, 206, right, 213));
    }
    words.push(boxed("REPORT", 422, 214, 453, 220));
    words.push(boxed("NUMBER", 456, 214, 488, 220));
    words.push(boxed("Aeroflightdynamics", 65, 223, 153, 233));
    words.push(boxed("Directorate,", 156, 223, 208, 233));
    for (text, left, right) in [
        ("U.S.", 65, 85),
        ("Army", 87, 113),
        ("RDECOM", 115, 162),
        ("at", 165, 173),
        ("Ames", 175, 201),
        ("Research", 204, 244),
        ("Center,", 247, 278),
        ("and", 281, 297),
    ] {
        words.push(boxed(text, left, 236, right, 246));
    }
    words.push(boxed("A-0309129", 423, 241, 474, 251));
    for (text, left, right) in [
        ("Ames", 65, 91),
        ("Research", 94, 134),
        ("Center,", 137, 168),
        ("Moffett", 171, 204),
        ("Field,", 207, 232),
        ("CA", 235, 251),
        ("94035-1000", 253, 306),
    ] {
        words.push(boxed(text, left, 249, right, 259));
    }
    words
}

const FORM_PAGE_HEIGHT: f32 = 792.0;

#[test]
fn a_form_box_pair_is_admitted_only_with_its_vertical_ruling() {
    let boxes = form_boxes_seven_and_eight();
    // The page strokes the divider between the two boxes and the one above them as one path.
    let divider = PathContent::from_operations(vec![
        PathOperation::MoveTo(406.38, 770.64),
        PathOperation::LineTo(406.38, 741.48),
        PathOperation::MoveTo(406.38, 686.28),
        PathOperation::LineTo(406.38, 444.96),
    ])
    .with_stroke_width(2.04);
    let rulings = column_rulings(std::slice::from_ref(&divider), FORM_PAGE_HEIGHT);

    let rows = token_rows(&boxes);
    assert!(!has_multi_cell_rows(&rows));
    assert!(!has_ruled_column_gap(&rows, &[]));
    assert!(has_ruled_column_gap(&rows, &rulings_spanning(&boxes, &rulings)));
    assert!(admits_generic_reconstruction(&boxes, 0, false, &rulings));
    // Without the ruling no clause admits the pair, so the ruling is what admits it.
    assert!(!admits_generic_reconstruction(&boxes, 0, false, &[]));
}

#[test]
fn the_page_loop_reconstructs_a_ruled_form_box_pair() {
    let boxes = form_boxes_seven_and_eight();
    let divider = PathContent::from_operations(vec![
        PathOperation::MoveTo(406.38, 686.28),
        PathOperation::LineTo(406.38, 444.96),
    ]);
    let paths = [divider];
    take_region_path_log();

    reconstruct_page_region_tables(
        std::slice::from_ref(&boxes),
        FORM_PAGE_HEIGHT,
        1,
        false,
        &[0],
        &source_columns::PageRules::new(&paths, true),
    );

    let log = take_region_path_log();
    assert!(
        log.contains(&("generic", 206)),
        "the ruled box pair must reach generic reconstruction, got {log:?}"
    );
}

/// Chart tick labels beside curve labels: two multi-cell rows that are neither dense nor numeric.
fn chart_label_rows() -> Vec<HocrWord> {
    let mut words = Vec::new();
    cell_row(&mut words, &[("1.5-", 40), ("d 2.6", 200)], 100);
    cell_row(&mut words, &[("14-", 40), (": 2.4", 200)], 114);
    words
}

#[test]
fn a_chart_axis_that_does_not_span_the_region_or_split_a_row_fails_the_gate() {
    let labels = chart_label_rows();
    let ruling = |x: f32, top: f32| ColumnRuling { x, top, bottom: 300.0 };

    // An axis that starts below the region's first row, as a plot's axis starts below its label.
    assert!(!admits_generic_reconstruction(
        &labels,
        0,
        false,
        &[ruling(120.0, 110.0)]
    ));
    // An axis left of every cell token, as a y axis runs beside its tick labels.
    assert!(!admits_generic_reconstruction(&labels, 0, false, &[ruling(30.0, 50.0)]));
    // The same ruling through the gap between the two cells of a row does admit it.
    assert!(admits_generic_reconstruction(&labels, 0, false, &[ruling(120.0, 50.0)]));
}

/// Gutenberg 36670 p. 140's exercises 5 and 6 as the table detector reads them: numerator rows,
/// an axis row of the item number and the lone operators between the fractions, and denominator
/// rows. The axis rows make the region stacked fractions, which the math pass rebuilds.
fn stacked_fraction_exercises() -> Vec<HocrWord> {
    let mut words = Vec::new();
    for (item, top) in [("5.", 120), ("6.", 180)] {
        for (left, text) in [(60, "2a"), (120, "3b"), (180, "5c")] {
            words.push(word(text, left, top - 12));
        }
        for (left, text) in [(20, item), (100, "×"), (160, "×"), (220, ".")] {
            words.push(word(text, left, top));
        }
        for (left, text) in [(60, "bc"), (120, "ac"), (180, "ab")] {
            words.push(word(text, left, top + 12));
        }
    }
    words
}

#[test]
fn a_region_of_stacked_fraction_exercises_is_left_to_the_math_pass() {
    assert!(is_stacked_fraction_region(&stacked_fraction_exercises()));
}

/// A long numbered table can hold two rows whose only cells are an item number and a lone
/// operator, as a dash placeholder does. Two such rows in thirty are not a column of stacked
/// fractions, and treating the whole table as one loses every row.
#[test]
fn two_axis_rows_in_a_long_numbered_table_are_not_stacked_fractions() {
    let mut table = Vec::new();
    for row in 0..30u32 {
        let top = 100 + row * 20;
        let label = format!("{}.", row + 1);
        if row == 9 || row == 19 {
            cell_row(&mut table, &[(label.as_str(), 20), ("-", 60)], top);
        } else {
            cell_row(&mut table, &[(label.as_str(), 20), ("alpha", 100), ("beta", 200)], top);
        }
    }
    assert!(!is_stacked_fraction_region(&table));
}

/// An answer key whose rows hold item numbers and full stops but no operator, and a table of
/// numbers, are not stacked fractions.
#[test]
fn item_number_rows_without_operators_are_not_stacked_fractions() {
    let mut answers = Vec::new();
    for (row, top) in [100u32, 120, 140].into_iter().enumerate() {
        for (left, text) in [
            (20, format!("{}.", row + 2)),
            (60, ".".to_owned()),
            (120, format!("{}.", row + 7)),
        ] {
            answers.push(word(&text, left, top));
        }
    }
    assert!(!is_stacked_fraction_region(&answers));
    assert!(!is_stacked_fraction_region(&sparse_table(true)));
}

/// Rows of single-word cells placed on `columns`, one row every 20 units from `top`.
fn word_grid(rows: &[&[&str]], columns: &[u32], top: u32) -> Vec<HocrWord> {
    let mut words = Vec::new();
    for (row, cells) in rows.iter().enumerate() {
        for (cell, text) in cells.iter().enumerate() {
            words.push(word(text, columns[cell], top + 20 * row as u32));
        }
    }
    words
}

fn unruled_table_count(region: Vec<HocrWord>) -> usize {
    reconstruct_page(std::slice::from_ref(&region), &[0]).len()
}

#[test]
fn an_unruled_header_over_one_text_row_stays_a_table() {
    let region = word_grid(&[&["Term", "Meaning"], &["Cat", "Animal"]], &[40, 200], 100);

    assert!(admits_generic_reconstruction(&region, 0, false, &[]));
    assert_eq!(unruled_table_count(region), 1);
}

#[test]
fn an_unruled_header_over_one_numeric_row_stays_a_table() {
    let region = word_grid(
        &[&["Item", "Q1", "Q2", "Q3"], &["Total", "12", "34.5", "6"]],
        &[40, 160, 260, 360],
        100,
    );

    assert!(admits_generic_reconstruction(&region, 0, false, &[]));
    assert_eq!(unruled_table_count(region), 1);
}

#[test]
fn two_unruled_rows_whose_cells_do_not_line_up_are_not_a_table() {
    // The data cell of the second column sits right of the header cell, with no overlap.
    let region = word_grid(&[&["Term", "Meaning"], &["Cat", "Animal"]], &[40, 200], 100)
        .into_iter()
        .map(|word| {
            if word.text == "Animal" {
                HocrWord { left: 300, ..word }
            } else {
                word
            }
        })
        .collect::<Vec<_>>();

    assert!(!admits_generic_reconstruction(&region, 0, false, &[]));
    assert_eq!(unruled_table_count(region), 0);
}

#[test]
fn two_unruled_rows_with_different_cell_counts_are_not_a_table() {
    let region = word_grid(&[&["Term", "Meaning"], &["Cat", "Animal", "Pet"]], &[40, 200, 360], 100);

    assert!(!admits_generic_reconstruction(&region, 0, false, &[]));
}

#[test]
fn two_unruled_rows_under_a_numeric_first_row_are_not_a_table() {
    let region = word_grid(&[&["12", "Meaning"], &["Cat", "Animal"]], &[40, 200], 100);

    assert!(!admits_generic_reconstruction(&region, 0, false, &[]));
}

#[test]
fn an_indented_two_line_paragraph_is_not_a_table() {
    // A wide gap inside each line splits it into two cells, so the pair reaches the clause that
    // compares the columns; the second line's cut sits far right of the first line's.
    let mut words = Vec::new();
    cell_row(
        &mut words,
        &[("The committee met on the fourth day", 60), ("of the", 330)],
        100,
    );
    cell_row(
        &mut words,
        &[("month and reviewed the budget for", 40), ("coming", 400)],
        114,
    );

    assert_eq!(token_rows(&words).len(), 2, "both lines split into two cells");
    assert!(!admits_generic_reconstruction(&words, 0, false, &[]));
    assert_eq!(unruled_table_count(words), 0);
}

/// Two rows of three cells, the last cell of each row `last`.
fn leader_rows(last: &str) -> Vec<HocrWord> {
    let mut words = Vec::new();
    for top in [100, 114] {
        cell_row(&mut words, &[("1,564", 40), ("1,352", 140), (last, 240)], top);
    }
    words
}

#[test]
fn a_run_of_three_dots_fills_a_numeric_cell_and_a_run_of_two_does_not() {
    let leader = leader_rows("...");
    let short = leader_rows("..");

    assert!(has_numeric_data_rows(&token_rows(&leader)));
    assert!(!has_numeric_data_rows(&token_rows(&short)));
    assert!(is_leader_placeholder("\u{2026}\u{2026}\u{2026}"));
    assert!(!is_leader_placeholder("\u{2026}\u{2026}"));
    assert!(
        !is_numeric_cell_word("..."),
        "only the placeholder rule admits a run of dots"
    );
}

/// The page's exercises with only the first item's axis row.
fn one_axis_row_region() -> Vec<HocrWord> {
    stacked_fraction_exercises()
        .into_iter()
        .filter(|word| word.top < 150)
        .collect()
}

#[test]
fn one_axis_row_is_not_a_column_of_stacked_fractions() {
    let region = one_axis_row_region();

    assert!(!is_stacked_fraction_region(&region));
    assert!(admits_generic_reconstruction(&region, 0, false, &[]));
}

#[test]
fn axis_rows_without_an_item_number_are_not_stacked_fractions() {
    let mut words = Vec::new();
    for top in [120u32, 180] {
        for (left, text) in [(60, "2a"), (120, "3b"), (180, "5c")] {
            words.push(word(text, left, top - 12));
        }
        for (left, text) in [(100, "\u{d7}"), (160, "\u{d7}")] {
            words.push(word(text, left, top));
        }
        for (left, text) in [(60, "bc"), (120, "ac"), (180, "ab")] {
            words.push(word(text, left, top + 12));
        }
    }

    assert!(!is_stacked_fraction_region(&words));
}

#[test]
fn two_axis_rows_among_a_dozen_rows_are_not_stacked_fractions() {
    let mut table = Vec::new();
    for row in 0..12u32 {
        let top = 100 + row * 20;
        let label = format!("{}.", row + 1);
        if row == 3 || row == 8 {
            cell_row(&mut table, &[(label.as_str(), 20), ("-", 60)], top);
        } else {
            cell_row(&mut table, &[(label.as_str(), 20), ("alpha", 100), ("beta", 200)], top);
        }
    }

    assert!(!is_stacked_fraction_region(&table));
}

#[test]
fn the_page_loop_leaves_stacked_fractions_to_the_math_pass() {
    let region = stacked_fraction_exercises();
    take_region_path_log();

    let tables = reconstruct_page(std::slice::from_ref(&region), &[0]);

    let log = take_region_path_log();
    assert!(
        !log.iter().any(|(path, _)| *path == "generic"),
        "the gate must refuse stacked fractions, got {log:?}"
    );
    assert!(
        tables.is_empty(),
        "stacked fractions yield no table, got {}",
        tables.len()
    );
}

#[test]
fn the_definition_grid_refuses_stacked_fractions() {
    let region = stacked_fraction_exercises();
    let frame = definition_grid::GridFrame {
        page_height: 792.0,
        page_number: 1,
        allow_single_column: false,
        paths: &[],
    };

    assert!(definition_grid::segment_region(&region, frame).is_none());
}

#[test]
fn a_page_that_allows_single_column_tables_keeps_the_old_path() {
    let paragraph = indented_paragraph();
    assert!(!admits_generic_reconstruction(&paragraph, 0, false, &[]));
    assert!(admits_generic_reconstruction(&paragraph, 0, true, &[]));

    take_region_path_log();
    reconstruct_page_region_tables(
        std::slice::from_ref(&paragraph),
        792.0,
        1,
        true,
        &[0],
        &source_columns::PageRules::new(&[], true),
    );
    let log = take_region_path_log();
    assert!(log.contains(&("generic", 100)), "got {log:?}");
}

#[test]
fn a_ruling_right_of_the_last_cell_or_short_of_the_region_does_not_admit_it() {
    let labels = chart_label_rows();

    // Right of the last cell's left edge: the left cell lies before it, the right cell does not
    // lie after it.
    assert!(!admits_generic_reconstruction(
        &labels,
        0,
        false,
        &[ColumnRuling {
            x: 250.0,
            top: 50.0,
            bottom: 300.0
        }]
    ));
    // A rule that ends above the last row.
    assert!(!admits_generic_reconstruction(
        &labels,
        0,
        false,
        &[ColumnRuling {
            x: 120.0,
            top: 50.0,
            bottom: 110.0
        }]
    ));
    assert!(admits_generic_reconstruction(
        &labels,
        0,
        false,
        &[ColumnRuling {
            x: 120.0,
            top: 50.0,
            bottom: 300.0
        }]
    ));
}

#[test]
fn a_data_row_left_of_its_header_cells_is_not_a_table() {
    // Each data cell ends before the header cell it would sit under begins.
    let region = word_grid(&[&["Term", "Meaning"], &["Cat", "Animal"]], &[100, 300], 100)
        .into_iter()
        .map(|word| match word.text.as_str() {
            "Cat" => HocrWord { left: 40, ..word },
            "Animal" => HocrWord { left: 200, ..word },
            _ => word,
        })
        .collect::<Vec<_>>();

    assert!(!admits_generic_reconstruction(&region, 0, false, &[]));
}

/// A label column over two value columns, with two rows that hold only an item number and a lone
/// operator: stacked fractions by the axis rule, a definition grid by its shape.
fn stacked_fractions_in_a_label_grid() -> Vec<HocrWord> {
    let mut words = Vec::new();
    for row in 0..6u32 {
        let label = format!("Label{row}");
        cell_row(
            &mut words,
            &[(label.as_str(), 20), ("alpha", 120), ("beta", 220)],
            100 + row * 14,
        );
    }
    for (item, top) in [("1.", 190u32), ("2.", 204)] {
        cell_row(&mut words, &[(item, 20), ("\u{d7}", 120)], top);
    }
    words
}

#[test]
fn the_definition_grid_refuses_a_label_grid_of_stacked_fractions() {
    let region = stacked_fractions_in_a_label_grid();
    let frame = definition_grid::GridFrame {
        page_height: 792.0,
        page_number: 1,
        allow_single_column: false,
        paths: &[],
    };

    assert!(is_stacked_fraction_region(&region));
    assert!(definition_grid::segment_region(&region, frame).is_none());
}

#[test]
fn two_unruled_rows_under_a_header_with_an_operator_are_not_a_table() {
    for header in ["a = b", "a \u{d7} b", "a + b", "a \u{2212} b"] {
        let region = word_grid(&[&[header, "Meaning"], &["Cat", "Animal"]], &[40, 200], 100);

        assert!(!admits_generic_reconstruction(&region, 0, false, &[]), "{header}");
    }
}

/// A listing: a label line, two instruction lines of three cells and a one-cell `ret`.
fn code_listing() -> Vec<HocrWord> {
    let mut words = Vec::new();
    cell_row(&mut words, &[("_ZN1cC2Ev:", 58)], 100);
    cell_row(&mut words, &[("mov", 58), ("DWORD PTR", 85), ("[rdi], 667", 139)], 114);
    cell_row(
        &mut words,
        &[("mov", 58), ("DWORD PTR", 85), ("[rdi+4], 999", 139)],
        128,
    );
    cell_row(&mut words, &[("ret", 58)], 142);
    words
}

#[test]
fn two_aligned_instruction_lines_among_single_cell_lines_are_not_a_table() {
    let listing = code_listing();

    assert_eq!(
        token_rows(&listing).len(),
        2,
        "the two instruction lines split into cells"
    );
    assert!(!admits_generic_reconstruction(&listing, 0, false, &[]));
    assert_eq!(unruled_table_count(listing), 0);
}

/// Known tradeoff: two aligned lines that are alone in their region have the shape of a header
/// row over one data row, which is the shortest table (#3682), so they are admitted. Nothing in
/// the words tells the pair of instruction lines from a two-row table; the other lines of the
/// listing are what keep it text (`two_aligned_instruction_lines_among_single_cell_lines_are_not_a_table`).
#[test]
fn two_aligned_lines_alone_in_their_region_are_admitted_as_a_header_and_a_row() {
    let pair = code_listing()
        .into_iter()
        .filter(|word| (110..140).contains(&word.top))
        .collect::<Vec<_>>();

    assert!(admits_generic_reconstruction(&pair, 0, false, &[]));
}

#[test]
fn a_prose_line_above_two_aligned_lines_is_not_a_table() {
    let mut words = Vec::new();
    cell_row(
        &mut words,
        &[("Observe that this matrix can be obtained from", 40)],
        100,
    );
    cell_row(&mut words, &[("Term", 40), ("Meaning", 200)], 114);
    cell_row(&mut words, &[("Cat", 40), ("Animal", 200)], 128);

    assert!(!admits_generic_reconstruction(&words, 0, false, &[]));
}

#[test]
fn an_operator_glyph_in_one_header_cell_refuses_the_pair() {
    for glyph in [
        "=", "\u{d7}", "\u{f7}", "+", "\u{2212}", "\u{b1}", "<", ">", "\u{2206}", "\u{2264}", "\u{2211}",
    ] {
        let header = format!("k{glyph}xk");
        let region = word_grid(&[&[header.as_str(), "Meaning"], &["Cat", "Animal"]], &[40, 200], 100);

        assert!(
            !admits_generic_reconstruction(&region, 0, false, &[]),
            "a header cell with {glyph:?} is a formula line, not a column name"
        );
    }
    let plain = word_grid(&[&["kxk", "Meaning"], &["Cat", "Animal"]], &[40, 200], 100);
    assert!(admits_generic_reconstruction(&plain, 0, false, &[]));
}

#[test]
fn a_header_with_more_cells_than_its_row_is_not_a_table() {
    let region = word_grid(
        &[&["Term", "Meaning", "Kind"], &["Cat", "Animal"]],
        &[40, 200, 360],
        100,
    );

    assert!(!admits_generic_reconstruction(&region, 0, false, &[]));
}

/// The two rows of "Term Meaning" over "Cat Animal", with the data cell of the second column moved
/// to `left`.
fn pair_with_second_data_cell_at(left: u32) -> Vec<HocrWord> {
    word_grid(&[&["Term", "Meaning"], &["Cat", "Animal"]], &[40, 200], 100)
        .into_iter()
        .map(|word| {
            if word.text == "Animal" {
                HocrWord { left, ..word }
            } else {
                word
            }
        })
        .collect()
}

#[test]
fn data_cells_that_only_touch_the_header_cell_do_not_overlap_it() {
    // "Meaning" spans 200..235 and "Animal" is 30 wide.
    let touching_right = pair_with_second_data_cell_at(235);
    let touching_left = pair_with_second_data_cell_at(170);
    let overlapping_right = pair_with_second_data_cell_at(234);
    let overlapping_left = pair_with_second_data_cell_at(171);

    assert!(!admits_generic_reconstruction(&touching_right, 0, false, &[]));
    assert!(!admits_generic_reconstruction(&touching_left, 0, false, &[]));
    assert!(admits_generic_reconstruction(&overlapping_right, 0, false, &[]));
    assert!(admits_generic_reconstruction(&overlapping_left, 0, false, &[]));
}

#[test]
fn an_operator_in_one_word_of_a_multi_word_header_cell_refuses_the_pair() {
    let region_with = |header: &str| {
        let mut words = Vec::new();
        cell_row(&mut words, &[(header, 40), ("Meaning", 200)], 100);
        cell_row(&mut words, &[("Cat", 40), ("Animal", 200)], 120);
        words
    };
    let formula = region_with("k = xk");
    let rows = token_rows(&formula);

    assert_eq!(
        rows[0][0].1.len(),
        3,
        "the three words of the header cell merge into one cell"
    );
    assert!(
        !admits_generic_reconstruction(&formula, 0, false, &[]),
        "one operator word makes the header cell a formula line"
    );
    assert!(
        admits_generic_reconstruction(&region_with("k a xk"), 0, false, &[]),
        "the same three words with no operator are a column name"
    );
}
