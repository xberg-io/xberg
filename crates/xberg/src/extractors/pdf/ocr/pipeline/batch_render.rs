//! The images that the reads of one batch of pages get.

use super::super::rendering::{
    PageLook, PageRasterDpis, PageWarnings, admit_render_pages, render_selected_pages_with_image_config,
};
use super::MixedOcrContext;

/// The rendered pages of a batch, the pages that did not render, and the density of each raster.
type BatchImages = (
    Vec<(usize, image::DynamicImage)>,
    Vec<(usize, crate::XbergError)>,
    PageRasterDpis,
);

impl MixedOcrContext<'_> {
    /// The images of `batch`. A page that only the measure of uncovered marks adds and that needs more render
    /// work than its limit is left out with its warnings: it is neither read nor a failure.
    pub(super) async fn batch_images(
        &self,
        batch: &[usize],
        security_limits: &crate::extractors::security::SecurityLimits,
    ) -> crate::Result<BatchImages> {
        let work = self.config.runtime.added_page_work.as_deref();
        let pages = work.map_or_else(|| batch.to_vec(), |work| work.start_batch(batch));
        let (anew, mut images) = self.prepared_images(pages);
        let mut warnings = PageWarnings::new();
        if !anew.is_empty() {
            let (rendered, page_warnings) = self.render_batch_pages(&anew, security_limits).await?;
            images.0.extend(rendered.0);
            images.0.sort_by_key(|(page, _)| *page);
            images.1.extend(rendered.1);
            images.2 = rendered.2;
            warnings = page_warnings;
        }
        if let Some(work) = work {
            work.settle_batch(batch);
            images.0.retain(|(page, _)| !work.is_stopped(*page));
            images.1.retain(|(page, _)| !work.is_stopped(*page));
            images.2.retain(|page, _| !work.is_stopped(*page));
            warnings.retain(|(page, _)| !work.is_stopped(*page));
        }
        let warnings = warnings.into_iter().flat_map(|(_, warnings)| warnings).collect();
        self.config.runtime.record_render_warnings(warnings);
        Ok(images)
    }

    /// Splits `pages` into those to render and the images that the layout pass made of the others. A layout raster
    /// paints the native glyphs of a textless page, and no layout render of an added page reports a failure.
    fn prepared_images(&self, pages: Vec<usize>) -> (Vec<usize>, BatchImages) {
        #[cfg(feature = "layout-detection")]
        if let Some(images) = self.layout_images_for_mixed() {
            let work = self.config.runtime.added_page_work.as_ref();
            let (anew, painted): (Vec<usize>, Vec<usize>) = pages.into_iter().partition(|&idx| {
                self.pages.textless.contains(&(idx as u32 + 1)) || work.is_some_and(|work| work.limits(idx))
            });
            let mut page_images = Vec::with_capacity(anew.len() + painted.len());
            let mut render_failures = Vec::new();
            for page_idx in painted {
                match images.get(page_idx) {
                    Some(image) => page_images.push((page_idx, image.clone())),
                    None => render_failures.push((
                        page_idx,
                        crate::XbergError::Ocr {
                            message: format!("prepared layout image missing for page {}", page_idx + 1),
                            source: None,
                        },
                    )),
                }
            }
            return (anew, (page_images, render_failures, PageRasterDpis::new()));
        }
        (pages, Default::default())
    }

    /// Takes the pages that the batches left out from the pages of the run.
    pub(super) fn leave_out_stopped_pages(&mut self) {
        if let Some(work) = self.config.runtime.added_page_work.as_deref() {
            self.page_indices.retain(|&page| !work.is_stopped(page));
        }
    }

    /// Admit and render this batch's pages for OCR. With a runtime, the blocking admission hook
    /// and rasterization run off the extraction task so the time limit can stop waiting for them.
    /// A page that only the measure of uncovered marks adds is rendered without its native glyphs, so
    /// the read cannot hold them a second time.
    async fn render_batch_pages(
        &self,
        render_pages: &[usize],
        security_limits: &crate::extractors::security::SecurityLimits,
    ) -> crate::Result<(BatchImages, PageWarnings)> {
        #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
        {
            let render_doc = std::sync::Arc::clone(&self.render_doc);
            let page_rotations = self.page_rotations.clone();
            let pages = render_pages.to_vec();
            let limits = security_limits.clone();
            let preprocessing_render_dpi = self.preprocessing_render_dpi;
            let admission_hook = self.config.runtime.render_admission_hook.clone();
            let images_configs: ahash::AHashMap<usize, Option<crate::core::config::ImageExtractionConfig>> = pages
                .iter()
                .map(|&idx| (idx, self.images_for_page(idx).cloned()))
                .collect();
            let textless = self.pages.textless.to_vec();
            let token = self.config.runtime.cancel_token.clone();
            let wait_token = token.clone();
            let hold = self.page_hold.clone();
            let (rendered, warnings, _hold) =
                crate::extractors::pdf::spawn_pdf_blocking_until_stopped(wait_token.as_ref(), move || {
                    let images_config = |idx: usize| images_configs.get(&idx).and_then(Option::as_ref);
                    let mut warnings = Vec::new();
                    let admitted_pages = admit_render_pages(
                        &render_doc,
                        &pages,
                        &limits,
                        images_config,
                        preprocessing_render_dpi,
                        admission_hook.as_ref(),
                    );
                    crate::extractors::pdf::check_pdf_blocking_stop(token.as_ref())?;
                    let rendered = render_selected_pages_with_image_config(
                        &render_doc,
                        &page_rotations,
                        &admitted_pages,
                        &limits,
                        |idx| PageLook {
                            images_config: images_config(idx),
                            text_ink: !textless.contains(&(idx as u32 + 1)),
                        },
                        preprocessing_render_dpi,
                        &mut warnings,
                    );
                    Ok((rendered, warnings, hold))
                })
                .await?;
            Ok((rendered, warnings))
        }
        #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
        {
            let admitted_pages = admit_render_pages(
                &self.render_doc,
                render_pages,
                security_limits,
                |idx| self.images_for_page(idx),
                self.preprocessing_render_dpi,
                self.config.runtime.render_admission_hook.as_ref(),
            );
            let mut warnings = Vec::new();
            let rendered = render_selected_pages_with_image_config(
                &self.render_doc,
                &self.page_rotations,
                &admitted_pages,
                security_limits,
                |idx| PageLook {
                    images_config: self.images_for_page(idx),
                    text_ink: !self.pages.textless.contains(&(idx as u32 + 1)),
                },
                self.preprocessing_render_dpi,
                &mut warnings,
            );
            Ok((rendered, warnings))
        }
    }
}
