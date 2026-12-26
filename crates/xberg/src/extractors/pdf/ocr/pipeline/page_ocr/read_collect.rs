//! How a finished page read enters the batch.

// Which bindings and imports a phase reads differs per build. ~keep
#![allow(unused_mut, unused_imports, unused_variables)]

use super::super::*;
use super::*;
impl PageOcrContext<'_> {
    /// Fold one finished page read into the batch.
    pub(super) async fn record_page_read(
        &mut self,
        batch_start: usize,
        encoded: &[super::rendering::EncodedPage],
        joined: FinishedPageRead,
        reads: &mut BatchReads,
    ) -> OcrRunResult<()> {
        let base_ocr_config = self.resolved_ocr_config.as_ref();
        let PageRead {
            page_idx,
            correction_degrees,
            upright_width,
            upright_height,
            #[cfg(all(
                feature = "ocr",
                feature = "layout-detection",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            ))]
            column_order,
            result: ocr_result,
            ordered_proof,
            detached_frame_read,
            captured_caption,
            number_frame,
            #[cfg(feature = "ocr")]
            paint_frame,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            background,
        } = joined;
        if matches!(&ocr_result, Err(crate::XbergError::Cancelled)) {
            return Err(crate::XbergError::Cancelled.into());
        }
        #[cfg(not(all(feature = "ocr", feature = "pdf", not(target_arch = "wasm32"))))]
        let _ = (ordered_proof, detached_frame_read, number_frame);
        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        {
            reads.detached_frames[page_idx - batch_start] = detached_frame_read;
            reads.number_frames[page_idx - batch_start] = number_frame;
            reads.paint_frames[page_idx - batch_start] = paint_frame;
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            if let Some(evidence) = background {
                self.background_noise.insert(page_idx, evidence);
            }
        }
        #[cfg(all(
            feature = "ocr",
            feature = "pdf",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let ocr_result = {
            let mut ocr_result = ocr_result;
            if let Some(proof) = ordered_proof {
                self.tall_ordered_primary = Some(proof);
            }
            if self.try_tall_source
                && correction_degrees == 0
                && let Ok(document) = &mut ocr_result
                && let Some(source) = self
                    .lazy_pdf_render_state
                    .as_ref()
                    .map(|(pdf, _, _)| (pdf.as_ref(), page_idx))
                    .or_else(|| {
                        self.xobject_document
                            .map(|pdf| (pdf, self.page_index_offset + page_idx))
                    })
                && !skip_optional_read_at_limit(
                    self.config,
                    self.content,
                    self.detached_page.is_some(),
                    &mut self.page_failure_warnings,
                )
            {
                self.tall_source_used |= super::tall_source::try_replace(
                    document,
                    &self.backend,
                    self.config,
                    &self
                        .config
                        .ocr_for_page(base_ocr_config, self.page_index_offset + page_idx),
                    source,
                    &encoded[page_idx - batch_start],
                )
                .await?;
            } else if let Some(reason) = self.tall_source_unsupported
                && correction_degrees == 0
                && let Ok(document) = &mut ocr_result
                && let Some(source) = self
                    .lazy_pdf_render_state
                    .as_ref()
                    .map(|(pdf, _, _)| (pdf.as_ref(), page_idx))
                    .or_else(|| {
                        self.xobject_document
                            .map(|pdf| (pdf, self.page_index_offset + page_idx))
                    })
            {
                let (_, _, raster_width, raster_height) = &encoded[page_idx - batch_start];
                super::tall_source::note_unrecovered(
                    document,
                    base_ocr_config,
                    source,
                    (*raster_width, *raster_height),
                    super::tall_source::Unrecovered::Config(reason),
                );
            }
            ocr_result
        };
        crate::engine::seams::emit_ocr_page(
            self.page_index_offset + page_idx + 1,
            self.progress_total_pages,
            self.backend_name.as_str(),
        );
        reads.upright_correction[page_idx - batch_start] = (correction_degrees, upright_width, upright_height);
        #[cfg(feature = "ocr")]
        if ocr_result.is_ok() && captured_caption.is_some() {
            self.caption = captured_caption;
        }
        #[cfg(not(feature = "ocr"))]
        let _ = captured_caption;
        #[cfg(all(
            feature = "ocr",
            feature = "layout-detection",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        {
            reads.column_orders[page_idx - batch_start] = column_order;
        }
        match ocr_result {
            Ok(document) => reads.results[page_idx - batch_start] = Some(document),
            Err(error) => {
                let described = describe_page_failure(&error);
                tracing::warn!(
                    page = self.page_index_offset + page_idx + 1,
                    error = %error.pdf_ocr_trace_category(),
                    "OCR backend failed for page"
                );
                reads.errors[page_idx - batch_start] = Some((error, described));
                reads.results[page_idx - batch_start] = Some(crate::types::ExtractedDocument::default());
            }
        }
        Ok(())
    }
}
