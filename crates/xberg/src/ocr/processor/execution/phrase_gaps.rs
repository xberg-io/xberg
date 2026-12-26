//! Word gaps inside a phrase that OCR boxes make look like column gutters.
//!
//! A recognized word box can stop short of its last glyph, so the space after it measures wider
//! than the cell-merge gap and the two words of a label land in two columns.

use crate::table_core::{CELL_MERGE_GAP_HEIGHT_RATIO, HocrWord, is_cell_value_text, median_word_height};

/// Widest gap, in median word heights, a lowercase continuation is joined across.
const MAX_PHRASE_GAP_HEIGHT_RATIO: f64 = 1.05;

/// `words` with each box widened to reach the word that continues its phrase on the same line: one
/// starting with a lowercase letter, after one ending with a lowercase letter. Only the boxes
/// change, so the table reconstruction still keeps apart words that repeat a column edge.
pub(super) fn close_phrase_gaps(words: &[HocrWord]) -> Vec<HocrWord> {
    let height = median_word_height(words);
    let merge_gap = f64::from(height) * CELL_MERGE_GAP_HEIGHT_RATIO;
    let widest = f64::from(height) * MAX_PHRASE_GAP_HEIGHT_RATIO;
    let center = |word: &HocrWord| word.top.saturating_add(word.height / 2);
    let mut order: Vec<usize> = (0..words.len()).collect();
    order.sort_by_key(|&index| (center(&words[index]), words[index].left));
    let mut widened = words.to_vec();
    let mut start = 0;
    while start < order.len() {
        let line = center(&words[order[start]]);
        let length = order[start..].partition_point(|&index| center(&words[index]) - line <= height / 2);
        let row = &mut order[start..start + length];
        row.sort_by_key(|&index| words[index].left);
        for pair in row.windows(2) {
            let (previous, next) = (&words[pair[0]], &words[pair[1]]);
            let gap = f64::from(next.left) - f64::from(previous.left.saturating_add(previous.width));
            if gap > merge_gap
                && gap <= widest
                && previous.text.ends_with(char::is_lowercase)
                && next.text.starts_with(char::is_lowercase)
            {
                widened[pair[0]].width = next.left - previous.left;
            }
        }
        start += length;
    }
    widened
}

/// Whether every column after the first holds values below the first row, at least two in each:
/// the first column then labels the rows of a table. Running text does not form such a grid.
pub(super) fn labels_value_columns(grid: &[Vec<String>]) -> bool {
    let width = grid.first().map_or(0, Vec::len);
    width >= 2
        && (1..width).all(|column| {
            let mut values = 0;
            grid.iter()
                .skip(1)
                .filter_map(|row| row.get(column))
                .filter(|cell| !cell.trim().is_empty())
                .all(|cell| {
                    values += 1;
                    is_cell_value_text(cell)
                })
                && values >= 2
        })
}

#[cfg(test)]
mod tests {
    use super::super::reconstruct_cleaned_table;
    use super::*;
    use crate::ocr::types::TesseractConfig;
    use xberg_tesseract::TessPageSegMode;

    fn word(text: &str, left: u32, top: u32, width: u32, height: u32) -> HocrWord {
        HocrWord {
            text: text.to_string(),
            left,
            top,
            width,
            height,
            confidence: 90.0,
        }
    }

    /// The boxes Tesseract returns for `tests/fixtures/pdf_outlined_table_2973/short-heading.pdf` at
    /// 300 dpi. `Water` stops 21px short of its last glyph.
    #[test]
    fn labels_split_by_short_word_boxes_stay_in_one_column() {
        let mut words = vec![
            word("Revenues", 304, 561, 199, 31),
            word("Water", 301, 653, 105, 31),
            word("sales", 437, 652, 106, 32),
            word("Connection", 302, 739, 225, 49),
            word("fees", 550, 743, 85, 33),
            word("Total", 300, 835, 100, 32),
            word("revenues", 421, 843, 188, 24),
            word("Personnel", 304, 927, 197, 32),
            word("Supplies", 303, 1018, 171, 41),
            word("Total", 300, 1110, 100, 32),
            word("expenditures", 432, 1106, 258, 48),
        ];
        let values = [
            ["2025", "2026", "2027"],
            ["296,345", "200,000", "245,000"],
            ["34,051", "20,000", "20,000"],
            ["330,396", "220,000", "265,000"],
            ["97,311", "102,515", "109,251"],
            ["28,659", "35,000", "31,000"],
            ["168,030", "237,623", "264,485"],
        ];
        for (row, top) in values.iter().zip([561, 652, 744, 836, 927, 1019, 1111]) {
            for (text, left) in row.iter().zip([1095, 1428, 1761]) {
                words.push(word(text, left, top, 150, 32));
            }
        }

        let (table, _) = reconstruct_cleaned_table(&words, &TesseractConfig::default());

        let labels = [
            "Revenues",
            "Water sales",
            "Connection fees",
            "Total revenues",
            "Personnel",
            "Supplies",
            "Total expenditures",
        ];
        let expected: Vec<Vec<String>> = labels
            .iter()
            .zip(values)
            .map(|(label, row)| std::iter::once(*label).chain(row).map(str::to_string).collect())
            .collect();
        assert_eq!(table, expected);
    }

    #[test]
    fn a_sparse_text_or_single_block_read_keeps_the_grid_of_the_boxes_as_read() {
        let words: Vec<HocrWord> = [100, 200, 300]
            .into_iter()
            .flat_map(|top| {
                [
                    word("Water", 300, top, 100, 32),
                    word("sales", 431, top, 100, 32),
                    word("200", 1095, top, 100, 32),
                ]
            })
            .collect();
        let grid = |psm| {
            let config = TesseractConfig {
                psm,
                ..Default::default()
            };
            reconstruct_cleaned_table(&words, &config).0
        };

        assert_eq!(grid(TessPageSegMode::PSM_AUTO as u8), vec![["Water sales", "200"]; 3]);
        for psm in [TessPageSegMode::PSM_SPARSE_TEXT, TessPageSegMode::PSM_SINGLE_BLOCK] {
            assert_eq!(grid(psm as u8), vec![["Water", "sales", "200"]; 3]);
        }
    }

    /// One line per row, each word 100px wide at its own left edge.
    #[cfg(feature = "pdf")]
    fn lines<const N: usize>(lefts: [u32; N], rows: &[[&str; N]]) -> Vec<HocrWord> {
        rows.iter()
            .zip((100..).step_by(100))
            .flat_map(|(row, top)| {
                row.iter()
                    .zip(lefts)
                    .map(move |(text, left)| word(text, left, top, 100, 32))
            })
            .collect()
    }

    /// The boxes as read do not prove a table, and the widened boxes alone would.
    #[cfg(feature = "pdf")]
    fn assert_prose_keeps_the_boxes_as_read<const N: usize>(lefts: [u32; N], rows: &[[&str; N]]) {
        use crate::ocr::table::{post_process_table, reconstruct_table_with_columns};

        let words = lines(lefts, rows);
        let config = TesseractConfig::default();
        let (widened, _) = reconstruct_table_with_columns(
            &close_phrase_gaps(&words),
            config.table_column_threshold,
            config.table_row_threshold_ratio,
        );
        assert!(post_process_table(widened, false, false).is_some());

        let (table, _) = reconstruct_cleaned_table(&words, &config);

        assert_eq!(table, rows);
        assert_eq!(post_process_table(table, false, false), None);
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn two_columns_of_prose_give_no_table() {
        assert_prose_keeps_the_boxes_as_read(
            [300, 431, 1095, 1500],
            &[
                ["Sensor", "data", "Detect", "Radar."],
                ["Testing", "data", "Convert", "Images."],
                ["Other", "sensors", "Remove", "Noise."],
                ["Better", "results", "Restore", "Signals."],
            ],
        );
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn one_column_of_prose_gives_no_table() {
        assert_prose_keeps_the_boxes_as_read(
            [300, 431, 562, 702],
            &[
                ["The", "wheel", "Evidently", "rests."],
                ["The", "speed", "Obviously", "drops."],
                ["This", "motion", "Certainly", "ends."],
                ["That", "moment", "Probably", "returns."],
            ],
        );
    }

    #[test]
    fn a_gutter_a_capital_or_a_value_keeps_words_apart() {
        for (left, right, gap) in [
            ("Water", "sales", 40),
            ("Water", "Sales", 31),
            ("2025", "sales", 31),
            ("Water", "200", 31),
        ] {
            let words = [word(left, 300, 100, 100, 32), word(right, 400 + gap, 100, 100, 32)];

            let widths: Vec<u32> = close_phrase_gaps(&words).iter().map(|word| word.width).collect();

            assert_eq!(widths, [100, 100], "{left} {right} {gap}");
        }
    }

    #[test]
    fn a_continuation_widens_the_box_before_it_on_its_own_line_only() {
        let words = [
            word("Water", 300, 100, 100, 32),
            word("sales", 431, 101, 100, 32),
            word("fees", 431, 200, 100, 32),
        ];

        let widths: Vec<u32> = close_phrase_gaps(&words).iter().map(|word| word.width).collect();

        assert_eq!(widths, [131, 100, 100]);
    }
}
