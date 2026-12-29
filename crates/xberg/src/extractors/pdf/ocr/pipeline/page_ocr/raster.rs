use super::super::*;
use super::*;
use crate::extractors::pdf::ocr::rendering::{EncodedPage, raster_page_from_image};
// rayon's work-stealing pool needs OS threads; wasm32 has none, so the parallel encode
// path below falls back to sequential `.iter()` there. Gate the import to match. ~keep
#[cfg(async_native)]
use crate::core::config::concurrency::ForkSafeCollect as _;
#[cfg(async_native)]
use rayon::prelude::*;

/// A render of a run of the named backend that starts at this batch takes this much longer.
#[cfg(test)]
pub(super) static TEST_SLOW_RENDER: std::sync::Mutex<Option<(&str, usize, std::time::Duration)>> =
    std::sync::Mutex::new(None);

/// Admit the caller's borrowed rasters individually before making any RGB8 copies.
fn admit_caller_rasters(
    slice: &[image::DynamicImage],
    batch_start: usize,
    config: &ExtractionConfig,
) -> crate::Result<Vec<EncodedPage>> {
    let default_security_limits = crate::security::SecurityLimits::default();
    let security_limits = config.security_limits.as_ref().unwrap_or(&default_security_limits);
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
    #[cfg(async_native)]
    {
        slice
            .par_iter()
            .enumerate()
            .map(|(offset, image)| raster_page_from_image(batch_start + offset, image, security_limits))
            .fork_safe_collect()
    }
    #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
    {
        slice
            .iter()
            .enumerate()
            .map(|(offset, image)| raster_page_from_image(batch_start + offset, image, security_limits))
            .collect()
    }
}

/// A stored scan replaces the whole batch. Both later phases index that one-entry set.
#[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
fn substitute_stored_scan(
    encoded: Vec<EncodedPage>,
    stored_scan: Option<&stored_scan_retry::StoredScan>,
) -> Vec<EncodedPage> {
    if let Some(scan) = stored_scan {
        vec![(
            0,
            rendering::PageSource::Png(std::sync::Arc::clone(&scan.data)),
            scan.render.0,
            scan.render.1,
        )]
    } else {
        encoded
    }
}

#[derive(Default)]
struct NativeBatchRender {
    pages: Vec<EncodedPage>,
    raster_dpis: rendering::PageRasterDpis,
    warnings: Vec<crate::types::ProcessingWarning>,
}

/// Render native PDF pages while reserving their raster slots for the batch.
async fn render_native_batch(
    state: &rendering::FullPdfRenderState,
    config: &ExtractionConfig,
    page_range: std::ops::Range<usize>,
    preprocessing_render_dpi: Option<i32>,
    #[cfg(test)] backend_name: &str,
    #[cfg(async_native)] page_permits: &mut crate::extractors::pdf::ocr::page_permits::PageHold,
) -> crate::Result<NativeBatchRender> {
    let (doc, _, page_rotations) = state;
    let default_security_limits = crate::security::SecurityLimits::default();
    let security_limits = config.security_limits.as_ref().unwrap_or(&default_security_limits);
    let render_doc = std::sync::Arc::clone(doc);
    let page_rotations = page_rotations.clone();
    let limits = security_limits.clone();
    let images_config = config.images.clone();
    let cancel_token = config.runtime.cancel_token.clone();
    let wait_token = cancel_token.clone();
    #[cfg(test)]
    let delay = TEST_SLOW_RENDER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .filter(|(name, start, _)| *name == backend_name && *start == page_range.start)
        .map(|(_, _, delay)| delay);
    #[cfg(async_native)]
    {
        *page_permits = crate::extractors::pdf::ocr::page_permits::page_raster_pool(config)
            .acquire(page_range.end - page_range.start, wait_token.as_ref())
            .await?;
    }
    // A worker still finishing after cancellation must keep its own permit reference.
    #[cfg(async_native)]
    let hold = page_permits.clone();
    #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
    let hold = None::<()>;
    let ((pages, raster_dpis), warnings, _hold) =
        crate::extractors::pdf::spawn_pdf_blocking_until_stopped(wait_token.as_ref(), move || {
            #[cfg(test)]
            if let Some(delay) = delay {
                std::thread::sleep(delay);
            }
            let mut warnings = Vec::new();
            render_full_pdf_ocr_batch_with_dpi(
                &render_doc,
                &page_rotations,
                page_range,
                &limits,
                images_config.as_ref(),
                preprocessing_render_dpi,
                &mut warnings,
            )
            .map(|rendered| (rendered, warnings, hold))
        })
        .await?;
    Ok(NativeBatchRender {
        pages,
        raster_dpis,
        warnings,
    })
}

impl<'a> PageOcrContext<'a> {
    /// Render this batch's pages, or encode the caller's own images, and report their bytes.
    /// Keep raster permits with the batch until its consumers have finished.
    pub(super) async fn render_batch(mut self, batch_start: usize) -> OcrRunResult<(Self, RenderedBatch<'a>)> {
        let batch_end = (batch_start + self.batch_size).min(self.total_pages);
        #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let mut page_permits = None;

        #[allow(unused_variables)]
        let (batch_slice, encoded) = if self.has_stored_scan {
            (None, Vec::new())
        } else if let Some(imgs) = self.images {
            let slice = &imgs[batch_start..batch_end];
            let encoded = admit_caller_rasters(slice, batch_start, self.config)?;
            (Some(Cow::Borrowed(slice)), encoded)
        } else {
            let encoded = {
                let state = self
                    .lazy_pdf_render_state
                    .as_ref()
                    .ok_or_else(|| crate::XbergError::Parsing {
                        message: "PDF content is required for OCR rendering but was not provided".to_string(),
                        source: None,
                    })?;
                let rendered = render_native_batch(
                    state,
                    self.config,
                    batch_start..batch_end,
                    self.preprocessing_render_dpi,
                    #[cfg(test)]
                    self.backend_name.as_str(),
                    #[cfg(async_native)]
                    &mut page_permits,
                )
                .await;
                let NativeBatchRender {
                    pages,
                    raster_dpis: batch_raster_dpis,
                    warnings,
                } = match rendered {
                    Ok(rendered) => rendered,
                    // The time limit interrupted the render of a whole-document run: the batch
                    // loop records its pages as unread. ~keep
                    #[cfg(async_native)]
                    Err(crate::XbergError::Timeout { .. })
                        if document_page_loop_token(self.config, self.content, self.detached_page.is_some())
                            .is_some() =>
                    {
                        Default::default()
                    }
                    Err(error) => {
                        #[cfg(ocr_native)]
                        let (doc, _, _) = state;
                        #[cfg(ocr_native)]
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
            (None::<Cow<'_, [image::DynamicImage]>>, encoded)
        };

        #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
        let encoded = substitute_stored_scan(encoded, self.stored_scan);

        let batch = RenderedBatch {
            slice: batch_slice,
            encoded,
            #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
            _page_permits: page_permits,
        };
        Ok((self, batch))
    }
}
