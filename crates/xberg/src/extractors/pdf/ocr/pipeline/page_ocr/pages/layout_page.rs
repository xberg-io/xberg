//! Run layout table recognition, paragraph assembly, and page-frame publication.

use super::{layout_paragraphs, layout_read_frame, layout_tables};
use crate::core::config::ExtractionConfig;
use crate::layout::{DetectionResult, TatrLease};
use crate::pdf::native::text::PageMarginFractions;
use crate::pdf::structure::types::PdfParagraph;
use crate::types::ExtractedDocument;
use crate::types::ProcessingWarning;
use crate::types::Table;
use crate::types::internal::InternalDocument;
use crate::types::internal::table_grid::TableGridSidecar;

pub(super) struct Input<'a> {
    pub(super) read: &'a ExtractedDocument,
    pub(super) document: Option<&'a InternalDocument>,
    pub(super) detection: Option<&'a [DetectionResult]>,
    pub(super) encoded: &'a super::super::rendering::EncodedPage,
    pub(super) batch_slice: Option<&'a [image::DynamicImage]>,
    pub(super) offset: usize,
    pub(super) config: &'a ExtractionConfig,
    pub(super) page_idx: usize,
    pub(super) page_number: u32,
    pub(super) page_points: Option<(f32, f32)>,
    pub(super) native_render: Option<&'a super::super::rendering::FullPdfRenderState>,
    pub(super) has_xobject_document: bool,
    pub(super) detached_paragraph_scale: Option<(f32, f32)>,
    pub(super) page_turn: u16,
    pub(super) page_rotation_override: u32,
    pub(super) native_rotations: Option<&'a [u32]>,
    pub(super) external_rotations: Option<&'a [u32]>,
    pub(super) page_height: &'a mut f32,
    pub(super) tatr_model: &'a mut Option<TatrLease>,
    pub(super) warnings: &'a mut Vec<ProcessingWarning>,
    pub(super) collected_tables: &'a mut Vec<Table>,
    pub(super) collected_grids: &'a mut Vec<TableGridSidecar>,
    pub(super) first_page_table: usize,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    pub(super) column_order: &'a mut Option<super::super::column_retry::LineOrder>,
    pub(super) engine_twin_candidate: Option<usize>,
    #[cfg(feature = "pdf")]
    pub(super) primary_tables_have_page_boxes: bool,
    pub(super) table_page_box: Option<super::super::rendering::PageBoxPt>,
    pub(super) fallback_needed: bool,
    pub(super) points_per_pixel_override: Option<f32>,
    pub(super) margins: PageMarginFractions,
}

pub(super) struct ParagraphPublication {
    pub(super) paragraphs: Vec<PdfParagraph>,
    pub(super) raster: Option<(u32, u32)>,
    pub(super) ocr_scale: Option<(f32, f32)>,
    pub(super) margin_filter_complete: bool,
    pub(super) margin_filtered_content: Option<String>,
    pub(super) text_claimed_by_tables: bool,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    pub(super) ordered_layout_page: bool,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    pub(super) column_lanes: Option<super::super::column_retry::ColumnLanes>,
}

pub(super) struct Output {
    pub(super) paragraph: Option<ParagraphPublication>,
    #[cfg(feature = "pdf")]
    pub(super) sideways_table_page_box: Option<super::super::rendering::PageBoxPt>,
}

struct PreparedTables {
    read_raster: (u32, u32),
    paragraph_scale: Option<(f32, f32)>,
    points_per_pixel: f32,
    read_detection: Option<DetectionResult>,
    recognized_tables: crate::ocr::layout_assembly::RecognizedTablesOutcome,
    recognition_added_no_table: bool,
}

pub(super) async fn process(mut input: Input<'_>) -> crate::Result<Output> {
    let prepared = recognize_and_place_tables(&mut input).await?;
    let document = input.document;
    let paragraph = document
        .map(|document| assemble_paragraphs(&mut input, &prepared, document))
        .transpose()?;
    #[cfg(feature = "pdf")]
    let sideways_table_page_box = paragraph.as_ref().and_then(|paragraph| {
        (input.primary_tables_have_page_boxes
            && !input.fallback_needed
            && prepared.read_detection.is_none()
            && paragraph.raster.is_some()
            && prepared.recognition_added_no_table)
            .then_some(input.table_page_box)
            .flatten()
    });
    Ok(Output {
        paragraph,
        #[cfg(feature = "pdf")]
        sideways_table_page_box,
    })
}

async fn recognize_and_place_tables(input: &mut Input<'_>) -> crate::Result<PreparedTables> {
    let render_raster = (input.encoded.2, input.encoded.3);
    let detection = input.detection.and_then(|detections| detections.get(input.page_idx));
    let (page_idx, native_render) = (input.page_idx, input.native_render);
    let layout_frame = layout_read_frame::prepare(
        input.read,
        detection,
        render_raster,
        layout_read_frame::ParagraphScale {
            page_points: input.page_points,
            detached: input.detached_paragraph_scale,
            points_per_pixel_override: input.points_per_pixel_override,
        },
        input.page_height,
        |height| super::super::super::ocr_points_per_pixel(native_render, page_idx, height),
    );
    let recognized_tables = layout_tables::recognize(
        input.read,
        layout_frame.render_detection,
        layout_tables::RasterInput {
            encoded: input.encoded,
            batch_slice: input.batch_slice,
            offset: input.offset,
        },
        input.config,
        input.tatr_model,
        input.warnings,
    )
    .await?;
    let recognition_added_no_table = layout_tables::place(
        &recognized_tables,
        input.read,
        layout_tables::Placement {
            raster: render_raster,
            native_page: input.native_render.map(|(pdf, _, _)| (pdf.as_ref(), input.page_idx)),
            has_xobject_document: input.has_xobject_document,
            page_points: input.page_points,
            document_page_number: input.page_number,
            first_page_table: input.first_page_table,
            engine_twin_candidate: input.engine_twin_candidate.filter(|_| !input.fallback_needed),
        },
        input.collected_tables,
        input.collected_grids,
    );
    Ok(PreparedTables {
        read_raster: layout_frame.read_raster,
        paragraph_scale: layout_frame.paragraph_scale,
        points_per_pixel: layout_frame.points_per_pixel,
        read_detection: layout_frame.read_detection,
        recognized_tables,
        recognition_added_no_table,
    })
}

fn assemble_paragraphs(
    input: &mut Input<'_>,
    prepared: &PreparedTables,
    document: &InternalDocument,
) -> crate::Result<ParagraphPublication> {
    let page_rotation_degrees = layout_read_frame::page_rotation(
        input.page_idx,
        input.page_rotation_override,
        input.native_rotations,
        input.external_rotations,
    );
    let assembled = layout_paragraphs::assemble(
        input.read,
        document,
        layout_paragraphs::Input {
            context: layout_paragraphs::Context {
                raster: prepared.read_raster,
                detection: prepared.read_detection.as_ref(),
                points_per_pixel: prepared.points_per_pixel,
                page_rotation_degrees,
                page_turn: input.page_turn,
                margins: input.margins,
                recognized_tables: &prepared.recognized_tables,
                config: input.config,
            },
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            column_order: input.column_order.take(),
        },
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        input.warnings,
    )?;
    tracing::debug!(
        page = input.page_number,
        paragraphs = assembled.paragraphs.len(),
        raw_content_len = input.read.content.len(),
        "OCR page layout classification complete"
    );
    let publication = layout_read_frame::paragraphs_for_publication(
        assembled.paragraphs,
        prepared.read_raster,
        prepared.paragraph_scale,
        input.page_height,
    );
    Ok(ParagraphPublication {
        paragraphs: publication.paragraphs,
        raster: publication.raster,
        ocr_scale: publication.ocr_scale,
        margin_filter_complete: assembled.margin_filter_complete,
        margin_filtered_content: assembled.margin_filtered_content,
        text_claimed_by_tables: document.ocr_text_claimed_by_tables,
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        ordered_layout_page: assembled.ordered_layout_page,
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        column_lanes: assembled.column_lanes,
    })
}
