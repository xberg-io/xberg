//! Phases that place one page read in the page's frame and collect what it carries.

// Which bindings and imports a phase reads differs per build. ~keep
#![allow(unused_mut, unused_imports, unused_variables)]

use super::super::*;
use super::*;
use std::sync::Arc;

/// Where [`PageOcrContext::place_read`] put a page read.
pub(super) struct PagePlacement {
    /// Whether the read's tables are already in the render frame the page owner scales to points.
    #[cfg(feature = "pdf")]
    tables_in_render: bool,
    /// The page size in points when the renderer certified the raster as the page frame.
    #[cfg(feature = "pdf")]
    pub(super) layout_page_points: Option<(f32, f32)>,
}

impl PageOcrContext<'_> {
    /// Record the read's metadata and place its tables and document in the page's frame.
    pub(super) fn place_read(
        &mut self,
        slot: &PageSlot<'_>,
        reads: &mut BatchReads,
        ocr_result: &mut crate::types::ExtractedDocument,
    ) -> OcrRunResult<PagePlacement> {
        let &PageSlot {
            offset,
            page_idx,
            document_page_idx,
            document_page_number,
            encoded,
            ..
        } = slot;
        let base_ocr_config = self.resolved_ocr_config.as_ref();
        #[cfg(feature = "pdf")]
        let external_image_page_dimensions: Option<&[(f32, f32)]> = self
            .external_image_page_geometry
            .as_ref()
            .map(|geometry| geometry.dimensions_pt.as_slice());
        if let Some(psm) = effective_tesseract_psm(self.config.plugins(), &ocr_result.metadata, &self.backend_name) {
            self.page_segmentation_modes.insert(document_page_number, psm);
        }
        if let Some(metadata) = ocr_result.metadata.image_preprocessing.clone() {
            self.preprocessing_by_page.insert(document_page_number, metadata);
        }
        crate::core::diagnostics::dedup_extend_warnings(
            &mut self.backend_page_warnings,
            std::mem::take(&mut ocr_result.processing_warnings),
        );
        // ~keep Whether a detached-stage normalizer below already put this page's backend
        // tables in the render frame the page owner scales to points.
        #[cfg(feature = "pdf")]
        #[cfg_attr(
            not(all(feature = "ocr", not(target_arch = "wasm32"))),
            expect(unused_mut, reason = "only the Tesseract normalizers below set it")
        )]
        let mut tables_in_render = false;
        #[cfg(feature = "pdf")]
        {
            let (correction_degrees, upright_width, upright_height) = reads.upright_correction[offset];
            #[cfg(all(auto_rotate, feature = "ocr", not(target_arch = "wasm32")))]
            let normalize_recovered_table = self.xobject_document.is_some()
                && (self.orientation_retry.is_some() || base_ocr_config.auto_rotate == Some(true))
                && !ocr_result.tables.is_empty()
                && super::document::resolved_ocr_correction_degrees(&ocr_result.metadata)
                    .is_some_and(|angle| angle != 0);
            self.page_turns[page_idx] = super::half_turn::read_turn(
                correction_degrees,
                super::document::resolved_ocr_correction_degrees(&ocr_result.metadata),
            );
            undo_upright_raster_correction(ocr_result, correction_degrees, upright_width, upright_height);
            #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
            if let Some(scan) = self.stored_scan {
                stored_scan_retry::place_in_render_frame(ocr_result, scan)?;
            }
            let render = (encoded.2, encoded.3);
            let normalized_raw = (self.xobject_document.is_some() || self.lazy_pdf_render_state.is_some())
                && raw_workspace_geometry::normalize(ocr_result, render, matches!(correction_degrees, 90 | 270));
            #[cfg(all(auto_rotate, feature = "ocr", not(target_arch = "wasm32")))]
            if normalize_recovered_table && !normalized_raw {
                // The detached stage's owner will place raw tables using the render raster. ~keep
                tables_in_render = super::orientation_retry::scale_recovered_table_to_raster(ocr_result, render);
            }
            #[cfg(not(all(auto_rotate, feature = "ocr", not(target_arch = "wasm32"))))]
            let _ = normalized_raw;
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            if self.detached_page.is_some()
                && self.can_retry_orientation
                && !self.has_stored_scan
                && self.total_pages == 1
                && ocr_result.document.is_none()
                && ocr_result.formulas.is_empty()
                && ocr_result.ocr_internal_document.as_ref().is_some_and(|doc| {
                    doc.ocr_text_claimed_by_tables && doc.elements.is_empty() && doc.tables.is_empty()
                })
                && let Some(processed) = super::document::processed_ocr_layout_dimensions(&ocr_result.metadata)
            {
                // The raw path rewrites the processed dimensions to render size. The certified
                // orientation path already rescales its tables but leaves the text frame alone. ~keep
                #[cfg(auto_rotate)]
                let processed = if normalize_recovered_table { render } else { processed };
                self.detached_table_pair = crate::types::tables::edit_tables(&mut ocr_result.tables, |tables| {
                    detached_table_pair::normalize(tables, processed, render)
                });
                tables_in_render |= self.detached_table_pair;
            }
        }
        #[cfg(feature = "layout-detection")]
        let _height = encoded.3;

        self.accumulated_llm_usage.append(&mut ocr_result.llm_usage);

        // ~keep Only the renderer can certify the page frame. Aspect ratio alone
        // cannot distinguish a display-oriented raster from an aligned raster.
        #[cfg(feature = "pdf")]
        let layout_page_points = external_image_page_dimensions
            .filter(|_| {
                self.xobject_document.is_none()
                    && self
                        .page_ocr_hints
                        .as_ref()
                        .and_then(|hints| hints.layout_rasters_in_page_frame.as_deref())
                        .and_then(|pages| pages.get(page_idx))
                        .copied()
                        .unwrap_or(false)
            })
            .and_then(|dimensions| dimensions.get(page_idx).copied())
            .filter(|&(width, height)| width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0);
        // The band pass of a margin-only page asks which OCR rows read only glyph ink of the text layer. The
        // word boxes of the hOCR read are fractions of the whole page raster: the undo above cleared them
        // from a read that was turned back, and a page with raw margins is not read from that raster. ~keep
        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        if let Some(document) = ocr_result.ocr_internal_document.as_ref()
            && let Some(pdf) = self
                .detached_page
                .map(|source| source.document)
                .or_else(|| self.lazy_pdf_render_state.as_ref().map(|(pdf, _, _)| pdf.as_ref()))
        {
            let band_kept = self
                .page_ocr_hints
                .as_ref()
                .map_or(&[][..], |hints| hints.band_kept.as_slice());
            let rows = super::native_word_coverage::redrawn_rows_of_read(
                (pdf, document_page_idx),
                (band_kept, document_page_number),
                self.config.pdf_options.as_ref(),
                &document.ocr_word_lines,
                super::hidden_layer::preview_byte_limit(self.config),
                &|| {
                    self.config
                        .runtime
                        .cancel_token
                        .as_ref()
                        .is_some_and(|token| token.is_cancelled())
                },
            );
            if !rows.is_empty() {
                reads.band_redrawn_rows.insert(document_page_number, rows);
            }
        }
        let has_ocr_structure = crate::extraction::derive::has_ocr_structure(ocr_result);
        if let Some(document) = ocr_result.ocr_internal_document.as_mut().filter(|_| has_ocr_structure) {
            let (width, height) = resolved_ocr_layout_dimensions(&ocr_result.metadata, encoded.2, encoded.3);
            let outcome =
                super::document::filter_structured_ocr_page_by_page_margins(document, height as f32, self.page_margins);
            if outcome.removed {
                ocr_result.content = crate::rendering::render_plain(document);
            }
            if outcome.missing_geometry {
                crate::core::diagnostics::push_warning_deduped(
                    &mut self.margin_filter_warnings,
                    ocr_margin_filter_capability_warning(),
                );
            }
            let mut document = document.clone();
            use super::document::PublicOcrOutputFrame;
            let frame = if let Some((pdf, _, _)) = self.lazy_pdf_render_state.as_ref() {
                PublicOcrOutputFrame::PdfPage {
                    raster: (width, height),
                    page_box: PageBoxPt::from_pdf(pdf, page_idx),
                }
            } else if self.xobject_document.is_some() {
                // ~keep A detached stage has no PDF bytes/lazy render state, but its
                // explicit PDF owner still requires the canonical bottom-left
                // raster frame. build_pipeline_ocr_page_document scales it once.
                PublicOcrOutputFrame::PdfRaster {
                    processed: (width, height),
                    raster: (encoded.2, encoded.3),
                }
            } else if let Some(points) = layout_page_points {
                PublicOcrOutputFrame::PdfPage {
                    raster: (width, height),
                    page_box: PageBoxPt::from_size(points),
                }
            } else {
                PublicOcrOutputFrame::ImagePixels
            };
            super::document::place_public_ocr_bboxes(&mut document, frame);
            super::document::normalize_mixed_ocr_document_page(&mut document, document_page_number);
            self.public_ocr_pages.insert(document_page_number, document);
        }
        Ok(PagePlacement {
            #[cfg(feature = "pdf")]
            tables_in_render,
            #[cfg(feature = "pdf")]
            layout_page_points,
        })
    }

    /// Move the page's tables, elements and formulas into the run, and return the factor that places
    /// its paragraphs in the render frame.
    pub(super) async fn collect_page_payload(
        &mut self,
        slot: &PageSlot<'_>,
        reads: &BatchReads,
        ocr_result: &mut crate::types::ExtractedDocument,
        placement: PagePlacement,
    ) -> OcrRunResult<Option<(f32, f32)>> {
        #[cfg(feature = "pdf")]
        let PagePlacement {
            tables_in_render,
            layout_page_points,
        } = placement;
        let &PageSlot {
            offset,
            page_idx,
            document_page_idx,
            document_page_number,
            encoded,
            ..
        } = slot;
        let base_ocr_config = self.resolved_ocr_config.as_ref();
        // An upright, scale-only stock table is kept by implicit orientation selection.
        // Preserve its source dimensions for paragraphs while putting the table in the detached owner's render frame.
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let detached_paragraph_scale = if reads.detached_frames[offset]
            && !self.tall_source_used
            && detached_mixed_frame::stock_mixed_read(ocr_result)
            && let Some(source) = self.detached_page
        {
            detached_mixed_frame::place_table_in_render(
                ocr_result,
                (encoded.2, encoded.3),
                page_dimensions_pt(source.document, document_page_idx),
            )
        } else {
            None
        };
        #[cfg(not(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        )))]
        let detached_paragraph_scale: Option<(f32, f32)> = None;
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let tables_in_render = tables_in_render || detached_paragraph_scale.is_some();
        let mut backend_tables = crate::types::tables::into_owned_tables(std::mem::take(&mut ocr_result.tables));
        for table in &mut backend_tables {
            table.page_number = document_page_number;
        }
        #[cfg(feature = "pdf")]
        if self.xobject_document.is_some() && !tables_in_render {
            // ~keep The detached page owner scales table rectangles from the render raster
            // (`build_pipeline_ocr_page_document`), but recognition may have read a resampled
            // image (GH#1895): bring the rectangles from that frame to the render's.
            let render = (encoded.2, encoded.3);
            let processed = resolved_ocr_layout_dimensions(&ocr_result.metadata, render.0, render.1);
            detached_mixed_frame::scale_tables_into_render(&mut backend_tables, processed, render);
        }
        #[cfg(feature = "pdf")]
        let table_page_box = if let Some((pdf, _, _)) = self.lazy_pdf_render_state.as_ref() {
            Some(PageBoxPt::from_pdf(pdf, page_idx))
        } else {
            layout_page_points.map(PageBoxPt::from_size)
        };
        #[cfg(feature = "pdf")]
        if let Some(page_box) = table_page_box {
            // ~keep A backend table's rect is in the pixel space the backend OCR'd, which
            // preprocessing may have resized away from the render raster -- Tesseract
            // normalizes to `target_dpi` by default. Passing the render dims here scaled
            // every TSV table's page-space bbox by the processed/render ratio, while the
            // formula bbox eleven lines below already resolved the same dims from metadata
            // (xberg-io/xberg#1813).
            let (table_px_width, table_px_height) =
                resolved_ocr_layout_dimensions(&ocr_result.metadata, encoded.2, encoded.3);
            rescale_ocr_bboxes_to_page_box(None, &mut backend_tables, table_px_width, table_px_height, page_box);
        }
        self.collected_tables.append(&mut backend_tables);

        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        if self.page_rotation_override != 0
            || !reads.paint_frames[offset]
            || self.tall_source_used
            || self.pages_with_recovered_xobject_payload[page_idx]
        {
            self.background_noise.remove(&page_idx);
        }

        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        if reads.paint_frames[offset]
            && !self.tall_source_used
            && !self.pages_with_recovered_xobject_payload[page_idx]
            && ocr_result.tables.is_empty()
            && let Some((pdf, _, _)) = self.lazy_pdf_render_state.as_ref()
            && let Some(planned) = self.paint_work.probe_page(|work| {
                super::symbol_noise_lines::paint::plan(
                    pdf,
                    document_page_idx,
                    ocr_result,
                    self.config,
                    &self.ocr_config_owned,
                    work,
                )
            })
            && let Some(retained) = planned
                .verify(
                    Arc::clone(pdf),
                    self.config,
                    &self.ocr_config_owned,
                    &mut self.backend_page_warnings,
                )
                .await
        {
            self.paint_retention.insert(page_idx, retained);
        }

        if !ocr_result.ocr_elements.is_empty() {
            let elems = &mut ocr_result.ocr_elements;
            #[cfg(feature = "pdf")]
            let public_elements = {
                let (_, layout_height) = resolved_ocr_layout_dimensions(&ocr_result.metadata, encoded.2, encoded.3);
                let (public_elements, outcome) = public_ocr_elements_for_pdf_page(
                    elems,
                    base_ocr_config,
                    document_page_number,
                    layout_height,
                    self.page_margins,
                );
                if outcome.missing_geometry && !public_elements.is_empty() {
                    crate::core::diagnostics::push_warning_deduped(
                        &mut self.margin_filter_warnings,
                        ocr_margin_filter_capability_warning(),
                    );
                }
                public_elements
            };
            #[cfg(not(feature = "pdf"))]
            let public_elements = {
                for elem in elems.iter_mut() {
                    elem.page_number = document_page_number;
                }
                filter_public_ocr_elements(elems, base_ocr_config)
            };
            self.all_ocr_elements.extend(public_elements);
        }

        for mut formula in std::mem::take(&mut ocr_result.formulas) {
            formula.page = Some(document_page_number);
            #[cfg(feature = "pdf")]
            if let Some((doc, _, _)) = self.lazy_pdf_render_state.as_ref() {
                let (w, h) = (encoded.2, encoded.3);
                formula_bbox_to_page_points(&mut formula, doc, page_idx, Some(&ocr_result.metadata), w, h);
            }
            self.accumulated_formulas.push(formula);
        }
        Ok(detached_paragraph_scale)
    }
}
