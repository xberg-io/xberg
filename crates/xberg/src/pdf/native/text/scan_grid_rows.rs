//! Recover rows when the word layer of an otherwise upright scan follows a slanted grid.

use super::{COALESCE_THRESHOLD, TextSpan, is_horizontal_ltr, scan_decimal_literal};

const MAX_GROUP_WORDS: usize = 96;
const MIN_DECIMAL_COLUMNS: usize = 3;
const MIN_ROWS: usize = 3;

/// Words arrive in page-x order from one chained baseline group. Rewrite the order only when
/// repeated decimal columns establish a common slant and account for every heading and cell.
pub(super) fn repair_word_rows<'a>(words: &[&'a TextSpan]) -> Option<Vec<Vec<&'a TextSpan>>> {
    let (headings, decimals) = words.split_at(first_decimal_in_labelled_grid(words)?);
    let columns = decimal_columns(decimals);
    let first = columns.first()?;
    if columns.len() < MIN_DECIMAL_COLUMNS || first.len() < MIN_ROWS || columns.iter().any(|c| c.len() != first.len()) {
        return None;
    }
    let origin = first[0].bbox;
    let end = columns.last()?[0].bbox;
    let drift = end.y - origin.y;
    if drift.abs() <= COALESCE_THRESHOLD {
        return None;
    }
    let slope = drift / (end.x - origin.x);
    if !slope.is_finite() {
        return None;
    }
    let cross = |word: &TextSpan| word.bbox.y - slope * (word.bbox.x - origin.x);
    let baselines: Vec<_> = first.iter().map(|word| cross(word)).collect();
    let pitch = baselines.windows(2).map(|pair| pair[0] - pair[1]).reduce(f32::min)?;
    // The drift between adjacent columns cannot make a row look like its neighbour.
    if !pitch.is_finite()
        || pitch <= 2.0 * COALESCE_THRESHOLD
        || columns
            .windows(2)
            .any(|pair| (pair[0][0].bbox.y - pair[1][0].bbox.y).abs() >= 0.5 * pitch)
    {
        return None;
    }
    let tolerance = 0.5 * COALESCE_THRESHOLD;
    let mut rows = vec![Vec::new(); baselines.len()];
    for column in &columns {
        for ((row, &baseline), &word) in rows.iter_mut().zip(&baselines).zip(column) {
            if (cross(word) - baseline).abs() > tolerance {
                return None;
            }
            row.push(word);
        }
    }
    for &heading in headings {
        let baseline = cross(heading);
        let row = baselines.iter().position(|&y| (baseline - y).abs() <= tolerance)?;
        rows[row].push(heading);
    }
    for row in &mut rows {
        if row.len() == columns.len() {
            return None;
        }
        row.sort_by(|a, b| a.bbox.x.total_cmp(&b.bbox.x));
        if row.windows(2).any(|pair| pair[0].bbox.right() > pair[1].bbox.x) {
            return None;
        }
    }
    Some(rows)
}

fn first_decimal_in_labelled_grid(words: &[&TextSpan]) -> Option<usize> {
    if words.len() > MAX_GROUP_WORDS || !words.iter().all(|word| valid_horizontal_word(word)) {
        return None;
    }
    let first_decimal = words.iter().position(|word| scan_decimal_literal(word.text.trim()))?;
    let (headings, decimals) = words.split_at(first_decimal);
    (headings.len() >= MIN_ROWS
        && headings
            .iter()
            .all(|word| word.text.chars().all(|c| c.is_alphabetic() || c.is_whitespace()))
        && decimals.iter().all(|word| scan_decimal_literal(word.text.trim())))
    .then_some(first_decimal)
}

fn valid_horizontal_word(word: &TextSpan) -> bool {
    is_horizontal_ltr(word)
        && word.bbox.x.is_finite()
        && word.bbox.y.is_finite()
        && word.bbox.right().is_finite()
        && word.bbox.width > 0.0
        && !word.text.trim().is_empty()
}

/// Anchor each column to its first x coordinate so nearby words cannot chain columns together.
fn decimal_columns<'a>(mut words: &[&'a TextSpan]) -> Vec<Vec<&'a TextSpan>> {
    let mut columns = Vec::new();
    while let Some(first) = words.first() {
        let limit = first.bbox.x + COALESCE_THRESHOLD;
        let count = words.partition_point(|word| word.bbox.x <= limit);
        let (column, remaining) = words.split_at(count);
        let mut column = column.to_vec();
        column.sort_by(|a, b| b.bbox.y.total_cmp(&a.bbox.y));
        columns.push(column);
        words = remaining;
    }
    columns
}
