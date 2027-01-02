//! Resolve a page's layout tables and return rejected text to the paragraph stream.

use super::super::document::page_read_dimensions;
use super::super::rendering::{EncodedPage, PageBoxPt, PageSource};
use super::super::table_words::drop_tables_of_an_unturned_read;
use super::{
    RecognizedTableFrame, RejectedTableEvidence, append_recognized_tables,
    append_unrecognized_table_fallback_paragraphs, transform_ocr_elements_to_render_space,
};
use crate::core::config::ExtractionConfig;
use crate::layout::{DetectionResult, TatrLease};
use crate::ocr::layout_assembly::RecognizedTablesOutcome;
use crate::pdf::native::text::PageMarginFractions;
use crate::pdf::structure::types::PdfParagraph;
use crate::types::internal::OcrWordBox;
use crate::types::internal::table_grid::TableGridSidecar;
use crate::types::{ExtractedDocument, ProcessingWarning, Table};

pub(super) struct RasterInput<'a> {
    pub(super) encoded: &'a EncodedPage,
    pub(super) batch_slice: Option<&'a [image::DynamicImage]>,
    pub(super) offset: usize,
}

impl RasterInput<'_> {
    fn rgb(&self, config: &ExtractionConfig) -> crate::Result<image::RgbImage> {
        let default_limits = crate::security::SecurityLimits::default();
        let security_limits = config.security_limits.as_ref().unwrap_or(&default_limits);
        if let Some(slice) = self.batch_slice {
            return crate::extraction::image_decode::clone_dynamic_image_to_rgb8_with_security_limits(
                &slice[self.offset],
                security_limits,
            );
        }
        match &self.encoded.1 {
            // The pixels are already held: reading them neither encodes nor caches a PNG.
            PageSource::Raster(page) => image::RgbImage::from_raw(page.width(), page.height(), page.rgb().to_vec())
                .ok_or_else(|| crate::XbergError::Parsing {
                    message: "Page raster dimensions do not match its pixels for TATR".to_string(),
                    source: None,
                }),
            source @ PageSource::Png(_) => {
                let png_data = source.png()?;
                crate::extraction::image_decode::decode_standard_rgb8_with_security_limits(&png_data, security_limits)
                    .map_err(|error| crate::XbergError::Parsing {
                        message: format!("Failed to decode PNG for TATR: {error}"),
                        source: None,
                    })
            }
        }
    }
}

pub(super) struct Placement<'a> {
    pub(super) raster: (u32, u32),
    pub(super) native_page: Option<(&'a xberg_native_pdf::PdfDocument, usize)>,
    pub(super) has_xobject_document: bool,
    pub(super) page_points: Option<(f32, f32)>,
    pub(super) document_page_number: u32,
    pub(super) first_page_table: usize,
    pub(super) engine_twin_candidate: Option<usize>,
}

pub(super) struct RejectedTextFrame {
    pub(super) raster: (u32, u32),
    pub(super) turned: bool,
    pub(super) margins: PageMarginFractions,
}

pub(super) fn restore_rejected_text(
    paragraphs: &mut Vec<PdfParagraph>,
    recognized: &RecognizedTablesOutcome,
    read: &ExtractedDocument,
    word_lines: &[Vec<OcrWordBox>],
    frame: RejectedTextFrame,
    config: &ExtractionConfig,
) {
    // Claims refer to the untransformed word receipt and a paragraph that is still printed. ~keep
    let evidence = (!frame.turned
        && frame.margins.top == 0.0
        && frame.margins.bottom == 0.0
        && config.content_filter.is_none()
        && page_read_dimensions(read) == Some(frame.raster))
    .then_some(RejectedTableEvidence {
        elements: &read.ocr_elements,
        word_lines,
        raster: frame.raster,
    });
    append_unrecognized_table_fallback_paragraphs(paragraphs, &recognized.unrecognized_table_text, evidence);
}

/// Place recognized tables and report whether recognition added none before overlap removal.
pub(super) fn place(
    recognized: &RecognizedTablesOutcome,
    read: &ExtractedDocument,
    page: Placement<'_>,
    tables: &mut Vec<Table>,
    grids: &mut Vec<TableGridSidecar>,
) -> bool {
    let frame = if let Some((pdf, page_index)) = page.native_page {
        RecognizedTableFrame::PdfPage {
            raster: page.raster,
            page_box: PageBoxPt::from_pdf(pdf, page_index),
        }
    } else if page.has_xobject_document {
        RecognizedTableFrame::DetachedPdfRaster { height: page.raster.1 }
    } else if let Some(points) = page.page_points {
        RecognizedTableFrame::PdfPage {
            raster: page.raster,
            page_box: PageBoxPt::from_size(points),
        }
    } else {
        RecognizedTableFrame::ImagePixels
    };
    let proof6274 = std::env::var_os("XBERG_PROOF_6274_INTERNAL").is_some();
    if proof6274 {
        use std::io::Write as _;
        let _ = writeln!(
            std::io::stderr().lock(),
            "proof6274-internal layout page={} recognized={} rejected={} grids={} twin={}",
            page.document_page_number,
            recognized.tables.len(),
            recognized.unrecognized_table_text.len(),
            recognized.grids.iter().flatten().count(),
            page.engine_twin_candidate.is_some()
        );
        for (index, table) in recognized.tables.iter().enumerate().take(8) {
            let rows = table.cells.len();
            let cols = table.cells.iter().map(Vec::len).max().unwrap_or(0);
            let grid = recognized.grids.get(index).is_some_and(Option::is_some);
            let _ = writeln!(
                std::io::stderr().lock(),
                "proof6274-internal layout_table page={} index={index} rows={rows} cols={cols} grid={grid}",
                page.document_page_number
            );
        }
        crate::ocr_receipt::proof6274_tables(
            "before_place",
            page.document_page_number,
            tables[page.first_page_table..].iter(),
        );
    }
    let tables_before_recognition = tables.len();
    append_recognized_tables(
        recognized,
        page.document_page_number,
        frame,
        page.engine_twin_candidate
            .filter(|&index| index + 1 == tables_before_recognition),
        tables,
        grids,
    );
    // A table that leaves below must not hide a table that recognition added.
    let recognition_added_no_table = tables.len() == tables_before_recognition;
    if proof6274 {
        crate::ocr_receipt::proof6274_tables(
            "before_overlap",
            page.document_page_number,
            tables[page.first_page_table..].iter(),
        );
    }
    drop_tables_of_an_unturned_read(read.ocr_read_receipt, tables, grids, page.first_page_table);
    if proof6274 {
        use std::io::Write as _;
        crate::ocr_receipt::proof6274_tables(
            "after_overlap",
            page.document_page_number,
            tables[page.first_page_table..].iter(),
        );
        let mut output = std::io::stderr().lock();
        for (index, sidecar) in grids
            .iter()
            .filter(|sidecar| sidecar.table.page_number == page.document_page_number)
            .enumerate()
            .take(8)
        {
            let _ = writeln!(
                output,
                "proof6274-internal sidecar page={} index={index} rows={} cols={} positioned={}",
                page.document_page_number,
                sidecar.grid.rows,
                sidecar.grid.cols,
                sidecar.grid.cells.iter().filter(|cell| cell.bbox.is_some()).count()
            );
        }
    }
    recognition_added_no_table
}

pub(super) async fn recognize(
    ocr_result: &ExtractedDocument,
    render_scaled_detection: Option<DetectionResult>,
    input: RasterInput<'_>,
    config: &ExtractionConfig,
    tatr_model: &mut Option<TatrLease>,
    backend_page_warnings: &mut Vec<ProcessingWarning>,
) -> crate::Result<RecognizedTablesOutcome> {
    let elements = &ocr_result.ocr_elements;
    let (_, _, ocr_render_width, ocr_render_height) = input.encoded;
    let render_ocr_elements =
        transform_ocr_elements_to_render_space(elements, ocr_result, *ocr_render_width, *ocr_render_height);
    if std::env::var_os("XBERG_PROOF_6274_INTERNAL").is_some() {
        use std::io::Write as _;
        let candidates = render_scaled_detection.as_ref().map_or(0, |det| {
            det.detections
                .iter()
                .filter(|item| item.class_name == crate::layout::LayoutClass::Table)
                .count()
        });
        let _ = writeln!(
            std::io::stderr().lock(),
            "proof6274-internal layout_input detection={} candidates={candidates} elements={} mapped={} tatr={}",
            render_scaled_detection.is_some(),
            elements.len(),
            render_ocr_elements.is_some(),
            tatr_model.is_some()
        );
    }
    // ~keep A `None` transform means the word boxes cannot be placed in the raster
    // TATR crops from. Running TATR anyway loses every word to the cell-overlap
    // filter and publishes a table holding none of the page's values, so skip the
    // table and let the words stay in the page's paragraph stream
    // (xberg-io/xberg#1813).
    if render_ocr_elements.is_none() && !elements.is_empty() {
        crate::core::diagnostics::push_warning_deduped(
            backend_page_warnings,
            ProcessingWarning {
                source: std::borrow::Cow::Borrowed("ocr"),
                message: std::borrow::Cow::Borrowed(
                    "OCR word geometry could not be mapped onto the rendered page, so layout-based table \
                     recognition was skipped for a page; its text is reported as paragraphs instead.",
                ),
            },
        );
    }

    if let (Some(scaled_det), Some(render_ocr_elements), true) =
        (render_scaled_detection, render_ocr_elements, tatr_model.is_some())
    {
        let rgb = input.rgb(config)?;
        let mut model = tatr_model.take().expect("checked tatr_model.is_some() above");
        // #1812: TATR inference is synchronous ONNX Runtime CPU work with no await
        // points; running it inline would occupy a tokio worker thread for the
        // call's full duration on every table-bearing page. Route through
        // `spawn_blocking` and hand the lease back through the join so the next
        // page reuses it instead of it sitting checked out on a parked task. ~keep
        let span = tracing::Span::current();
        let (model, outcome) = tokio::task::spawn_blocking(move || {
            let _entered = span.entered();
            let outcome = crate::ocr::layout_assembly::recognize_page_tables_with_fallback(
                &rgb,
                &scaled_det,
                &render_ocr_elements,
                &mut model,
                true,
            );
            (model, outcome)
        })
        .await
        .map_err(crate::core::runtime::join_error)?;
        *tatr_model = Some(model);
        Ok(outcome)
    } else {
        Ok(RecognizedTablesOutcome::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::ocr::layout_assembly::RejectedTableRegion;
    use crate::ocr_metadata_keys::{OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY};
    use crate::ocr_receipt::OcrReadReceipt;
    use crate::types::{OcrBoundingGeometry, OcrElement, OcrElementLevel};

    fn restored_text(receipt: Option<OcrReadReceipt>, public_raster_side: f64) -> Vec<String> {
        let hocr = r#"<div class="ocr_page" title="bbox 0 0 100 100; ppageno 0">
          <p class="ocr_par" title="bbox 5 10 70 20"><span class="ocr_line" title="bbox 5 10 70 20">
          <span class="ocrx_word" title="bbox 45 10 70 20">42</span>
          <span class="ocrx_word" title="bbox 5 10 30 20">Total</span></span></p></div>"#;
        let document = crate::ocr::hocr_parser::parse_hocr_to_internal_document(hocr);
        let mut paragraphs = crate::pdf::structure::adapters::ocr_doc_to_paragraphs(
            &document,
            100,
            crate::pdf::structure::adapters::OcrFontSizeScale::uniform(1.0),
        );
        let word = |text: &str, left, width| OcrElement {
            text: text.into(),
            geometry: OcrBoundingGeometry::Rectangle {
                left,
                top: 10,
                width,
                height: 10,
            },
            level: OcrElementLevel::Word,
            ..Default::default()
        };
        let mut read = ExtractedDocument {
            ocr_elements: vec![word("Total", 5, 25), word("42", 45, 25), word("audited", 71, 29)],
            ocr_read_receipt: receipt,
            ..Default::default()
        };
        for key in [
            OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY,
            OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY,
        ] {
            read.metadata.additional.insert(key.into(), public_raster_side.into());
        }
        let recognized = RecognizedTablesOutcome {
            unrecognized_table_text: vec![RejectedTableRegion {
                text: "Total 42 audited".into(),
                element_lines: vec![vec![0, 1, 2]],
            }],
            ..Default::default()
        };
        restore_rejected_text(
            &mut paragraphs,
            &recognized,
            &read,
            &document.ocr_word_lines,
            RejectedTextFrame {
                raster: (100, 100),
                turned: false,
                margins: PageMarginFractions::default(),
            },
            &ExtractionConfig::default(),
        );
        paragraphs
            .iter()
            .map(|paragraph| paragraph.text.trim().to_owned())
            .collect()
    }

    #[test]
    fn rejected_layout_text_uses_matching_native_frame_over_stale_public_dimensions() {
        let native = OcrReadReceipt {
            processed_size: Some((100, 100)),
            ..Default::default()
        };
        assert_eq!(restored_text(Some(native), 200.0), ["42 Total", "audited"]);
    }

    #[test]
    fn rejected_layout_text_preserves_full_fallback_for_mismatching_native_frame() {
        let native = OcrReadReceipt {
            processed_size: Some((200, 200)),
            ..Default::default()
        };
        assert_eq!(restored_text(Some(native), 100.0), ["42 Total", "Total 42 audited"]);
    }

    #[test]
    fn rejected_layout_text_preserves_full_fallback_for_unknown_or_empty_native_frame() {
        for processed_size in [None, Some((100, 0))] {
            let native = OcrReadReceipt {
                processed_size,
                ..Default::default()
            };
            assert_eq!(restored_text(Some(native), 100.0), ["42 Total", "Total 42 audited"]);
        }
    }

    #[test]
    fn rejected_layout_text_accepts_integral_legacy_float_dimensions() {
        assert_eq!(restored_text(None, 100.0), ["42 Total", "audited"]);
        assert_eq!(restored_text(None, 100.5), ["42 Total", "Total 42 audited"]);
    }

    #[tokio::test]
    async fn unmapped_word_geometry_warns_once_and_leaves_the_read_as_text() {
        let read = ExtractedDocument {
            content: "word".into(),
            ocr_elements: vec![crate::types::OcrElement::default()],
            ..Default::default()
        };
        let encoded = (0, PageSource::Png(Arc::new(Vec::new())), 20, 10);
        let config = ExtractionConfig::default();
        let mut model = None;
        let mut warnings = Vec::new();

        for _ in 0..2 {
            let tables = recognize(
                &read,
                None,
                RasterInput {
                    encoded: &encoded,
                    batch_slice: None,
                    offset: 0,
                },
                &config,
                &mut model,
                &mut warnings,
            )
            .await
            .expect("an unmapped read skips recognition without decoding the raster");
            assert!(tables.tables.is_empty());
        }

        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].message.contains("OCR word geometry could not be mapped"));
        assert_eq!(read.content, "word");
    }
}
