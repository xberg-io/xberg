// What each phase reads and writes differs per feature leg, and with it which bindings need `mut`
// and which imports are read at all. ~keep
#![allow(unused_mut, unused_imports, unused_variables)]

use super::*;

/// One page of the batch being processed, and the raster that was read for it.
pub(super) struct PageSlot<'r> {
    /// Position in the batch.
    pub(super) offset: usize,
    /// Position in the run.
    pub(super) page_idx: usize,
    /// Position in the document the run's pages came from.
    pub(super) document_page_idx: usize,
    pub(super) document_page_number: u32,
    pub(super) encoded: &'r rendering::EncodedPage,
    /// The batch's caller-supplied or borrowed page images.
    #[cfg_attr(
        not(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm"))),
        allow(dead_code)
    )]
    pub(super) slice: Option<&'r [image::DynamicImage]>,
}

impl PageOcrContext<'_> {
    /// Post-process every page read of one batch.
    pub(super) async fn process_batch(
        self,
        batch_start: usize,
        rendered: &RenderedBatch<'_>,
        reads: &mut BatchReads,
    ) -> OcrRunResult<Self> {
        debug_assert_eq!(
            rendered.encoded.len(),
            reads.results.len(),
            "the render and read phases disagree on the batch"
        );
        let count = reads.results.len();
        let mut this = self;
        for offset in 0..count {
            // A page the time limit left unread has no read to process. ~keep
            if reads.results[offset].is_none() {
                continue;
            }
            this.process_page(batch_start, offset, rendered, reads).await?;
        }
        Ok(this)
    }

    /// Post-process one page: recover what the read lost, then classify its paragraphs and
    /// accept or reject its text.
    async fn process_page(
        &mut self,
        batch_start: usize,
        offset: usize,
        rendered: &RenderedBatch<'_>,
        reads: &mut BatchReads,
    ) -> OcrRunResult<()> {
        let page_idx = batch_start + offset;
        let document_page_idx = self.page_index_offset + page_idx;
        let slot = PageSlot {
            offset,
            page_idx,
            document_page_idx,
            document_page_number: (document_page_idx + 1) as u32,
            encoded: &rendered.encoded.as_slice()[offset],
            slice: rendered.slice.as_deref(),
        };
        let mut ocr_result = self.take_read(&slot, reads)?;
        self.probe_read(&slot, reads, &mut ocr_result).await?;
        self.record_native_evidence(&slot, reads, &ocr_result);
        self.recover_lost_rows(&slot, reads, &mut ocr_result)?;
        let placement = self.place_read(&slot, reads, &mut ocr_result)?;
        #[cfg(all(
            feature = "pdf",
            feature = "layout-detection",
            any(feature = "ocr", feature = "ocr-wasm")
        ))]
        let layout_page_points = placement.layout_page_points;
        let detached_paragraph_scale = self
            .collect_page_payload(&slot, reads, &mut ocr_result, placement)
            .await?;
        let xobject_retry_ran_empty = self
            .retry_page_from_embedded_images(&slot, reads, &mut ocr_result)
            .await?;
        self.record_read_outcome(&slot, reads, &ocr_result, xobject_retry_ran_empty);

        #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
        let margin = if ocr_result.ocr_internal_document.is_some() || !ocr_result.ocr_elements.is_empty() {
            let frame = self
                .recognize_layout_tables(
                    &slot,
                    &ocr_result,
                    detached_paragraph_scale,
                    #[cfg(feature = "pdf")]
                    layout_page_points,
                )
                .await?;
            match ocr_result.ocr_internal_document.as_ref() {
                Some(ocr_doc) => self.assemble_layout_paragraphs(&slot, reads, &ocr_result, ocr_doc, &frame)?,
                None => MarginFilter::default(),
            }
        } else {
            MarginFilter::default()
        };
        #[cfg(all(feature = "layout-detection", not(feature = "ocr"), not(feature = "ocr-wasm")))]
        let margin = MarginFilter::default();
        #[cfg(not(feature = "layout-detection"))]
        let margin = self.assemble_plain_paragraphs(&slot, &ocr_result, detached_paragraph_scale);

        self.accept_page(&slot, reads, ocr_result, margin).await
    }
}
