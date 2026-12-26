//! The per-page preparation of a parallel backend read.

// Which bindings and imports a phase reads differs per build. ~keep
#![allow(unused_mut, unused_imports, unused_variables)]

use super::super::*;
use super::*;
use std::sync::Arc;

/// Everything one page's backend read owns.
pub(super) struct PageReadTask {
    pub(super) idx: usize,
    pub(super) correction_degrees: u32,
    pub(super) upright_width: u32,
    pub(super) upright_height: u32,
    pub(super) cancel_token: Option<crate::cancellation::CancellationToken>,
    pub(super) plugins: std::sync::Arc<crate::plugins::set::PluginSet>,
    pub(super) backend_clone: std::sync::Arc<dyn crate::plugins::OcrBackend>,
    pub(super) original_config: crate::core::config::OcrConfig,
    pub(super) config_clone: crate::core::config::OcrConfig,
    pub(super) retained_source_bytes: usize,
    pub(super) upright_data: super::rendering::PageSource,
    pub(super) whole_page_raster: bool,
    pub(super) page_index_offset: usize,
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    pub(super) retry: Option<(
        std::sync::Arc<super::orientation_retry::OrientationRetry>,
        crate::extractors::image::OcrPage,
    )>,
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    pub(super) recognition_recovery: super::orientation_retry::RecognitionRecovery,
    #[cfg(feature = "ocr")]
    pub(super) caption_raster: Option<(
        crate::extractors::image::OcrPage,
        crate::extractors::security::SecurityLimits,
    )>,
    #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
    pub(super) ordered_raster: Option<(u32, u32, usize)>,
    #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
    pub(super) observe_detached_frame: bool,
    #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
    pub(super) observe_paint_frame: bool,
    #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
    pub(super) observe_number_frame: bool,
    #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
    pub(super) probe_reads: Option<std::sync::Arc<super::read_reuse::ProbeReads>>,
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    pub(super) certified_background: bool,
    #[cfg(all(
        feature = "pdf",
        feature = "ocr",
        feature = "layout-detection",
        not(target_arch = "wasm32")
    ))]
    pub(super) column_raster: Option<crate::extractors::image::OcrPage>,
}

impl PageOcrContext<'_> {
    /// Resolve the configs, the upright raster and the evidence requests of one page's read.
    pub(super) fn prepare_page_read(
        &mut self,
        batch_start: usize,
        page: &super::rendering::EncodedPage,
        batch_slice: Option<&[image::DynamicImage]>,
    ) -> OcrRunResult<PageReadTask> {
        let (page_idx, image_data, width, height) = page;
        let idx = *page_idx;
        let cancel_token = self.config.runtime.cancel_token.clone();
        if cancel_token.as_ref().is_some_and(|token| token.is_cancelled()) {
            return Err(crate::XbergError::Cancelled.into());
        }
        let backend_clone = std::sync::Arc::clone(&self.backend);
        let PageReadHints {
            page_rotation_degrees,
            source_dpi,
            whole_page_raster,
            prefer_single_block,
        } = self.page_read_hints(page_idx, width, height);
        let base_ocr_config = self.resolved_ocr_config.as_ref();
        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        let forced_layout_frames: Option<&[bool]> = self
            .page_ocr_hints
            .as_ref()
            .filter(|_| {
                self.config.ocr_mode.forces_all() && self.has_layout_detections && base_ocr_config.auto_rotate.is_none()
            })
            .and_then(|hints| hints.layout_rasters_in_page_frame.as_deref());
        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        let detached_number_source = self
            .page_ocr_hints
            .as_ref()
            .and_then(|hints| hints.number_source.as_ref());
        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        let number_config = detached_number_source.map_or(self.config, |source| &source.config);
        let mut config_clone = ocr_config_with_page_rotation_hint(
            self.config.plugins(),
            &self.ocr_config_owned,
            page_rotation_degrees,
            source_dpi,
            whole_page_raster,
            prefer_single_block,
            self.has_layout_detections,
        )
        .into_owned();
        crate::core::config::ocr::stamp_page_number_hint(
            self.config.plugins(),
            &mut config_clone,
            u32::try_from(self.page_index_offset + *page_idx + 1).unwrap_or(u32::MAX),
        );
        self.config
            .stamp_ocr_call_allowance(&mut config_clone, self.page_index_offset + *page_idx);
        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        let (config_clone, observe_number_frame) =
            if self.config.plugins().ocr().read().is_builtin_tesseract(&self.backend) {
                super::number_recovery::prepare_read(
                    config_clone,
                    number_config,
                    self.page_index_offset + *page_idx,
                    if detached_number_source.is_some() {
                        0
                    } else {
                        self.page_index_offset
                    },
                    detached_number_source
                        .and_then(|source| source.layer((self.page_index_offset + *page_idx + 1) as u32))
                        .or_else(|| {
                            self.page_ocr_hints
                                .as_ref()
                                .and_then(|hints| hints.native_layer((self.page_index_offset + *page_idx + 1) as u32))
                        }),
                    &self.number_recovery,
                )
            } else {
                (config_clone, false)
            };
        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        let config_clone = if self.ocr_output_thresholds.prune_symbol_noise_lines
            && self.lazy_pdf_render_state.is_some()
            && !self.has_layout_detections
            && !self.has_stored_scan
            && self.config.plugins().ocr().read().is_builtin_tesseract(&self.backend)
        {
            let mut config = ensure_elements_enabled(&config_clone);
            if let Some(elements) = config.element_config.as_mut() {
                elements.min_confidence = 0.0;
            }
            config
        } else {
            config_clone
        };
        let original_config = self
            .config
            .ocr_for_page(&self.ocr_config_owned, self.page_index_offset + *page_idx);
        // No PDF `/Rotate` is ever known without the `pdf` feature (`page_rotation_degrees`
        // is always `0` above in that build), so there is nothing to correct upright.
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
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        let retry = self
            .orientation_retry
            .as_ref()
            .filter(|_| {
                orientation_retry_page_eligible(
                    whole_page_raster,
                    self.has_layout_detections,
                    forced_layout_frames,
                    *page_idx,
                )
            })
            .map(|retry| (Arc::clone(retry), upright_data.ocr_page()));
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        let mut recognition_recovery = if self.images.is_none() {
            super::orientation_retry::RecognitionRecovery::TableOrProse
        } else {
            self.page_ocr_hints
                .as_ref()
                .and_then(|hints| hints.detached_recognition_recovery)
                .unwrap_or(super::orientation_retry::RecognitionRecovery::Table)
        };
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        if matches!(
            recognition_recovery,
            super::orientation_retry::RecognitionRecovery::MixedPage { .. }
        ) && !self.config.plugins().ocr().read().is_builtin_tesseract(&self.backend)
        {
            recognition_recovery = super::orientation_retry::RecognitionRecovery::Table;
        }
        #[cfg(all(feature = "ocr", feature = "layout-detection", not(target_arch = "wasm32")))]
        if matches!(
            recognition_recovery,
            super::orientation_retry::RecognitionRecovery::Table
        ) && self.tatr_model.is_some()
            && self
                .layout_detections
                .and_then(|pages| pages.get(*page_idx))
                .is_some_and(|page| {
                    page.detections
                        .iter()
                        .any(crate::ocr::layout_assembly::can_recognize_table_region)
                })
        {
            recognition_recovery = super::orientation_retry::RecognitionRecovery::LayoutTable;
        }
        #[cfg(feature = "ocr")]
        let caption_raster =
            (self.capture_caption && retry.is_some() && page_rotation_degrees == 0 && correction_degrees == 0).then(
                || {
                    (
                        upright_data.ocr_page(),
                        super::caption_conversion::proof_limits(self.config, base_ocr_config),
                    )
                },
            );
        let retained_pixels = batch_slice
            .as_ref()
            .and_then(|images| images.get(idx - batch_start))
            .map_or(0, |image| image.as_bytes().len());
        let retained_source_bytes = retained_ocr_source_bytes(image_data, &upright_data, retained_pixels);
        #[cfg(all(feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
        let ordered_raster = (self.try_tall_source
            && super::tall_source::augmentation::supports_run(*height)
            && self.total_pages == 1
            && self.page_index_offset == 0
            && idx == 0
            && correction_degrees == 0
            && self.detached_page.is_none()
            && self.lazy_pdf_render_state.is_some()
            && self
                .config
                .pages
                .as_ref()
                .is_none_or(|pages| !pages.insert_page_markers))
        .then_some((*width, *height, image_data.retained_encoded_bytes()));
        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        let observe_detached_frame = self
            .detached_page
            .is_some_and(|source| detached_mixed_frame::supports(self.config, source.document.page_count().ok()))
            && self.can_retry_orientation
            && !self.has_stored_scan
            && whole_page_raster
            && page_rotation_degrees == 0
            && correction_degrees == 0
            && base_ocr_config.auto_rotate.is_none()
            && base_ocr_config.tesseract_config.is_none()
            && base_ocr_config.preprocessing.is_none()
            && base_ocr_config.tesseract_languages().as_slice() == ["eng"];
        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        let observe_paint_frame = self.ocr_output_thresholds.prune_symbol_noise_lines
            && self.lazy_pdf_render_state.is_some()
            && !self.has_layout_detections
            && !self.has_stored_scan
            && correction_degrees == 0
            && self.config.plugins().ocr().read().is_builtin_tesseract(&self.backend);
        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        let probe_reads = self.page_ocr_hints.as_ref().and_then(|hints| hints.probe_reads.clone());
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "layout-detection",
            not(target_arch = "wasm32")
        ))]
        let column_raster = (whole_page_raster
            && self.progress_total_pages == 1
            && !self.has_stored_scan
            && page_rotation_degrees == 0
            && correction_degrees == 0
            && super::column_retry::request_admits_retry(self.config, base_ocr_config)
            && self.config.plugins().ocr().read().is_builtin_tesseract(&self.backend)
            && self.xobject_document.is_none_or(|pdf| pdf.page_count().ok() == Some(1)))
        .then(|| upright_data.ocr_page());
        let plugins = std::sync::Arc::clone(self.config.plugins());
        Ok(PageReadTask {
            idx,
            correction_degrees,
            upright_width,
            upright_height,
            cancel_token,
            plugins,
            backend_clone,
            original_config,
            config_clone,
            retained_source_bytes,
            upright_data,
            whole_page_raster,
            page_index_offset: self.page_index_offset,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            retry,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            recognition_recovery,
            #[cfg(feature = "ocr")]
            caption_raster,
            #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
            ordered_raster,
            #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
            observe_detached_frame,
            #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
            observe_paint_frame,
            #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
            observe_number_frame,
            #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
            probe_reads,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            certified_background: self.certified_background,
            #[cfg(all(
                feature = "pdf",
                feature = "ocr",
                feature = "layout-detection",
                not(target_arch = "wasm32")
            ))]
            column_raster,
        })
    }
}
