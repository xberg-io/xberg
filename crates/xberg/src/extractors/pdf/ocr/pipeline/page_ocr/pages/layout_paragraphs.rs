//! Assemble, recover, filter, and order the OCR paragraphs in the selected read frame.

use super::layout_tables::{self, RejectedTextFrame};
use super::paragraph_filtering;
use crate::core::config::ExtractionConfig;
use crate::ocr::layout_assembly::RecognizedTablesOutcome;
use crate::pdf::native::text::PageMarginFractions;
use crate::pdf::structure::types::PdfParagraph;
use crate::types::ExtractedDocument;
use crate::types::internal::InternalDocument;

#[derive(Clone, Copy)]
pub(super) struct Context<'a> {
    pub(super) raster: (u32, u32),
    pub(super) detection: Option<&'a crate::layout::DetectionResult>,
    pub(super) points_per_pixel: f32,
    pub(super) page_rotation_degrees: u32,
    pub(super) page_turn: u16,
    pub(super) margins: PageMarginFractions,
    pub(super) recognized_tables: &'a RecognizedTablesOutcome,
    pub(super) config: &'a ExtractionConfig,
}

pub(super) struct Input<'a> {
    pub(super) context: Context<'a>,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    pub(super) column_order: Option<super::super::column_retry::LineOrder>,
}

pub(super) struct Output {
    pub(super) paragraphs: Vec<PdfParagraph>,
    pub(super) margin_filter_complete: bool,
    pub(super) margin_filtered_content: Option<String>,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    pub(super) ordered_layout_page: bool,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    pub(super) column_lanes: Option<super::super::column_retry::ColumnLanes>,
}

struct InitialParagraphs {
    paragraphs: Vec<PdfParagraph>,
    turned_frame: Option<(u32, u32)>,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    ordered_early: bool,
}

pub(super) fn assemble(
    read: &ExtractedDocument,
    document: &InternalDocument,
    input: Input<'_>,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))] warnings: &mut Vec<
        crate::types::ProcessingWarning,
    >,
) -> crate::Result<Output> {
    let Input {
        context,
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        mut column_order,
    } = input;
    let InitialParagraphs {
        mut paragraphs,
        turned_frame,
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        ordered_early,
    } = assemble_initial(
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        read,
        document,
        context,
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        &mut column_order,
    );
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let (ordered_layout_page, column_lanes) = complete_early_order(
        document,
        context,
        ordered_early,
        &mut paragraphs,
        &mut column_order,
        warnings,
    )?;
    let (margin_filter_complete, margin_filtered_content) =
        restore_and_filter(&mut paragraphs, read, document, context, turned_frame.is_some());
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let paragraphs = complete_late_order(paragraphs, read, context, column_order, warnings)?;

    Ok(Output {
        paragraphs,
        margin_filter_complete,
        margin_filtered_content,
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        ordered_layout_page,
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        column_lanes,
    })
}

fn assemble_initial(
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))] read: &ExtractedDocument,
    document: &InternalDocument,
    context: Context<'_>,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))] column_order: &mut Option<
        super::super::column_retry::LineOrder,
    >,
) -> InitialParagraphs {
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let order_context = context;
    let Context {
        raster,
        detection,
        points_per_pixel,
        page_rotation_degrees,
        page_turn,
        ..
    } = context;
    let raster_height = raster.1;
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let mut ordered_early = false;
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let mut order_lines = |lines: &[PdfParagraph]| {
        let cancel = order_context.config.runtime.cancel_token.as_ref();
        if !early_order_allowed(order_context, cancel) {
            return None;
        }
        let order = column_order.as_ref()?.before_grouping(lines, read, raster)?;
        ordered_early = true;
        Some(order)
    };
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let mut assemble = |doc: &InternalDocument| {
        super::assemble_ocr_page_paragraphs(
            doc,
            raster_height,
            detection,
            points_per_pixel,
            page_rotation_degrees,
            Some(&mut order_lines),
        )
    };
    #[cfg(all(feature = "ocr", any(not(feature = "tokio-runtime"), target_arch = "wasm32")))]
    let assemble = |doc: &InternalDocument| {
        super::assemble_ocr_page_paragraphs(
            doc,
            raster_height,
            detection,
            points_per_pixel,
            page_rotation_degrees,
            None,
        )
    };
    #[cfg(all(feature = "ocr-wasm", not(feature = "ocr")))]
    let assemble = |doc: &InternalDocument| {
        super::assemble_ocr_page_paragraphs(doc, raster_height, detection, points_per_pixel, page_rotation_degrees)
    };
    // Layout regions and column orders are placed in the page raster, so a page with either keeps it. ~keep
    let turned_frame = (page_turn == 180 && detection.is_none()).then_some(raster);
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let turned_frame = turned_frame.filter(|_| column_order.is_none());
    let paragraphs = super::super::half_turn::paragraphs_read_upright(document, turned_frame, assemble);
    InitialParagraphs {
        paragraphs,
        turned_frame,
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        ordered_early,
    }
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn early_order_allowed(context: Context<'_>, cancel: Option<&crate::cancellation::CancellationToken>) -> bool {
    context.page_rotation_degrees == 0
        && context.margins.top == 0.0
        && context.margins.bottom == 0.0
        && context.recognized_tables.unrecognized_table_text.is_empty()
        && !context
            .config
            .content_filter
            .as_ref()
            .is_some_and(|filter| filter.strip_repeating_text)
        && !cancel.is_some_and(|token| token.is_cancelled() || token.time_limit_reached())
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn complete_early_order(
    document: &InternalDocument,
    context: Context<'_>,
    ordered_early: bool,
    paragraphs: &mut Vec<PdfParagraph>,
    column_order: &mut Option<super::super::column_retry::LineOrder>,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> crate::Result<(bool, Option<super::super::column_retry::ColumnLanes>)> {
    if !ordered_early {
        return Ok((false, None));
    }
    let Context {
        raster,
        detection,
        points_per_pixel,
        page_rotation_degrees,
        config,
        ..
    } = context;
    let cancel = config.runtime.cancel_token.as_ref();
    if cancel.is_some_and(|token| token.is_cancelled()) {
        return Err(crate::XbergError::Cancelled);
    }
    let mut original = super::assemble_ocr_page_paragraphs(
        document,
        raster.1,
        detection,
        points_per_pixel,
        page_rotation_degrees,
        None,
    );
    if cancel.is_some_and(|token| token.is_cancelled()) {
        return Err(crate::XbergError::Cancelled);
    }
    if cancel.is_some_and(|token| token.time_limit_reached()) {
        *paragraphs = original;
        super::super::column_retry::note_deadline(warnings, cancel);
        *column_order = None;
        return Ok((false, None));
    }
    let ordered = super::original_ocr_layout_blocks_reconstruction(&mut original, config);
    let lanes = column_order.as_mut().and_then(|order| order.lanes.take());
    *column_order = None;
    Ok((ordered, lanes))
}

fn restore_and_filter(
    paragraphs: &mut Vec<PdfParagraph>,
    read: &ExtractedDocument,
    document: &InternalDocument,
    context: Context<'_>,
    turned: bool,
) -> (bool, Option<String>) {
    let Context {
        raster,
        margins,
        recognized_tables,
        config,
        ..
    } = context;
    layout_tables::restore_rejected_text(
        paragraphs,
        recognized_tables,
        read,
        &document.ocr_word_lines,
        RejectedTextFrame {
            raster,
            turned,
            margins,
        },
        config,
    );
    paragraph_filtering::filter(paragraphs, config, raster.1 as f32, margins)
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn complete_late_order(
    mut paragraphs: Vec<PdfParagraph>,
    read: &ExtractedDocument,
    context: Context<'_>,
    column_order: Option<super::super::column_retry::LineOrder>,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> crate::Result<Vec<PdfParagraph>> {
    let Context {
        raster,
        recognized_tables,
        config,
        ..
    } = context;
    if let Some(order) = column_order
        && recognized_tables.unrecognized_table_text.is_empty()
    {
        let cancel = config.runtime.cancel_token.as_ref();
        let reordered = cancel
            .is_none_or(|token| !token.is_cancelled() && !token.time_limit_reached())
            .then(|| order.reorder(&paragraphs, read, raster))
            .flatten();
        if cancel.is_some_and(|token| token.is_cancelled()) {
            return Err(crate::XbergError::Cancelled);
        }
        if cancel.is_some_and(|token| token.time_limit_reached()) {
            let mut deadline_warnings = Vec::new();
            super::super::column_retry::note_deadline(&mut deadline_warnings, cancel);
            crate::core::diagnostics::dedup_extend_warnings(warnings, deadline_warnings);
        } else if let Some(reordered) = reordered {
            paragraphs = reordered;
        }
    }
    Ok(paragraphs)
}
