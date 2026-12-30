//! Distinguish an outdented run of prose above a scanned grid from its aligned header rows.

use crate::table_core::{HocrWord, detect_rows, find_row_index, median_word_height};

#[derive(Debug)]
struct Group {
    left: u32,
    right: u32,
    letters: bool,
    digits: bool,
}

impl Group {
    fn new(word: &HocrWord) -> Self {
        Self {
            left: word.left,
            right: word.right(),
            letters: word.text.chars().any(char::is_alphabetic),
            digits: word.text.chars().any(char::is_numeric),
        }
    }

    fn extend(&mut self, word: &HocrWord) {
        self.right = self.right.max(word.right());
        self.letters |= word.text.chars().any(char::is_alphabetic);
        self.digits |= word.text.chars().any(char::is_numeric);
    }

    fn aligned(&self, other: &Self, tolerance: u32) -> bool {
        self.left.abs_diff(other.left) <= tolerance || self.right.abs_diff(other.right) <= tolerance
    }
}

/// A gap at least one word-height wide separates independent cell tracks.
fn groups(mut row: Vec<&HocrWord>, height: u32) -> Vec<Group> {
    row.sort_unstable_by_key(|word| word.left);
    let mut groups: Vec<Group> = Vec::new();
    for word in row {
        if let Some(last) = groups.last_mut()
            && word.left.saturating_sub(last.right) < height
        {
            last.extend(word);
        } else {
            groups.push(Group::new(word));
        }
    }
    groups
}

fn record(row: &[Group]) -> bool {
    (3..=8).contains(&row.len()) && row[0].letters && row[1..].iter().all(|group| group.digits && !group.letters)
}

fn same_tracks(row: &[Group], reference: &[Group], tolerance: u32) -> bool {
    row.len() == reference.len()
        && row[0].left.abs_diff(reference[0].left) <= tolerance
        && row[1..]
            .iter()
            .zip(&reference[1..])
            .all(|(group, anchor)| group.aligned(anchor, tolerance))
}

/// Return the number of leading rows to leave in the primary text. A single caption,
/// an aligned multiline header, and grids without independently aligned records are unchanged.
pub(super) fn leading_rows(words: &[HocrWord], threshold: f64) -> usize {
    if words.len() > 512 {
        return 0;
    }
    let positions = detect_rows(words, threshold);
    if !(6..=64).contains(&positions.len()) {
        return 0;
    }
    let height = median_word_height(words).max(1);
    let tolerance = (height / 2).max(1);
    let mut rows = vec![Vec::new(); positions.len()];
    for word in words {
        let Some(row) = find_row_index(&positions, word) else {
            return 0;
        };
        rows[row].push(word);
    }
    let rows: Vec<_> = rows.into_iter().map(|row| groups(row, height)).collect();
    for header_index in 2..=rows.len() - 4 {
        let header = &rows[header_index];
        let first = &rows[header_index + 1];
        if !record(first)
            || header.len() != first.len()
            || !header.iter().all(|group| group.letters && !group.digits)
            || !same_tracks(header, first, tolerance)
            || !rows[header_index + 1..header_index + 4]
                .iter()
                .all(|row| record(row) && same_tracks(row, first, tolerance))
        {
            continue;
        }
        // The detached rows must be continuous, start outside the established grid,
        // and extend across its first internal gutter. Aligned merged headings stay in the grid.
        let gutter_midpoint = header[0].right + (header[1].left.saturating_sub(header[0].right) / 2);
        let outdented = rows[..header_index].iter().all(|row| {
            row.len() == 1
                && row[0].letters
                && row[0].left.saturating_add(tolerance) <= first[0].left
                && row[0].right > gutter_midpoint
        });
        if outdented {
            return header_index;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(left: u32, top: u32, width: u32, text: &str) -> HocrWord {
        HocrWord {
            text: text.into(),
            left,
            top,
            width,
            height: 20,
            confidence: 95.0,
        }
    }

    fn grid() -> Vec<HocrWord> {
        let mut words = Vec::new();
        for row in 0..4 {
            let top = 100 + row * 35;
            for (col, left) in [120, 300, 480].into_iter().enumerate() {
                let text = if row == 0 || col == 0 { "Label" } else { "42" };
                words.push(word(left, top, 40, text));
            }
        }
        words
    }

    #[test]
    fn continuous_outdented_lines_stay_outside_an_independently_aligned_grid() {
        let mut words = vec![word(100, 30, 240, "First line"), word(100, 65, 250, "Second line")];
        words.extend(grid());
        assert_eq!(leading_rows(&words, 0.5), 2);
    }

    #[test]
    fn aligned_merged_heading_and_single_outdented_note_remain() {
        let mut aligned = vec![
            word(120, 30, 240, "First heading"),
            word(120, 65, 250, "Second heading"),
        ];
        aligned.extend(grid());
        assert_eq!(leading_rows(&aligned, 0.5), 0);
        let mut note = vec![word(100, 65, 250, "Note")];
        note.extend(grid());
        assert_eq!(leading_rows(&note, 0.5), 0);
    }

    #[test]
    fn outdented_lines_without_an_aligned_grid_remain() {
        let mut words = vec![word(100, 30, 240, "First line"), word(100, 65, 250, "Second line")];
        let mut body = grid();
        body.retain(|word| word.left != 480);
        words.extend(body);
        assert_eq!(leading_rows(&words, 0.5), 0);
    }
}
