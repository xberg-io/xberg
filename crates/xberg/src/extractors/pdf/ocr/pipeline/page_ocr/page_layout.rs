//! Phases that turn one page read into classified paragraphs.

// Which bindings and imports a phase reads differs per build. ~keep
#![allow(unused_mut, unused_imports, unused_variables)]

use super::super::*;
use super::*;

/// The page measurements and recognized tables that layout assembly reads.
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
pub(super) struct LayoutFrame {
    render: (u32, u32),
    layout: (u32, u32),
    paragraph_scale: Option<(f32, f32)>,
    points_per_pixel: f32,
    ocr_scaled_detection: Option<crate::layout::DetectionResult>,
    recognized_tables: crate::ocr::layout_assembly::RecognizedTablesOutcome,
    detached_paragraph_scale: Option<(f32, f32)>,
}

/// What the page-margin filter did to one page's paragraphs.
#[derive(Default)]
pub(super) struct MarginFilter {
    /// The page text without the paragraphs the filter removed.
    #[cfg(feature = "pdf")]
    pub(super) content: Option<String>,
    /// Whether every paragraph carried the geometry the filter needs.
    #[cfg(feature = "pdf")]
    pub(super) complete: bool,
}

impl PageOcrContext<'_> {
    /// Measure the page for layout assembly and recognize its detected tables.
    #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
    pub(super) async fn recognize_layout_tables(
        &mut self,
        slot: &PageSlot<'_>,
        ocr_result: &crate::types::ExtractedDocument,
        detached_paragraph_scale: Option<(f32, f32)>,
        #[cfg(feature = "pdf")] layout_page_points: Option<(f32, f32)>,
    ) -> OcrRunResult<LayoutFrame> {
        let &PageSlot {
            offset,
            page_idx,
            document_page_number,
            encoded,
            ..
        } = slot;
        let batch_slice = slot.slice;
        let elements = ocr_result.ocr_elements.as_slice();
        let detection = self.layout_detections.and_then(|detections| detections.get(page_idx));

        let ocr_render_width = encoded.2;
        let ocr_render_height = encoded.3;
        let render_scaled_detection =
            detection.map(|det| scale_detection_to_dimensions(det, ocr_render_width, ocr_render_height));
        let (ocr_layout_width, ocr_layout_height) =
            resolved_ocr_layout_dimensions(&ocr_result.metadata, ocr_render_width, ocr_render_height);
        self.ocr_page_heights[page_idx] = ocr_layout_height as f32;
        let layout_paragraph_scale = layout_page_points
            .filter(|_| ocr_layout_width > 0 && ocr_layout_height > 0)
            .map(|(width, height)| (width / ocr_layout_width as f32, height / ocr_layout_height as f32));
        let points_per_pixel = layout_paragraph_scale
            .or(detached_paragraph_scale)
            .map(|(_, sy)| sy)
            .or(self.points_per_pixel_override)
            .unwrap_or_else(|| {
                ocr_points_per_pixel(
                    #[cfg(feature = "pdf")]
                    self.lazy_pdf_render_state.as_ref(),
                    page_idx,
                    ocr_layout_height,
                )
            });
        let ocr_scaled_detection = detection.map(|det| {
            scale_detection_to_ocr_coordinates(det, &ocr_result.metadata, ocr_render_width, ocr_render_height)
        });
        let render_ocr_elements =
            transform_ocr_elements_to_render_space(elements, &ocr_result.metadata, ocr_render_width, ocr_render_height);
        // ~keep A `None` transform means the word boxes cannot be placed in the raster
        // TATR crops from. Running TATR anyway loses every word to the cell-overlap
        // filter and publishes a table holding none of the page's values, so skip the
        // table and let the words stay in the page's paragraph stream
        // (xberg-io/xberg#1813).
        if render_ocr_elements.is_none() && !elements.is_empty() {
            crate::core::diagnostics::push_warning_deduped(
                &mut self.backend_page_warnings,
                crate::types::ProcessingWarning {
                    source: std::borrow::Cow::Borrowed("ocr"),
                    message: std::borrow::Cow::Borrowed(
                        "OCR word geometry could not be mapped onto the rendered page, so layout-based table \
                             recognition was skipped for a page; its text is reported as paragraphs instead.",
                    ),
                },
            );
        }

        let recognized_tables = if let (Some(scaled_det), Some(render_ocr_elements), true) =
            (render_scaled_detection, render_ocr_elements, self.tatr_model.is_some())
        {
            let rgb = if let Some(slice) = batch_slice.as_ref() {
                let default_security_limits = crate::extractors::security::SecurityLimits::default();
                let security_limits = self.config.security_limits.as_ref().unwrap_or(&default_security_limits);
                crate::extraction::image_decode::clone_dynamic_image_to_rgb8_with_security_limits(
                    &slice[offset],
                    security_limits,
                )?
            } else {
                let default_security_limits = crate::extractors::security::SecurityLimits::default();
                let security_limits = self.config.security_limits.as_ref().unwrap_or(&default_security_limits);
                match &encoded.1 {
                    // The pixels are already held: reading them neither encodes nor caches a PNG.
                    super::rendering::PageSource::Raster(page) => {
                        image::RgbImage::from_raw(page.width(), page.height(), page.rgb().to_vec()).ok_or_else(
                            || crate::XbergError::Parsing {
                                message: "Page raster dimensions do not match its pixels for TATR".to_string(),
                                source: None,
                            },
                        )?
                    }
                    source @ super::rendering::PageSource::Png(_) => {
                        let png_data = source.png()?;
                        crate::extraction::image_decode::decode_standard_rgb8_with_security_limits(
                            &png_data,
                            security_limits,
                        )
                        .map_err(|e| crate::XbergError::Parsing {
                            message: format!("Failed to decode PNG for TATR: {}", e),
                            source: None,
                        })?
                    }
                }
            };
            let mut model = self.tatr_model.take().expect("checked tatr_model.is_some() above");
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
                );
                (model, outcome)
            })
            .await
            .map_err(crate::core::runtime::join_error)?;
            self.tatr_model = Some(model);
            outcome
        } else {
            crate::ocr::layout_assembly::RecognizedTablesOutcome::default()
        };

        let table_frame = if let Some((pdf, _, _)) = self.lazy_pdf_render_state.as_ref() {
            RecognizedTableFrame::PdfPage {
                raster: (ocr_render_width, ocr_render_height),
                page_box: PageBoxPt::from_pdf(pdf, page_idx),
            }
        } else if self.xobject_document.is_some() {
            RecognizedTableFrame::DetachedPdfRaster {
                height: ocr_render_height,
            }
        } else if let Some(points) = layout_page_points {
            RecognizedTableFrame::PdfPage {
                raster: (ocr_render_width, ocr_render_height),
                page_box: PageBoxPt::from_size(points),
            }
        } else {
            RecognizedTableFrame::ImagePixels
        };
        append_recognized_tables(
            &recognized_tables,
            document_page_number,
            table_frame,
            &mut self.collected_tables,
            &mut self.collected_table_grids,
        );
        Ok(LayoutFrame {
            render: (ocr_render_width, ocr_render_height),
            layout: (ocr_layout_width, ocr_layout_height),
            paragraph_scale: layout_paragraph_scale,
            points_per_pixel,
            ocr_scaled_detection,
            recognized_tables,
            detached_paragraph_scale,
        })
    }

    /// Classify the page's words into paragraphs under its layout regions.
    #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
    pub(super) fn assemble_layout_paragraphs(
        &mut self,
        slot: &PageSlot<'_>,
        reads: &mut BatchReads,
        ocr_result: &crate::types::ExtractedDocument,
        ocr_doc: &crate::types::internal::InternalDocument,
        frame: &LayoutFrame,
    ) -> OcrRunResult<MarginFilter> {
        let &LayoutFrame {
            render: (ocr_render_width, ocr_render_height),
            layout: (ocr_layout_width, ocr_layout_height),
            paragraph_scale: layout_paragraph_scale,
            points_per_pixel,
            ref ocr_scaled_detection,
            ref recognized_tables,
            detached_paragraph_scale,
        } = frame;
        #[cfg(feature = "pdf")]
        let mut margin_filtered_content: Option<String> = None;
        #[cfg(feature = "pdf")]
        let mut margin_filter_complete = false;
        let &PageSlot {
            offset,
            page_idx,
            document_page_number,
            ..
        } = slot;
        #[cfg(feature = "pdf")]
        let external_image_page_rotations: Option<&[u32]> = self
            .external_image_page_geometry
            .as_ref()
            .map(|geometry| geometry.rotations.as_slice());
        // Same lookup as the per-page `page_rotation_degrees` computed above for
        // the backend call (#760) -- that one is scoped to the join_set/backend
        // loop and does not survive to here, so it is recomputed identically:
        // an explicit override wins, otherwise the PDF's own known `/Rotate` for
        // this page (falling back to the image-derived rotation when the render
        // state was never opened), defaulting to `0` when nothing is known.
        #[cfg(feature = "pdf")]
        let page_rotation_degrees = if self.page_rotation_override != 0 {
            self.page_rotation_override
        } else {
            self.lazy_pdf_render_state
                .as_ref()
                .and_then(|(_, _, rotations)| rotations.get(page_idx))
                .or_else(|| external_image_page_rotations.as_ref().and_then(|r| r.get(page_idx)))
                .copied()
                .unwrap_or(0)
        };
        #[cfg(not(feature = "pdf"))]
        let page_rotation_degrees: u32 = 0;
        #[cfg(all(
            feature = "ocr",
            feature = "layout-detection",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let mut column_order = reads.column_orders[offset].take();
        #[cfg(all(
            feature = "ocr",
            feature = "layout-detection",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let mut ordered_early = false;
        #[cfg(all(
            feature = "ocr",
            feature = "layout-detection",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let mut order_lines = |lines: &[crate::pdf::structure::types::PdfParagraph]| {
            let cancel = self.config.runtime.cancel_token.as_ref();
            if page_rotation_degrees != 0
                || self.page_margins.top != 0.0
                || self.page_margins.bottom != 0.0
                || !recognized_tables.unrecognized_table_text.is_empty()
                || self
                    .config
                    .content_filter
                    .as_ref()
                    .is_some_and(|filter| filter.strip_repeating_text)
                || cancel.is_some_and(|token| token.is_cancelled() || token.time_limit_reached())
            {
                return None;
            }
            let order = column_order.as_ref()?.before_grouping(
                lines,
                &ocr_result.metadata,
                (ocr_layout_width, ocr_layout_height),
            )?;
            ordered_early = true;
            Some(order)
        };
        let mut assemble = |doc: &crate::types::internal::InternalDocument| {
            assemble_ocr_page_paragraphs(
                doc,
                ocr_layout_height,
                ocr_scaled_detection.as_ref(),
                points_per_pixel,
                page_rotation_degrees,
                #[cfg(all(
                    feature = "ocr",
                    feature = "layout-detection",
                    feature = "tokio-runtime",
                    not(target_arch = "wasm32")
                ))]
                Some(&mut order_lines),
                #[cfg(all(feature = "ocr", any(not(feature = "tokio-runtime"), target_arch = "wasm32")))]
                None,
            )
        };
        // Layout regions and column orders are placed in the page raster, so a page with
        // either keeps it. ~keep
        #[cfg(feature = "pdf")]
        let turned_frame = (self.page_turns[page_idx] == 180 && ocr_scaled_detection.is_none())
            .then_some((ocr_layout_width, ocr_layout_height));
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "layout-detection",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let turned_frame = turned_frame.filter(|_| column_order.is_none());
        #[cfg(feature = "pdf")]
        let mut paragraphs = super::half_turn::paragraphs_read_upright(ocr_doc, turned_frame, assemble);
        #[cfg(not(feature = "pdf"))]
        let mut paragraphs = assemble(ocr_doc);
        #[cfg(all(
            feature = "ocr",
            feature = "layout-detection",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        if ordered_early {
            let cancel = self.config.runtime.cancel_token.as_ref();
            if cancel.is_some_and(|token| token.is_cancelled()) {
                return Err(crate::XbergError::Cancelled.into());
            }
            // Reordering can change list detection, which is a gate for the
            // document-global pass that rebuilds paragraphs without layout hints.
            let mut original = assemble_ocr_page_paragraphs(
                ocr_doc,
                ocr_layout_height,
                ocr_scaled_detection.as_ref(),
                points_per_pixel,
                page_rotation_degrees,
                None,
            );
            if cancel.is_some_and(|token| token.is_cancelled()) {
                return Err(crate::XbergError::Cancelled.into());
            }
            if cancel.is_some_and(|token| token.time_limit_reached()) {
                paragraphs = original;
                super::column_retry::note_deadline(&mut self.backend_page_warnings, cancel);
            } else {
                self.ordered_layout_pages[page_idx] =
                    original_ocr_layout_blocks_reconstruction(&mut original, self.config);
                self.column_lanes_by_page[page_idx] = column_order.as_mut().and_then(|order| order.lanes.take());
            }
            column_order = None;
        }
        append_unrecognized_table_fallback_paragraphs(&mut paragraphs, &recognized_tables.unrecognized_table_text);
        apply_ocr_layout_content_filter(&mut paragraphs, self.config);
        #[cfg(feature = "pdf")]
        {
            let outcome =
                filter_ocr_paragraphs_by_page_margins(&mut paragraphs, ocr_layout_height as f32, self.page_margins);
            margin_filter_complete = !outcome.missing_geometry;
            // #1574: `page_margins` is now non-zero only when the caller set
            // `top_margin_fraction`/`bottom_margin_fraction` explicitly (defaults
            // resolve to 0.0, so this branch cannot fire on a default config). A
            // successful removal here is therefore the caller's own documented
            // filter working as configured -- the native-PDF span filter
            // (`extraction.rs`'s use of the same `PageMarginFractions`) emits no
            // warning for the identical case, and `diagnostics.rs`'s house rule is
            // to stay silent for a deliberate, documented filter unless the caller
            // could plausibly believe the content was extracted. It was not: the
            // caller asked for it to be removed. `outcome.missing_geometry` (the
            // capability gap where the filter could NOT run) is the one case that
            // still warns, below. ~keep
            if outcome.removed {
                margin_filtered_content = Some(ocr_paragraphs_plain_text(&paragraphs));
            }
        }

        #[cfg(all(
            feature = "ocr",
            feature = "layout-detection",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        if let Some(order) = column_order
            && recognized_tables.unrecognized_table_text.is_empty()
        {
            let cancel = self.config.runtime.cancel_token.as_ref();
            let reordered = cancel
                .is_none_or(|token| !token.is_cancelled() && !token.time_limit_reached())
                .then(|| order.reorder(&paragraphs, &ocr_result.metadata, (ocr_layout_width, ocr_layout_height)))
                .flatten();
            if cancel.is_some_and(|token| token.is_cancelled()) {
                return Err(crate::XbergError::Cancelled.into());
            }
            if cancel.is_some_and(|token| token.time_limit_reached()) {
                let mut warnings = Vec::new();
                super::column_retry::note_deadline(&mut warnings, cancel);
                crate::core::diagnostics::dedup_extend_warnings(&mut self.backend_page_warnings, warnings);
            } else if let Some(reordered) = reordered {
                paragraphs = reordered;
            }
        }

        tracing::debug!(
            page = document_page_number,
            paragraphs = paragraphs.len(),
            raw_content_len = ocr_result.content.len(),
            "OCR page layout classification complete"
        );

        // ~keep Margin filtering uses OCR pixels. Assembly compares paragraph bounds
        // directly with the table bounds, which are already in MediaBox points.
        if let Some(scale) = layout_paragraph_scale {
            detached_mixed_frame::scale_paragraph_geometry(&mut paragraphs, scale);
            self.ocr_page_heights[page_idx] *= scale.1;
        }
        #[cfg(feature = "pdf")]
        {
            self.paragraph_rasters[page_idx] = layout_paragraph_scale
                .is_none()
                .then_some((ocr_layout_width, ocr_layout_height));
        }
        self.all_page_paragraphs[page_idx] = Some(paragraphs);
        self.detached_page_scales[page_idx] = detached_paragraph_scale;
        self.page_ocr_scales[page_idx] = layout_paragraph_scale.map(|_| (1.0, 1.0)).or_else(|| {
            run_page_ocr_scale(
                #[cfg(feature = "pdf")]
                self.lazy_pdf_render_state.as_ref(),
                page_idx,
                (ocr_render_width, ocr_render_height),
            )
        });
        self.pages_text_claimed_by_tables[page_idx] = ocr_doc.ocr_text_claimed_by_tables;
        Ok(MarginFilter {
            #[cfg(feature = "pdf")]
            content: margin_filtered_content,
            #[cfg(feature = "pdf")]
            complete: margin_filter_complete,
        })
    }

    /// Turn the page's read into paragraphs without layout detection.
    #[cfg(not(feature = "layout-detection"))]
    pub(super) fn assemble_plain_paragraphs(
        &mut self,
        slot: &PageSlot<'_>,
        ocr_result: &crate::types::ExtractedDocument,
        detached_paragraph_scale: Option<(f32, f32)>,
    ) -> MarginFilter {
        #[cfg(feature = "pdf")]
        let mut margin_filtered_content: Option<String> = None;
        #[cfg(feature = "pdf")]
        let mut margin_filter_complete = false;
        let &PageSlot { page_idx, encoded, .. } = slot;
        if let Some(ref ocr_doc) = ocr_result.ocr_internal_document {
            let ocr_render_width = encoded.2;
            let ocr_render_height = encoded.3;
            let raster_px = resolved_ocr_layout_dimensions(&ocr_result.metadata, ocr_render_width, ocr_render_height);
            let ocr_layout_height = raster_px.1;
            self.ocr_page_heights[page_idx] = ocr_layout_height as f32;
            let points_per_pixel = detached_paragraph_scale
                .map(|(_, sy)| sy)
                .or(self.points_per_pixel_override)
                .unwrap_or_else(|| {
                    ocr_points_per_pixel(
                        #[cfg(feature = "pdf")]
                        self.lazy_pdf_render_state.as_ref(),
                        page_idx,
                        ocr_layout_height,
                    )
                });
            // `ocr_doc`'s bbox AND ocr_geometry are both still raw OCR raster pixels here
            // (same pure-OCR-route reasoning as `assemble_ocr_page_paragraphs` above).
            let font_size_scale = crate::pdf::structure::adapters::OcrFontSizeScale::uniform(points_per_pixel);
            let assemble = |doc: &crate::types::internal::InternalDocument| {
                crate::pdf::structure::adapters::ocr_doc_to_paragraphs(doc, ocr_layout_height, font_size_scale)
            };
            #[cfg(feature = "pdf")]
            let mut paragraphs = super::half_turn::paragraphs_read_upright(
                ocr_doc,
                (self.page_turns[page_idx] == 180).then_some(raster_px),
                assemble,
            );
            #[cfg(not(feature = "pdf"))]
            let mut paragraphs = assemble(ocr_doc);
            apply_ocr_layout_content_filter(&mut paragraphs, self.config);
            #[cfg(feature = "pdf")]
            {
                let outcome =
                    filter_ocr_paragraphs_by_page_margins(&mut paragraphs, ocr_layout_height as f32, self.page_margins);
                margin_filter_complete = !outcome.missing_geometry;
                if outcome.removed {
                    margin_filtered_content = Some(ocr_paragraphs_plain_text(&paragraphs));
                }
            }
            #[cfg(feature = "pdf")]
            {
                self.paragraph_rasters[page_idx] = Some(raster_px);
            }
            self.all_page_paragraphs[page_idx] = Some(paragraphs);
            self.detached_page_scales[page_idx] = detached_paragraph_scale;
            self.page_ocr_scales[page_idx] = run_page_ocr_scale(
                #[cfg(feature = "pdf")]
                self.lazy_pdf_render_state.as_ref(),
                page_idx,
                (ocr_render_width, ocr_render_height),
            );
            self.pages_text_claimed_by_tables[page_idx] = ocr_doc.ocr_text_claimed_by_tables;
        }
        MarginFilter {
            #[cfg(feature = "pdf")]
            content: margin_filtered_content,
            #[cfg(feature = "pdf")]
            complete: margin_filter_complete,
        }
    }
}
