//! Two tables of one page read by OCR that print the same words of the read.
//!
//! The OCR engine and the layout model each build a table from the words of one read. Each table
//! records the words that its cells print, with their place on the page. A table leaves the page
//! only when a table of the other builder holds every one of its words and one table that stays
//! holds every one of them too. A value that the page prints at two places is two words of the
//! read, so both prints stay. When the places do not say which words of the tables are one word of
//! the read, the tables stay. ~keep

use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap};

use crate::types::internal::table_grid::TableGridSidecar;
use crate::types::{OcrCellWord, OcrTableRead, Table};

/// The step of one page: [`drop_tables_held_by_another`], only for a read whose receipt says that its
/// backend did not turn the raster. The places of the words of a turned read are parts of the turned
/// raster, so all tables of such a read stay, and so do the tables of a read without a receipt.
///
/// A receipt that a later step builds by default also says that the raster was not turned. Such a
/// read has no engine table with words: only the Tesseract backend records them, and it writes the
/// turn into its receipt. ~keep
pub(super) fn drop_tables_of_an_unturned_read(
    receipt: Option<crate::ocr_receipt::OcrReadReceipt>,
    tables: &mut Vec<Table>,
    grids: &mut Vec<TableGridSidecar>,
    from: usize,
) {
    if receipt.is_some_and(|receipt| receipt.backend_rotation == crate::ocr_receipt::OcrBackendRotation::Unturned) {
        drop_tables_held_by_another(tables, grids, from);
    }
}

/// Remove each table of `tables[from..]` whose words another table of its page holds, with its grid.
/// The tables that stay are numbered again, because the number of a table is its place on its page.
fn drop_tables_held_by_another(tables: &mut Vec<Table>, grids: &mut Vec<TableGridSidecar>, from: usize) {
    let page = tables.get(from..).unwrap_or_default();
    let held = table_decisions(page, grids);
    if !held.contains(&true) {
        return;
    }
    let mut kept = Vec::with_capacity(tables.len());
    for (index, mut table) in std::mem::take(tables).into_iter().enumerate() {
        let leaves = index >= from && held[index - from];
        let old_id = table.table_id.clone();
        if leaves {
            grids.retain(|grid| grid.table.page_number != table.page_number || grid.table.table_id != old_id);
            continue;
        }
        if index >= from {
            let on_page = kept
                .iter()
                .filter(|kept: &&Table| kept.page_number == table.page_number)
                .count();
            table.table_id = Some(format!("table-{}", on_page + 1));
            for grid in grids.iter_mut() {
                if grid.table.page_number == table.page_number && grid.table.table_id == old_id {
                    grid.table.table_id.clone_from(&table.table_id);
                }
            }
        }
        kept.push(table);
    }
    *tables = kept;
}

/// For each table of a page, whether it leaves. A table with no record of its words stays, and so
/// does a table whose record does not hold every word of its cells.
///
/// A table can hold another only when it has at least as many words and its grid is finer or the
/// same. Finer: more filled cells, and a row of at least as many filled cells as the widest row of
/// the other. A table that joins the rows of the other into one cell holds the words and loses which
/// value belongs to which row. A table that prints two columns of the page in one cell loses which
/// label belongs to which value. The same: see [`same_cells`]. Two tables with as many filled cells
/// and other cells put the words into other rows or columns, and the record of a table does not say
/// which of the two is right, so neither holds the other. Only a table of the same page holds a word.
///
/// A table leaves when two things are true. A table of the other builder holds its words, which
/// shows that both builders made a table of them. And one single table that stays holds each of its
/// words; the words of two tables together do not count. The two can be one table. A table holds a
/// word when its record has a word with the same number, see [`numbers_of_words`]. One word of a
/// table that stays therefore never stands for two words of the read.
///
/// The tables are decided from the largest to the smallest: by words, then filled cells, then the
/// widest row. So each table that can hold another has its last answer before the other is asked.
/// Of tables that are equal in all three, a table that cannot leave comes first, then the tables of
/// the engine, then the tables of the layout model, which therefore leave for an engine table with
/// the same words. Tables of one group are not asked against each other, so the place of a table in
/// `tables` does not change the result.
fn table_decisions(tables: &[Table], grids: &[TableGridSidecar]) -> Vec<bool> {
    let filled_in_rows = |table: &Table| -> Vec<usize> {
        let filled = |row: &Vec<String>| row.iter().filter(|cell| !cell.trim().is_empty()).count();
        table.cells.iter().map(filled).collect()
    };
    let rows: Vec<Vec<usize>> = tables.iter().map(filled_in_rows).collect();
    let filled: Vec<usize> = rows.iter().map(|row| row.iter().sum()).collect();
    let widest: Vec<usize> = rows.iter().map(|row| row.iter().copied().max().unwrap_or(0)).collect();
    let reads: Vec<Option<&OcrTableRead>> = tables.iter().map(|table| table.ocr_read.0.as_deref()).collect();
    let numbers = numbers_of_words(tables);
    let cell_positions: Vec<_> = (0..tables.len()).map(|_| OnceCell::new()).collect();
    let cells_of = |index: usize| {
        cell_positions[index].get_or_init(|| {
            reads[index].map_or_else(HashMap::new, |read| {
                word_cells(&tables[index].cells, &read.cell_words, &numbers[index])
            })
        })
    };
    let can_leave = |index: usize| {
        reads[index].filter(|read| {
            read.cell_words_complete && !read.cell_words.is_empty() && numbers[index].iter().all(Option::is_some)
        })
    };
    let group = |index: usize| {
        let words = reads[index].map_or(0, |read| read.cell_words.len());
        let turn = match can_leave(index) {
            None => 0,
            Some(read) if read.layout_words.is_none() => 1,
            Some(_) => 2,
        };
        (std::cmp::Reverse((words, filled[index], widest[index])), turn)
    };
    let mut order: Vec<usize> = (0..tables.len()).collect();
    order.sort_by_key(|&index| group(index));
    let mut decided = vec![false; tables.len()];
    let mut leaves = vec![false; tables.len()];
    for asked in order.chunk_by(|&one, &other| group(one) == group(other)) {
        for &index in asked {
            let Some(read) = can_leave(index) else {
                continue;
            };
            let holds_its_words = |other: usize| {
                if !decided[other]
                    || tables[other].page_number != tables[index].page_number
                    || !numbers[index].iter().all(|number| numbers[other].contains(number))
                {
                    return false;
                }
                if filled[other] <= filled[index] || widest[other] < widest[index] {
                    return same_cells(&tables[other], &tables[index]);
                }
                let source = cells_of(index);
                let refusal = if source.len() == numbers[index].len() {
                    refinement_refusal(source, cells_of(other))
                } else {
                    Some("unresolved_source_cell")
                };
                let held = refusal.is_none() || same_cells(&tables[other], &tables[index]);
                if tracing::enabled!(target: "xberg::pdf::ocr::table_association", tracing::Level::DEBUG) {
                    let holder = cells_of(other);
                    tracing::debug!(target: "xberg::pdf::ocr::table_association",
                        source_index = index, holder_index = other,
                        source_layout = read.layout_words.is_some(),
                        holder_layout = reads[other].is_some_and(|read| read.layout_words.is_some()),
                        source_rows = tables[index].cells.len(), holder_rows = tables[other].cells.len(),
                        source_words = numbers[index].len(), source_owned = source.len(),
                        holder_words = numbers[other].len(), holder_owned = holder.len(),
                        refusal = refusal.unwrap_or("none"), held, "finer grid candidate");
                    let common: HashMap<_, _> = source
                        .iter()
                        .filter(|(word, _)| holder.contains_key(*word))
                        .map(|(&word, &cell)| (word, cell))
                        .collect();
                    let amount: Vec<_> = read
                        .cell_words
                        .iter()
                        .zip(&numbers[index])
                        .filter(|(word, _)| word.text == "3,967.7")
                        .filter_map(|(_, number)| *number)
                        .collect();
                    tracing::debug!(target: "xberg::pdf::ocr::table_association",
                        source_index = index, holder_index = other, common_owned = common.len(),
                        common_refusal = refinement_refusal(&common, holder).unwrap_or("none"),
                        amount_sources = amount.len(),
                        amount_source_owned = amount.iter().filter(|word| source.contains_key(*word)).count(),
                        amount_holder_owned = amount.iter().filter(|word| holder.contains_key(*word)).count(),
                        "shared owner evidence");
                    if read.layout_words.is_some() && !reads[other].is_some_and(|read| read.layout_words.is_some()) {
                        trace_physical_splits(
                            (index, other),
                            &tables[index],
                            grids,
                            &common,
                            holder,
                            read.cell_words.iter().zip(&numbers[index]),
                        );
                    }
                }
                held
            };
            let of_the_other_builder = |other: usize| {
                reads[other].is_some_and(|holder| holder.layout_words.is_some() != read.layout_words.is_some())
            };
            leaves[index] = (0..tables.len()).any(|other| of_the_other_builder(other) && holds_its_words(other))
                && (0..tables.len()).any(|other| !leaves[other] && holds_its_words(other));
            tracing::debug!(target: "xberg::pdf::ocr::table_association", index, leaves = leaves[index], "table decision");
        }
        for &index in asked {
            decided[index] = true;
        }
    }
    leaves
}

/// Whether two tables print the same text in each cell, at the same row and column. A row or a column
/// with no text in it does not count: it moves the cells and holds no word.
fn same_cells(one: &Table, other: &Table) -> bool {
    let printed = |table: &Table| -> Vec<Vec<String>> {
        let width = table.cells.iter().map(Vec::len).max().unwrap_or(0);
        let text = |row: &Vec<String>, column: usize| row.get(column).map_or("", |cell| cell.trim()).to_owned();
        let columns: Vec<usize> = (0..width)
            .filter(|&column| table.cells.iter().any(|row| !text(row, column).is_empty()))
            .collect();
        table
            .cells
            .iter()
            .map(|row| columns.iter().map(|&column| text(row, column)).collect::<Vec<_>>())
            .filter(|row| row.iter().any(|cell| !cell.is_empty()))
            .collect()
    };
    printed(one) == printed(other)
}

type CellPosition = (usize, usize);

fn trace_physical_splits<'a>(
    (source_index, holder_index): (usize, usize),
    table: &Table,
    grids: &[TableGridSidecar],
    common: &HashMap<usize, CellPosition>,
    holder: &HashMap<usize, CellPosition>,
    words: impl Iterator<Item = (&'a OcrCellWord, &'a Option<usize>)>,
) {
    if common.len() > 4096 {
        return;
    }
    type RowBands = BTreeMap<usize, (u16, u16)>;
    let mut bands = BTreeMap::<CellPosition, RowBands>::new();
    for (word, number) in words {
        let Some((cell, &(holder_row, _))) = number.and_then(|number| common.get(&number).zip(holder.get(&number)))
        else {
            continue;
        };
        let [_, top, _, bottom] = word.bounds;
        let band = bands
            .entry(*cell)
            .or_default()
            .entry(holder_row)
            .or_insert((top, bottom));
        band.0 = band.0.min(top);
        band.1 = band.1.max(bottom);
    }
    let mut matching_grids = grids.iter().filter(|sidecar| {
        sidecar.table.page_number == table.page_number
            && sidecar.table.table_id == table.table_id
            && sidecar.table.cells == table.cells
    });
    let grid = matching_grids.next().filter(|_| matching_grids.next().is_none());
    let mut split = 0;
    let mut disjoint = 0;
    let mut boxed = 0;
    let mut spanning = 0;
    for ((row, col), band) in bands.iter().filter(|(_, band)| band.len() > 1) {
        split += 1;
        disjoint += usize::from(
            band.values()
                .zip(band.values().skip(1))
                .all(|(upper, lower)| upper.1 <= lower.0),
        );
        if let Some(cell) = grid.and_then(|grid| {
            grid.grid
                .cells
                .iter()
                .find(|cell| cell.row as usize == *row && cell.col as usize == *col)
        }) {
            boxed += usize::from(cell.bbox.is_some());
            spanning += usize::from(cell.row_span > 1);
        }
    }
    tracing::debug!(target: "xberg::pdf::ocr::table_association",
        source_index, holder_index, split, disjoint, boxed, spanning, layout_grid = grid.is_some(),
        "physical split evidence");
}

type NumberedWord<'a> = (&'a OcrCellWord, Option<usize>);

#[derive(Default)]
struct CellOccurrences<'a> {
    positions: Vec<CellPosition>,
    words: Vec<NumberedWord<'a>>,
}

/// Match every printed copy to its positioned occurrence. Copies in separate cells
/// need independently separated physical rows and columns. ~keep
fn word_cells(cells: &[Vec<String>], words: &[OcrCellWord], numbers: &[Option<usize>]) -> HashMap<usize, CellPosition> {
    let mut occurrences = HashMap::<&str, CellOccurrences>::new();
    for (row, cells) in cells.iter().enumerate() {
        for (column, cell) in cells.iter().enumerate() {
            for text in cell.split_whitespace() {
                occurrences.entry(text).or_default().positions.push((row, column));
            }
        }
    }
    for (word, &number) in words.iter().zip(numbers) {
        if let Some(occurrence) = occurrences.get_mut(word.text.as_str()) {
            occurrence.words.push((word, number));
        }
    }
    let mut owned = HashMap::new();
    let mut denied = BTreeMap::<&'static str, usize>::new();
    let mut repeats = 0;
    for CellOccurrences { positions, mut words } in occurrences.into_values() {
        if positions.len() != words.len() {
            *denied.entry("unequal_occurrences").or_default() += words.len();
            continue;
        }
        if positions.first() != positions.last() {
            repeats += words.len();
            if let Err(reason) = order_repeated_occurrences(&positions, &mut words) {
                *denied.entry(reason).or_default() += words.len();
                continue;
            }
        }
        owned.extend(
            words
                .into_iter()
                .zip(positions)
                .filter_map(|((_, number), cell)| Some((number?, cell))),
        );
    }
    tracing::debug!(target: "xberg::pdf::ocr::table_association",
        rows = cells.len(), words = words.len(), repeat_across_cells = repeats,
        unequal_occurrences = denied.get("unequal_occurrences").copied().unwrap_or(0), "cell ownership summary");
    for (reason, word_count) in denied {
        tracing::debug!(target: "xberg::pdf::ocr::table_association",
            rows = cells.len(), reason, word_count, "repeated vocabulary refusal");
    }
    owned
}

fn order_repeated_occurrences(
    positions: &[CellPosition],
    mut words: &mut [NumberedWord<'_>],
) -> Result<(), &'static str> {
    if words.iter().any(|(word, _)| {
        let [left, top, right, bottom] = word.bounds;
        left >= right || top >= bottom
    }) {
        return Err("invalid_bounds");
    }
    words.sort_unstable_by_key(|(word, _)| u32::from(word.bounds[1]) + u32::from(word.bounds[3]));
    let mut previous_bottom = 0;
    for row in positions.chunk_by(|one, next| one.0 == next.0) {
        let (row_words, tail) = words.split_at_mut(row.len());
        words = tail;
        if row_words.iter().any(|(word, _)| word.bounds[1] < previous_bottom) {
            return Err("overlapping_rows");
        }
        previous_bottom = row_words.iter().map(|(word, _)| word.bounds[3]).max().unwrap_or(0);
        if row.first() != row.last() && !order_repeated_columns(row, row_words) {
            return Err("overlapping_columns");
        }
    }
    Ok(())
}

fn order_repeated_columns(row: &[CellPosition], words: &mut [NumberedWord<'_>]) -> bool {
    words.sort_unstable_by_key(|(word, _)| u32::from(word.bounds[0]) + u32::from(word.bounds[2]));
    let mut words = &*words;
    let mut previous_right = 0;
    for column in row.chunk_by(|one, next| one.1 == next.1) {
        let (cell_words, tail) = words.split_at(column.len());
        words = tail;
        if cell_words.iter().any(|(word, _)| word.bounds[0] < previous_right) {
            return false;
        }
        previous_right = cell_words.iter().map(|(word, _)| word.bounds[2]).max().unwrap_or(0);
    }
    true
}

/// Map each source row to a distinct holder row in order. A source cell can
/// split over multiple columns, but different source columns must occupy distinct,
/// ordered ranges across the whole table to preserve heading-to-value associations. ~keep
fn refinement_refusal(
    source: &HashMap<usize, CellPosition>,
    holder: &HashMap<usize, CellPosition>,
) -> Option<&'static str> {
    let mut mapped = BTreeMap::<CellPosition, (usize, usize, usize)>::new();
    for (word, cell) in source {
        let Some(&(row, column)) = holder.get(word) else {
            return Some("unresolved_holder_cell");
        };
        let (cell_row, left, right) = mapped.entry(*cell).or_insert((row, column, column));
        if *cell_row != row {
            return Some("split_source_cell_across_rows");
        }
        *left = (*left).min(column);
        *right = (*right).max(column);
    }

    let mut previous_row = None;
    let mut columns = BTreeMap::<usize, (usize, usize)>::new();
    for ((source_row, source_column), (row, left, right)) in mapped {
        if let Some((previous_source_row, previous_holder_row)) = previous_row {
            let ordered = if source_row == previous_source_row {
                row == previous_holder_row
            } else {
                row > previous_holder_row
            };
            if !ordered {
                return Some("non_monotonic_source_row");
            }
        }
        previous_row = Some((source_row, row));
        let (column_left, column_right) = columns.entry(source_column).or_insert((left, right));
        *column_left = (*column_left).min(left);
        *column_right = (*column_right).max(right);
    }

    let mut previous_right = None;
    let ordered = columns.into_values().all(|(left, right)| {
        let ordered = previous_right.is_none_or(|previous| left > previous);
        previous_right = Some(right);
        ordered
    });
    (!ordered).then_some("overlapping_global_column_ranges")
}

/// The number of each word in the record of each table, by table and by place in the record. Two
/// words of a page have the same number when they are the same word of the read. A table without a
/// record has no entry.
///
/// The words of all records of one page that are the same word, directly or through other words,
/// form a group. A group is one word of the read only when each of its words is the same word as
/// each other one, and no two of them are of one table. Then all its words get one number. In any
/// other group the test of place does not say which words are one, so no word of it gets a number:
/// a table with such a word cannot leave, and no table holds such a word. The groups do not depend
/// on the order of the tables.
fn numbers_of_words(tables: &[Table]) -> Vec<Vec<Option<usize>>> {
    let mut words: Vec<(usize, &OcrCellWord)> = Vec::new();
    for (table, read) in tables.iter().enumerate() {
        if let Some(read) = read.ocr_read.0.as_deref() {
            words.extend(read.cell_words.iter().map(|word| (table, word)));
        }
    }
    let same = |one: usize, other: usize| {
        let ((table, word), (other_table, other_word)) = (words[one], words[other]);
        tables[table].page_number == tables[other_table].page_number && same_word(word, other_word)
    };
    // The group of a word is the lowest place of a word of its group.
    let mut group: Vec<usize> = (0..words.len()).collect();
    for one in 0..words.len() {
        for other in 0..one {
            if group[one] != group[other] && same(one, other) {
                let (from, to) = (group[one].max(group[other]), group[one].min(group[other]));
                for place in &mut group {
                    if *place == from {
                        *place = to;
                    }
                }
            }
        }
    }
    let is_one_word = |of: usize| {
        let members: Vec<usize> = (0..words.len()).filter(|&word| group[word] == of).collect();
        members.iter().enumerate().all(|(place, &one)| {
            members[..place]
                .iter()
                .all(|&other| words[one].0 != words[other].0 && same(one, other))
        })
    };
    let mut numbers: Vec<Vec<Option<usize>>> = tables.iter().map(|_| Vec::new()).collect();
    let mut known: std::collections::HashMap<usize, bool> = std::collections::HashMap::new();
    for (word, &(table, _)) in words.iter().enumerate() {
        let of = group[word];
        let one_word = *known.entry(of).or_insert_with(|| is_one_word(of));
        numbers[table].push(one_word.then_some(of));
    }
    numbers
}

/// Whether `one` and `other` are the same word of the read: the same text, and the centre of each in
/// the box of the other. The boxes differ by a pixel between the frames, never by half a word.
fn same_word(one: &OcrCellWord, other: &OcrCellWord) -> bool {
    let centred = |inner: &OcrCellWord, outer: &OcrCellWord| {
        let x = (u32::from(inner.bounds[0]) + u32::from(inner.bounds[2])) / 2;
        let y = (u32::from(inner.bounds[1]) + u32::from(inner.bounds[3])) / 2;
        (u32::from(outer.bounds[0])..=u32::from(outer.bounds[2])).contains(&x)
            && (u32::from(outer.bounds[1])..=u32::from(outer.bounds[3])).contains(&y)
    };
    one.text == other.text && centred(one, other) && centred(other, one)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tables_held_by_another(tables: &[Table]) -> Vec<bool> {
        table_decisions(tables, &[])
    }
    use crate::types::{GridCell, TableGrid, TableOcrRead};
    use std::slice::from_ref;
    use std::sync::Arc;

    #[test]
    fn a_small_box_in_the_corner_of_a_large_box_is_another_word() {
        let word = |bounds| OcrCellWord {
            text: "7".to_owned(),
            bounds,
        };
        let large = word([0, 0, 100, 100]);
        let small = word([0, 0, 20, 20]);
        assert!(!same_word(&small, &large));
        assert!(!same_word(&large, &small));
        assert!(same_word(&small, &word([1, 0, 21, 20])));
    }

    /// A word of 40 by 20 units at column `x` and row `y` of the page.
    fn word(text: &str, x: u16, y: u16) -> OcrCellWord {
        OcrCellWord {
            text: text.to_string(),
            bounds: [x * 100, y * 100, x * 100 + 40, y * 100 + 20],
        }
    }

    fn table(id: usize, from_layout: bool, complete: bool, words: &[OcrCellWord]) -> Table {
        Table {
            cells: vec![words.iter().map(|word| word.text.clone()).collect()],
            page_number: 3,
            table_id: Some(format!("table-{id}")),
            ocr_read: TableOcrRead(Some(Arc::new(OcrTableRead {
                cell_words: words.to_vec(),
                cell_words_complete: complete,
                layout_words: from_layout.then(Vec::new),
                ..Default::default()
            }))),
            ..Default::default()
        }
    }

    fn ids(tables: &[Table]) -> Vec<(&str, usize)> {
        tables
            .iter()
            .map(|table| (table.table_id.as_deref().unwrap_or(""), table.cells[0].len()))
            .collect()
    }

    #[test]
    fn a_layout_table_with_the_words_of_an_engine_table_leaves_with_its_grid() {
        let words = [word("Year", 1, 1), word("1997", 1, 2), word("North", 2, 1)];
        let earlier = Table {
            cells: vec![vec!["Other page".to_string()]],
            page_number: 2,
            table_id: Some("table-1".to_string()),
            ..Default::default()
        };
        let layout = table(2, true, true, &words);
        let grid = |table: &Table| TableGridSidecar {
            table: table.clone(),
            grid: TableGrid {
                rows: 1,
                cols: 1,
                cells: Vec::<GridCell>::new(),
            },
        };
        let last = table(3, true, true, &[word("Late", 5, 5)]);
        let mut grids = vec![grid(&earlier), grid(&layout), grid(&last)];
        let mut tables = vec![earlier, table(1, false, true, &words), layout, last];
        drop_tables_held_by_another(&mut tables, &mut grids, 1);
        assert_eq!(ids(&tables), [("table-1", 1), ("table-1", 3), ("table-2", 1)]);
        assert_eq!(grids.len(), 2);
        assert_eq!(
            (grids[0].table.page_number, grids[0].table.table_id.as_deref()),
            (2, Some("table-1"))
        );
        assert_eq!(
            (grids[1].table.page_number, grids[1].table.table_id.as_deref()),
            (3, Some("table-2"))
        );
    }

    #[test]
    fn the_grid_of_another_page_with_the_number_of_a_table_that_leaves_stays() {
        let words = [word("Year", 1, 1), word("1997", 1, 2)];
        let layout = table(2, true, true, &words);
        let earlier = Table {
            page_number: 2,
            ..layout.clone()
        };
        let grid = |table: &Table| TableGridSidecar {
            table: table.clone(),
            grid: TableGrid {
                rows: 1,
                cols: 1,
                cells: Vec::<GridCell>::new(),
            },
        };
        let mut grids = vec![grid(&earlier), grid(&layout)];
        let mut tables = vec![table(1, false, true, &words), layout];
        drop_tables_held_by_another(&mut tables, &mut grids, 0);
        assert_eq!(ids(&tables), [("table-1", 2)]);
        assert_eq!(grids.len(), 1);
        assert_eq!(grids[0].table.page_number, 2);
    }

    #[test]
    fn an_engine_table_inside_a_larger_layout_table_leaves() {
        let words = [word("Year", 1, 1), word("1997", 1, 2), word("North", 2, 1)];
        let mut tables = vec![table(1, false, true, &words[..2]), table(2, true, true, &words)];
        drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
        assert_eq!(ids(&tables), [("table-1", 3)]);
    }

    #[test]
    fn a_table_with_one_word_that_no_other_table_holds_stays() {
        let shared = [word("Year", 1, 1), word("1997", 1, 2)];
        let engine = [shared[0].clone(), shared[1].clone(), word("Total", 1, 9)];
        let layout = [
            shared[0].clone(),
            shared[1].clone(),
            word("North", 2, 1),
            word("South", 3, 1),
        ];
        let mut tables = vec![table(1, false, true, &engine), table(2, true, true, &layout)];
        drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
        assert_eq!(ids(&tables), [("table-1", 3), ("table-2", 4)]);
    }

    #[test]
    fn a_value_at_two_places_of_the_page_is_two_words() {
        let repeated = [word("12", 1, 1), word("12", 1, 2)];
        let total = word("Total", 2, 1);
        let mut tables = vec![
            table_of_rows(1, false, &[&[&repeated, from_ref(&total)]]),
            table_of_rows(2, true, &[&[&repeated]]),
        ];
        drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
        assert_eq!(ids(&tables), [("table-1", 2)]);

        // Separate cells with identical text have no unique owners in the flat read.
        let engine = [repeated[0].clone(), repeated[1].clone(), word("12", 1, 3)];
        let mut tables = vec![table(1, false, true, &engine), table(2, true, true, &engine[..2])];
        drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
        assert_eq!(ids(&tables), [("table-1", 3), ("table-2", 2)]);

        // The same value at another place is not held.
        let elsewhere = [word("12", 1, 1), word("12", 7, 7)];
        let mut tables = vec![table(1, false, true, &engine), table(2, true, true, &elsewhere)];
        drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
        assert_eq!(tables.len(), 2);
    }

    #[test]
    fn a_word_of_the_holder_holds_one_word_only() {
        // The layout table prints the word at one place twice. The engine table prints it once.
        let twice = [word("12", 1, 1), word("12", 1, 1), word("Sum", 2, 1)];
        let once = [word("12", 1, 1), word("Sum", 2, 1), word("Year", 3, 1)];
        let mut tables = vec![table(1, false, true, &once), table(2, true, true, &twice)];
        drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
        assert_eq!(ids(&tables), [("table-1", 3), ("table-2", 3)]);
    }

    #[test]
    fn a_table_with_a_complete_record_of_no_word_stays() {
        let words = [word("Year", 1, 1), word("1997", 1, 2)];
        for from_layout in [false, true] {
            let mut tables = vec![table(1, from_layout, true, &[]), table(2, !from_layout, true, &words)];
            drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
            assert_eq!(ids(&tables), [("table-1", 0), ("table-2", 2)]);
        }
    }

    #[test]
    fn the_smallest_table_leaves_for_the_largest_when_the_table_between_them_leaves() {
        // An engine table inside a layout table inside an engine table, with the same boxes. The layout
        // table leaves for the largest one. The largest also holds the word of the smallest, so the
        // smallest leaves too: the layout table shows that both builders made a table of that word.
        let words = [word("Year", 1, 1), word("1997", 1, 2), word("Total", 1, 3)];
        let mut tables = vec![
            table(1, false, true, &words[..1]),
            table(2, true, true, &words[..2]),
            table(3, false, true, &words),
        ];
        drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
        assert_eq!(ids(&tables), [("table-1", 3)]);
    }

    /// Three tables that grow. Each holds the words of the one before it. The word that all three
    /// print stands 15 units further to the right in each, so the first and the last are two words.
    fn chain_of_shifted_tables() -> [Table; 3] {
        let shared = |x: u16| OcrCellWord {
            text: "Total".to_string(),
            bounds: [x, 0, x + 40, 20],
        };
        let second = word("1997", 1, 2);
        let third = word("North", 2, 1);
        [
            table(1, true, true, &[shared(0)]),
            table(2, false, true, &[shared(15), second.clone()]),
            table(3, true, true, &[shared(30), second, third]),
        ]
    }

    const ORDERS_OF_THREE: [[usize; 3]; 6] = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];

    /// Whether `holder` has a word of its own for each of `words`, by the test of text and place.
    /// The rule does not use this: it is a second way to the same answer, for the tests.
    fn holds(holder: &OcrTableRead, words: &[OcrCellWord]) -> bool {
        let mut used = vec![false; holder.cell_words.len()];
        words.iter().all(|word| {
            let free = |(index, candidate): (usize, &OcrCellWord)| !used[index] && same_word(candidate, word);
            let found = holder.cell_words.iter().enumerate().position(free);
            found.is_some_and(|index| {
                used[index] = true;
                true
            })
        })
    }

    /// The numbers of the tables that leave when `three` stand in `order`, lowest first. Fails when
    /// no single table that stays holds each word of a table that leaves.
    fn numbers_that_leave(three: &[Table; 3], order: [usize; 3]) -> Vec<String> {
        let read = |table: &Table| table.ocr_read.0.clone().expect("each of the three tables has a record");
        let tables: Vec<Table> = order.iter().map(|&place| three[place].clone()).collect();
        let leaves = tables_held_by_another(&tables);
        let mut left = Vec::new();
        for (index, table) in tables.iter().enumerate() {
            if !leaves[index] {
                continue;
            }
            let number = table.table_id.clone().unwrap_or_default();
            let held = tables
                .iter()
                .enumerate()
                .any(|(other, holder)| !leaves[other] && holds(&read(holder), &read(table).cell_words));
            assert!(held, "order {order:?}: no table that stays holds the words of {number}");
            left.push(number);
        }
        left.sort();
        left
    }

    #[test]
    fn no_table_of_a_chain_of_shifted_words_leaves() {
        for order in ORDERS_OF_THREE {
            // The first word and the last are two words, and the middle one is the same word as
            // each of them. The places do not say which pair is one word of the read.
            assert_eq!(
                numbers_that_leave(&chain_of_shifted_tables(), order),
                [""; 0],
                "order {order:?}"
            );
        }
    }

    /// A table of one cell that prints `word`.
    fn of_one_word(id: usize, from_layout: bool, word: &OcrCellWord) -> Table {
        table(id, from_layout, true, from_ref(word))
    }

    #[test]
    fn one_word_that_stays_does_not_hold_two_different_words() {
        // Two layout tables print `7` at two places of the page. The engine table prints `7` between
        // them, and its box lies half over each. Its one word is not both words of the page.
        let seven = |x: u16| OcrCellWord {
            text: "7".to_string(),
            bounds: [x, 0, x + 40, 10],
        };
        let three = [
            of_one_word(1, true, &seven(0)),
            of_one_word(2, true, &seven(30)),
            of_one_word(3, false, &seven(15)),
        ];
        for order in ORDERS_OF_THREE {
            assert_eq!(numbers_that_leave(&three, order), [""; 0], "order {order:?}");
        }
    }

    #[test]
    fn three_true_copies_leave_one_table() {
        // One word of the read in three tables: each box holds the centre of each other box.
        let total = |x: u16| OcrCellWord {
            text: "Total".to_string(),
            bounds: [x, 0, x + 40, 20],
        };
        let three = [
            of_one_word(1, true, &total(0)),
            of_one_word(2, false, &total(4)),
            of_one_word(3, true, &total(8)),
        ];
        for order in ORDERS_OF_THREE {
            // Both layout tables leave for the engine table, which is asked first.
            assert_eq!(
                numbers_that_leave(&three, order),
                ["table-1", "table-3"],
                "order {order:?}"
            );
        }
    }

    #[test]
    fn two_equal_words_at_the_edge_of_a_region_keep_both_tables() {
        // The engine table prints `0` twice, side by side. The layout table prints one `0` whose box
        // lies half over each. With `Sum`, the layout table has no word that is not in the engine table.
        let zero = |x: u16| OcrCellWord {
            text: "0".to_string(),
            bounds: [x, 0, x + 40, 20],
        };
        let sum = word("Sum", 5, 5);
        for (one, other) in [(false, true), (true, false)] {
            let wide = table(1, one, true, &[zero(0), zero(30), sum.clone()]);
            let narrow = table(2, other, true, &[zero(15), sum.clone()]);
            for mut tables in [vec![wide.clone(), narrow.clone()], vec![narrow.clone(), wide.clone()]] {
                drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
                assert_eq!(tables.len(), 2);
            }
        }
    }

    #[test]
    fn one_table_with_two_equal_words_at_one_place_stays_and_holds_neither() {
        // The record of the layout table has one word of the page twice. The places do not say which
        // of the two the engine table prints, so the engine table does not leave for it.
        let twice = [word("12", 1, 1), word("12", 1, 1), word("Sum", 2, 1)];
        let once = [word("12", 1, 1), word("Sum", 2, 1)];
        for (one, other) in [(false, true), (true, false)] {
            let mut tables = vec![table(1, one, true, &once), table(2, other, true, &twice)];
            drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
            assert_eq!(ids(&tables), [("table-1", 2), ("table-2", 3)]);
        }
    }

    #[test]
    fn the_numbers_of_the_words_do_not_depend_on_the_order_of_the_tables() {
        let three = chain_of_shifted_tables();
        for order in ORDERS_OF_THREE {
            let tables: Vec<Table> = order.iter().map(|&place| three[place].clone()).collect();
            let numbers = numbers_of_words(&tables);
            for (index, &place) in order.iter().enumerate() {
                // `Total` is in the chain and has no number. `1997` and `North` have one.
                let known: Vec<bool> = numbers[index].iter().map(Option::is_some).collect();
                assert_eq!(known, [vec![false], vec![false, true], vec![false, true, true]][place]);
            }
            let of = |place: usize| numbers[order.iter().position(|&at| at == place).unwrap()].clone();
            assert_eq!(of(1)[1], of(2)[1], "`1997` is one word in both tables");
            assert_ne!(of(2)[1], of(2)[2]);
        }
    }

    #[test]
    fn three_tables_with_one_shifted_word_give_one_result_in_each_order() {
        // One word in each table, at x 0 to 40, 15 to 55 and 30 to 70. Neighbours are the same word,
        // the first and the last are not. Each table is of the engine or of the layout model.
        let shifted = |id: usize, from_layout: bool| {
            let x = [0, 15, 30][id - 1];
            let word = OcrCellWord {
                text: "Total".to_string(),
                bounds: [x, 0, x + 40, 20],
            };
            table(id, from_layout, true, &[word])
        };
        for builders in 0..8_usize {
            let three = [1, 2, 3].map(|id| shifted(id, (builders >> (id - 1)) & 1 == 1));
            let first = numbers_that_leave(&three, ORDERS_OF_THREE[0]);
            for order in ORDERS_OF_THREE {
                assert_eq!(
                    numbers_that_leave(&three, order),
                    first,
                    "builders {builders:03b}, order {order:?}"
                );
            }
        }
    }

    #[test]
    fn tables_without_a_record_of_their_words_stay() {
        let words = [word("Year", 1, 1), word("1997", 1, 2)];
        let bare = |id: usize| Table {
            cells: vec![vec!["Year".to_string(), "1997".to_string()]],
            page_number: 3,
            table_id: Some(format!("table-{id}")),
            ..Default::default()
        };
        let mut tables = vec![bare(1), bare(2)];
        drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
        assert_eq!(tables.len(), 2);

        let mut tables = vec![bare(1), table(2, true, true, &words)];
        drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
        assert_eq!(tables.len(), 2);
    }

    #[test]
    fn a_table_of_a_turned_read_does_not_take_the_place_of_a_table_that_is_not_its_copy() {
        // The page prints the same values in two tables, at mirrored places. The read was turned by
        // a half-turn: the record of its engine table still has the places of the turned raster,
        // which are the places of the other table on the page. The layout table is of that other table.
        let values = [word("12", 1, 1), word("12", 1, 2)];
        let of_the_turned_read = table(1, false, true, &values);
        let of_the_other_table = table(2, true, true, &values);

        // With the stale places, the layout table would leave for a table that is not its copy.
        let mut tables = vec![of_the_turned_read.clone(), of_the_other_table.clone()];
        drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
        assert_eq!(ids(&tables), [("table-1", 2)]);

        // The step that turns the read back forgets the words of its tables. Both tables stay.
        let mut turned_back = vec![Arc::new(of_the_turned_read)];
        crate::types::tables::forget_ocr_cell_words(&mut turned_back);
        let read = turned_back[0].ocr_read.0.as_deref().expect("the record stays");
        assert!(read.cell_words.is_empty() && !read.cell_words_complete);
        for layout_first in [false, true] {
            let mut tables = vec![Table::clone(&turned_back[0]), of_the_other_table.clone()];
            if layout_first {
                tables.reverse();
            }
            drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
            assert_eq!(tables.len(), 2);
        }
    }

    #[test]
    fn the_step_of_a_page_removes_a_table_only_for_a_read_that_says_it_was_not_turned() {
        use crate::ocr_receipt::{OcrBackendRotation, OcrReadReceipt};
        let values = [word("12", 1, 1), word("34", 2, 1)];
        let copies = || vec![table(1, false, true, &values), table(2, true, true, &values)];
        let receipt = |backend_rotation| {
            Some(OcrReadReceipt {
                backend_rotation,
                ..Default::default()
            })
        };

        let mut tables = copies();
        drop_tables_of_an_unturned_read(receipt(OcrBackendRotation::Unturned), &mut tables, &mut Vec::new(), 0);
        assert_eq!(tables.len(), 1, "a read that was not turned");

        let turned = [
            OcrBackendRotation::Clockwise90,
            OcrBackendRotation::HalfTurn,
            OcrBackendRotation::Clockwise270,
            OcrBackendRotation::Undone,
            OcrBackendRotation::Unmapped,
            OcrBackendRotation::Unrecorded,
        ];
        for stays in turned.map(receipt).into_iter().chain([None]) {
            let mut tables = copies();
            drop_tables_of_an_unturned_read(stays, &mut tables, &mut Vec::new(), 0);
            assert_eq!(tables.len(), 2, "{stays:?}");
        }
    }

    #[test]
    fn a_layout_table_stays_beside_an_engine_table_with_a_cell_that_is_not_a_word_of_its_region() {
        // The engine table prints `3` in a cell that is not a word of its region: a quantity from a
        // second read, or a cell of a grid from the whole scan. The read has another `3` in the box of
        // the table, which only the layout table prints.
        let stray = word("3", 4, 4);
        let of_the_layout = table(2, true, true, &[word("Ada", 1, 1), stray.clone()]);

        // A record that gave the cell the place of the stray would let the layout table leave, and
        // no table would print the stray word.
        let wrong = table(1, false, true, &[word("Ada", 1, 1), stray, word("Sum", 2, 1)]);
        let mut tables = vec![wrong.clone(), of_the_layout.clone()];
        drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
        assert_eq!(ids(&tables), [("table-1", 3)]);

        // The engine table of such a read records no words. Both tables stay, in each order.
        let marked = Table {
            ocr_read: TableOcrRead(Some(Arc::new(OcrTableRead::default()))),
            ..wrong
        };
        for mut tables in [vec![marked.clone(), of_the_layout.clone()], vec![of_the_layout, marked]] {
            drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
            assert_eq!(tables.len(), 2);
        }
    }

    #[test]
    fn a_table_that_prints_a_word_outside_its_record_stays() {
        let words = [word("Year", 1, 1), word("1997", 1, 2)];
        let mut tables = vec![table(1, false, false, &words), table(2, true, true, &words)];
        drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
        // The layout table leaves, because the engine table holds its words. The engine table stays.
        assert_eq!(ids(&tables), [("table-1", 2)]);

        let larger = [words[0].clone(), words[1].clone(), word("North", 2, 1)];
        let mut tables = vec![table(1, false, false, &words), table(2, true, true, &larger)];
        drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
        assert_eq!(tables.len(), 2);
    }

    #[test]
    fn a_table_stays_when_the_table_that_holds_its_words_joins_them_into_fewer_cells() {
        let words = [
            word("Tier", 1, 1),
            word("$100", 2, 1),
            word("Tier", 1, 2),
            word("$200", 2, 2),
        ];
        let mut joined = table(2, true, false, &words);
        joined.cells = vec![vec!["Tier Tier".to_string(), "$100 $200".to_string()]];
        let mut tables = vec![table(1, false, true, &words), joined];
        drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
        assert_eq!(tables.len(), 2);
    }

    #[test]
    fn the_order_of_the_two_tables_does_not_change_which_one_leaves() {
        let words = [word("Year", 1, 1), word("1997", 1, 2), word("North", 2, 1)];
        // The same words in the same number of cells: the layout table leaves, wherever it stands.
        let mut tables = vec![table(1, false, true, &words), table(2, true, true, &words)];
        assert_eq!(tables_held_by_another(&tables), [false, true]);
        tables.reverse();
        assert_eq!(tables_held_by_another(&tables), [true, false]);

        // A smaller table inside a larger one leaves, wherever it stands.
        let mut tables = vec![table(1, false, true, &words[..2]), table(2, true, true, &words)];
        assert_eq!(tables_held_by_another(&tables), [true, false]);
        tables.reverse();
        assert_eq!(tables_held_by_another(&tables), [false, true]);
    }

    #[test]
    fn two_tables_of_one_page_with_no_common_word_stay() {
        let of_the_engine = [word("Year", 1, 1), word("1997", 1, 2), word("North", 2, 1)];
        let of_the_layout = [word("Rent", 5, 1), word("425", 5, 2), word("March", 6, 1)];
        let mut tables = vec![
            table(1, false, true, &of_the_engine),
            table(2, true, true, &of_the_layout),
        ];
        assert_eq!(tables_held_by_another(&tables), [false, false]);
        tables.reverse();
        assert_eq!(tables_held_by_another(&tables), [false, false]);
    }

    /// A table with the cells `cells` that records `words`.
    fn with_cells(id: usize, from_layout: bool, words: &[OcrCellWord], cells: &[&[&str]]) -> Table {
        Table {
            cells: cells
                .iter()
                .map(|row| row.iter().map(|cell| cell.to_string()).collect())
                .collect(),
            ..table(id, from_layout, true, words)
        }
    }

    /// Whether each of two tables leaves, for both input orders and with the builders swapped.
    fn both_ways(words: &[OcrCellWord], one: &[&[&str]], other: &[&[&str]]) -> Vec<[bool; 2]> {
        let mut answers = Vec::new();
        for one_from_layout in [false, true] {
            let mut tables = vec![
                with_cells(1, one_from_layout, words, one),
                with_cells(2, !one_from_layout, words, other),
            ];
            let first = tables_held_by_another(&tables);
            tables.reverse();
            let second = tables_held_by_another(&tables);
            answers.push([first[0], first[1]]);
            answers.push([second[1], second[0]]);
        }
        answers
    }

    #[test]
    fn two_tables_that_put_the_same_words_into_other_cells_stay() {
        // The page: `Year 1997` on one line, `North 12` on the next. Each pair of tables holds the
        // same words at the same places, in as many filled cells and in rows as wide.
        let words = [
            word("Year", 1, 1),
            word("1997", 2, 1),
            word("North", 1, 2),
            word("12", 2, 2),
        ];
        let stay = vec![[false, false]; 4];
        let page: &[&[&str]] = &[&["Year", "1997"], &["North", "12"]];

        // Other rows: one table reads the columns of the page as its rows.
        let other_rows: &[&[&str]] = &[&["Year", "North"], &["1997", "12"]];
        assert_eq!(both_ways(&words, page, other_rows), stay);

        // Other columns: one table puts each value before its label.
        let other_columns: &[&[&str]] = &[&["1997", "Year"], &["12", "North"]];
        assert_eq!(both_ways(&words, page, other_columns), stay);

        // As many filled cells, and one table has a wider row: neither grid is the finer one.
        let wider_row: &[&[&str]] = &[&["Year", "1997", "North"], &["12"]];
        assert_eq!(both_ways(&words, page, wider_row), stay);

        // A table has no field for a span; a cell that spans two columns prints as the cell and an
        // empty cell. One table reads `Year` over both columns of a third row, one reads it over
        // the second column only.
        let words = [words[0].clone(), words[2].clone(), words[3].clone()];
        let span: &[&[&str]] = &[&["Year", ""], &["North", "12"]];
        let no_span: &[&[&str]] = &[&["", "Year"], &["North", "12"]];
        assert_eq!(both_ways(&words, span, no_span), stay);
    }

    #[test]
    fn a_twin_with_an_empty_row_or_column_more_leaves() {
        // An empty row or column holds no word and puts no word beside another one.
        let words = [
            word("Year", 1, 1),
            word("1997", 2, 1),
            word("North", 1, 2),
            word("12", 2, 2),
        ];
        let page: &[&[&str]] = &[&["Year", "1997"], &["North", "12"]];
        let wider: &[&[&str]] = &[&["Year", "", "1997"], &["", "", ""], &["North", " ", "12"]];
        // The layout table leaves for the engine table, whichever of the two has the empty cells.
        let layout_leaves = [[false, true], [false, true], [true, false], [true, false]];
        assert_eq!(both_ways(&words, page, wider), layout_leaves);
        assert_eq!(both_ways(&words, wider, page), layout_leaves);
    }

    #[test]
    fn two_tables_of_one_builder_stay() {
        let words = [word("Year", 1, 1), word("1997", 1, 2)];
        let mut tables = vec![table(1, true, true, &words), table(2, true, true, &words)];
        drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
        assert_eq!(tables.len(), 2);
    }

    #[test]
    fn a_table_of_the_layout_model_stays_when_a_finer_table_of_the_layout_model_holds_its_words() {
        let (year, value) = (word("Year", 1, 1), word("1997", 2, 1));
        // One cell holds both words in the first table; the second table has one cell for each word.
        let coarser = table_of_rows(1, true, &[&[&[year.clone(), value.clone()]]]);
        let finer = table_of_rows(2, true, &[&[&[year], &[value]]]);
        for mut tables in [vec![coarser.clone(), finer.clone()], vec![finer, coarser]] {
            drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
            assert_eq!(tables.len(), 2);
        }
    }

    #[test]
    fn a_word_that_the_other_table_reads_differently_at_its_place_is_another_word() {
        let of_the_engine = [word("Pay", 1, 1), word("1,424", 2, 1)];
        let of_the_layout = [word("Pay", 1, 1), word("1,474", 2, 1)];
        assert!(!same_word(&of_the_engine[1], &of_the_layout[1]));
        let mut tables = vec![
            table(1, false, true, &of_the_engine),
            table(2, true, true, &of_the_layout),
        ];
        drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
        assert_eq!(ids(&tables), [("table-1", 2), ("table-2", 2)]);
    }

    #[test]
    fn a_table_of_another_page_with_the_same_words_at_the_same_places_holds_no_word() {
        let words = [word("Year", 1, 1), word("1997", 1, 2)];
        let earlier = Table {
            page_number: 2,
            ..table(1, false, true, &words)
        };
        let mut tables = vec![earlier, table(1, true, true, &words)];
        drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
        assert_eq!(tables.len(), 2);
    }

    /// A table with these rows of cells; each cell prints its words.
    fn table_of_rows(id: usize, from_layout: bool, rows: &[&[&[OcrCellWord]]]) -> Table {
        let words: Vec<OcrCellWord> = rows
            .iter()
            .flat_map(|row| row.iter())
            .flat_map(|cell| cell.iter().cloned())
            .collect();
        let cell_text =
            |cell: &&[OcrCellWord]| cell.iter().map(|word| word.text.as_str()).collect::<Vec<_>>().join(" ");
        Table {
            cells: rows.iter().map(|row| row.iter().map(cell_text).collect()).collect(),
            ..table(id, from_layout, true, &words)
        }
    }

    #[test]
    fn repeated_values_with_disjoint_source_rows_keep_their_cell_owners() {
        let north = word("North", 1, 1);
        let district = word("District", 2, 1);
        let south = word("South", 1, 2);
        let north_value = word("12", 3, 1);
        let south_value = word("12", 3, 2);
        let source = table_of_rows(
            2,
            true,
            &[
                &[&[north.clone(), district.clone()], from_ref(&north_value)],
                &[from_ref(&south), from_ref(&south_value)],
            ],
        );
        let holder = table_of_rows(
            1,
            false,
            &[
                &[from_ref(&north), from_ref(&district), from_ref(&north_value)],
                &[from_ref(&south), &[], from_ref(&south_value)],
            ],
        );
        assert_eq!(tables_held_by_another(&[source, holder]), [true, false]);
    }

    #[test]
    fn repeated_values_with_disjoint_source_columns_keep_their_cell_owners() {
        let label = [word("North", 1, 1), word("District", 2, 1)];
        let left = word("12", 3, 1);
        let right = word("12", 4, 1);
        let source = table_of_rows(2, true, &[&[&label, from_ref(&left), from_ref(&right)]]);
        let holder = table_of_rows(
            1,
            false,
            &[&[
                from_ref(&label[0]),
                from_ref(&label[1]),
                from_ref(&left),
                from_ref(&right),
            ]],
        );
        assert_eq!(tables_held_by_another(&[source, holder]), [true, false]);
    }

    #[test]
    fn more_filled_cells_do_not_prove_a_value_still_belongs_to_its_row() {
        let north = word("North", 1, 1);
        let district = word("District", 2, 1);
        let south = word("South", 1, 2);
        let north_value = word("125", 3, 1);
        let south_value = word("250", 3, 2);
        let engine = table_of_rows(
            1,
            false,
            &[
                &[&[north.clone(), district.clone()], from_ref(&north_value)],
                &[from_ref(&south), from_ref(&south_value)],
            ],
        );
        let layout = |first_value: &OcrCellWord, second_value: &OcrCellWord| {
            table_of_rows(
                2,
                true,
                &[
                    &[from_ref(&north), from_ref(&district), from_ref(first_value)],
                    &[from_ref(&south), &[], from_ref(second_value)],
                ],
            )
        };

        // The layout can split an existing label across cells while keeping each value with its
        // original row. Seeing the same literal value somewhere else on the page is insufficient.
        let matched = layout(&north_value, &south_value);
        assert_eq!(tables_held_by_another(&[engine.clone(), matched]), [true, false]);
        let moved = layout(&word("125", 3, 3), &south_value);
        assert_eq!(tables_held_by_another(&[engine.clone(), moved]), [false, false]);

        // Reassign both original, positioned values to each other's labels. Word coverage is
        // unchanged, but dropping the engine would lose its distinct row/value associations.
        let reassigned = layout(&south_value, &north_value);
        assert_eq!(tables_held_by_another(&[engine, reassigned]), [false, false]);
    }

    #[test]
    fn finer_cells_cannot_swap_values_between_columns_in_either_table_order() {
        let label = [word("North", 1, 1), word("District", 2, 1)];
        let count = word("125", 3, 1);
        let rate = word("250", 4, 1);
        let source = table_of_rows(1, false, &[&[&label, from_ref(&count), from_ref(&rate)]]);
        for (values, stays) in [([&count, &rate], false), ([&rate, &count], true)] {
            let holder = table_of_rows(
                2,
                true,
                &[&[
                    from_ref(&label[0]),
                    from_ref(&label[1]),
                    from_ref(values[0]),
                    from_ref(values[1]),
                ]],
            );
            assert_eq!(
                tables_held_by_another(&[source.clone(), holder.clone()]),
                [!stays, false]
            );
            assert_eq!(tables_held_by_another(&[holder, source.clone()]), [false, !stays]);
        }
    }

    #[test]
    fn finer_cells_cannot_move_a_value_under_another_columns_heading() {
        let heading = [word("District", 1, 1), word("name", 2, 1)];
        let total = word("Total", 3, 1);
        let label = word("North", 1, 2);
        let count = word("125", 3, 2);
        let source = table_of_rows(
            1,
            false,
            &[&[&heading, from_ref(&total)], &[from_ref(&label), from_ref(&count)]],
        );
        let holder = table_of_rows(
            2,
            true,
            &[
                &[from_ref(&heading[0]), from_ref(&heading[1]), from_ref(&total)],
                &[from_ref(&label), from_ref(&count), &[]],
            ],
        );
        assert_eq!(tables_held_by_another(&[source, holder]), [false, false]);
    }

    #[test]
    fn a_table_stays_when_the_table_that_holds_its_words_has_no_row_as_wide_as_its_widest_row() {
        let (code, name, size, value) = (
            word("Code", 1, 1),
            word("Name", 2, 1),
            word("Size", 3, 1),
            word("750", 3, 2),
        );
        let (more, last) = (word("More", 1, 3), word("Last", 1, 4));
        // Four columns in the table of the engine. The table of the layout model holds each word in more
        // filled cells, and prints two columns of the page in one cell.
        let of_the_engine = table_of_rows(
            1,
            false,
            &[&[from_ref(&code), from_ref(&name), from_ref(&size), from_ref(&value)]],
        );
        let of_the_layout = table_of_rows(2, true, &[&[&[code], &[name, size]], &[&[value], &[more]], &[&[last]]]);
        let mut tables = vec![of_the_engine, of_the_layout];
        drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
        assert_eq!(tables.len(), 2);
    }

    #[test]
    fn a_table_leaves_for_a_row_preserving_subset_but_not_for_joined_rows() {
        let (code, name, size, value) = (
            word("Code", 1, 1),
            word("Name", 2, 1),
            word("Size", 1, 2),
            word("750", 2, 2),
        );
        let more = word("More", 1, 3);
        let wide: &[&[&[OcrCellWord]]] = &[
            &[from_ref(&code), from_ref(&name), from_ref(&size), from_ref(&value)],
            &[from_ref(&more)],
        ];
        let as_wide: &[&[&[OcrCellWord]]] = &[
            &[from_ref(&code), from_ref(&name)],
            &[from_ref(&size), from_ref(&value)],
            &[from_ref(&more)],
        ];
        for (holder, expected_count) in [(wide, 2), (as_wide, 1)] {
            let of_the_engine = table_of_rows(
                1,
                false,
                &[
                    &[from_ref(&code), from_ref(&name)],
                    &[from_ref(&size), from_ref(&value)],
                ],
            );
            let mut tables = vec![of_the_engine, table_of_rows(2, true, holder)];
            drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
            assert_eq!(tables.len(), expected_count);
            assert_eq!(tables.last().unwrap().cells.len(), holder.len());
        }
    }

    /// The table of the layout model holds eight of the ten words of the page and the table of the engine
    /// holds six, so a count of the words of the page puts the table of the layout model first. The last
    /// row of the table of the engine stands in no other table.
    #[test]
    fn an_engine_table_with_a_row_of_its_own_stays_beside_a_layout_table_with_more_words_of_the_page() {
        let (year, north, south, east) = (
            word("Year", 1, 1),
            word("North", 2, 1),
            word("South", 3, 1),
            word("East", 4, 1),
        );
        let (first, second, third, fourth) = (
            word("1997", 1, 2),
            word("412", 2, 2),
            word("388", 3, 2),
            word("120", 4, 2),
        );
        let (total, sum) = (word("Total", 1, 3), word("800", 2, 3));
        let shared: [&[&[OcrCellWord]]; 2] = [
            &[from_ref(&year), from_ref(&north)],
            &[from_ref(&first), from_ref(&second)],
        ];
        let of_the_layout = || {
            table_of_rows(
                2,
                true,
                &[
                    &[from_ref(&year), from_ref(&north), from_ref(&south), from_ref(&east)],
                    &[from_ref(&first), from_ref(&second), from_ref(&third), from_ref(&fourth)],
                ],
            )
        };

        let own_row: &[&[OcrCellWord]] = &[from_ref(&total), from_ref(&sum)];
        let mut tables = vec![
            table_of_rows(1, false, &[shared[0], shared[1], own_row]),
            of_the_layout(),
        ];
        drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
        assert_eq!(tables.len(), 2);
        assert_eq!(tables[0].table_id.as_deref(), Some("table-1"));
        assert_eq!(
            tables[0].cells.last(),
            Some(&vec!["Total".to_string(), "800".to_string()])
        );
        let printed = |token: &str| {
            let cells = tables.iter().flat_map(|table| table.cells.iter().flatten());
            cells.filter(|cell| cell.as_str() == token).count()
        };
        assert_eq!((printed("Total"), printed("800")), (1, 1));

        // Without that row, the other table holds each word of the table of the engine, and it leaves.
        let mut tables = vec![table_of_rows(1, false, &shared), of_the_layout()];
        drop_tables_held_by_another(&mut tables, &mut Vec::new(), 0);
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].cells[0], ["Year", "North", "South", "East"]);
    }
}
