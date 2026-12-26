use super::*;
use crate::pdf::table_reconstruct::HocrWord;

fn word(text: &str, left: u32, top: u32, width: u32) -> HocrWord {
    HocrWord {
        text: text.to_string(),
        left,
        top,
        width,
        height: 7,
        confidence: 95.0,
    }
}

/// Stacked fractions leave rows that hold only denominators of one digit count.
#[test]
fn equal_width_integer_rows_keep_the_label_column() {
    let words = [
        word("Scheme", 10, 100, 30),
        word("a", 102, 100, 6),
        word("b", 202, 100, 6),
        word("E4", 10, 120, 12),
        word("640", 100, 120, 12),
        word("384", 200, 120, 12),
        word("166", 100, 140, 12),
        word("166", 200, 140, 12),
        word("233", 100, 160, 12),
        word("699", 200, 160, 12),
    ];

    assert_eq!(fixed_width_fortran_columns(&words), None);
    let (grid, _) = reconstruct_region_grid(&words, 20);
    assert_eq!(
        grid,
        [
            ["Scheme", "a", "b"],
            ["E4", "640", "384"],
            ["", "166", "166"],
            ["", "233", "699"],
        ]
    );
}

/// The lowered `+1` marks of a formula line fix the columns, so its paragraph is no grid.
#[test]
fn signed_whole_number_rows_fix_the_columns() {
    let words = [
        word("+1", 100, 100, 12),
        word("+1", 185, 100, 12),
        word("+1", 100, 120, 12),
        word("+1", 185, 120, 12),
    ];

    assert_eq!(fixed_width_fortran_columns(&words), Some(vec![100, 185]));
}

#[test]
fn exponent_field_rows_fix_the_columns() {
    let words = [
        word("-3.759114030D+04", 100, 100, 80),
        word("5.089002230D+02", 185, 100, 80),
        word("2.852103704D-10", 100, 120, 80),
        word("3.626809130D-13", 185, 120, 80),
    ];

    assert_eq!(fixed_width_fortran_columns(&words), Some(vec![100, 185]));
}

#[test]
fn plain_decimal_rows_fix_the_columns() {
    let words = [
        word("-0.021", 100, 100, 36),
        word("0.301", 185, 100, 36),
        word("1.79", 100, 120, 36),
        word("2.30", 185, 120, 36),
    ];

    assert_eq!(fixed_width_fortran_columns(&words), Some(vec![100, 185]));
}
