// The native and sequential routes share imports, with additional proof fields on OCR builds. ~keep
#![allow(unused_mut, unused_imports, unused_variables)]

use super::super::*;
use super::*;
use std::sync::Arc;
#[cfg(async_native)]
use tokio::task::JoinSet;

/// The original and effective configs of a page's primary read, and the handle its observations come
/// back on. The observer and the orientation retry's capture are for that read alone, so the inputs
/// stay unmarked. `retry` comes with the config the capture is judged by.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn primary_read_configs(
    original: &crate::core::config::OcrConfig,
    effective: &crate::core::config::OcrConfig,
    retry: Option<(
        &super::orientation_retry::OrientationRetry,
        &crate::core::config::OcrConfig,
    )>,
    word_inventory: bool,
    geometry_only: bool,
) -> (
    crate::core::config::OcrConfig,
    crate::core::config::OcrConfig,
    Option<crate::ocr::preprocessing::geometry_evidence::GeometryEvidence>,
) {
    use crate::ocr::preprocessing::geometry_evidence::GeometryEvidence;

    let geometry = if word_inventory {
        Some(GeometryEvidence::with_word_inventory())
    } else {
        geometry_only.then(GeometryEvidence::of_geometry)
    };
    let mut configs = (original.clone(), effective.clone());
    configs.0.read_runtime.geometry.clone_from(&geometry);
    configs.1.read_runtime.geometry.clone_from(&geometry);
    if let Some((retry, config)) = retry {
        retry.capture_primary(config, [&mut configs.0, &mut configs.1]);
    }
    (configs.0, configs.1, geometry)
}

#[cfg(all(async_native, feature = "ocr"))]
type NativePageRead =
    PageRead<super::tall_source::augmentation::PrimaryProof, super::caption_conversion::CaptionRewrite>;
#[cfg(all(async_native, not(feature = "ocr")))]
type NativePageRead = PageRead<(), ()>;
#[cfg(async_native)]
type NativeReadTasks = JoinSet<(NativePageRead, bool)>;

/// Owned inputs transferred to one worker. The batch keeps its raster permits outside this task.
#[cfg(async_native)]
struct NativeReadInput {
    idx: usize,
    #[cfg(feature = "ocr")]
    page_index_offset: usize,
    correction_degrees: u32,
    upright_width: u32,
    upright_height: u32,
    cancel_token: Option<crate::cancellation::CancellationToken>,
    plugins: Arc<crate::plugins::set::PluginSet>,
    backend_clone: Arc<dyn crate::plugins::OcrBackend>,
    original_config: crate::core::config::OcrConfig,
    config_clone: crate::core::config::OcrConfig,
    retained_source_bytes: usize,
    whole_page_raster: bool,
    upright_data: super::rendering::PageSource,
    #[cfg(ocr_native)]
    retry: Option<(
        Arc<super::orientation_retry::OrientationRetry>,
        crate::extractors::image::OcrPage,
    )>,
    #[cfg(ocr_native)]
    recognition_recovery: super::orientation_retry::RecognitionRecovery,
    #[cfg(feature = "ocr")]
    caption_raster: Option<(crate::extractors::image::OcrPage, crate::security::SecurityLimits)>,
    #[cfg(feature = "ocr")]
    ordered_raster: Option<(u32, u32, usize)>,
    #[cfg(feature = "ocr")]
    observe_detached_frame: bool,
    #[cfg(feature = "ocr")]
    observe_number_frame: bool,
    #[cfg(feature = "ocr")]
    observe_paint_frame: bool,
    #[cfg(feature = "ocr")]
    certified_background: bool,
    #[cfg(feature = "ocr")]
    probe_reads: Option<Arc<super::read_reuse::ProbeReads>>,
    #[cfg(all(feature = "ocr", feature = "layout-detection"))]
    column_raster: Option<crate::extractors::image::OcrPage>,
}

#[cfg(async_native)]
impl NativeReadInput {
    async fn read(self) -> NativePageRead {
        let Self {
            idx,
            #[cfg(feature = "ocr")]
            page_index_offset,
            correction_degrees,
            upright_width,
            upright_height,
            cancel_token,
            plugins,
            backend_clone,
            original_config,
            config_clone,
            retained_source_bytes,
            whole_page_raster,
            upright_data,
            #[cfg(ocr_native)]
            retry,
            #[cfg(ocr_native)]
            recognition_recovery,
            #[cfg(feature = "ocr")]
            caption_raster,
            #[cfg(feature = "ocr")]
            ordered_raster,
            #[cfg(feature = "ocr")]
            observe_detached_frame,
            #[cfg(feature = "ocr")]
            observe_number_frame,
            #[cfg(feature = "ocr")]
            observe_paint_frame,
            #[cfg(feature = "ocr")]
            certified_background,
            #[cfg(feature = "ocr")]
            probe_reads,
            #[cfg(all(feature = "ocr", feature = "layout-detection"))]
            column_raster,
        } = self;
        if cancel_token.as_ref().is_some_and(|t| t.is_cancelled()) {
            return PageRead::failed(
                idx,
                correction_degrees,
                (upright_width, upright_height),
                crate::XbergError::Cancelled,
            );
        }
        let (original_config, config_clone) = match crate::extractors::image::reserve_retained_ocr_raster(
            &plugins,
            &backend_clone,
            (original_config, config_clone),
            retained_source_bytes,
        ) {
            Ok(configs) => configs,
            Err(error) => {
                return PageRead::failed(idx, correction_degrees, (upright_width, upright_height), error);
            }
        };
        #[cfg(ocr_native)]
        let primary_config = retry
            .as_ref()
            .and_then(|(retry, _)| retry.primary_config(&config_clone));
        #[cfg(ocr_native)]
        let read_config = primary_config.as_ref().unwrap_or(&config_clone);
        #[cfg(not(ocr_native))]
        let read_config = &config_clone;
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        let (original_read, effective_read, geometry) = primary_read_configs(
            &original_config,
            read_config,
            retry.as_ref().map(|(retry, _)| (&**retry, &config_clone)),
            caption_raster.is_some(),
            ordered_raster.is_some() || observe_detached_frame || observe_number_frame || observe_paint_frame,
        );
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        let read = super::read_reuse::read(
            probe_reads.as_ref().filter(|_| primary_config.is_none()),
            super::read_reuse::ReadIdentity {
                plugins: &plugins,
                page: (page_index_offset + idx + 1) as u32,
                backend: &backend_clone,
                configs: (&original_read, &effective_read),
                whole_page_raster,
                correction_degrees,
            },
            upright_data.ocr_page(),
            cancel_token.as_ref(),
            |data| {
                crate::extractors::image::process_whole_page_ocr_with_sparse_retry(
                    &plugins,
                    &backend_clone,
                    data,
                    &original_read,
                    &effective_read,
                    crate::extractors::image::SparseRetryPolicy {
                        whole_page_raster,
                        allow_standard_retry: false,
                    },
                    cancel_token.as_ref(),
                )
            },
        );
        #[cfg(not(all(feature = "ocr", not(target_arch = "wasm32"))))]
        let read = crate::extractors::image::process_whole_page_ocr_with_sparse_retry(
            &plugins,
            &backend_clone,
            upright_data.ocr_page(),
            &original_config,
            read_config,
            crate::extractors::image::SparseRetryPolicy {
                whole_page_raster,
                allow_standard_retry: false,
            },
            cancel_token.as_ref(),
        );
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        let (result, scale_only, inventory) = {
            let result = read.await;
            let scale_only = geometry.as_ref().is_some_and(|evidence| evidence.scale_only());
            let inventory = geometry.as_ref().and_then(|evidence| evidence.word_inventory());
            (result, scale_only, inventory)
        };
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        let paint_read = (observe_paint_frame && scale_only)
            .then(|| result.as_ref().ok().map(|read| blake3::hash(read.content.as_bytes())))
            .flatten();
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let background = (certified_background && scale_only && observe_paint_frame)
            .then(|| super::symbol_noise_background::Evidence::capture(result.as_ref().ok()?, page_index_offset + idx))
            .flatten();
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        let number_proof = observe_number_frame
            .then(|| {
                result
                    .as_ref()
                    .ok()
                    .and_then(|read| super::number_recovery::ReadProof::capture(read, scale_only))
            })
            .flatten();
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        let detached_frame_read =
            observe_detached_frame && scale_only && result.as_ref().is_ok_and(detached_mixed_frame::stock_mixed_read);
        #[cfg(not(all(feature = "ocr", not(target_arch = "wasm32"))))]
        let detached_frame_read = false;
        #[cfg(feature = "ocr")]
        let trace_detached =
            tracing::enabled!(target: "xberg::pdf::ocr::detached_selection_proof", tracing::Level::DEBUG);
        #[cfg(feature = "ocr")]
        let primary_tables = trace_detached
            .then(|| result.as_ref().ok().filter(|read| matches!(read.tables.len(), 1 | 2)))
            .flatten()
            .map(|read| read.tables.iter().map(Arc::downgrade).collect::<Vec<_>>());
        // Stock orientation preserves table-bearing primaries but later restores
        // the caller's public element policy. Capture the complete internal read here.
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        let ordered_proof = ordered_raster
            .filter(|_| scale_only)
            .zip(result.as_ref().ok())
            .and_then(|(raster, document)| {
                super::tall_source::augmentation::PrimaryProof::capture(
                    document,
                    Some(document.ocr_elements.as_slice()).filter(|items| !items.is_empty())?,
                    raster,
                )
            });
        #[cfg(not(all(feature = "ocr", not(target_arch = "wasm32"))))]
        let (result, ordered_proof) = (read.await, None::<()>);
        // ~keep A table makes the recognition retry keep the original attempt.
        #[cfg(feature = "ocr")]
        let captured_caption = if let Some((raster, mut limits)) = caption_raster
            && primary_config.is_some()
            && scale_only
        {
            let candidate = inventory.zip(result.as_ref().ok()).and_then(|(inventory, result)| {
                super::caption_conversion::capture(result, (upright_width, upright_height), &mut limits, inventory)
            });
            super::caption_conversion::verify_paint(
                candidate,
                raster,
                retained_source_bytes,
                limits,
                cancel_token.clone(),
            )
            .await
        } else {
            None
        };
        #[cfg(not(feature = "ocr"))]
        let captured_caption = None::<()>;
        #[cfg(ocr_native)]
        let result = if let Some((retry, raster)) = retry {
            retry
                .after_ocr(
                    &backend_clone,
                    raster,
                    (&original_config, &config_clone),
                    result,
                    cancel_token.as_ref(),
                    recognition_recovery,
                )
                .await
        } else {
            result
        };
        #[cfg(feature = "ocr")]
        if trace_detached {
            let comparison = primary_tables
                .as_ref()
                .zip(result.as_ref().ok())
                .map(|(before, selected)| {
                    before.len() != selected.tables.len()
                        || before
                            .iter()
                            .zip(&selected.tables)
                            .any(|(old, new)| !std::ptr::eq(old.as_ptr(), Arc::as_ptr(new)))
                });
            let receipt = result.as_ref().ok().and_then(|read| read.ocr_read_receipt);
            let typed_size = receipt.and_then(|receipt| receipt.processed_size);
            let preprocess_agrees = typed_size.is_some_and(|(width, height)| {
                result
                    .as_ref()
                    .ok()
                    .and_then(|read| read.metadata.image_preprocessing.as_ref())
                    .and_then(|preprocessing| preprocessing.new_dimensions)
                    .is_some_and(|dimensions| {
                        (dimensions.width, dimensions.height) == (width as usize, height as usize)
                    })
            });
            let primary = detached_frame_read;
            tracing::debug!(target: "xberg::pdf::ocr::detached_selection_proof",
                page = idx, requested = observe_detached_frame, scale_only, primary,
                compared_table_identity = comparison.is_some(),
                changed_table_identity = comparison.unwrap_or(false),
                selected = result.is_ok(),
                selected_stock = result.as_ref().is_ok_and(detached_mixed_frame::stock_mixed_read),
                typed_receipt = receipt.is_some(), typed_size = typed_size.is_some(), preprocess_agrees,
                typed_turn = receipt.and_then(|receipt| receipt.backend_rotation.correction_degrees()).unwrap_or(0),
                "selection");
        }
        #[cfg(all(feature = "ocr", feature = "layout-detection", not(target_arch = "wasm32")))]
        let (result, column_order) = match (column_raster, result) {
            (Some(raster), Ok(baseline)) if !detached_frame_read => super::column_retry::retry(
                &plugins,
                baseline,
                &backend_clone,
                raster,
                &config_clone,
                cancel_token.as_ref(),
            )
            .await
            .map_or_else(|error| (Err(error), None), |(primary, order)| (Ok(primary), order)),
            (_, result) => (result, None),
        };
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        let number_frame = number_proof.is_some_and(|proof| result.as_ref().is_ok_and(|read| proof.matches(read)));
        #[cfg(not(all(feature = "ocr", not(target_arch = "wasm32"))))]
        let number_frame = false;
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        let ordered_proof = ordered_proof.filter(|proof| result.as_ref().is_ok_and(|selected| proof.matches(selected)));
        #[cfg(feature = "ocr")]
        let captured_caption =
            captured_caption.filter(|proof| result.as_ref().is_ok_and(|selected| proof.matches_selected(selected)));
        #[cfg(feature = "ocr")]
        let paint_frame = paint_read.is_some_and(|hash| {
            result
                .as_ref()
                .is_ok_and(|read| hash == blake3::hash(read.content.as_bytes()))
        });
        PageRead {
            page_idx: idx,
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
            result,
            ordered_proof,
            detached_frame_read,
            captured_caption,
            number_frame,
            #[cfg(feature = "ocr")]
            paint_frame,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            background,
        }
    }
}

impl PageOcrContext<'_> {
    /// Read every page of one rendered batch, in parallel where OS threads exist.
    pub(super) async fn read_batch(
        mut self,
        batch_start: usize,
        rendered: &RenderedBatch<'_>,
    ) -> OcrRunResult<(Self, BatchReads)> {
        let batch_count = rendered.encoded.len();
        let mut reads = BatchReads {
            band_redrawn_rows: ahash::AHashMap::new(),
            upright_correction: vec![(0, 0, 0); batch_count],
            results: vec![None; batch_count],
            errors: (0..batch_count).map(|_| None).collect(),
            unrecovered_at_limit: Vec::new(),
            #[cfg(all(
                feature = "ocr",
                feature = "layout-detection",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            ))]
            column_orders: (0..batch_count).map(|_| None).collect(),
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            detached_frames: vec![false; batch_count],
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            number_frames: vec![false; batch_count],
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            paint_frames: vec![false; batch_count],
        };
        #[cfg(async_native)]
        {
            let stop_token = document_page_loop_token(self.config, self.content, self.detached_page.is_some());
            let mut tasks = self.queue_native_reads(batch_start, rendered, stop_token)?;
            self.collect_native_reads(batch_start, rendered, &mut reads, &mut tasks, stop_token)
                .await?;
        }
        #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
        self.read_batch_sequentially(batch_start, rendered, &mut reads).await?;

        Ok((self, reads))
    }

    /// Native batches know their render source. Caller-supplied rasters receive a DPI
    /// hint only when their shape matches the source page (#1753).
    fn page_frame_hints(&self, page_idx: usize, (width, height): (u32, u32)) -> (u32, Option<f64>) {
        let rotation = if self.page_rotation_override != 0 {
            self.page_rotation_override
        } else {
            self.lazy_pdf_render_state
                .as_ref()
                .and_then(|(_, _, rotations)| rotations.get(page_idx))
                .or_else(|| {
                    self.external_image_page_geometry
                        .as_ref()
                        .and_then(|geometry| geometry.rotations.get(page_idx))
                })
                .copied()
                .unwrap_or(0)
        };
        let source_dpi = self
            .page_ocr_hints
            .as_ref()
            .and_then(|hints| hints.source_dpi)
            .or_else(|| {
                self.lazy_pdf_render_state
                    .as_ref()
                    .and_then(|(doc, _, _)| rendered_page_source_dpi(doc, page_idx, width))
                    .or_else(|| {
                        self.external_image_page_geometry
                            .as_ref()
                            .and_then(|geometry| geometry.dimensions_pt.get(page_idx))
                            .and_then(|dimensions| pre_rendered_page_source_dpi(*dimensions, width, height))
                    })
            });
        (rotation, source_dpi)
    }

    /// Queue the same per-page work before collecting any completed reads.
    #[cfg(async_native)]
    fn queue_native_reads(
        &mut self,
        batch_start: usize,
        rendered: &RenderedBatch<'_>,
        stop_token: Option<&crate::cancellation::CancellationToken>,
    ) -> OcrRunResult<NativeReadTasks> {
        let config = self.config;
        let backend = &self.backend;
        let page_index_offset = self.page_index_offset;
        let base_ocr_config = self.resolved_ocr_config.as_ref();
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        let forced_layout_frames = self
            .page_ocr_hints
            .as_ref()
            .filter(|_| {
                config.ocr_mode.forces_all() && self.has_layout_detections && base_ocr_config.auto_rotate.is_none()
            })
            .and_then(|hints| hints.layout_rasters_in_page_frame.as_deref());
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let detached_number_source = self
            .page_ocr_hints
            .as_ref()
            .and_then(|hints| hints.number_source.as_ref());
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let number_config = detached_number_source.map_or(config, |source| &source.config);
        #[cfg(ocr_native)]
        let orientation_retry = &self.orientation_retry;
        let images = self.images;
        #[cfg(feature = "layout-detection")]
        let layout_detections = self.layout_detections;
        #[cfg(feature = "layout-detection")]
        let tatr_model = &self.tatr_model;
        let xobject_document = self.xobject_document;
        let detached_page = self.detached_page;
        let progress_total_pages = self.progress_total_pages;
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let try_tall_source = self.try_tall_source;
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let capture_caption = self.capture_caption;
        let batch_slice = rendered.slice.as_deref();
        let encoded = rendered.encoded.as_slice();
        let mut join_set = JoinSet::new();
        for (page_idx, image_data, width, height) in encoded {
            let idx = *page_idx;
            let cancel_token = config.runtime.cancel_token.clone();
            if cancel_token.as_ref().is_some_and(|token| token.is_cancelled()) {
                return Err(crate::XbergError::Cancelled.into());
            }
            let backend_clone = std::sync::Arc::clone(backend);
            let (page_rotation_degrees, source_dpi) = self.page_frame_hints(*page_idx, (*width, *height));
            let whole_page_raster = self
                .page_ocr_hints
                .as_ref()
                .filter(|hints| hints.known_full_page_scan)
                .map_or_else(
                    || {
                        whole_page_raster_for_ocr_page(
                            self.lazy_pdf_render_state.as_ref(),
                            &mut self.fallback_pdf_state,
                            self.content,
                            &self.page_reopen,
                            *page_idx,
                        )
                    },
                    |_| true,
                );
            let prefer_single_block = single_block_for_ocr_page(
                self.page_ocr_hints
                    .as_ref()
                    .and_then(|hints| hints.single_block_pages.as_deref()),
                page_index_offset + *page_idx + 1,
                self.lazy_pdf_render_state.as_ref(),
                &mut self.fallback_pdf_state,
                self.content,
                &self.page_reopen,
                *page_idx,
            );
            let mut config_clone = ocr_config_with_page_rotation_hint(
                config.plugins(),
                &self.ocr_config_owned,
                page_rotation_degrees,
                source_dpi,
                whole_page_raster,
                prefer_single_block,
                self.has_layout_detections,
            )
            .into_owned();
            crate::core::config::ocr::stamp_page_number_hint(
                config.plugins(),
                &mut config_clone,
                u32::try_from(page_index_offset + *page_idx + 1).unwrap_or(u32::MAX),
            );
            config.stamp_ocr_call_allowance(&mut config_clone, page_index_offset + *page_idx);
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            let (config_clone, observe_number_frame) = if config.plugins().ocr().read().is_builtin_tesseract(backend) {
                super::number_recovery::prepare_read(
                    config_clone,
                    number_config,
                    page_index_offset + *page_idx,
                    if detached_number_source.is_some() {
                        0
                    } else {
                        page_index_offset
                    },
                    detached_number_source
                        .and_then(|source| source.layer((page_index_offset + *page_idx + 1) as u32))
                        .or_else(|| {
                            self.page_ocr_hints
                                .as_ref()
                                .and_then(|hints| hints.native_layer((page_index_offset + *page_idx + 1) as u32))
                        }),
                    &self.number_recovery,
                )
            } else {
                (config_clone, false)
            };
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            let config_clone = if self.ocr_output_thresholds.prune_symbol_noise_lines
                && self.lazy_pdf_render_state.is_some()
                && !self.has_layout_detections
                && !self.has_stored_scan
                && config.plugins().ocr().read().is_builtin_tesseract(backend)
            {
                let mut config = ensure_elements_enabled(&config_clone);
                if let Some(elements) = config.element_config.as_mut() {
                    elements.min_confidence = 0.0;
                }
                config
            } else {
                config_clone
            };
            let original_config = config.ocr_for_page(&self.ocr_config_owned, page_index_offset + *page_idx);
            // No PDF `/Rotate` is ever known without the `pdf` feature (`page_rotation_degrees`
            // is always `0` above in that build), so there is nothing to correct upright.
            let (upright_data, upright_width, upright_height, correction_degrees) = upright_raster_for_backend(
                image_data,
                *width,
                *height,
                page_rotation_degrees,
                self.orientation_handling,
                config.security_limits.as_ref(),
            )?;
            #[cfg(ocr_native)]
            let retry = orientation_retry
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
            #[cfg(ocr_native)]
            let mut recognition_recovery = if images.is_none() {
                super::orientation_retry::RecognitionRecovery::TableOrProse
            } else {
                self.page_ocr_hints
                    .as_ref()
                    .and_then(|hints| hints.detached_recognition_recovery)
                    .unwrap_or(super::orientation_retry::RecognitionRecovery::Table)
            };
            #[cfg(ocr_native)]
            if matches!(
                recognition_recovery,
                super::orientation_retry::RecognitionRecovery::MixedPage { .. }
            ) && !config.plugins().ocr().read().is_builtin_tesseract(backend)
            {
                recognition_recovery = super::orientation_retry::RecognitionRecovery::Table;
            }
            #[cfg(all(feature = "ocr", feature = "layout-detection", not(target_arch = "wasm32")))]
            if matches!(
                recognition_recovery,
                super::orientation_retry::RecognitionRecovery::Table
            ) && tatr_model.is_some()
                && layout_detections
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
                (capture_caption && retry.is_some() && page_rotation_degrees == 0 && correction_degrees == 0).then(
                    || {
                        (
                            upright_data.ocr_page(),
                            super::caption_conversion::proof_limits(config, base_ocr_config),
                        )
                    },
                );
            let retained_pixels = batch_slice
                .as_ref()
                .and_then(|images| images.get(idx - batch_start))
                .map_or(0, |image| image.as_bytes().len());
            let retained_source_bytes = retained_ocr_source_bytes(image_data, &upright_data, retained_pixels);
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            let ordered_raster = (try_tall_source
                && super::tall_source::augmentation::supports_run(*height)
                && self.total_pages == 1
                && page_index_offset == 0
                && idx == 0
                && correction_degrees == 0
                && detached_page.is_none()
                && self.lazy_pdf_render_state.is_some()
                && config.pages.as_ref().is_none_or(|pages| !pages.insert_page_markers))
            .then_some((*width, *height, image_data.retained_encoded_bytes()));
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            let observe_detached_frame = detached_page
                .is_some_and(|source| detached_mixed_frame::supports(config, source.document.page_count().ok()))
                && self.can_retry_orientation
                && !self.has_stored_scan
                && whole_page_raster
                && page_rotation_degrees == 0
                && correction_degrees == 0
                && base_ocr_config.auto_rotate.is_none()
                && base_ocr_config.tesseract_config.is_none()
                && base_ocr_config.preprocessing.is_none()
                && base_ocr_config.tesseract_languages().as_slice() == ["eng"];
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            let observe_paint_frame = self.ocr_output_thresholds.prune_symbol_noise_lines
                && self.lazy_pdf_render_state.is_some()
                && !self.has_layout_detections
                && !self.has_stored_scan
                && correction_degrees == 0
                && config.plugins().ocr().read().is_builtin_tesseract(backend);
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            let probe_reads = self.page_ocr_hints.as_ref().and_then(|hints| hints.probe_reads.clone());
            #[cfg(all(feature = "ocr", feature = "layout-detection", not(target_arch = "wasm32")))]
            let column_raster = (whole_page_raster
                && progress_total_pages == 1
                && !self.has_stored_scan
                && page_rotation_degrees == 0
                && correction_degrees == 0
                && super::column_retry::request_admits_retry(config, base_ocr_config)
                && config.plugins().ocr().read().is_builtin_tesseract(backend)
                && xobject_document.is_none_or(|pdf| pdf.page_count().ok() == Some(1)))
            .then(|| upright_data.ocr_page());
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            let certified_background = self.certified_background;
            let plugins = std::sync::Arc::clone(config.plugins());
            let input = NativeReadInput {
                idx,
                #[cfg(feature = "ocr")]
                page_index_offset,
                correction_degrees,
                upright_width,
                upright_height,
                cancel_token,
                plugins,
                backend_clone,
                original_config,
                config_clone,
                retained_source_bytes,
                whole_page_raster,
                upright_data,
                #[cfg(ocr_native)]
                retry,
                #[cfg(ocr_native)]
                recognition_recovery,
                #[cfg(feature = "ocr")]
                caption_raster,
                #[cfg(feature = "ocr")]
                ordered_raster,
                #[cfg(feature = "ocr")]
                observe_detached_frame,
                #[cfg(feature = "ocr")]
                observe_number_frame,
                #[cfg(feature = "ocr")]
                observe_paint_frame,
                #[cfg(feature = "ocr")]
                certified_background,
                #[cfg(feature = "ocr")]
                probe_reads,
                #[cfg(all(feature = "ocr", feature = "layout-detection"))]
                column_raster,
            };
            let task = crate::engine::seams::inherit_progress(input.read());
            // A read that fails once the deadline has passed was cut off by it, so the page
            // counts as unread. The task notes this as it ends: a later join could not. ~keep
            let task = {
                let deadline_token = stop_token.cloned();
                async move {
                    let read = task.await;
                    let failed = matches!(&read.result, Err(error) if !matches!(error, crate::XbergError::Cancelled));
                    let cut_off = failed && deadline_token.is_some_and(|token| token.deadline_elapsed());
                    (read, cut_off)
                }
            };
            join_set.spawn(crate::core::extractor::cacheability::inherit(task));
        }
        Ok(join_set)
    }

    #[cfg(async_native)]
    async fn collect_native_reads(
        &mut self,
        batch_start: usize,
        rendered: &RenderedBatch<'_>,
        reads: &mut BatchReads,
        join_set: &mut NativeReadTasks,
        stop_token: Option<&crate::cancellation::CancellationToken>,
    ) -> OcrRunResult<()> {
        let config = self.config;
        let base_ocr_config = self.resolved_ocr_config.as_ref();
        let encoded = rendered.encoded.as_slice();
        let mut abandon_at = None;
        loop {
            // A page without a result when this loop ends is unread. ~keep
            let join_result = match next_page_task(join_set, stop_token, &mut abandon_at).await {
                NextPageTask::Finished(join_result) => join_result,
                NextPageTask::Cancelled => return Err(crate::XbergError::Cancelled.into()),
                NextPageTask::Abandoned | NextPageTask::Drained => break,
            };
            let joined = join_result.map_err(crate::core::runtime::join_error)?;
            let (joined, cut_off) = joined;
            if cut_off {
                continue;
            }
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
            #[cfg(not(all(feature = "ocr", not(target_arch = "wasm32"))))]
            let _ = (ordered_proof, detached_frame_read, number_frame);
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            {
                reads.detached_frames[page_idx - batch_start] = detached_frame_read;
                reads.number_frames[page_idx - batch_start] = number_frame;
                reads.paint_frames[page_idx - batch_start] = paint_frame;
                #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                if let Some(evidence) = background {
                    self.background_noise.insert(page_idx, evidence);
                }
            }
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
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
                        config,
                        self.content,
                        self.detached_page.is_some(),
                        &mut self.page_failure_warnings,
                    )
                {
                    let replaced = super::tall_source::try_replace(
                        document,
                        &self.backend,
                        config,
                        &config.ocr_for_page(base_ocr_config, self.page_index_offset + page_idx),
                        source,
                        &encoded[page_idx - batch_start],
                    )
                    .await?;
                    self.tall_source_used |= replaced;
                    tracing::debug!(target: "xberg::pdf::ocr::detached_selection_proof",
                        page = page_idx, replaced, "source strips");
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
        }
        Ok(())
    }

    #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
    async fn read_batch_sequentially(
        &mut self,
        batch_start: usize,
        rendered: &RenderedBatch<'_>,
        reads: &mut BatchReads,
    ) -> OcrRunResult<()> {
        let config = self.config;
        let batch_slice = rendered.slice.as_deref();
        let encoded = rendered.encoded.as_slice();
        for (page_idx, image_data, width, height) in encoded {
            let (page_rotation_degrees, source_dpi) = self.page_frame_hints(*page_idx, (*width, *height));
            let whole_page_raster = self
                .page_ocr_hints
                .as_ref()
                .filter(|hints| hints.known_full_page_scan)
                .map_or_else(
                    || {
                        whole_page_raster_for_ocr_page(
                            self.lazy_pdf_render_state.as_ref(),
                            &mut self.fallback_pdf_state,
                            self.content,
                            &self.page_reopen,
                            *page_idx,
                        )
                    },
                    |_| true,
                );
            let prefer_single_block = single_block_for_ocr_page(
                self.page_ocr_hints
                    .as_ref()
                    .and_then(|hints| hints.single_block_pages.as_deref()),
                self.page_index_offset + *page_idx + 1,
                self.lazy_pdf_render_state.as_ref(),
                &mut self.fallback_pdf_state,
                self.content,
                &self.page_reopen,
                *page_idx,
            );
            let config_for_page = ocr_config_with_page_rotation_hint(
                config.plugins(),
                &self.ocr_config_owned,
                page_rotation_degrees,
                source_dpi,
                whole_page_raster,
                prefer_single_block,
                self.has_layout_detections,
            );
            let mut config_for_page = crate::core::config::ocr::with_page_number_hint(
                config.plugins(),
                &config_for_page,
                u32::try_from(self.page_index_offset + *page_idx + 1).unwrap_or(u32::MAX),
            );
            config.stamp_ocr_call_allowance(config_for_page.to_mut(), self.page_index_offset + *page_idx);
            let (upright_data, upright_width, upright_height, correction_degrees) = upright_raster_for_backend(
                image_data,
                *width,
                *height,
                page_rotation_degrees,
                self.orientation_handling,
                config.security_limits.as_ref(),
            )?;
            // Route token cancellation through the same terminal result check as backend cancellation. ~keep
            let ocr_result = if config.runtime.cancel_token.as_ref().is_some_and(|t| t.is_cancelled()) {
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
                            config.plugins(),
                            &self.backend,
                            (
                                config.ocr_for_page(&self.ocr_config_owned, self.page_index_offset + *page_idx),
                                config_for_page.as_ref().clone(),
                            ),
                            retained,
                        )?;
                        crate::extractors::image::process_whole_page_ocr_with_sparse_retry(
                            config.plugins(),
                            &self.backend,
                            upright_data.ocr_page(),
                            &original,
                            &effective,
                            crate::extractors::image::SparseRetryPolicy {
                                whole_page_raster,
                                allow_standard_retry: false,
                            },
                            config.runtime.cancel_token.as_ref(),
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

#[cfg(all(test, feature = "ocr", not(target_arch = "wasm32")))]
mod tests {
    use super::super::orientation_retry::OrientationRetry;
    use super::primary_read_configs;
    use crate::core::config::{ExtractionConfig, OcrConfig};
    use crate::ocr::preprocessing::{ReadObservations, geometry_evidence::WordInventory};

    #[test]
    fn a_primary_page_read_carries_the_observer_and_capture_on_copies() {
        let retry = OrientationRetry::new(&ExtractionConfig::default(), Default::default());
        let original = OcrConfig::default();
        let effective = OcrConfig::default();

        for (word_inventory, geometry_only) in [(true, false), (true, true), (false, true)] {
            for copy in 0..2 {
                let (original_read, effective_read, geometry) = primary_read_configs(
                    &original,
                    &effective,
                    Some((&retry, &effective)),
                    word_inventory,
                    geometry_only,
                );
                let geometry = geometry.expect("a condition asks for an observer");
                let reads = [original_read, effective_read];
                reads[copy]
                    .read_runtime
                    .geometry
                    .as_ref()
                    .expect("the read carries the observer")
                    .absorb(&ReadObservations {
                        deskews: vec![true],
                        word_inventories: vec![(7, 0)],
                    });
                assert!(geometry.scale_only(), "the read reports to the returned observer");
                assert_eq!(
                    geometry
                        .word_inventory()
                        .map(|WordInventory { count, skipped }| (count, skipped)),
                    word_inventory.then_some((7, 0))
                );
                #[cfg(auto_rotate)]
                for read in &reads {
                    assert!(matches!(
                        read.read_runtime.orientation_capture,
                        Some(crate::ocr::tesseract_backend::orientation_evidence::Capture::Primary)
                    ));
                }
            }
        }

        let (original_read, effective_read, geometry) = primary_read_configs(&original, &effective, None, false, false);
        assert!(geometry.is_none());
        for read in [&original_read, &effective_read, &original, &effective] {
            assert!(read.read_runtime.geometry.is_none());
            #[cfg(auto_rotate)]
            assert!(read.read_runtime.orientation_capture.is_none());
        }
    }
}
