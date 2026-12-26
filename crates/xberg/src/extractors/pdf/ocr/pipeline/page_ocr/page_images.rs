//! Phases that fall back to a page's embedded images and report how its read went.

// Which bindings and imports a phase reads differs per build. ~keep
#![allow(unused_mut, unused_imports, unused_variables)]

use super::super::*;
use super::*;

impl PageOcrContext<'_> {
    /// Read a blank page's embedded images instead. Returns whether that retry ran and recovered
    /// nothing.
    pub(super) async fn retry_page_from_embedded_images(
        &mut self,
        slot: &PageSlot<'_>,
        reads: &mut BatchReads,
        ocr_result: &mut crate::types::ExtractedDocument,
    ) -> OcrRunResult<bool> {
        let &PageSlot {
            offset,
            page_idx,
            document_page_idx,
            document_page_number,
            encoded,
            ..
        } = slot;
        // force_ocr image-XObject fallback (#1355): xberg_native_pdf can catch an
        // image-decode error internally and substitute a blank white bitmap for
        // the whole-page render, so the page comes back from OCR as blank with no
        // indication anything was wrong. When that happens and the page actually
        // carries image XObjects, retry OCR directly on the embedded image bytes
        // (decoded pixels re-encoded to PNG, or the raw JPEG/JP2 stream) and always
        // surface a warning so the silent drop becomes visible.
        //
        // #1444 widened when this runs: a page whose backend call *failed* arrives here
        // as an empty document (see `reads.errors`), and a page the backend merely
        // *described* as blank is caught by the ink probe in
        // `page_needs_xobject_fallback` -- both used to sail past this block.
        #[cfg(feature = "pdf")]
        let default_security_limits = crate::extractors::security::SecurityLimits::default();
        let security_limits = self.config.security_limits.as_ref().unwrap_or(&default_security_limits);
        // Set when the embedded-image retry ran (attempted at least one image) but the
        // backend returned successfully with empty content on every one of them (#1673).
        let mut xobject_retry_ran_empty = false;
        let xobject_trigger = if self.has_stored_scan {
            super::rendering::XObjectFallbackTrigger {
                needs_fallback: false,
                draw_failed: false,
            }
        } else {
            page_source_needs_xobject_fallback(&ocr_result.content, &encoded.1, security_limits)
        };
        if xobject_trigger.needs_fallback {
            // The layout-detection route hands in pre-rendered `images`, which leaves
            // `lazy_pdf_render_state` unopened; that used to disable this fallback
            // entirely for exactly the scanned documents most likely to need it. The
            // fallback needs nothing from the render state but the page's XObject
            // table, so it opens its own handle rather than perturbing the rotation and
            // points-per-pixel lookups that state is indexed for (#1444).
            let render_doc = match self.lazy_pdf_render_state.as_ref() {
                Some((doc, _, _)) => Some(doc.as_ref()),
                None => self.xobject_document.or_else(|| {
                    fallback_render_document(&mut self.fallback_pdf_state, self.content, &self.page_reopen)
                }),
            };
            // Past the time limit the embedded images are not read: finished pages of an abandoned
            // batch would otherwise issue one backend read after another inside the grace. ~keep
            #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
            let render_doc = render_doc.filter(|doc| {
                let skipped = doc
                    .page_image_handles(document_page_idx)
                    .is_ok_and(|handles| !handles.is_empty())
                    && skip_optional_read_at_limit(
                        self.config,
                        self.content,
                        self.detached_page.is_some(),
                        &mut self.page_failure_warnings,
                    );
                // A failed read is already reported with its own error. ~keep
                if skipped
                    && reads.errors[offset].is_none()
                    && crate::extraction::blank_detection::is_page_text_blank(&ocr_result.content)
                {
                    reads.unrecovered_at_limit.push(page_idx);
                }
                !skipped
            });
            if let Some(render_doc) = render_doc
                && let Some(recovery) = recover_page_text_from_image_xobjects(
                    &self.backend,
                    render_doc,
                    document_page_idx,
                    self.progress_total_pages,
                    // A blank raster was never read, so the page's images are its first read. ~keep
                    &if xobject_trigger.draw_failed {
                        self.ocr_config_owned.clone()
                    } else {
                        self.config.ocr_for_page(&self.ocr_config_owned, document_page_idx)
                    },
                    XObjectRecoveryContext {
                        plugins: self.config.plugins(),
                        budget: &mut self.xobject_recovery_budget,
                        blank_raster_warnings: xobject_trigger.draw_failed.then_some(&mut self.image_fallback_warnings),
                        no_admitted_images: self
                            .can_prove_no_admitted_images
                            .then_some(&mut self.no_admitted_images),
                        stored_jpegs: None,
                        cancel_token: self.config.runtime.cancel_token.as_ref(),
                        use_proven_source_dpi: false,
                        // The caller's thresholds reach the page-level gate. With no proven
                        // resolution the per-image judge stays off. ~keep
                        proven_read: Some(ProvenReadPolicy {
                            thresholds: &self.ocr_output_thresholds,
                            warn_when_kept: false,
                        }),
                        emit_progress: true,
                    },
                )
                .await?
            {
                let XObjectRecoveryOutcome {
                    text,
                    text_outside_tables,
                    attempted,
                    images,
                    mut llm_usage,
                    mut tables,
                    mut formulas,
                    image_preprocessing,
                    tesseract_psm: _,
                    failure_causes,
                    warnings: _,
                    mean_confidence: _,
                    read_is_noise,
                    document,
                } = recovery;
                let recovered_tables = !tables.is_empty();
                // A parsed page (VLM or candle Markdown) becomes the page document instead of the
                // flat text, so its headings and lists survive (#3579).
                let recovered_document = document.map(|document| {
                    xobject_recovery_page_document(Some(document), &text_outside_tables, document_page_number)
                });
                // A retry that only reads as noise is what the source-image strip recovery exists
                // to replace: counting it as recovered skips that recovery. ~keep
                let recovered_payload =
                    (!text.trim().is_empty() || recovered_tables || !formulas.is_empty()) && !read_is_noise;
                push_unread_xobject_images_warning(
                    &mut self.image_fallback_warnings,
                    document_page_number,
                    recovered_payload,
                    &failure_causes,
                );
                if !read_is_noise && should_adopt_xobject_retry_text(&ocr_result.content, &text) {
                    ocr_result.content = text;
                    self.retry_texts_outside_tables[page_idx] = Some(text_outside_tables);
                    if let Some(document) = recovered_document {
                        // The parsed page document carries the recovered tables, so the
                        // backfilled copies must not enter the page again (#2014).
                        tables.clear();
                        self.public_ocr_pages.insert(document_page_number, document);
                    } else {
                        // The adopted text is flat, so a page document from the read it replaces
                        // no longer describes the page.
                        self.public_ocr_pages.remove(&document_page_number);
                    }
                    discard_replaced_page_read(ocr_result);
                } else if recovered_tables {
                    self.retry_texts_outside_tables[page_idx] = Some(text_outside_tables);
                } else if attempted > 0 && !recovered_payload {
                    xobject_retry_ran_empty = true;
                }
                self.pages_with_recovered_xobject_payload[page_idx] = recovered_payload;
                self.accumulated_llm_usage.append(&mut llm_usage);
                self.collected_tables.append(&mut tables);
                self.accumulated_formulas.append(&mut formulas);
                if let Some(metadata) = image_preprocessing {
                    self.preprocessing_by_page.insert(document_page_number, metadata);
                }
                if self.capture_rasters {
                    self.captured_rasters.extend(images);
                }
                self.image_fallback_warnings.push(xobject_fallback_warning(
                    document_page_idx,
                    attempted,
                    xobject_trigger.draw_failed,
                ));
            }
        }
        Ok(xobject_retry_ran_empty)
    }

    /// Keep the read's metadata and confidence, and report a failed backend call.
    pub(super) fn record_read_outcome(
        &mut self,
        slot: &PageSlot<'_>,
        reads: &mut BatchReads,
        ocr_result: &crate::types::ExtractedDocument,
        xobject_retry_ran_empty: bool,
    ) {
        let &PageSlot {
            offset,
            page_idx,
            document_page_number,
            ..
        } = slot;
        // Read after the fallback above, which drops the metadata of a read it replaces. ~keep
        // #1575: capture once, from the first page that has any -- see this function's
        // `backend_additional_metadata` declaration for why a single representative page
        // is the right granularity here.
        if self.backend_additional_metadata.is_none() && !ocr_result.metadata.additional.is_empty() {
            self.backend_additional_metadata = Some(ocr_result.metadata.additional.clone());
        }
        if let Some(conf_val) = ocr_result
            .metadata
            .additional
            .get("mean_text_conf")
            .and_then(|v| v.as_i64())
        {
            self.conf_sum += conf_val as f64;
            self.conf_count += 1;
        }

        // Report a page whose backend call failed, now that the fallback above has had
        // its chance to recover it (#1444). Either way the failure is visible: a page
        // that vanishes silently is the defect this replaces.
        if let Some((backend_error, error)) = reads.errors[offset].take() {
            let recovered =
                !ocr_result.content.trim().is_empty() || self.pages_with_recovered_xobject_payload[page_idx];
            if !recovered && xobject_retry_ran_empty {
                self.pages_with_empty_xobject_retry.push(document_page_number);
            }
            let warning = crate::types::ProcessingWarning {
                source: std::borrow::Cow::Borrowed("ocr"),
                message: std::borrow::Cow::Owned(if recovered {
                    let recovered_kind = if ocr_result.content.trim().is_empty() {
                        "content"
                    } else {
                        "text"
                    };
                    format!(
                        "OCR of page {} failed ({error}); its {recovered_kind} was recovered from the page's \
                         embedded image XObjects instead.",
                        document_page_number
                    )
                } else {
                    unread_page_failure_message(document_page_number, &error, xobject_retry_ran_empty)
                }),
            };
            self.pending_page_failure_warnings.push((page_idx, recovered, warning));
            self.page_failures.push(crate::types::OcrPageFailure {
                page: document_page_number,
                error,
                recovered,
            });
            self.page_backend_errors.push(backend_error);
        }
    }
}

/// Drop everything that describes a page read whose text an embedded-image read replaced: its
/// structure and elements would otherwise be rendered instead of the adopted text, and its
/// confidence would judge text it did not measure.
fn discard_replaced_page_read(read: &mut crate::types::ExtractedDocument) {
    read.ocr_internal_document = None;
    read.ocr_elements = Vec::new();
    for key in [
        "mean_text_conf",
        "word_count",
        crate::ocr_metadata_keys::OCR_TESSERACT_DICT_INVALID_WORD_RATIO_METADATA_KEY,
    ] {
        read.metadata.additional.remove(key);
    }
}
