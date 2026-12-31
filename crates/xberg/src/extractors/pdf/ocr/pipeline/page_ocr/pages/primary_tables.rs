//! Place primary-read tables and record the coordinate frame needed for paragraph assembly.

use super::super::rendering::FullPdfRenderState;
#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
use super::page_dimensions_pt;
use super::{PageBoxPt, detached_mixed_frame, page_read_dimensions, rescale_ocr_bboxes_to_page_box};

use super::DetachedOcrPage;

pub(super) struct PrimaryTableFrame<'a> {
    pub(super) render_raster: (u32, u32),
    pub(super) layout_page_points: Option<(f32, f32)>,
    pub(super) native_render: Option<&'a FullPdfRenderState>,
    pub(super) page_idx: usize,
    pub(super) page_index_offset: usize,
    pub(super) document_page_number: u32,
    pub(super) detached_page: Option<DetachedOcrPage<'a>>,
    pub(super) has_xobject_document: bool,
    pub(super) tables_in_render: bool,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    pub(super) tall_source_used: bool,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    pub(super) uses_detached_frame: bool,
}

pub(super) struct PrimaryTableSetup {
    pub(super) detached_paragraph_scale: Option<(f32, f32)>,
    pub(super) table_page_box: Option<PageBoxPt>,
    #[cfg(feature = "pdf")]
    pub(super) primary_tables_have_page_boxes: bool,
}

/// Place and collect tables from the primary read before recovery can add its own.
pub(super) fn prepare_primary_tables(
    ocr_result: &mut crate::types::ExtractedDocument,
    collected_tables: &mut Vec<crate::types::Table>,
    frame: PrimaryTableFrame<'_>,
) -> PrimaryTableSetup {
    // An upright, scale-only stock table is kept by implicit orientation selection.
    // Preserve its source dimensions for paragraphs while putting the table in the detached owner's render frame.
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let detached_paragraph_scale = if frame.uses_detached_frame
        && !frame.tall_source_used
        && detached_mixed_frame::stock_mixed_read(ocr_result)
        && let Some(source) = frame.detached_page
    {
        detached_mixed_frame::place_table_in_render(
            ocr_result,
            frame.render_raster,
            page_dimensions_pt(source.document, frame.page_index_offset + frame.page_idx),
        )
    } else {
        None
    };
    #[cfg(not(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32"))))]
    let detached_paragraph_scale: Option<(f32, f32)> = None;
    let tables_in_render = frame.tables_in_render || detached_paragraph_scale.is_some();
    let mut backend_tables = crate::types::tables::into_owned_tables(std::mem::take(&mut ocr_result.tables));
    for table in &mut backend_tables {
        table.page_number = frame.document_page_number;
    }
    if frame.has_xobject_document && !tables_in_render {
        // ~keep The detached page owner scales table rectangles from the render raster
        // (`build_pipeline_ocr_page_document`), but recognition may have read a resampled
        // image (GH#1895): bring the rectangles from that frame to the render's.
        let render = frame.render_raster;
        let processed = page_read_dimensions(ocr_result).unwrap_or(render);
        detached_mixed_frame::scale_tables_into_render(&mut backend_tables, processed, render);
    }
    let table_page_box = if let Some((pdf, _, _)) = frame.native_render {
        Some(PageBoxPt::from_pdf(pdf, frame.page_idx))
    } else {
        frame.layout_page_points.map(PageBoxPt::from_size)
    };
    if let Some(page_box) = table_page_box {
        // ~keep A backend table's rect is in the pixel space the backend OCR'd, which
        // preprocessing may have resized away from the render raster -- Tesseract
        // normalizes to `target_dpi` by default. Passing the render dims here scaled
        // every TSV table's page-space bbox by the processed/render ratio, while the
        // formula bbox path already resolved the same dims from metadata
        // (xberg-io/xberg#1813).
        let (table_px_width, table_px_height) = page_read_dimensions(ocr_result).unwrap_or(frame.render_raster);
        rescale_ocr_bboxes_to_page_box(None, &mut backend_tables, table_px_width, table_px_height, page_box);
    }
    #[cfg(feature = "pdf")]
    let primary_tables_have_page_boxes = !backend_tables.is_empty()
        && table_page_box.is_some()
        && frame.page_index_offset == 0
        && frame.detached_page.is_none()
        && !frame.has_xobject_document
        && frame.native_render.is_some();
    #[cfg(feature = "pdf")]
    let has_page_boxes = primary_tables_have_page_boxes;
    #[cfg(not(feature = "pdf"))]
    let has_page_boxes = false;
    if std::env::var_os("XBERG_PROOF_6136_TABLES").is_some() {
        let records = backend_tables
            .iter()
            .filter_map(|table| table.ocr_read.0.as_deref())
            .filter(|read| !read.cell_words.is_empty() || read.cell_words_complete)
            .count();
        let words = backend_tables
            .iter()
            .filter_map(|table| table.ocr_read.0.as_deref())
            .map(|read| read.cell_words.len())
            .sum::<usize>();
        let complete = backend_tables
            .iter()
            .filter_map(|table| table.ocr_read.0.as_deref())
            .filter(|read| read.cell_words_complete)
            .count();
        eprintln!(
            "proof6136 primary tables={} records={} words={words} complete={complete} page_boxes={has_page_boxes}",
            backend_tables.len(),
            records
        );
    }
    collected_tables.append(&mut backend_tables);

    PrimaryTableSetup {
        detached_paragraph_scale,
        table_page_box,
        #[cfg(feature = "pdf")]
        primary_tables_have_page_boxes,
    }
}
