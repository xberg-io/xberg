//! The vertically separated groups of table words that each become one table.

use crate::ocr::table::{TableWords, shading_mark_keep_mask};
use crate::table_core::{HocrWord, cluster_word_indices_into_table_regions, median_word_height};
use crate::types::OcrTableBoundingBox;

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

impl TableRegion {
    pub(super) fn push(&mut self, word: HocrWord) {
        self.read_boxes.push(word.clone());
        self.words.push(word);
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
        OcrTableBoundingBox {
            left: self.read_boxes.iter().map(|w| w.left).min().unwrap_or(0),
            top: self.read_boxes.iter().map(|w| w.top).min().unwrap_or(0),
            right: self.read_boxes.iter().map(|w| w.right()).max().unwrap_or(0),
            bottom: self.read_boxes.iter().map(|w| w.bottom()).max().unwrap_or(0),
        }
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
