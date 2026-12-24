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

fn cell_row(words: &mut Vec<HocrWord>, cells: &[(&str, u32)], top: u32) {
    for &(text, left) in cells {
        let mut x = left;
        for token in text.split_whitespace() {
            let next = word(token, x, top);
            x = next.left + next.width + 3;
            words.push(next);
        }
    }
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

/// Two columns of algebra exercises as Gutenberg 36670 p. 106 sets them: item numbers at two
/// left positions, expressions with operators and digits in each column.
fn math_exercise_columns() -> Vec<HocrWord> {
    let mut words = Vec::new();
    for row in 0..6u32 {
        let top = 100 + row * 20;
        let left = format!("{}.", row + 1);
        let right = format!("{}.", row + 10);
        cell_row(
            &mut words,
            &[
                (left.as_str(), 24),
                ("(", 38),
                ("x", 46),
                ("+", 56),
                ("y", 66),
                (")", 76),
                ("2", 82),
                ("\u{2212}", 92),
                ("z", 102),
                (".", 112),
                (right.as_str(), 184),
                ("(", 202),
                ("2a", 212),
                ("+", 232),
                ("5c", 242),
                (")", 262),
                ("2", 268),
                ("\u{2212}", 278),
                ("1", 288),
                (".", 296),
            ],
            top,
        );
    }
    words
}

#[test]
fn a_region_of_math_exercises_is_left_to_the_math_pass() {
    let region = math_exercise_columns();

    assert!(is_math_exercise_region(&region));
    assert!(!admits_generic_reconstruction(&region, 0, false, &[]));
    take_region_path_log();
    let tables = reconstruct_page(std::slice::from_ref(&region), &[0]);
    let log = take_region_path_log();
    assert!(
        !log.iter().any(|(path, _)| *path == "generic"),
        "the gate must refuse math exercises, got {log:?}"
    );
    assert!(tables.is_empty(), "math exercises yield no table, got {}", tables.len());

    let frame = definition_grid::GridFrame {
        page_height: 792.0,
        page_number: 1,
        allow_single_column: false,
        paths: &[],
    };
    assert!(definition_grid::segment_region(&region, frame).is_none());
}

#[test]
fn a_numbered_prose_list_is_not_a_math_exercise_region() {
    let mut words = Vec::new();
    for row in 0..8u32 {
        let top = 100 + row * 20;
        let left = format!("{}.", row + 1);
        let right = format!("{}.", row + 10);
        let sentence = "Solve x + y = 2 and check the factors in the equation.";
        cell_row(
            &mut words,
            &[(&left, 24), (sentence, 44), (&right, 204), (sentence, 224)],
            top,
        );
    }

    // Eight items, operators and two label columns satisfy every other gate; only the prose
    // share keeps this page of numbered sentences out of the math-exercise refusal.
    assert!(!is_math_exercise_region(&words));
}

#[test]
fn a_single_label_column_of_math_rows_is_not_a_math_exercise_region() {
    let mut words = Vec::new();
    for row in 0..8u32 {
        let top = 100 + row * 20;
        let label = format!("{}.", row + 1);
        cell_row(
            &mut words,
            &[(&label, 24), ("x", 50), ("+", 60), ("y", 70), ("=", 80), ("2", 90)],
            top,
        );
    }

    // Eight labels with operators meet the item and operator gates; the single label column
    // is what keeps this numbered list out of the math-exercise refusal.
    assert!(!is_math_exercise_region(&words));
}

#[test]
fn a_two_column_table_of_eight_rows_is_not_taken_for_math_exercises() {
    let mut words = Vec::new();
    cell_row(&mut words, &[("Year", 40), ("Amount", 220)], 100);
    for row in 0..8u32 {
        let top = 120 + row * 20;
        let year = format!("{}", 2010 + row);
        let amount = format!("{}.00", row + 1);
        cell_row(&mut words, &[(&year, 40), (&amount, 220)], top);
    }

    assert!(!is_math_exercise_region(&words));
    assert!(admits_generic_reconstruction(&words, 0, false, &[]));
    let tables = reconstruct_page(std::slice::from_ref(&words), &[0]);
    assert_eq!(
        tables.len(),
        1,
        "the two-column table still reconstructs, got {}",
        tables.len()
    );
    assert_eq!(tables[0].0.cells.len(), 9, "{:?}", tables[0].0.cells);
    assert!(
        tables[0].0.cells.iter().all(|row| row.len() == 2),
        "{:?}",
        tables[0].0.cells
    );
}
