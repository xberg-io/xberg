// Which bindings need `mut` differs per build. ~keep
#![allow(unused_mut)]

use super::super::*;
use super::*;
use crate::extractors::pdf::ocr::rendering::{EncodedPage, raster_page_from_image};
// rayon's work-stealing pool needs OS threads; wasm32 has none, so the parallel encode
// path below falls back to sequential `.iter()` there. Gate the import to match. ~keep
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
use crate::core::config::concurrency::ForkSafeCollect as _;
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
use rayon::prelude::*;

/// A render of a run of the named backend that starts at this batch takes this much longer.
#[cfg(test)]
pub(super) static TEST_SLOW_RENDER: std::sync::Mutex<Option<(&str, usize, std::time::Duration)>> =
    std::sync::Mutex::new(None);

impl<'a> PageOcrContext<'a> {
    /// Render this batch's pages, or encode the caller's own images, and report their bytes.
    pub(super) async fn render_batch(mut self, batch_start: usize) -> OcrRunResult<(Self, RenderedBatch<'a>)> {
        let batch = self.render_batch_pages(batch_start).await?;
        Ok((self, batch))
    }

    async fn render_batch_pages(&mut self, batch_start: usize) -> OcrRunResult<RenderedBatch<'a>> {
        let batch_end = (batch_start + self.batch_size).min(self.total_pages);
        #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let mut page_permits = None;

        #[allow(unused_variables)]
        let (batch_slice, encoded) = if self.has_stored_scan {
            (None, Vec::new())
        } else if let Some(imgs) = self.images {
            let slice: Cow<'_, [image::DynamicImage]> = Cow::Borrowed(&imgs[batch_start..batch_end]);
            let default_security_limits = crate::extractors::security::SecurityLimits::default();
            let security_limits = self.config.security_limits.as_ref().unwrap_or(&default_security_limits);
            // One page at a time. `max_content_size` bounds what a single page may cost to
            // render and encode; summing a whole batch against it made that per-image ceiling a
            // function of the thread budget. On the parallel encode path below, five US Letter
            // pages at the default 150 dpi already cross the default limit, so an eight-page
            // batch was refused whole and every page the caller had already rendered was
            // dropped (#1731). Matches the per-page check the mixed native-and-OCR route runs
            // at its own encode step. The batch's own footprint is bounded by `batch_size`,
            // which the thread budget decides; `max_content_size` does not bound it. ~keep
            validate_png_encode_pages_individually(slice.iter(), security_limits)?;
            // The caller's pages stay borrowed, so each raster is a copy of its page's RGB8
            // pixels, admitted exactly as the PNG encode of that page was. ~keep
            #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
            let encoded: crate::Result<Vec<EncodedPage>> = slice
                .par_iter()
                .enumerate()
                .map(|(offset, image)| raster_page_from_image(batch_start + offset, image, security_limits))
                .fork_safe_collect();
            #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
            let encoded: crate::Result<Vec<EncodedPage>> = slice
                .iter()
                .enumerate()
                .map(|(offset, image)| raster_page_from_image(batch_start + offset, image, security_limits))
                .collect();
            (Some(slice), encoded?)
        } else {
            #[cfg(feature = "pdf")]
            let encoded = {
                let (doc, _, page_rotations) =
                    self.lazy_pdf_render_state
                        .as_ref()
                        .ok_or_else(|| crate::XbergError::Parsing {
                            message: "PDF content is required for OCR rendering but was not provided".to_string(),
                            source: None,
                        })?;
                let default_security_limits = crate::extractors::security::SecurityLimits::default();
                let security_limits = self.config.security_limits.as_ref().unwrap_or(&default_security_limits);
                let render_doc = std::sync::Arc::clone(doc);
                let page_rotations = page_rotations.clone();
                let limits = security_limits.clone();
                let images_config = self.config.images.clone();
                let cancel_token = self.config.runtime.cancel_token.clone();
                let preprocessing_render_dpi = self.preprocessing_render_dpi;
                let wait_token = cancel_token.clone();
                #[cfg(test)]
                let delay = TEST_SLOW_RENDER
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .filter(|(name, start, _)| *name == self.backend_name.as_str() && *start == batch_start)
                    .map(|(_, _, delay)| delay);
                let rendered = async {
                    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
                    {
                        page_permits = crate::extractors::pdf::ocr::page_permits::page_raster_pool(self.config)
                            .acquire(batch_end - batch_start, wait_token.as_ref())
                            .await?;
                    }
                    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
                    let hold = page_permits.clone();
                    #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
                    let hold = None::<()>;
                    let (rendered, warnings, _hold) =
                        crate::extractors::pdf::spawn_pdf_blocking_until_stopped(wait_token.as_ref(), move || {
                            #[cfg(test)]
                            if let Some(delay) = delay {
                                std::thread::sleep(delay);
                            }
                            let mut warnings = Vec::new();
                            render_full_pdf_ocr_batch_with_dpi(
                                &render_doc,
                                &page_rotations,
                                batch_start..batch_end,
                                &limits,
                                images_config.as_ref(),
                                preprocessing_render_dpi,
                                &mut warnings,
                            )
                            .map(|rendered| (rendered, warnings, hold))
                        })
                        .await?;
                    Ok::<_, crate::XbergError>((rendered, warnings))
                }
                .await;
                let ((pages, batch_raster_dpis), warnings) = match rendered {
                    Ok(rendered) => rendered,
                    // The time limit interrupted the render of a whole-document run: the batch
                    // loop records its pages as unread. ~keep
                    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
                    Err(crate::XbergError::Timeout { .. })
                        if document_page_loop_token(self.config, self.content, self.detached_page.is_some())
                            .is_some() =>
                    {
                        Default::default()
                    }
                    Err(error) => {
                        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
                        let error = diagnose_djot_budget_refusal(
                            error,
                            doc,
                            self.config,
                            &self.backend,
                            &self.ocr_config_owned,
                            &mut self.xobject_recovery_budget,
                        )
                        .await?;
                        return Err(error.into());
                    }
                };
                crate::core::diagnostics::dedup_extend_warnings(&mut self.render_warnings, warnings);
                self.raster_dpis.extend(batch_raster_dpis);
                pages
            };
            #[cfg(not(feature = "pdf"))]
            let encoded: Vec<EncodedPage> = Vec::new();
            (None::<Cow<'_, [image::DynamicImage]>>, encoded)
        };

        // A stored scan is this batch's whole read, so substitute it here: the read and page
        // phases both index this one-entry set, never the render the substitution replaced. ~keep
        #[cfg(all(paddle_ocr, feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
        let encoded = if let Some(scan) = self.stored_scan {
            vec![(
                0,
                rendering::PageSource::Png(std::sync::Arc::clone(&scan.data)),
                scan.render.0,
                scan.render.1,
            )]
        } else {
            encoded
        };
        Ok(RenderedBatch {
            slice: batch_slice,
            encoded,
            #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            _page_permits: page_permits,
        })
    }
}
