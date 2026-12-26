//! Finishing phases that settle the page texts of a run.

// Which bindings and imports a phase reads differs per build. ~keep
#![allow(unused_mut, unused_imports, unused_variables)]

use super::super::*;
use super::*;

impl PageOcrContext<'_> {
    /// Settle the failed-page warnings and fail the run when nothing at all was read.
    pub(super) fn settle_page_failures(&mut self) -> OcrRunResult<()> {
        for (page_idx, recovered, warning) in std::mem::take(&mut self.pending_page_failure_warnings) {
            if recovered && self.rejected_pages[page_idx] {
                let page = (self.page_index_offset + page_idx + 1) as u32;
                for failure in self.page_failures.iter_mut().filter(|failure| failure.page == page) {
                    failure.recovered = false;
                    self.page_failure_warnings
                        .push(discarded_xobject_retry_warning(failure, false));
                }
            } else {
                self.page_failure_warnings.push(warning);
            }
        }

        if self
            .config
            .runtime
            .cancel_token
            .as_ref()
            .is_some_and(|token| token.is_cancelled())
        {
            return Err(crate::XbergError::Cancelled.into());
        }

        // Degrading a per-page failure to a warning must not turn a wholesale OCR failure into a
        // silently empty document: when every page failed *and* nothing was recovered from any
        // page's embedded images, there is no partial result to preserve, so report it (#1444).
        if !self.page_backend_errors.is_empty()
            && self.page_backend_errors.len() == self.total_pages
            && self.page_texts.iter().all(|text| text.trim().is_empty())
            && self
                .pages_with_recovered_xobject_payload
                .iter()
                .all(|recovered| !recovered)
        {
            let total_pages = self.total_pages;
            let first_error = std::mem::take(&mut self.page_backend_errors)
                .into_iter()
                .next()
                .expect("at least one page failed");
            let first_failure = describe_page_failure(&first_error);
            let headline = format!("OCR failed on all {total_pages} page(s)");
            let (message, cli_message) = if self.pages_with_empty_xobject_retry.is_empty() {
                let summary = format!("{headline} and no text could be recovered from the pages' embedded images");
                (format!("{summary}; first failure: {first_failure}"), summary)
            } else {
                let retry = format!(
                    "The embedded-image retry ran on {} of these page(s) and also returned no text.",
                    self.pages_with_empty_xobject_retry.len()
                );
                (
                    format!("{headline}; first failure: {first_failure}. {retry}"),
                    format!("{headline}. {retry}"),
                )
            };
            let error = crate::XbergError::all_page_ocr_failure(message, cli_message, first_error);
            return Err(FailedOcrRun {
                error,
                page_failures: std::mem::take(&mut self.page_failures),
                vlm_escalation_refusal: None,
                unrecovered_glyphs_on_page_one: 0,
            });
        }
        Ok(())
    }

    /// Drop the symbol-noise lines of kept pages. Returns each changed page's text before that.
    pub(super) fn prune_symbol_noise(&mut self) -> Vec<(usize, String)> {
        let mut unpruned_page_texts: Vec<(usize, String)> = Vec::new();
        for verdict in self
            .recognition_noise_verdicts
            .iter()
            .filter(|verdict| !verdict.discarded)
        {
            let Some(page_idx) = verdict.page_index.checked_sub(self.page_index_offset) else {
                continue;
            };
            let page_number = (verdict.page_index + 1) as u32;
            if page_idx >= self.page_texts.len()
                || self.rejected_pages[page_idx]
                || self
                    .collected_tables
                    .iter()
                    .any(|table| table.page_number == page_number)
            {
                continue;
            }
            if self.ocr_output_thresholds.prune_symbol_noise_lines
                && super::symbol_noise_lines::page_is_dominated_by_noise_lines(self.page_texts[page_idx].lines())
            {
                #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                let retained = self.paint_retention.get(&page_idx).and_then(|evidence| {
                    evidence.reconcile(&self.page_texts[page_idx]).filter(|word| {
                        self.all_page_paragraphs[page_idx].as_ref().is_none_or(|paragraphs| {
                            super::symbol_noise_lines::paint::paragraphs_own_line(paragraphs, word)
                        })
                    })
                });
                #[cfg(not(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32"))))]
                let retained = None;
                #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                if !self
                    .config
                    .runtime
                    .cancel_token
                    .as_ref()
                    .is_some_and(|token| token.is_cancelled())
                    && self.public_ocr_pages.get(&page_number).is_none_or(|doc| {
                        doc.tables.is_empty() && super::symbol_noise_lines::elements_are_prunable(doc)
                    })
                    && let Some(word) = self
                        .background_noise
                        .get(&page_idx)
                        .and_then(|evidence| evidence.reconcile(&self.page_texts[page_idx]))
                {
                    let original = self.page_texts[page_idx].clone();
                    let (removed, background_removed) = super::symbol_noise_lines::texture::prune(
                        &mut self.page_texts[page_idx],
                        None,
                        self.all_page_paragraphs[page_idx].as_mut(),
                        self.public_ocr_pages.get_mut(&page_number),
                        &[word],
                        retained,
                    );
                    unpruned_page_texts.push((page_idx, original));
                    self.recognition_noise_warnings
                        .push(super::symbol_noise_lines::pruned_lines_warning(
                            verdict.page_index + 1,
                            removed,
                        ));
                    if background_removed != 0 {
                        self.recognition_noise_warnings
                            .push(super::symbol_noise_background::warning(page_number, background_removed));
                    }
                    continue;
                }
                let (pruned, removed) =
                    super::symbol_noise_lines::prune_text_with_retention(&self.page_texts[page_idx], retained);
                unpruned_page_texts.push((page_idx, std::mem::replace(&mut self.page_texts[page_idx], pruned)));
                if let Some(paragraphs) = self.all_page_paragraphs[page_idx].as_mut() {
                    super::symbol_noise_lines::prune_paragraphs_with_retention(paragraphs, retained);
                }
                self.recognition_noise_warnings
                    .push(super::symbol_noise_lines::pruned_lines_warning(
                        verdict.page_index + 1,
                        removed,
                    ));
            }
        }
        unpruned_page_texts
    }

    /// Remove what the quality gates rejected and give every unstructured page its paragraphs.
    pub(super) fn drop_rejected_pages(&mut self) {
        // A page the quality gate rejected must not keep its structured paragraphs either.
        //
        // The paragraphs and the page text are two renderings of the same OCR output, built by
        // different assemblies: `all_page_paragraphs` above, `page_texts` from
        // `accept_or_reject_ocr_page`. Only the text was ever judged, and the rendered document
        // is built exclusively from the paragraphs -- so a scanned survey plat lost its text,
        // logged its warning, and rendered its garbage anyway. The mixed route already couples
        // the two (`ocr_results.retain` feeding `merge_structured_ocr_pages_into_internal_document`);
        // this is that same coupling for the force-ocr route, which never had it.
        //
        // Clearing before `fill_unstructured_ocr_pages` is deliberate and safe: that function
        // only rebuilds paragraphs from `page_texts[page_index]`, which is empty for exactly
        // these pages, so it cannot resurrect them.
        for (page_idx, page_rejected) in self.rejected_pages.iter().enumerate() {
            if *page_rejected {
                self.all_page_paragraphs[page_idx] = None;
            }
        }
        discard_ocr_elements_from_rejected_pages(
            &mut self.all_ocr_elements,
            &self.rejected_pages,
            self.page_index_offset,
        );
        discard_rejected_ocr_page_payloads(
            &mut self.collected_tables,
            &mut self.accumulated_formulas,
            &self.rejected_pages,
            self.page_index_offset,
        );

        #[cfg(feature = "pdf")]
        {
            let retained_payload_pages: ahash::AHashSet<u32> = self
                .collected_tables
                .iter()
                .map(|table| table.page_number)
                .chain(self.accumulated_formulas.iter().filter_map(|formula| formula.page))
                .collect();
            let retained_noise_pages: ahash::AHashSet<_> = self
                .recognition_noise_verdicts
                .iter()
                .filter(|verdict| !verdict.discarded)
                .map(|verdict| verdict.page_index)
                .collect();
            for (page_idx, text) in self.page_texts.iter().enumerate() {
                let document_page_index = self.page_index_offset + page_idx;
                if (text.trim().is_empty() || retained_noise_pages.contains(&document_page_index))
                    && !retained_payload_pages.contains(&((document_page_index + 1) as u32))
                    && let Some(dpi) = self.raster_dpis.get(&page_idx)
                    && let Some(warning) = dpi.empty_text_warning(document_page_index)
                {
                    crate::core::diagnostics::push_warning_deduped(&mut self.backend_page_warnings, warning);
                }
            }
        }

        // A page that adopted the retry text is refilled from the retry lines no recovered table
        // carries, and is claimed by its tables when they carry every line (#2014).
        let mut refill_texts = std::borrow::Cow::Borrowed(self.page_texts.as_slice());
        for (page_idx, text_outside_tables) in std::mem::take(&mut self.retry_texts_outside_tables)
            .into_iter()
            .enumerate()
        {
            if let Some(text_outside_tables) = text_outside_tables
                && !self.rejected_pages[page_idx]
            {
                self.pages_text_claimed_by_tables[page_idx] = text_outside_tables.trim().is_empty();
                refill_texts.to_mut()[page_idx] = text_outside_tables;
            }
        }
        // ~keep Detached PDF pages retain their PDF document; only standalone images reach
        // this fallback without either PDF source. Remove legacy table transcripts before
        // paragraph synthesis, preserving the raw OCR text and authoritative public nodes.
        if self.content.is_none() && self.xobject_document.is_none() {
            for (page_idx, paragraphs) in self.all_page_paragraphs.iter().enumerate() {
                let page = (self.page_index_offset + page_idx + 1) as u32;
                if paragraphs.as_ref().is_some_and(|paragraphs| !paragraphs.is_empty())
                    || self.public_ocr_pages.contains_key(&page)
                    || self.rejected_pages[page_idx]
                {
                    continue;
                }
                let text = &refill_texts[page_idx];
                let prose = super::strip_embedded_gfm_tables(
                    text,
                    self.collected_tables.iter().filter(|table| table.page_number == page),
                );
                if prose != *text {
                    self.pages_text_claimed_by_tables[page_idx] = prose.trim().is_empty();
                    refill_texts.to_mut()[page_idx] = prose;
                }
            }
        }
        // ~keep A standalone image has no later native-PDF table handoff. Complete cell-only
        // sidecars before assembly so every accepted table receives its canonical IR node.
        // This follows page rejection and transcript stripping, and precedes normalization
        // and authoritative public-node replacement (#2226).
        fill_unstructured_ocr_pages(
            &mut self.all_page_paragraphs,
            &refill_texts,
            &self.pages_text_claimed_by_tables,
        );
    }
}
