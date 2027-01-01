//! Recognize a display equation that was cut into the cells of a grid.

use crate::pdf::native::math_latex::is_equation_number;

const RELATIONS: [char; 8] = ['=', '≤', '≥', '<', '>', '≈', '≡', '≠'];

/// Whether `cells` hold one display equation with its number at the right margin, not a table.
///
/// The parts of a tall formula stand on several rows with wide gaps between them, so they line up like cells.
/// A table numbers several of its rows or none, and a row that ends on the only number of the grid states a
/// relation only when it is an equation (#5818). ~keep
pub(super) fn is_numbered_equation(cells: &[Vec<String>]) -> bool {
    let mut numbered = cells
        .iter()
        .filter(|row| row.last().is_some_and(|cell| ends_on_number(cell)));
    let (Some(row), None) = (numbered.next(), numbered.next()) else {
        return false;
    };
    row[..row.len() - 1].iter().any(|cell| cell.contains(RELATIONS))
}

/// Whether `cell` is an equation number, with or without the full stop or comma that ends its equation.
fn ends_on_number(cell: &str) -> bool {
    is_equation_number(cell.trim_start().trim_start_matches(['.', ',']))
}

#[cfg(test)]
mod tests {
    use super::is_numbered_equation;

    fn grid(rows: &[&[&str]]) -> Vec<Vec<String>> {
        rows.iter()
            .map(|row| row.iter().map(ToString::to_string).collect())
            .collect()
    }

    #[test]
    fn the_parts_of_a_numbered_equation_are_no_table() {
        let cells = grid(&[
            &["we have the following estimate", "", "(", ""],
            &["", "η", "1", ""],
            &["u − E u", "≤ λ 1 +", ") 1 +", ". (3.23)"],
            &["a,h", "λ δ", "λ δ", "a,h"],
        ]);
        assert!(is_numbered_equation(&cells));
    }

    #[test]
    fn a_table_that_numbers_its_rows_stays_a_table() {
        let cells = grid(&[
            &["Law", "Formula", "Number"],
            &["Ohm", "U = R I", "(1)"],
            &["Joule", "P = U I", "(2)"],
        ]);
        assert!(!is_numbered_equation(&cells));
    }

    #[test]
    fn a_table_with_one_value_in_parentheses_stays_a_table() {
        let cells = grid(&[
            &["Item", "2025", "2026"],
            &["Sales", "12", "14"],
            &["Result", "3", "(2)"],
        ]);
        assert!(!is_numbered_equation(&cells));
    }
}
