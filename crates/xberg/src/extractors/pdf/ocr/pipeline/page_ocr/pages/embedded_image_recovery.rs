//! Read an embedded-image fallback and apply its selected payload before publishing the page.

use std::sync::Arc;

use xberg_native_pdf::PdfDocument;

#[cfg(async_native)]
use super::super::super::skip_optional_read_at_limit;
use super::super::super::{
    ProvenReadPolicy, XObjectRecoveryContext, push_unread_xobject_images_warning, should_adopt_xobject_retry_text,
    xobject_fallback_warning, xobject_recovery_page_document,
};
use super::super::rendering::{
    PageSource, XObjectRecoveryOutcome, fallback_render_document, page_source_needs_xobject_fallback,
    recover_page_text_from_image_xobjects,
};
use crate::core::config::{ExtractionConfig, OcrConfig, OcrQualityThresholds};
use crate::pdf::native::PdfReopen;
use crate::plugins::OcrBackend;
use crate::security::{SecurityBudget, SecurityLimits};
use crate::types::internal::InternalDocument;
use crate::types::{
    ExtractedDocument, ExtractedImage, Formula, ImagePreprocessingMetadata, LlmUsage, ProcessingWarning, Table,
};

pub(super) struct PageInput<'a> {
    pub(super) content: Option<&'a bytes::Bytes>,
    pub(super) document: Option<&'a PdfDocument>,
    pub(super) reopen: &'a PdfReopen,
    pub(super) raster: &'a PageSource,
    pub(super) document_index: usize,
    pub(super) document_pages: usize,
    pub(super) has_stored_scan: bool,
    #[cfg(async_native)]
    pub(super) detached: bool,
    #[cfg(async_native)]
    pub(super) backend_failed: bool,
}

pub(super) struct Reader<'a> {
    pub(super) config: &'a ExtractionConfig,
    pub(super) ocr_config: &'a OcrConfig,
    pub(super) thresholds: &'a OcrQualityThresholds,
    pub(super) backend: &'a Arc<dyn OcrBackend>,
}

pub(super) struct ReadState<'a> {
    pub(super) fallback_document: &'a mut Option<Option<PdfDocument>>,
    pub(super) budget: &'a mut SecurityBudget,
    pub(super) no_admitted_images: Option<&'a mut bool>,
    pub(super) image_warnings: &'a mut Vec<ProcessingWarning>,
    #[cfg(async_native)]
    pub(super) timeout_warnings: &'a mut Vec<ProcessingWarning>,
}

#[derive(Default)]
pub(super) struct Fallback {
    pub(super) needed: bool,
    pub(super) unread_at_limit: bool,
    pub(super) recovery: Option<Recovery>,
}

pub(super) struct Recovery {
    outcome: XObjectRecoveryOutcome,
    document_index: usize,
    draw_failed: bool,
}

/// A blank render may have lost its image XObjects (#1355), while a drawn raster can still
/// yield no backend text (#1444). Only the former uses the original first-read OCR config. ~keep
pub(super) async fn read(
    primary_text: &str,
    page: PageInput<'_>,
    reader: Reader<'_>,
    state: ReadState<'_>,
) -> crate::Result<Fallback> {
    if page.has_stored_scan {
        return Ok(Fallback::default());
    }
    let default_limits = SecurityLimits::default();
    let limits = reader.config.security_limits.as_ref().unwrap_or(&default_limits);
    let trigger = page_source_needs_xobject_fallback(primary_text, page.raster, limits);
    if !trigger.needs_fallback {
        return Ok(Fallback::default());
    }

    let mut fallback = Fallback {
        needed: true,
        ..Default::default()
    };
    // Layout-guided reads may have no render document. Open only when fallback is needed,
    // independently of the rotation and points-per-pixel lookups in the render state. ~keep
    let Some(document) = page
        .document
        .or_else(|| fallback_render_document(state.fallback_document, page.content, page.reopen))
    else {
        return Ok(fallback);
    };
    // A completed batch can still publish after the time limit. Its pages must not start a
    // new backend read inside the grace period. A backend failure already carries its own error. ~keep
    #[cfg(async_native)]
    if document
        .page_image_handles(page.document_index)
        .is_ok_and(|handles| !handles.is_empty())
        && skip_optional_read_at_limit(reader.config, page.content, page.detached, state.timeout_warnings)
    {
        fallback.unread_at_limit =
            !page.backend_failed && crate::extraction::blank_detection::is_page_text_blank(primary_text);
        return Ok(fallback);
    }

    let ocr_config = if trigger.draw_failed {
        reader.ocr_config.clone()
    } else {
        reader.config.ocr_for_page(reader.ocr_config, page.document_index)
    };
    fallback.recovery = recover_page_text_from_image_xobjects(
        reader.backend,
        document,
        page.document_index,
        page.document_pages,
        &ocr_config,
        XObjectRecoveryContext {
            plugins: reader.config.plugins(),
            budget: state.budget,
            blank_raster_warnings: trigger.draw_failed.then_some(state.image_warnings),
            no_admitted_images: state.no_admitted_images,
            stored_jpegs: None,
            cancel_token: reader.config.runtime.cancel_token.as_ref(),
            use_proven_source_dpi: false,
            proven_read: Some(ProvenReadPolicy {
                thresholds: reader.thresholds,
                warn_when_kept: false,
            }),
            emit_progress: true,
        },
    )
    .await?
    .map(|outcome| Recovery {
        outcome,
        document_index: page.document_index,
        draw_failed: trigger.draw_failed,
    });
    Ok(fallback)
}

pub(super) struct RecoveredPage {
    pub(super) recovered_payload: bool,
    pub(super) ran_empty: bool,
    pub(super) llm_usage: Vec<LlmUsage>,
    pub(super) tables: Vec<Table>,
    pub(super) formulas: Vec<Formula>,
    pub(super) image_preprocessing: Option<ImagePreprocessingMetadata>,
    pub(super) images: Vec<ExtractedImage>,
    pub(super) warning: ProcessingWarning,
}

impl Recovery {
    pub(super) fn apply(
        self,
        document_page_number: u32,
        primary: &mut ExtractedDocument,
        text_outside_tables_slot: &mut Option<String>,
        public_pages: &mut ahash::AHashMap<u32, InternalDocument>,
        warnings: &mut Vec<ProcessingWarning>,
    ) -> RecoveredPage {
        let XObjectRecoveryOutcome {
            text,
            text_outside_tables,
            attempted,
            images,
            llm_usage,
            mut tables,
            formulas,
            image_preprocessing,
            failure_causes,
            read_is_noise,
            document,
            ..
        } = self.outcome;
        let recovered_tables = !tables.is_empty();
        // A parsed retry becomes the page document so its headings and lists survive (#3579). ~keep
        let recovered_document = document
            .map(|document| xobject_recovery_page_document(Some(document), &text_outside_tables, document_page_number));
        // Counting a noise-only read as recovered would skip source-image strip recovery. ~keep
        let recovered_payload = (!text.trim().is_empty() || recovered_tables || !formulas.is_empty()) && !read_is_noise;
        push_unread_xobject_images_warning(warnings, document_page_number, recovered_payload, &failure_causes);
        let plan = EmbeddedImageReadPlan::plan(
            &primary.content,
            EmbeddedImageReadReplacement {
                text,
                text_outside_tables,
                document: recovered_document,
            },
            recovered_tables,
            read_is_noise,
        );
        let ran_empty = match plan {
            EmbeddedImageReadPlan::Replace(replacement) => {
                replacement.apply(
                    primary,
                    text_outside_tables_slot,
                    public_pages,
                    document_page_number,
                    &mut tables,
                );
                false
            }
            EmbeddedImageReadPlan::KeepPrimaryWithTables(text) => {
                *text_outside_tables_slot = Some(text);
                false
            }
            EmbeddedImageReadPlan::KeepPrimary => attempted > 0 && !recovered_payload,
        };
        RecoveredPage {
            recovered_payload,
            ran_empty,
            llm_usage,
            tables,
            formulas,
            image_preprocessing,
            images,
            warning: xobject_fallback_warning(self.document_index, attempted, self.draw_failed),
        }
    }
}

enum EmbeddedImageReadPlan {
    Replace(Box<EmbeddedImageReadReplacement>),
    KeepPrimaryWithTables(String),
    KeepPrimary,
}

impl EmbeddedImageReadPlan {
    fn plan(
        primary_text: &str,
        retry: EmbeddedImageReadReplacement,
        recovered_tables: bool,
        read_is_noise: bool,
    ) -> Self {
        if !read_is_noise && should_adopt_xobject_retry_text(primary_text, &retry.text) {
            Self::Replace(Box::new(retry))
        } else if recovered_tables {
            Self::KeepPrimaryWithTables(retry.text_outside_tables)
        } else {
            Self::KeepPrimary
        }
    }
}

struct EmbeddedImageReadReplacement {
    text: String,
    text_outside_tables: String,
    document: Option<crate::types::internal::InternalDocument>,
}

impl EmbeddedImageReadReplacement {
    fn apply(
        self,
        read: &mut crate::types::ExtractedDocument,
        retry_text_outside_tables: &mut Option<String>,
        public_pages: &mut ahash::AHashMap<u32, crate::types::internal::InternalDocument>,
        page_number: u32,
        tables: &mut Vec<crate::types::Table>,
    ) {
        read.content = self.text;
        *retry_text_outside_tables = Some(self.text_outside_tables);
        if let Some(document) = self.document {
            // The parsed page already carries the recovered tables (#2014).
            tables.clear();
            public_pages.insert(page_number, document);
        } else {
            // A parsed document from the primary read no longer describes the page.
            public_pages.remove(&page_number);
        }
        // Structure and confidence from the replaced read do not describe the adopted text.
        read.ocr_internal_document = None;
        read.ocr_elements = Vec::new();
        // Keep the published metadata, but the original raster no longer describes the selected text.
        read.ocr_read_receipt = Some(crate::ocr_receipt::OcrReadReceipt::default());
        for key in [
            "mean_text_conf",
            "word_count",
            crate::ocr_metadata_keys::OCR_TESSERACT_DICT_INVALID_WORD_RATIO_METADATA_KEY,
        ] {
            read.metadata.additional.remove(key);
        }
    }
}

#[cfg(test)]
mod embedded_image_read_tests {
    use super::*;
    use crate::extractors::pdf::ocr::document::{page_read_dimensions, processed_ocr_layout_dimensions};

    #[test]
    fn replacement_swaps_page_structure_and_drops_primary_read_evidence() {
        for has_parsed_retry in [false, true] {
            let page_number = 3;
            let evidence_keys = [
                "mean_text_conf",
                "word_count",
                crate::ocr_metadata_keys::OCR_TESSERACT_DICT_INVALID_WORD_RATIO_METADATA_KEY,
            ];
            let primary_doc = xobject_recovery_page_document(None, "old page", page_number);
            let mut read = crate::types::ExtractedDocument {
                content: "old page".into(),
                ocr_internal_document: Some(primary_doc.clone()),
                ocr_elements: vec![crate::types::OcrElement::default()],
                ocr_read_receipt: Some(crate::ocr_receipt::OcrReadReceipt {
                    processed_size: Some((300, 400)),
                    psm: Some(6),
                    ..Default::default()
                }),
                ..Default::default()
            };
            crate::ocr_receipt::set_processed_size(&mut read.metadata.additional, 100, 200);
            for key in evidence_keys {
                read.metadata.additional.insert(key.into(), 1.into());
            }
            read.metadata.additional.insert("other".into(), 2.into());
            let mut public_pages = ahash::AHashMap::from([(page_number, primary_doc)]);
            let mut table_text = None;
            let mut tables = vec![crate::types::Table::default()];
            let plan = EmbeddedImageReadPlan::plan(
                &read.content,
                EmbeddedImageReadReplacement {
                    text: "recovered page text".into(),
                    text_outside_tables: "recovered text".into(),
                    document: has_parsed_retry.then(|| {
                        let mut builder = crate::types::internal_builder::InternalDocumentBuilder::new("pdf");
                        builder.push_heading(2, "recovered page", None, None);
                        builder.push_table_from_cells(&[vec!["cell".to_owned()]], None, None);
                        xobject_recovery_page_document(Some(builder.build()), "recovered text", page_number)
                    }),
                },
                true,
                false,
            );
            let EmbeddedImageReadPlan::Replace(replacement) = plan else {
                panic!("the longer non-noise read must replace the primary read");
            };
            replacement.apply(&mut read, &mut table_text, &mut public_pages, page_number, &mut tables);
            assert_eq!(read.content, "recovered page text");
            assert_eq!(table_text.as_deref(), Some("recovered text"));
            assert!(read.ocr_internal_document.is_none());
            assert!(read.ocr_elements.is_empty());
            assert_eq!(page_read_dimensions(&read), None);
            assert_eq!(processed_ocr_layout_dimensions(&read.metadata), Some((100, 200)));
            assert!(
                evidence_keys
                    .iter()
                    .all(|key| !read.metadata.additional.contains_key(*key))
            );
            assert_eq!(read.metadata.additional.get("other"), Some(&serde_json::json!(2)));
            assert_eq!(
                public_pages.get(&page_number).map(|doc| doc.elements[0].text.as_str()),
                has_parsed_retry.then_some("recovered page")
            );
            if let Some(doc) = public_pages.get(&page_number) {
                assert_eq!(doc.tables.len(), 1);
                assert!(tables.is_empty());
            } else {
                assert_eq!(tables.len(), 1);
            }
        }
    }

    #[test]
    fn noisy_or_empty_retries_keep_primary_text_and_can_keep_tables() {
        for (retry_text, is_noise) in [("", false), ("a longer but noisy retry", true)] {
            for recovered_tables in [false, true] {
                let plan = EmbeddedImageReadPlan::plan(
                    "primary",
                    EmbeddedImageReadReplacement {
                        text: retry_text.into(),
                        text_outside_tables: "outside tables".into(),
                        document: None,
                    },
                    recovered_tables,
                    is_noise,
                );
                match plan {
                    EmbeddedImageReadPlan::KeepPrimaryWithTables(text) if recovered_tables => {
                        assert_eq!(text, "outside tables");
                    }
                    EmbeddedImageReadPlan::KeepPrimary if !recovered_tables => {}
                    _ => panic!("a rejected retry must not replace the primary read"),
                }
            }
        }
    }
}
