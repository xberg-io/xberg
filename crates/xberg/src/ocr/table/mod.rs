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
    use super::reads_vertical_script;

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
