//! Canonical names of the OCR metadata keys written into `Metadata::additional`.
//!
//! These strings are part of the public extraction output — consumers read them
//! off `Metadata::additional` — so a rename is a silent breaking change. They
//! live in an ungated crate-root module on purpose: producers and consumers sit
//! in different feature domains (native OCR under `ocr`/`ocr-wasm`, the portable
//! pipeline under `ocr-pipeline`, VLM OCR under liter-llm, the `candle-*`
//! backends, Sceptre, Paddle, and PDF layout under `layout-detection`, which
//! needs no OCR backend at all) and no single feature is implied by all of them.
//! Gating this module on any of them would force back the per-module copies of
//! the same literals that it exists to remove. ~keep

// No feature combination reads every key (builds without orientation correction
// never touch the rotation keys, for instance), so an unreferenced constant here
// is expected rather than dead. ~keep
#![allow(dead_code)]

/// Pixel width of the current OCR geometry frame, initially the backend's processed image.
pub(crate) const OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY: &str = "ocr_processed_image_width";
/// Pixel height of the current OCR geometry frame, initially the backend's processed image.
pub(crate) const OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY: &str = "ocr_processed_image_height";
/// Clockwise rotation, in degrees, that orientation detection reported for the page.
pub(crate) const OCR_ORIENTATION_DEGREES_METADATA_KEY: &str = "orientation_degrees";
/// Confidence of the orientation detection that produced the degrees value.
pub(crate) const OCR_ORIENTATION_CONFIDENCE_METADATA_KEY: &str = "orientation_confidence";
/// Set when the pipeline actually rotated the image before running OCR.
pub(crate) const OCR_AUTO_ROTATED_METADATA_KEY: &str = "auto_rotated";
/// Set when `auto_rotate` was requested but orientation detection did not run to an answer.
pub(crate) const OCR_ORIENTATION_FAILED_METADATA_KEY: &str = "auto_rotate_failed";
/// The warning of a read that [`OCR_ORIENTATION_FAILED_METADATA_KEY`] marks.
pub(crate) const OCR_ORIENTATION_FAILED_WARNING: &str = "auto_rotate was requested, but the page-orientation model \
     PP-LCNet_x1_0_doc_ori was not available or failed, so the image was OCR'd without rotation";
/// Orientation detection or rotation was skipped because its live buffers would exceed the memory limit.
pub(crate) const OCR_ROTATION_BUDGET_WARNING: &str = "auto_rotate was requested, but the orientation check or correction would exceed the image memory limit, so the image was OCR'd without rotation";
/// A shared raster was reduced while correcting its orientation to stay within the memory limit.
pub(crate) const OCR_ROTATION_DOWNSAMPLED_WARNING: &str =
    "PaddleOCR reduced the rotated image to fit the image memory limit";
/// Orientation scratch was admitted by the request limits but could not be allocated.
pub(crate) const OCR_ROTATION_ALLOCATION_WARNING: &str =
    "PaddleOCR could not allocate orientation scratch space, so the image was OCR'd without rotation";
/// Deskew was skipped because its live buffers would exceed the request memory limit.
pub(crate) const OCR_DESKEW_BUDGET_WARNING: &str =
    "PaddleOCR deskew would exceed the image memory limit, so the image was OCR'd without deskew";
/// Deskew scratch was admitted by the request limits but could not be allocated.
pub(crate) const OCR_DESKEW_ALLOCATION_WARNING: &str =
    "PaddleOCR could not allocate deskew scratch space, so the image was OCR'd without deskew";
/// Whether the gates that only take a clean read may take this one. The OCR still ran on usable
/// pixels when orientation correction or deskew was skipped. ~keep
pub(crate) fn is_clean_read(warnings: &[crate::types::ProcessingWarning]) -> bool {
    warnings.iter().all(|warning| {
        matches!(
            warning.message.as_ref(),
            OCR_ORIENTATION_FAILED_WARNING
                | OCR_ROTATION_BUDGET_WARNING
                | OCR_ROTATION_DOWNSAMPLED_WARNING
                | OCR_ROTATION_ALLOCATION_WARNING
                | OCR_DESKEW_BUDGET_WARNING
                | OCR_DESKEW_ALLOCATION_WARNING
        )
    })
}
/// Backend rotation has already been inverted on all returned geometry; orientation metadata retains its provenance.
pub(crate) const OCR_BACKEND_ROTATION_UNDONE_METADATA_KEY: &str = "ocr_backend_rotation_undone";
/// Degrees by which the page route turned the raster (a PDF `/Rotate`) before the backend read it, also
/// inverted on all returned geometry. Absent when it did not turn the raster.
pub(crate) const OCR_PAGE_CORRECTION_METADATA_KEY: &str = "ocr_page_correction_degrees";
/// Fraction of a page's dictionary-checkable words that Tesseract's own DAWG dictionary
/// (`TesseractAPI::is_valid_word`) rejects as not-a-word. Tesseract-only: other backends
/// never write this key, so consumers must treat its absence as "no evidence" rather than
/// as `0.0` ("every word is valid"). See `dictionary_invalid_word_ratio` in
/// `ocr::processor::execution` and `is_dictionary_invalid_noise` in `extractors::pdf::ocr`.
pub(crate) const OCR_TESSERACT_DICT_INVALID_WORD_RATIO_METADATA_KEY: &str = "tesseract_dict_invalid_word_ratio";
pub(crate) const OCR_IMAGE_PREPROCESSING_METADATA_KEY: &str = "image_preprocessing";
/// One JSON object per OCR page with public elements, each carrying `page_number`,
/// processed-raster `width`/`height`, `unit`, and `origin` (GH#1645). The document-wide
/// `OCR_PROCESSED_IMAGE_WIDTH/HEIGHT_METADATA_KEY` pair above cannot describe differently
/// sized, preprocessed, or rotated pages in a multi-page document; a consumer joins this
/// array to an `OcrElement` through the element's own `page_number` instead.
pub(crate) const OCR_PAGE_COORDINATE_FRAMES_METADATA_KEY: &str = "ocr_page_coordinate_frames";
pub(crate) const OCR_PAGE_SEGMENTATION_MODES_METADATA_KEY: &str = "ocr_page_segmentation_modes";

/// Set by recognition-orientation OCR when every text block reports the page rotated 180 degrees.
pub(crate) const OCR_RECOGNITION_PAGE_DOWN_METADATA_KEY: &str = "ocr_recognition_page_down";

/// Set by recognition-orientation OCR when every text block reports the page turned the same way,
/// by 90, 180 or 270 degrees.
pub(crate) const OCR_RECOGNITION_PAGE_TURNED_METADATA_KEY: &str = "ocr_recognition_page_turned";

/// Page number whose OCR table detection stopped at the extraction time limit before it could
/// finish, leaving its remaining tables omitted. Read by `TesseractBackend` into a time-limit
/// warning and stripped from public metadata.
pub(crate) const OCR_TABLE_DETECTION_STOPPED_METADATA_KEY: &str = "ocr_table_detection_stopped_page";

/// Set when a cell of an OCR table of the read can hold a text that is not a word of its region in
/// that read: a quantity from a second read of a crop, a grid built again from the whole scan, a
/// table of a turned read, or a table whose cells do not print exactly the words of its region,
/// because a cleaning step changed a text or dropped a word. The tables of such a read record no
/// words, because the place of a word of the read could stand for a cell that does not print that
/// word. Read by `TesseractBackend` when it makes the table records and stripped from public
/// metadata.
pub(crate) const OCR_TABLE_TEXT_NOT_OF_REGION_METADATA_KEY: &str = "ocr_table_text_not_of_region";

/// Historical raster dimensions before source-strip recovery, in document page order.
pub(crate) const OCR_SOURCE_STRIP_ORIGINAL_FRAMES_METADATA_KEY: &str = "ocr_source_strip_original_frames";
/// Compatibility object for the first entry of `ocr_source_strip_original_frames`.
pub(crate) const OCR_SOURCE_STRIP_ORIGINAL_FRAME_METADATA_KEY: &str = "ocr_source_strip_original_frame";

/// Public table metadata for the retained tables of a read. Word-based backends report
/// the first retained grid; other backends can publish the count alone.
pub(crate) fn table_grid_metadata(table_count: u32, first_cells: Option<&[Vec<String>]>) -> crate::types::OcrMetadata {
    crate::types::OcrMetadata {
        table_count,
        table_rows: first_cells.map(|rows| rows.len() as u32),
        table_cols: first_cells.and_then(|rows| rows.first()).map(|row| row.len() as u32),
        ..Default::default()
    }
}

#[cfg(test)]
#[test]
fn table_grid_metadata_reports_the_first_grid_or_the_count_alone() {
    let first_cells = vec![
        vec!["Item".into(), "Qty".into()],
        vec!["Bolt".into(), "4".into(), "extra".into()],
    ];
    let word_based = table_grid_metadata(3, Some(&first_cells));
    assert_eq!(
        (word_based.table_count, word_based.table_rows, word_based.table_cols),
        (3, Some(2), Some(2))
    );

    let count_only = table_grid_metadata(3, None);
    let public = serde_json::to_value(count_only).expect("serialize OCR metadata");
    assert_eq!(public["table_count"], 3);
    assert!(public.get("table_rows").is_none());
    assert!(public.get("table_cols").is_none());

    let empty = table_grid_metadata(0, None);
    assert_eq!((empty.table_count, empty.table_rows, empty.table_cols), (0, None, None));
}

/// The metadata of one OCR page read by a backend that takes encoded image bytes: the table count,
/// `ocr_used` and the image dimensions. Dimensions that cannot be read from the header are left out.
#[cfg(any(
    all(feature = "liter-llm", not(target_arch = "wasm32")),
    feature = "candle-trocr",
    feature = "candle-paddleocr-vl",
    all(
        not(target_arch = "wasm32"),
        any(feature = "candle-glm-ocr", feature = "candle-deepseek-ocr")
    )
))]
pub(crate) fn ocr_page_metadata(image_bytes: &[u8], table_count: u32) -> crate::types::Metadata {
    let mut metadata = crate::types::Metadata {
        format: Some(crate::types::FormatMetadata::Ocr(table_grid_metadata(
            table_count,
            None,
        ))),
        ocr_used: true,
        ..Default::default()
    };

    if let Ok((width, height, _)) =
        crate::extraction::image_decode::probe_standard_image_with_default_security_limits(image_bytes)
    {
        crate::ocr_receipt::set_processed_size(&mut metadata.additional, width, height);
    }

    metadata
}

#[cfg(all(
    test,
    any(
        all(feature = "liter-llm", not(target_arch = "wasm32")),
        feature = "candle-trocr",
        feature = "candle-paddleocr-vl",
        all(
            not(target_arch = "wasm32"),
            any(feature = "candle-glm-ocr", feature = "candle-deepseek-ocr")
        )
    )
))]
mod tests {
    use super::*;

    #[test]
    fn page_metadata_reports_the_image_dimensions_of_an_ocr_read() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(3, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("encode a 3x2 PNG");

        let metadata = ocr_page_metadata(png.get_ref(), 2);

        assert!(metadata.ocr_used);
        let Some(crate::types::FormatMetadata::Ocr(table_metadata)) = metadata.format else {
            panic!("expected OCR metadata");
        };
        assert_eq!(
            (
                table_metadata.table_count,
                table_metadata.table_rows,
                table_metadata.table_cols
            ),
            (2, None, None)
        );
        assert_eq!(
            metadata.additional.get(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY),
            Some(&serde_json::json!(3))
        );
        assert_eq!(
            metadata.additional.get(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY),
            Some(&serde_json::json!(2))
        );
    }
}
