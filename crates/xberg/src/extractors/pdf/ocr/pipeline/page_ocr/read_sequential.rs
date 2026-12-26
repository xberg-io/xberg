//! The sequential read route, for targets without OS threads.

// Which bindings and imports a phase reads differs per build. ~keep
#![allow(unused_mut, unused_imports, unused_variables)]

use super::super::*;
use super::*;
impl PageOcrContext<'_> {
    /// Read the batch's pages one after another.
    pub(super) async fn read_pages_in_order(
        &mut self,
        batch_start: usize,
        rendered: &RenderedBatch<'_>,
        reads: &mut BatchReads,
    ) -> OcrRunResult<()> {
        let batch_slice = rendered.slice.as_deref();
        for (page_idx, image_data, width, height) in rendered.encoded.as_slice() {
            let PageReadHints {
                page_rotation_degrees,
                source_dpi,
                whole_page_raster,
                prefer_single_block,
            } = self.page_read_hints(page_idx, width, height);
            let config_for_page = ocr_config_with_page_rotation_hint(
                self.config.plugins(),
                &self.ocr_config_owned,
                page_rotation_degrees,
                source_dpi,
                whole_page_raster,
                prefer_single_block,
                self.has_layout_detections,
            );
            let mut config_for_page = crate::core::config::ocr::with_page_number_hint(
                self.config.plugins(),
                &config_for_page,
                u32::try_from(self.page_index_offset + *page_idx + 1).unwrap_or(u32::MAX),
            );
            self.config
                .stamp_ocr_call_allowance(config_for_page.to_mut(), self.page_index_offset + *page_idx);
            #[cfg(feature = "pdf")]
            let (upright_data, upright_width, upright_height, correction_degrees) = upright_raster_for_backend(
                image_data,
                *width,
                *height,
                page_rotation_degrees,
                self.orientation_handling,
                self.config.security_limits.as_ref(),
            )?;
            #[cfg(not(feature = "pdf"))]
            let (upright_data, upright_width, upright_height, correction_degrees) =
                (image_data.clone(), *width, *height, 0u32);
            // Route token cancellation through the same terminal result check as backend cancellation. ~keep
            let ocr_result = if self
                .config
                .runtime
                .cancel_token
                .as_ref()
                .is_some_and(|t| t.is_cancelled())
            {
                Err(crate::XbergError::Cancelled)
            } else {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    async {
                        let retained_pixels = batch_slice
                            .as_ref()
                            .and_then(|images| images.get(*page_idx - batch_start))
                            .map_or(0, |image| image.as_bytes().len());
                        let retained = retained_ocr_source_bytes(image_data, &upright_data, retained_pixels);
                        let (original, effective) = crate::extractors::image::reserve_retained_ocr_raster(
                            self.config.plugins(),
                            &self.backend,
                            (
                                self.config
                                    .ocr_for_page(&self.ocr_config_owned, self.page_index_offset + *page_idx),
                                config_for_page.as_ref().clone(),
                            ),
                            retained,
                        )?;
                        crate::extractors::image::process_whole_page_ocr_with_sparse_retry(
                            self.config.plugins(),
                            &self.backend,
                            upright_data.ocr_page(),
                            &original,
                            &effective,
                            crate::extractors::image::SparseRetryPolicy {
                                whole_page_raster,
                                allow_standard_retry: false,
                            },
                            self.config.runtime.cancel_token.as_ref(),
                        )
                        .await
                    }
                    .await
                }
                #[cfg(target_arch = "wasm32")]
                {
                    self.backend
                        .process_image(upright_data.png()?.as_slice(), config_for_page.as_ref())
                        .await
                }
            };
            if matches!(&ocr_result, Err(crate::XbergError::Cancelled)) {
                return Err(crate::XbergError::Cancelled.into());
            }
            crate::engine::seams::emit_ocr_page(
                self.page_index_offset + *page_idx + 1,
                self.progress_total_pages,
                self.backend_name.as_str(),
            );
            reads.upright_correction[page_idx - batch_start] = (correction_degrees, upright_width, upright_height);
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
        }
        Ok(())
    }
}
