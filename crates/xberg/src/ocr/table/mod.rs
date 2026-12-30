/// TSV (tab-separated value) output parser for Tesseract word-level bounding boxes.
pub mod tsv_parser;

mod coverage;
mod grid_shape;
mod shading_marks;

#[cfg(paddle_ocr)]
pub(crate) use crate::table_core::HocrWord;
pub(crate) use crate::table_core::{orient_table_for_reading_order, reconstruct_table_with_columns, table_to_markdown};

#[cfg(feature = "pdf")]
pub(crate) use crate::pdf::table_reconstruct::post_process_table;

pub(crate) use coverage::{
    ExactTableRows, drop_document_elements_claimed_by_tables, drop_document_elements_matching_table_rows,
    element_center_within_table, should_adopt_table_rebuild, table_retains_region_words,
};
pub(crate) use grid_shape::has_table_grid;
pub(crate) use shading_marks::shading_mark_keep_mask;
pub(crate) use tsv_parser::{TableWords, extract_table_words_from_tsv, extract_words_from_tsv};

/// Tight pixel bounds of the words selected by the backend for one table region.
pub(crate) fn word_region_bounds(words: &[crate::table_core::HocrWord]) -> crate::types::OcrTableBoundingBox {
    let [first, remaining @ ..] = words else {
        return crate::types::OcrTableBoundingBox {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
    };
    let mut bounds = crate::types::OcrTableBoundingBox {
        left: first.left,
        top: first.top,
        right: first.right(),
        bottom: first.bottom(),
    };
    for word in remaining {
        bounds.left = bounds.left.min(word.left);
        bounds.top = bounds.top.min(word.top);
        bounds.right = bounds.right.max(word.right());
        bounds.bottom = bounds.bottom.max(word.bottom());
    }
    bounds
}

/// Convert OCR pixels without changing their origin or scale.
pub(crate) fn pixel_table_bbox(bounds: crate::types::OcrTableBoundingBox) -> crate::types::BoundingBox {
    crate::types::BoundingBox {
        x0: f64::from(bounds.left),
        y0: f64::from(bounds.top),
        x1: f64::from(bounds.right),
        y1: f64::from(bounds.bottom),
    }
}

/// What the acceptance rules decided about one word region's reconstructed cells.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RegionCells {
    /// The cells form a table.
    Table(Vec<Vec<String>>),
    /// The words were reconstructed into no cell at all.
    Empty,
    /// The backend's proof refused the cells.
    Unproven,
    /// No row or column of the proven cells relates two of them.
    NoGrid,
}

/// The acceptance chain from a word region's reconstructed cells to a table, shared by every OCR
/// backend that builds tables from words. `prove` is the backend's own filter over the cells.
pub(crate) fn accept_region_cells(
    cells: Vec<Vec<String>>,
    prove: impl FnOnce(Vec<Vec<String>>) -> Option<Vec<Vec<String>>>,
) -> RegionCells {
    if cells.first().is_none_or(Vec::is_empty) {
        return RegionCells::Empty;
    }
    match prove(cells) {
        None => RegionCells::Unproven,
        Some(cells) if has_table_grid(&cells) => RegionCells::Table(cells),
        Some(_) => RegionCells::NoGrid,
    }
}

/// Whether a Tesseract model list lays its text out in vertical columns.
///
/// Table reconstruction groups words by pixel column and row, which only describes a horizontal
/// layout. In a `*_vert` read every text column sits at one x, so reconstruction turns the page's
/// columns into grid columns and the page reads as a table (GH#3607). ~keep
#[cfg(feature = "ocr")]
pub(crate) fn reads_vertical_script(language: &str) -> bool {
    language
        .split('+')
        .any(|code| code.trim().to_ascii_lowercase().ends_with("_vert"))
}

#[cfg(all(test, feature = "ocr"))]
mod tests {
    use super::{RegionCells, accept_region_cells, pixel_table_bbox, reads_vertical_script, word_region_bounds};
    use crate::table_core::HocrWord;

    fn cells(rows: &[&[&str]]) -> Vec<Vec<String>> {
        rows.iter()
            .map(|row| row.iter().map(|cell| (*cell).to_string()).collect())
            .collect()
    }

    #[test]
    fn a_region_becomes_a_table_only_when_its_proven_cells_form_a_grid() {
        let grid = cells(&[&["Item", "Qty"], &["Bolt", "4"], &["Nut", "7"]]);
        let column = cells(&[&["Item"], &["Bolt"]]);

        assert_eq!(
            accept_region_cells(grid.clone(), Some),
            RegionCells::Table(grid.clone())
        );
        assert_eq!(accept_region_cells(grid, |_| None), RegionCells::Unproven);
        assert_eq!(accept_region_cells(column, Some), RegionCells::NoGrid);
        for empty in [cells(&[]), cells(&[&[]])] {
            assert_eq!(accept_region_cells(empty, Some), RegionCells::Empty);
        }
    }

    #[test]
    fn word_region_bounds_preserve_pixel_edges_and_saturate_overflow() {
        let first = HocrWord {
            text: "right".into(),
            left: u32::MAX - 2,
            top: 10,
            width: 5,
            height: 7,
            confidence: 41.0,
        };
        let second = HocrWord {
            text: "left".into(),
            left: 3,
            top: 14,
            width: 7,
            height: 12,
            confidence: 98.0,
        };
        let bounds = pixel_table_bbox(word_region_bounds(&[first, second]));
        assert_eq!(
            (bounds.x0, bounds.y0, bounds.x1, bounds.y1),
            (3.0, 10.0, f64::from(u32::MAX), 26.0)
        );

        let empty = pixel_table_bbox(word_region_bounds(&[]));
        assert_eq!((empty.x0, empty.y0, empty.x1, empty.y1), (0.0, 0.0, 0.0, 0.0));
    }

    #[test]
    fn vertical_models_are_recognized_in_a_joined_list() {
        for language in ["jpn_vert", "chi_sim_vert", "chi_tra_vert", "kor_vert", "eng+jpn_vert"] {
            assert!(reads_vertical_script(language), "{language}");
        }
    }

    #[test]
    fn horizontal_models_keep_their_tables() {
        for language in ["eng", "jpn", "chi_sim", "chi_tra", "kor", "eng+jpn", "deu"] {
            assert!(!reads_vertical_script(language), "{language}");
        }
    }
}
