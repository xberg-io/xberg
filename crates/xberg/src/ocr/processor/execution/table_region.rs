//! The vertically separated groups of table words that each become one table.

use crate::ocr::table::{TableWords, shading_mark_keep_mask, word_region_bounds};
use crate::table_core::{
    HocrWord, cluster_word_indices_into_table_regions, detect_rows, find_row_index, median_word_height,
};
use crate::types::OcrTableBoundingBox;

#[cfg(feature = "pdf")]
mod leading_prose;

/// The words of one table region, each with the box Tesseract read for it at the same index.
pub(super) struct TableRegion {
    pub(super) words: Vec<HocrWord>,
    pub(super) read_boxes: Vec<HocrWord>,
}

/// A table needs at least two words with a letter or number. This rejects punctuation-only scan
/// fragments while retaining their words in the surrounding OCR text. ~keep
pub(super) fn has_semantic_ocr_table_content(words: &[HocrWord]) -> bool {
    words
        .iter()
        .filter(|word| word.text.chars().any(char::is_alphanumeric))
        .take(2)
        .count()
        == 2
}

/// A four-word grid can be a small table even though it falls below the usual
/// candidate minimum. Require two independently aligned columns and a numeric
/// value in the second row to distinguish it from adjacent short prose lines.
pub(super) fn is_small_aligned_value_grid(words: &[HocrWord], row_threshold_ratio: f64) -> bool {
    if words.len() != 4 {
        return false;
    }
    let rows = detect_rows(words, row_threshold_ratio);
    if rows.len() != 2 {
        return false;
    }
    let mut bands = [Vec::new(), Vec::new()];
    for word in words {
        let Some(row) = find_row_index(&rows, word) else {
            return false;
        };
        bands[row].push(word);
    }
    if bands.iter().any(|row| row.len() != 2) {
        return false;
    }
    for row in &mut bands {
        row.sort_by_key(|word| word.left);
    }
    let height = median_word_height(words).max(1);
    let aligned = (0..2).all(|column| {
        let (top, bottom) = (bands[0][column], bands[1][column]);
        top.left.abs_diff(bottom.left) <= height / 2 || top.right().abs_diff(bottom.right()) <= height / 2
    });
    let separated = bands
        .iter()
        .all(|row| row[1].left.saturating_sub(row[0].right()) >= height);
    let labels = bands[0].iter().all(|word| word.text.chars().any(char::is_alphabetic));
    let values = bands[1].iter().all(|word| word.text.chars().any(char::is_alphanumeric))
        && bands[1].iter().any(|word| crate::table_core::text_is_value(&word.text));
    aligned && separated && labels && values
}

impl TableRegion {
    pub(super) fn push(&mut self, word: HocrWord) {
        self.read_boxes.push(word.clone());
        self.words.push(word);
    }

    /// Exclude independently positioned prose above a proven numeric grid from its ownership box.
    #[cfg(feature = "pdf")]
    pub(super) fn detach_leading_prose(&mut self, row_threshold_ratio: f64) {
        let count = leading_prose::leading_rows(&self.read_boxes, row_threshold_ratio);
        if count == 0 {
            return;
        }
        let rows = detect_rows(&self.read_boxes, row_threshold_ratio);
        let keep: Vec<bool> = self
            .read_boxes
            .iter()
            .map(|word| find_row_index(&rows, word).is_none_or(|row| row >= count))
            .collect();
        self.words = std::mem::take(&mut self.words)
            .into_iter()
            .zip(&keep)
            .filter(|(_, keep)| **keep)
            .map(|(word, _)| word)
            .collect();
        self.read_boxes = std::mem::take(&mut self.read_boxes)
            .into_iter()
            .zip(&keep)
            .filter(|(_, keep)| **keep)
            .map(|(word, _)| word)
            .collect();
    }

    /// Recognize prose above a two-track header whose body has no second-column words.
    /// Without a complete body row, the region cannot establish ownership of that prose.
    #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
    pub(super) fn incomplete_grid_below_prose(
        &self,
        row_threshold_ratio: f64,
    ) -> Option<([&HocrWord; 2], Vec<&HocrWord>)> {
        if self.read_boxes.len() > 512 {
            return None;
        }
        let positions = detect_rows(&self.read_boxes, row_threshold_ratio);
        let mut rows = vec![Vec::new(); positions.len()];
        for word in &self.read_boxes {
            let row = find_row_index(&positions, word)?;
            rows[row].push(word);
        }
        let labels = rows
            .iter()
            .rev()
            .take_while(|row| matches!(row.as_slice(), [word] if word.text.chars().all(char::is_alphabetic)))
            .count();
        if labels < 3 || rows.len() < labels + 3 {
            return None;
        }

        for row in &mut rows {
            row.sort_unstable_by_key(|word| word.left);
        }
        let header_index = rows.len() - labels - 1;
        let [first, second] = rows[header_index].as_slice() else {
            return None;
        };
        let height = median_word_height(&self.read_boxes).max(1);
        let separated_header = second.left.saturating_sub(first.right()) >= height
            && [first, second]
                .iter()
                .all(|word| word.text.chars().all(char::is_alphabetic));
        let aligned_labels = rows[header_index + 1..]
            .iter()
            .all(|row| row[0].left.abs_diff(first.left) <= height / 2);
        let leading_prose = rows[..header_index].iter().any(|row| {
            row.iter()
                .filter(|word| word.text.chars().any(char::is_alphabetic))
                .take(5)
                .count()
                == 5
                && row[0].left.saturating_add(height / 2) <= first.left
                && row
                    .last()
                    .is_some_and(|word| word.right() > second.right().saturating_add(height))
                && row
                    .windows(2)
                    .all(|pair| pair[1].left.saturating_sub(pair[0].right()) < height)
        });
        (separated_header && aligned_labels && leading_prose).then(|| {
            (
                [*first, *second],
                rows[header_index + 1..].iter().map(|row| row[0]).collect(),
            )
        })
    }

    /// Drop the top row of words after its caption cells left the grid, so the table's box no
    /// longer covers the caption line above it. ~keep
    pub(super) fn drop_leading_row(&mut self, row_threshold_ratio: f64) {
        let rows = detect_rows(&self.words, row_threshold_ratio);
        let keep: Vec<bool> = self
            .words
            .iter()
            .map(|word| find_row_index(&rows, word) != Some(0))
            .collect();
        if keep.iter().all(|keep| *keep) {
            return;
        }
        self.words = std::mem::take(&mut self.words)
            .into_iter()
            .zip(&keep)
            .filter(|(_, keep)| **keep)
            .map(|(word, _)| word)
            .collect();
        self.read_boxes = std::mem::take(&mut self.read_boxes)
            .into_iter()
            .zip(&keep)
            .filter(|(_, keep)| **keep)
            .map(|(word, _)| word)
            .collect();
    }

    /// Drop the shading marks Tesseract read as words, from `words` and `read_boxes` together,
    /// and return the dropped read boxes: the page text still prints those words, so the step that
    /// drops the text a table holds must pass over them.
    ///
    /// The decision reads `read_boxes`, not `words`: `words` may already have been moved onto its
    /// row's line band, which pulls a mark's height towards the row median and hides it from the
    /// filter. Filtering both vectors with one mask keeps the same-index invariant `bounding_box`
    /// relies on. ~keep
    pub(super) fn drop_shading_marks(&mut self, row_threshold_ratio: f64) -> Vec<HocrWord> {
        let keep = shading_mark_keep_mask(&self.read_boxes, row_threshold_ratio);
        let removed = self
            .read_boxes
            .iter()
            .zip(&keep)
            .filter(|(_, keep)| !**keep)
            .map(|(word, _)| word.clone())
            .collect();
        debug_assert_eq!(
            self.words.len(),
            self.read_boxes.len(),
            "TableRegion vectors must stay parallel"
        );
        self.words = std::mem::take(&mut self.words)
            .into_iter()
            .zip(&keep)
            .filter(|(_, keep)| **keep)
            .map(|(word, _)| word)
            .collect();
        self.read_boxes = std::mem::take(&mut self.read_boxes)
            .into_iter()
            .zip(&keep)
            .filter(|(_, keep)| **keep)
            .map(|(word, _)| word)
            .collect();
        removed
    }

    /// Remove the frame strokes produced by normalized shaded bands when Tesseract reads them as
    /// leading `[` glyphs or outer-edge `|` words. Requiring repeated bracket-prefixed alphabetic
    /// words at the same left edge distinguishes this raster artifact from real bracketed content;
    /// the caller additionally gates it on shaded-row normalization. ~keep
    pub(super) fn drop_normalized_band_edge_glyphs(&mut self) {
        if self.read_boxes.len() < 2 {
            return;
        }
        let left = self.read_boxes.iter().map(|word| word.left).min().unwrap_or(0);
        let right = self
            .read_boxes
            .iter()
            .map(|word| word.left.saturating_add(word.width))
            .max()
            .unwrap_or(0);
        let edge_tolerance = median_word_height(&self.read_boxes).max(1);
        let is_bracket_prefix = |word: &HocrWord| {
            word.left <= left.saturating_add(edge_tolerance)
                && word
                    .text
                    .strip_prefix('[')
                    .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|character| character.is_alphabetic()))
        };
        if self.read_boxes.iter().filter(|word| is_bracket_prefix(word)).count() < 2 {
            return;
        }

        let keep: Vec<bool> = self
            .read_boxes
            .iter()
            .map(|word| {
                let word_right = word.left.saturating_add(word.width);
                word.text != "|"
                    || !(word.left <= left.saturating_add(edge_tolerance)
                        || word_right.saturating_add(edge_tolerance) >= right)
            })
            .collect();
        for (word, read_box) in self.words.iter_mut().zip(&mut self.read_boxes) {
            if is_bracket_prefix(read_box) {
                word.text.remove(0);
                read_box.text.remove(0);
            }
        }
        self.words = std::mem::take(&mut self.words)
            .into_iter()
            .zip(&keep)
            .filter(|(_, keep)| **keep)
            .map(|(word, _)| word)
            .collect();
        self.read_boxes = std::mem::take(&mut self.read_boxes)
            .into_iter()
            .zip(&keep)
            .filter(|(_, keep)| **keep)
            .map(|(word, _)| word)
            .collect();
    }

    /// The box around the words as Tesseract read them, underscore marks included. The text
    /// outside the table is picked by the centres of the same boxes, so every word of the table
    /// falls inside it. ~keep
    pub(super) fn bounding_box(&self) -> OcrTableBoundingBox {
        word_region_bounds(&self.read_boxes)
    }
}

/// Split the table words into vertically separated regions, one table each.
pub(super) fn table_regions(table_words: &TableWords) -> Vec<TableRegion> {
    cluster_word_indices_into_table_regions(&table_words.words)
        .into_iter()
        .map(|indices| TableRegion {
            words: indices.iter().map(|&i| table_words.words[i].clone()).collect(),
            read_boxes: indices.iter().map(|&i| table_words.read_boxes[i].clone()).collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, left: u32, top: u32, width: u32, height: u32) -> HocrWord {
        HocrWord {
            text: text.to_string(),
            left,
            top,
            width,
            height,
            confidence: 95.0,
        }
    }

    #[test]
    fn should_drop_the_leading_caption_row_from_the_cells_and_its_words_from_the_region() {
        let mut words = Vec::new();
        for text in ["Family", "time"] {
            words.push(word(text, 100, 100, 45, 10));
        }
        for text in ["Family", "Start", "Room"] {
            let left = 100
                + 100
                    * ["Family", "Start", "Room"]
                        .iter()
                        .position(|name| *name == text)
                        .unwrap() as u32;
            words.push(word(text, left, 130, 45, 10));
        }
        for text in ["Smith", "09:00", "12"] {
            let left = 100 + 100 * ["Smith", "09:00", "12"].iter().position(|name| *name == text).unwrap() as u32;
            words.push(word(text, left, 160, 45, 10));
        }
        let config = crate::ocr::types::TesseractConfig::default();
        let (table, _, caption_dropped) = super::super::reconstruct_cleaned_table_with_caption(&words, &config);
        assert!(caption_dropped);
        assert_eq!(table.len(), 2, "header and data row stay: {table:?}");
        assert_eq!(table[0][0], "Family");

        let mut region = TableRegion {
            words: words.clone(),
            read_boxes: words,
        };
        region.drop_leading_row(config.table_row_threshold_ratio);
        assert!(region.words.iter().all(|word| word.top >= 130));
        assert_eq!(region.bounding_box().top, 130);
    }

    #[test]
    fn should_drop_the_leading_row_from_the_box_and_read_boxes() {
        let mut region = TableRegion {
            words: Vec::new(),
            read_boxes: Vec::new(),
        };
        for text in ["Family", "time"] {
            region.push(word(text, 100, 100, 45, 10));
        }
        for text in ["Family", "name", "Start", "time", "Room"] {
            region.push(word(text, 100, 130, 45, 10));
        }
        for word in region.words.clone() {
            region.read_boxes.push(word);
        }

        region.drop_leading_row(0.5);

        assert_eq!(region.words.len(), 5);
        assert_eq!(region.read_boxes.len(), 5);
        assert!(region.words.iter().all(|word| word.top == 130));
        assert_eq!(region.bounding_box().top, 130);
    }
}
