//! Columns for a tagged table whose producer writes no `TD` for an empty cell (#4856).
//!
//! LibreOffice Calc and Chromium do this. A row that leaves out a cell is one cell short, and
//! every cell after the gap reads one column to the left. The position of each cell still tells
//! its column: the longest row of the same table (for Calc, of the same sheet) gives the columns.
//! A cell goes to a column only when it stands under that column's cell. In every other case the
//! table stays as its tags declare it, so no table and no word is lost.

use super::*;
use crate::structure::table_extractor::{LongestRow, Table, TableCell};

/// The horizontal extent of the printed upright text of a cell, as `(left, right)`.
pub(super) type Extent = (f32, f32);

fn cell_extent(cell: &TableCell) -> Option<Extent> {
    upright_bounds(cell.spans.iter().filter(|span| !span.text.trim().is_empty()))
        .map(|bounds| (bounds.x, bounds.x + bounds.width))
}

impl PdfDocument {
    /// Moves the cells of `table` to the columns of `longest`, the longest row of the same
    /// declared table or sheet. The columns come from the document's own read of that row's
    /// page, so they do not depend on which caller asks first.
    pub(super) fn place_by_position(&self, table: &mut Table, longest: &LongestRow) {
        // A spanned table already has its columns from the tags, and its cells are not one per
        // column. ~keep
        if table.has_spans() || longest.cells <= table.col_count {
            return;
        }
        let columns = longest.columns.get_or_init(|| {
            let spans = self.extract_spans_shared(longest.page? as usize).ok()?;
            let source =
                crate::structure::extract_table_from_spans_on_page(&longest.table, &spans, longest.page).ok()?;
            let row = source.rows.iter().find(|row| row.cells.len() == longest.cells)?;
            row.cells.iter().map(cell_extent).collect()
        });
        if let Some(columns) = columns {
            place_cells(table, columns);
        }
    }
}

/// Puts each cell of `table` in one of `columns`, which is in the order of the tags and holds
/// more columns than the table. Does nothing unless all of these are true:
///
/// - each cell has printed upright text, and no two columns overlap;
/// - each group of overlapping cells shares a horizontal position with exactly one column, and
///   the groups take different columns in order;
/// - each row then runs in that order;
/// - each cell that moves shares a left edge, a right edge or a centre with its column's cell;
/// - two rows put a cell of the same ordinal in different columns, so the rows do not leave out
///   the same cells. A column that is blank on the whole page looks the same as a second,
///   narrower table, and stays as the tags declare it.
fn place_cells(table: &mut Table, columns: &[Extent]) {
    let Some(rows) = table
        .rows
        .iter()
        .map(|row| row.cells.iter().map(cell_extent).collect::<Option<Vec<_>>>())
        .collect::<Option<Vec<_>>>()
    else {
        return;
    };
    let Some(places) = column_of_each_cell(rows, columns.to_vec()) else {
        return;
    };
    for (row, places) in table.rows.iter_mut().zip(places) {
        let mut cells = vec![TableCell::new(String::new(), row.is_header); columns.len()];
        for (cell, column) in std::mem::take(&mut row.cells).into_iter().zip(places) {
            cells[column] = cell;
        }
        row.cells = cells;
    }
    table.col_count = columns.len();
}

/// The column of each cell of each row, when the positions leave one answer that moves a cell.
fn column_of_each_cell(mut rows: Vec<Vec<Extent>>, mut columns: Vec<Extent>) -> Option<Vec<Vec<usize>>> {
    // A right-to-left table declares its rightmost column first. ~keep
    if columns.first()?.0 > columns.last()?.0 {
        for extent in rows.iter_mut().flatten().chain(&mut columns) {
            *extent = (-extent.1, -extent.0);
        }
    }
    if columns.windows(2).any(|pair| pair[0].1 >= pair[1].0) {
        return None;
    }

    let mut extents: Vec<Extent> = rows.iter().flatten().copied().collect();
    extents.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut groups: Vec<Extent> = Vec::new();
    for (left, right) in extents {
        match groups.last_mut() {
            Some(group) if left <= group.1 => group.1 = group.1.max(right),
            _ => groups.push((left, right)),
        }
    }
    let column_of_group = column_of_each_group(&groups, &columns)?;

    let places: Vec<Vec<usize>> = rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| column_of_group[groups.partition_point(|group| group.0 <= cell.0) - 1])
                .collect()
        })
        .collect();
    let in_order = places.iter().all(|row| row.windows(2).all(|pair| pair[0] < pair[1]));
    let moved = places
        .iter()
        .any(|row| row.iter().enumerate().any(|(ordinal, &column)| ordinal != column));
    let anchored = rows.iter().zip(&places).all(|(row, places)| {
        row.iter()
            .zip(places)
            .enumerate()
            .all(|(ordinal, (&cell, &column))| ordinal == column || is_aligned(cell, columns[column]))
    });
    let rows_differ = places.windows(2).any(|pair| pair[0] != pair[1]);
    (in_order && moved && anchored && rows_differ).then_some(places)
}

/// Whether the two share a left edge, a right edge or a centre, as the cells of one column do
/// under left, right or centred alignment. Words at one side of a double-width cell and numbers
/// at the other overlap two columns of a wider table and share no such line with the second.
fn is_aligned(cell: Extent, column: Extent) -> bool {
    const TOLERANCE: f32 = 1.0;
    (cell.0 - column.0).abs() <= TOLERANCE
        || (cell.1 - column.1).abs() <= TOLERANCE
        || (cell.0 + cell.1 - column.0 - column.1).abs() <= 2.0 * TOLERANCE
}

/// The column of each group, both in left-to-right order. A group takes the one column it shares a
/// horizontal position with. A group that shares none, or two, has no column: a right-aligned
/// number under a short left-aligned header must not pass to the column beside it.
fn column_of_each_group(groups: &[Extent], columns: &[Extent]) -> Option<Vec<usize>> {
    let mut free = 0;
    groups
        .iter()
        .map(|&(left, right)| {
            let first = columns.partition_point(|column| column.1 <= left);
            let shares = |column: usize| columns.get(column).is_some_and(|column| column.0 < right);
            (first >= free && shares(first) && !shares(first + 1)).then(|| {
                free = first + 1;
                first
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLUMNS: [Extent; 4] = [(10.0, 30.0), (50.0, 70.0), (90.0, 110.0), (130.0, 150.0)];

    fn places(rows: &[&[Extent]]) -> Option<Vec<Vec<usize>>> {
        column_of_each_cell(rows.iter().map(|row| row.to_vec()).collect(), COLUMNS.to_vec())
    }

    const A: Extent = (10.0, 25.0);
    const B: Extent = (50.0, 65.0);
    const C: Extent = (90.0, 105.0);
    const D: Extent = (130.0, 145.0);

    #[test]
    fn rows_that_leave_out_different_cells_move_to_their_columns() {
        assert_eq!(
            places(&[&[A, B, D], &[A, C, D]]),
            Some(vec![vec![0, 1, 3], vec![0, 2, 3]])
        );
    }

    #[test]
    fn a_right_to_left_table_is_placed_in_the_order_of_its_tags() {
        let mirror = |extent: &Extent| (200.0 - extent.1, 200.0 - extent.0);
        let rows = vec![
            [A, B, D].iter().map(mirror).collect(),
            [A, C, D].iter().map(mirror).collect(),
        ];
        assert_eq!(
            column_of_each_cell(rows, COLUMNS.iter().map(mirror).collect()),
            Some(vec![vec![0, 1, 3], vec![0, 2, 3]])
        );
    }

    #[test]
    fn nothing_moves_unless_two_rows_leave_out_different_cells() {
        assert_eq!(places(&[&[A, B, D], &[A, B, D]]), None);
        assert_eq!(places(&[&[A, B, C], &[A, B, C]]), None);
    }

    #[test]
    fn a_row_out_of_order_keeps_its_tags() {
        assert_eq!(places(&[&[B, A, D], &[A, C, D]]), None);
    }

    #[test]
    fn a_group_under_no_column_or_under_two_keeps_the_tags() {
        assert_eq!(places(&[&[A, B, D], &[A, (112.0, 128.0), D]]), None);
        // It starts where the third column does, so only the second column it reaches holds it back. ~keep
        assert_eq!(places(&[&[A, B, D], &[A, (90.0, 135.0)]]), None);
    }

    #[test]
    fn a_cell_moves_only_to_a_column_it_is_aligned_with() {
        let right_aligned = (97.0, 110.0);
        let centred = (95.0, 105.0);
        let unaligned = (95.0, 108.0);
        assert!(places(&[&[A, B, D], &[A, right_aligned, D]]).is_some());
        assert!(places(&[&[A, B, D], &[A, centred, D]]).is_some());
        assert_eq!(places(&[&[A, B, D], &[A, unaligned, D]]), None);
    }

    #[test]
    fn a_cell_that_stays_needs_no_alignment() {
        assert!(places(&[&[A, (53.0, 61.5), D], &[A, C, D]]).is_some());
    }

    #[test]
    fn two_groups_under_one_column_keep_the_tags() {
        assert_eq!(places(&[&[A, (90.0, 95.0)], &[A, (100.0, 105.0)]]), None);
    }

    #[test]
    fn overlapping_columns_place_nothing() {
        let columns = vec![(10.0, 60.0), (50.0, 70.0), (90.0, 110.0)];
        assert_eq!(column_of_each_cell(vec![vec![A, C]], columns), None);
    }

    #[test]
    fn a_table_with_an_empty_tagged_cell_is_not_changed() {
        let cell = TableCell::new(String::new(), false);
        let mut table = Table::new();
        table.rows.push(crate::structure::table_extractor::TableRow {
            cells: vec![cell],
            is_header: false,
        });
        table.col_count = 1;
        place_cells(&mut table, &COLUMNS);
        assert_eq!(table.col_count, 1);
    }
}
