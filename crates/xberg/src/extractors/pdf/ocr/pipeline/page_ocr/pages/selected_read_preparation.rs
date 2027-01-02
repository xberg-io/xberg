//! Prepare the selected backend read before collecting native evidence or adopting public geometry.

use super::super::super::discard_unplaceable_native_rotation;
#[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
use super::super::super::sparse_glyph_read;
#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
use super::super::super::{apply_anchored_source_plan, skip_optional_read_at_limit};
use super::super::document::page_read_dimensions;
use super::super::{BatchReads, OcrRunResult, PageOcrContext, RenderedBatch};
#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
use super::super::{document, tall_source};
use crate::types::ExtractedDocument;
use crate::types::formats::RetainedHocrRead;

impl PageOcrContext<'_> {
    pub(super) async fn prepare_selected_read(
        &mut self,
        #[allow(unused_variables)] page_idx: usize,
        offset: usize,
        rendered: &RenderedBatch<'_>,
        reads: &mut BatchReads,
    ) -> OcrRunResult<ExtractedDocument> {
        #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
        let base_ocr_config = self.resolved_ocr_config.as_ref();
        #[allow(unused_variables)]
        let encoded_batch = rendered.encoded.as_slice();
        let ocr_result = reads.results[offset].take().expect("OCR result missing for page");
        #[cfg(all(
            test,
            paddle_ocr,
            feature = "ocr",
            feature = "ocr-tesseract-bundled-eng",
            not(target_arch = "wasm32")
        ))]
        let mut ocr_result = sparse_glyph_read::test_implicit_attempt(
            ocr_result,
            base_ocr_config,
            encoded_batch[offset].2,
            encoded_batch[offset].3,
            self.page_ocr_hints
                .as_ref()
                .and_then(|hints| hints.sparse_glyph_trial.as_ref()),
        );
        #[cfg(not(all(
            test,
            paddle_ocr,
            feature = "ocr",
            feature = "ocr-tesseract-bundled-eng",
            not(target_arch = "wasm32")
        )))]
        let mut ocr_result = ocr_result;
        #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
        if let Some(words) = self
            .page_ocr_hints
            .as_ref()
            .and_then(|hints| hints.sparse_glyph_trial.as_ref())
            && !sparse_glyph_read::accepted_pipeline_read(
                words,
                &ocr_result,
                (encoded_batch[offset].2, encoded_batch[offset].3),
                &base_ocr_config.effective_thresholds(),
                self.backend.capabilities().confidence_semantics,
            )
        {
            return Err(sparse_glyph_read::declined());
        }
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        self.prepare_native_source(&mut ocr_result, page_idx, offset, rendered, &reads.upright_correction)
            .await?;

        discard_unplaceable_native_rotation(&mut ocr_result);
        if let Some(read) = self.take_matching_hocr(&mut ocr_result) {
            #[cfg(all(test, feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            if !self.has_stored_scan && !self.tall_source_used {
                self.region_replay_raster = tall_source::region_replay::certified_raster(
                    &read,
                    &ocr_result,
                    &encoded_batch[offset],
                    self.config,
                    (self.resolved_ocr_config.as_ref(), &self.backend),
                    reads.upright_correction[offset].0,
                );
            }
            self.retained_hocr_read = Some(read);
        }
        Ok(ocr_result)
    }

    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    async fn prepare_native_source(
        &mut self,
        ocr_result: &mut ExtractedDocument,
        page_idx: usize,
        offset: usize,
        rendered: &RenderedBatch<'_>,
        upright_corrections: &[(u32, u32, u32)],
    ) -> crate::Result<()> {
        let document_page_idx = self.page_index_offset + page_idx;
        let base_ocr_config = self.resolved_ocr_config.as_ref();
        // The complete source supplies this count. A detached page counts the document it came
        // from: a build with an automatic fallback stage reads a one-page scan through the
        // per-page pipeline, which detaches it. Stored-scan and layout-guided calls have zero. ~keep
        if let Some(rows) = ocr_result.ocr_internal_document.as_ref().and_then(|doc| {
            let source_page_count = match self.detached_page {
                _ if self.lazy_pdf_page_count != 0 => self.lazy_pdf_page_count,
                Some(page) if !self.has_stored_scan && !self.has_layout_detections => {
                    page.document.page_count().unwrap_or_default()
                }
                _ => 0,
            };
            document::certified_scan_html_rows(self.config, source_page_count, self.builtin_tesseract, doc)
        }) {
            self.owned_scan_rows = Some(rows.to_owned());
        }

        if !self.has_stored_scan
            && !self.tall_source_used
            && upright_corrections[offset].0 == 0
            // The probe has nothing to anchor without a retained read. ~keep
            && ocr_result.retained_hocr_read.is_some()
            && let Some(source) = self.detached_page
                .map(|page| (page.document, document_page_idx))
                .or_else(|| {
                    self.lazy_pdf_render_state
                        .as_ref()
                        .map(|(pdf, _, _)| (pdf.as_ref(), page_idx))
                })
            && !skip_optional_read_at_limit(self.config, self.content, self.detached_page.is_some(), &mut self.page_failure_warnings)
        {
            let plan = tall_source::plan_anchored_occurrences(
                ocr_result,
                &self.backend,
                self.config,
                &self.config.ocr_for_page(base_ocr_config, document_page_idx),
                source,
                &rendered.encoded[offset],
            )
            .await?;
            apply_anchored_source_plan(ocr_result, plan);
        }
        Ok(())
    }

    fn take_matching_hocr(&self, ocr_result: &mut ExtractedDocument) -> Option<RetainedHocrRead> {
        #[cfg(all(test, feature = "ocr", not(target_arch = "wasm32")))]
        if let Some(read) = ocr_result.retained_hocr_read.as_ref() {
            tracing::trace!(
                total_pages = self.total_pages,
                has_stored_scan = self.has_stored_scan,
                tall_source_used = self.tall_source_used,
                raw_frame = ocr_result.raw_ocr_source_frame.is_some(),
                frame = ?page_read_dimensions(ocr_result),
                read_frame = ?read.dimensions,
                owners = ocr_result.ocr_internal_document.as_ref()
                    .is_some_and(|doc| read.matches(&read.transcript, read.dimensions, doc)),
                "selected OCR batch receipt gates");
        }

        if self.total_pages != 1 || ocr_result.raw_ocr_source_frame.is_some() {
            return None;
        }
        // Consume an eligible candidate even if its frame or owners fail to match. ~keep
        let read = ocr_result.retained_hocr_read.take()?;
        let frame = page_read_dimensions(ocr_result)?;
        let document = ocr_result.ocr_internal_document.as_ref()?;
        read.matches(&read.transcript, frame, document).then_some(read)
    }
}
