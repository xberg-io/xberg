//! Finishing phases that build the document a run returns.

// Which bindings and imports a phase reads differs per build. ~keep
#![allow(unused_mut, unused_imports, unused_variables)]

use super::super::*;
use super::*;

impl PageOcrContext<'_> {
    /// Build the run's document from the page paragraphs, and keep the paragraphs for the caller.
    pub(super) fn assemble_run_document(
        &mut self,
    ) -> (Option<crate::types::internal::InternalDocument>, Vec<RunPageParagraphs>) {
        #[cfg(feature = "pdf")]
        let external_image_page_rotations: Option<&[u32]> = self
            .external_image_page_geometry
            .as_ref()
            .map(|geometry| geometry.rotations.as_slice());
        let standalone_image = self.content.is_none() && self.xobject_document.is_none();
        #[cfg(feature = "pdf")]
        let sideways_pages: Vec<Option<half_turn::QuarterTurn>> = self
            .page_turns
            .iter()
            .zip(&self.paragraph_rasters)
            .zip(&self.all_page_paragraphs)
            .map(|((&turn, &raster), paragraphs)| {
                let turn = half_turn::QuarterTurn::new(turn, raster?)?;
                (!half_turn::text_runs_across(paragraphs.as_deref().unwrap_or_default())).then_some(turn)
            })
            .collect();
        // The structure pass below reads each page where its text is upright. ~keep
        #[cfg(feature = "pdf")]
        let heuristically_restructured_ocr_pages =
            |pages: &[Vec<crate::pdf::structure::types::PdfParagraph>],
             page_heights: &[f32],
             tables: &[crate::types::Table],
             config: &ExtractionConfig| {
                let half_turned: Vec<bool> = self.page_turns.iter().map(|&turn| turn == 180).collect();
                half_turn::restructured_upright(pages, &half_turned, tables, page_heights, |pages| {
                    half_turn::restructured_sideways_upright(
                        pages,
                        &sideways_pages,
                        tables,
                        page_heights,
                        |pages, page_heights, turns| {
                            if turns.iter().all(Option::is_none) {
                                return heuristically_restructured_ocr_pages(pages, page_heights, tables, config);
                            }
                            // Tables keep every frame, so only the furniture pass reads upright. ~keep
                            heuristically_restructured_ocr_pages_with_furniture_strip(
                                pages,
                                tables,
                                config,
                                |pages, filter| {
                                    half_turn::with_quarter_turns_upright(
                                        pages,
                                        turns,
                                        page_heights,
                                        |pages, heights| {
                                            crate::pdf::structure::pipeline::strip_repeating_text_from_pages(
                                                pages,
                                                heights,
                                                filter.include_headers,
                                                filter.include_footers,
                                            );
                                        },
                                    );
                                },
                            )
                        },
                    )
                })
            };
        {
            let has_structured = self
                .all_page_paragraphs
                .iter()
                .zip(&self.pages_text_claimed_by_tables)
                .any(|(paragraphs, claimed_by_tables)| {
                    paragraphs.as_ref().is_some_and(|paragraphs| !paragraphs.is_empty()) || *claimed_by_tables
                })
                || (standalone_image
                    && self
                        .collected_tables
                        .iter()
                        .any(|table| !crate::table_to_markdown(table).trim().is_empty()));
            if has_structured {
                let pages: Vec<Vec<crate::pdf::structure::types::PdfParagraph>> =
                    std::mem::take(&mut self.all_page_paragraphs)
                        .into_iter()
                        .map(|opt| opt.unwrap_or_default())
                        .collect();
                #[cfg(feature = "layout-detection")]
                let pages = {
                    let mut pages = pages;
                    crate::pdf::structure::adapters::promote_anchored_ordered_list_sequences(&mut pages);
                    pages
                };
                // Document-global heading/list heuristic: `ocr_doc_to_paragraphs` /
                // `ocr_doc_to_layout_paragraphs` (above) build `pages` one OCR page at a
                // time and never call it, which is why every non-layout OCR route has
                // emitted zero headings and zero list items regardless of output format.
                // `None` (Plain output, or pages ML layout already classified) falls
                // through to the pre-existing assembly unchanged. Skipped entirely when
                // `skip_document_global_heuristic` is set -- see this function's own doc
                // comment: the caller wants the *bare* `pages` back to run this pass
                // itself, document-wide, and a heuristic run here first would either be
                // wasted (too few pages to cluster) or would mark `pages` "already
                // structured" and block that wider pass from doing anything.
                #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
                let detached_table_document = (self.detached_table_pair
                    && pages.as_slice().first().is_some_and(Vec::is_empty)
                    && self.public_ocr_pages.is_empty()
                    && self.pages_with_recovered_xobject_payload == [false])
                .then(|| detached_table_pair::assemble(&self.collected_tables))
                .flatten();
                #[cfg(not(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32"))))]
                let detached_table_document: Option<crate::types::internal::InternalDocument> = None;
                let doc = if detached_table_document.is_some() {
                    detached_table_document
                } else if self.skip_document_global_heuristic || {
                    #[cfg(all(
                        feature = "ocr",
                        feature = "layout-detection",
                        feature = "tokio-runtime",
                        not(target_arch = "wasm32")
                    ))]
                    {
                        self.ordered_layout_pages.iter().any(|&ordered| ordered)
                    }
                    #[cfg(not(all(
                        feature = "ocr",
                        feature = "layout-detection",
                        feature = "tokio-runtime",
                        not(target_arch = "wasm32")
                    )))]
                    {
                        false
                    }
                } {
                    Some(crate::pdf::structure::assemble_internal_document_ref(
                        &pages,
                        &self.collected_tables,
                        None,
                        &[],
                        &Default::default(),
                    ))
                } else {
                    match heuristically_restructured_ocr_pages(
                        &pages,
                        &self.ocr_page_heights,
                        &self.collected_tables,
                        self.config,
                    ) {
                        Some(doc) => Some(doc),
                        None => {
                            // The document-global heading/list heuristic declined to run (Plain
                            // output, or a paragraph was already ML-layout-classified) or found
                            // nothing. Apply a text-marker-only list pass to the bare pages before
                            // falling back to plain assembly, so a non-layout OCR document that
                            // never reaches the heuristic still gets *some* list-item recovery
                            // (#713) -- this never touches `heading_level`, so it cannot regress
                            // heading detection the way pre-classifying before the heuristic call
                            // would (see `apply_ocr_text_list_fallback`'s own doc comment on the
                            // "already structured" gate this must not trip).
                            let mut fallback_pages = pages.clone();
                            for (page_idx, page) in fallback_pages.iter_mut().enumerate() {
                                apply_ocr_text_list_fallback(page);
                                // #729: recover a bare marker no ML hint ever classified --
                                // see `adapters::reattach_detached_ocr_list_markers`'s doc
                                // comment.
                                // #760: same rotation lookup as `assemble_ocr_page_paragraphs`'s
                                // call site above -- an explicit override wins, otherwise this
                                // page's own known PDF `/Rotate`, defaulting to `0`.
                                #[cfg(feature = "pdf")]
                                let page_rotation_degrees = if self.page_rotation_override != 0 {
                                    self.page_rotation_override
                                } else {
                                    self.lazy_pdf_render_state
                                        .as_ref()
                                        .and_then(|(_, _, rotations)| rotations.get(page_idx))
                                        .or_else(|| {
                                            external_image_page_rotations.as_ref().and_then(|r| r.get(page_idx))
                                        })
                                        .copied()
                                        .unwrap_or(0)
                                };
                                #[cfg(not(feature = "pdf"))]
                                let page_rotation_degrees: u32 = 0;
                                crate::pdf::structure::adapters::reattach_detached_ocr_list_markers(
                                    page,
                                    page_rotation_degrees,
                                );
                            }
                            // The document-global pass declined, so nothing above marked running
                            // furniture; the pages still need the cross-page pass the native route
                            // always runs, or a scanned header stays in the body.
                            let filter = self.config.content_filter.clone().unwrap_or_default();
                            if filter.strip_repeating_text {
                                let strip = |pages: &mut [Vec<crate::pdf::structure::types::PdfParagraph>],
                                             page_heights: &[f32]| {
                                    crate::pdf::structure::pipeline::strip_repeating_text_from_pages(
                                        pages,
                                        page_heights,
                                        filter.include_headers,
                                        filter.include_footers,
                                    );
                                };
                                #[cfg(feature = "pdf")]
                                half_turn::with_quarter_turns_upright(
                                    &mut fallback_pages,
                                    &sideways_pages,
                                    &self.ocr_page_heights,
                                    strip,
                                );
                                #[cfg(not(feature = "pdf"))]
                                strip(&mut fallback_pages, &self.ocr_page_heights);
                            }
                            Some(crate::pdf::structure::assemble_internal_document(
                                fallback_pages,
                                &self.collected_tables,
                                None,
                                &[],
                                &Default::default(),
                            ))
                        }
                    }
                };
                let pages = pages
                    .into_iter()
                    .zip(std::mem::take(&mut self.page_ocr_scales))
                    .zip(std::mem::take(&mut self.detached_page_scales))
                    .enumerate()
                    .map(
                        |(_page_index, ((paragraphs, ocr_scale), detached_ocr_scale))| RunPageParagraphs {
                            #[cfg(feature = "pdf")]
                            raster_px: self.paragraph_rasters[_page_index],
                            #[cfg(all(
                                feature = "pdf",
                                feature = "ocr",
                                feature = "tokio-runtime",
                                not(target_arch = "wasm32")
                            ))]
                            leading_khmer_rows: self.leading_khmer_rows.remove(&_page_index),
                            #[cfg(all(
                                feature = "ocr",
                                feature = "layout-detection",
                                feature = "tokio-runtime",
                                not(target_arch = "wasm32")
                            ))]
                            column_lanes: self.column_lanes_by_page[_page_index].take(),
                            preserve_ordered_layout: {
                                #[cfg(all(
                                    feature = "ocr",
                                    feature = "layout-detection",
                                    feature = "tokio-runtime",
                                    not(target_arch = "wasm32")
                                ))]
                                {
                                    self.ordered_layout_pages[_page_index]
                                }
                                #[cfg(not(all(
                                    feature = "ocr",
                                    feature = "layout-detection",
                                    feature = "tokio-runtime",
                                    not(target_arch = "wasm32")
                                )))]
                                {
                                    false
                                }
                            },
                            paragraphs,
                            ocr_scale,
                            detached_ocr_scale,
                        },
                    )
                    .collect();
                (doc, pages)
            } else {
                (None, Vec::new())
            }
        }
    }

    /// Apply what the finished document needs beyond its paragraphs: certified rows, adopted page
    /// documents, table grids and the tall-page augmentation.
    // Only the tall-page augmentation writes through `result`. ~keep
    #[cfg_attr(
        not(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32"))),
        allow(clippy::ptr_arg)
    )]
    pub(super) async fn complete_run_document(
        &mut self,
        ocr_doc: Option<crate::types::internal::InternalDocument>,
        raw_page_paragraphs: &mut [RunPageParagraphs],
        result: &mut String,
        unpruned_text: &mut Option<String>,
    ) -> OcrRunResult<Option<crate::types::internal::InternalDocument>> {
        let base_ocr_config = self.resolved_ocr_config.as_ref();
        let standalone_image = self.content.is_none() && self.xobject_document.is_none();
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let ocr_doc = {
            let mut ocr_doc = ocr_doc;
            if self.rejected_pages == [false]
                && self.public_ocr_pages.is_empty()
                && let (Some(doc), Some(rows)) = (ocr_doc.as_mut(), self.owned_scan_rows.as_deref())
            {
                super::document::certify_scan_html_paragraph(doc, rows);
            }
            ocr_doc
        };

        // Public nodes are already semantic structure. Do not offer flattened copies
        // to the mixed route's document-global paragraph reconstruction pass.
        for page in self.public_ocr_pages.keys() {
            if let Some(index) = (*page as usize).checked_sub(self.page_index_offset + 1)
                && let Some(page) = raw_page_paragraphs.get_mut(index)
            {
                page.paragraphs.clear();
            }
        }
        let ocr_doc = if self.public_ocr_pages.is_empty() {
            ocr_doc
        } else {
            let accepted: ahash::AHashMap<u32, String> = self
                .page_texts
                .iter()
                .enumerate()
                .filter(|(index, _)| !self.rejected_pages[*index])
                .filter_map(|(index, text)| {
                    let page = (self.page_index_offset + index + 1) as u32;
                    self.public_ocr_pages.contains_key(&page).then(|| (page, text.clone()))
                })
                .collect();
            let mut document = ocr_doc.unwrap_or_else(|| crate::types::internal::InternalDocument::new("pdf"));
            super::document::merge_structured_ocr_pages_into_internal_document(
                &mut document,
                &accepted,
                &self.public_ocr_pages,
            );
            // A standalone image read from an adopted page document stays adopted. A PDF keeps the
            // mark it has, because the mark changes how page ranges are derived. ~keep
            document.adopted_ocr_document |= standalone_image
                && accepted.keys().any(|page| {
                    self.public_ocr_pages
                        .get(page)
                        .is_some_and(|read| read.adopted_ocr_document)
                });
            Some(document)
        };

        #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
        let ocr_doc = match ocr_doc {
            Some(mut document) => {
                crate::types::internal::table_grid::attach_recognized_table_grids(
                    &mut document,
                    &self.collected_table_grids,
                )
                .map_err(|error| crate::XbergError::Parsing {
                    message: "Failed to retain recognized PDF OCR table geometry".to_owned(),
                    source: Some(Box::new(error)),
                })?;
                Some(document)
            }
            None => None,
        };

        #[cfg(all(
            feature = "ocr",
            feature = "pdf",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let ocr_doc = {
            let mut ocr_doc = ocr_doc;
            if let (Some(proof), Some(document), [page], Some((pdf, _, _))) = (
                self.tall_ordered_primary.take(),
                ocr_doc.as_mut(),
                self.page_texts.as_mut_slice(),
                self.lazy_pdf_render_state.as_ref(),
            ) && page == result
                && !skip_optional_read_at_limit(
                    self.config,
                    self.content,
                    self.detached_page.is_some(),
                    &mut self.page_failure_warnings,
                )
                && super::tall_source::augmentation::augment(
                    proof,
                    (document, page),
                    &self.backend,
                    self.config,
                    &self.config.ocr_for_page(base_ocr_config, self.page_index_offset),
                    pdf,
                    &mut self.page_failure_warnings,
                )
                .await?
            {
                result.clone_from(page);
                *unpruned_text = None;
            }
            ocr_doc
        };
        Ok(ocr_doc)
    }
}
