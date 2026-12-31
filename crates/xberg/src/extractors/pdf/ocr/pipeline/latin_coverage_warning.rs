//! Report native Latin words omitted by an accepted read requested with Gujarati only.

use super::super::{document::native_preservation_is_automatic, stage_model_inputs::StageModelInputs};
use super::{MixedOcrContext, uses_default_ocr_pipeline};
use crate::core::diagnostics::push_warning_deduped;
use crate::pdf::native::text::PageMarginFractions;
use crate::types::ProcessingWarning;
use crate::types::internal::{ElementKind, InternalDocument};
use ahash::{AHashMap, AHashSet};
use xberg_native_pdf::layout::TextSpan;

// A few isolated names, form codes or unit symbols are insufficient evidence of lost prose. ~keep
const MIN_LOST_WORDS: usize = 3;
const MAX_TRANSCRIPT_BYTES: usize = 64 * 1024;
const MAX_PAINTED_PAGE_CHECKS: usize = 16;

impl MixedOcrContext<'_> {
    pub(super) fn warn_on_lost_native_latin(&mut self, replacements: &AHashMap<u32, String>) {
        let margins = PageMarginFractions::from_extraction_config(Some(self.config));
        if replacements.is_empty()
            || self.probing_hidden_layer
            || self.config.content_filter.is_some()
            || margins.top != 0.0
            || margins.bottom != 0.0
            || !self.is_gujarati_only_tesseract()
        {
            return;
        }

        let mut remaining = MAX_PAINTED_PAGE_CHECKS;
        for boundary in self.boundaries {
            let page = boundary.page_number;
            if remaining == 0
                || self
                    .config
                    .runtime
                    .cancel_token
                    .as_ref()
                    .is_some_and(|token| token.is_cancelled() || token.time_limit_reached())
            {
                break;
            }
            let Some(replacement) = replacements.get(&page) else {
                continue;
            };
            if !native_preservation_is_automatic(self.config, page) {
                continue;
            }
            let Some(native) = self.native_text.get(boundary.byte_start..boundary.byte_end) else {
                continue;
            };
            let structured = self.structured_ocr_pages.get(&page);
            let Some(warning) = coverage_warning(page, native, replacement, structured, || {
                let index = usize::try_from(page.checked_sub(1)?).ok()?;
                remaining -= 1;
                self.render_doc.extract_painting_spans(index).ok()
            }) else {
                continue;
            };
            push_warning_deduped(&mut self.accumulated_warnings, warning);
        }
    }

    fn is_gujarati_only_tesseract(&self) -> bool {
        let config = &self.ocr_config_owned;
        if !uses_default_ocr_pipeline(config) {
            return false;
        }
        let plugins = self.config.plugins().ocr();
        let registry = plugins.read();
        let models = if let Some(pipeline) = &self.effective_pipeline {
            let [stage] = pipeline.stages.as_slice() else {
                return false;
            };
            let Ok(backend) = registry.get(&stage.backend) else {
                return false;
            };
            if !registry.is_builtin_tesseract(&backend) {
                return false;
            }
            StageModelInputs::new(config, stage).languages()
        } else {
            if !self
                .backend
                .as_ref()
                .is_some_and(|backend| registry.is_builtin_tesseract(backend))
            {
                return false;
            }
            config.tesseract_languages()
        };
        gujarati_only(&models)
    }
}

fn gujarati_only(models: &[String]) -> bool {
    !models.is_empty()
        && models
            .iter()
            .all(|model| matches!(model.as_str(), "guj" | "script/Gujarati"))
}

fn latin_words(text: &str) -> impl Iterator<Item = &str> {
    text.split_whitespace()
        .map(|word| word.trim_matches(|c: char| c.is_ascii_punctuation()))
        .filter(|word| word.len() >= 4 && word.bytes().all(|byte| byte.is_ascii_alphabetic()))
}

fn has_gujarati_letters(text: &str) -> bool {
    text.chars()
        .filter(|&c| matches!(c, '\u{0a80}'..='\u{0aff}') && c.is_alphabetic())
        .nth(7)
        .is_some()
}

fn coverage_warning(
    page: u32,
    native: &str,
    replacement: &str,
    structured: Option<&InternalDocument>,
    painted_spans: impl FnOnce() -> Option<Vec<TextSpan>>,
) -> Option<ProcessingWarning> {
    if native.len().max(replacement.len()) > MAX_TRANSCRIPT_BYTES
        || !has_gujarati_letters(native)
        || !has_gujarati_letters(replacement)
    {
        return None;
    }
    let mut missing: AHashSet<String> = latin_words(native).map(str::to_ascii_lowercase).collect();
    remove_present_words(&mut missing, replacement);
    if missing.len() < MIN_LOST_WORDS {
        return None;
    }
    if let Some(document) = structured {
        let mut budget = MAX_TRANSCRIPT_BYTES;
        for element in &document.elements {
            budget = budget.checked_sub(element.text.len().max(1))?;
            remove_present_words(&mut missing, &element.text);
            if let ElementKind::Table { table_index } = element.kind
                && let Some(table) = document.tables.get(table_index as usize)
            {
                for cell in table.cells.iter().flatten() {
                    budget = budget.checked_sub(cell.len().max(1))?;
                    remove_present_words(&mut missing, cell);
                }
            }
        }
    }
    if missing.len() < MIN_LOST_WORDS {
        return None;
    }

    let mut verified = 0;
    let mut budget = MAX_TRANSCRIPT_BYTES;
    for span in painted_spans()? {
        budget = budget.checked_sub(span.text.len().max(1))?;
        let bbox = span.bbox;
        if span.color.is_white()
            || ![bbox.x, bbox.y, bbox.width, bbox.height]
                .into_iter()
                .all(f32::is_finite)
            || bbox.width <= 0.0
            || bbox.height <= 0.0
        {
            continue;
        }
        for word in latin_words(&span.text) {
            if missing.remove(&word.to_ascii_lowercase()) {
                verified += 1;
                if verified == MIN_LOST_WORDS {
                    return Some(ProcessingWarning {
                        source: "ocr".into(),
                        message: format!(
                            "Page {page}: OCR requested with Gujarati only omitted Latin words from \
                             the native PDF transcript. If those words are visible on the page, \
                             include an English OCR model such as eng."
                        )
                        .into(),
                    });
                }
            }
        }
    }
    None
}

fn remove_present_words(missing: &mut AHashSet<String>, text: &str) {
    for word in text
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|word| word.len() >= 4)
    {
        missing.remove(&word.to_ascii_lowercase());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Table, internal::InternalElement};
    use xberg_native_pdf::geometry::Rect;

    const GUJARATI: &str = "ગુજરાતી ભાષામાં આજે શાળામાં બાળકો સાથે મળીને વાંચે છે";
    const LATIN: &str = "Department of the Treasury and Revenue Service";

    fn painted_span(text: &str) -> TextSpan {
        TextSpan {
            text: text.into(),
            bbox: Rect::new(30.0, 40.0, 220.0, 12.0),
            ..Default::default()
        }
    }

    #[test]
    fn gujarati_only_coverage_excludes_latin_and_unknown_models() {
        for (models, expected) in [
            (vec!["guj"], true),
            (vec!["script/Gujarati"], true),
            (vec!["guj", "eng"], false),
            (vec!["guj", "custom"], false),
            (vec!["eng"], false),
            (Vec::new(), false),
        ] {
            let models = models.into_iter().map(str::to_owned).collect::<Vec<_>>();
            assert_eq!(gujarati_only(&models), expected);
        }
    }

    #[test]
    fn reports_loss_of_painted_latin_words_after_a_gujarati_read() {
        let native = format!("{GUJARATI}\n{LATIN}");
        let warning = coverage_warning(2, &native, GUJARATI, None, || Some(vec![painted_span(LATIN)]))
            .expect("the accepted read omits several painted native Latin words");
        assert_eq!(warning.source, "ocr");
        assert!(warning.message.contains("Page 2"));
        assert!(warning.message.contains("requested with Gujarati only"));
        assert!(warning.message.contains("omitted Latin words"));
        assert!(warning.message.contains("If those words are visible"));
        assert!(warning.message.contains("eng"));
        assert!(!warning.message.contains(LATIN));
    }

    #[test]
    fn needs_distinct_native_latin_words_with_painted_geometry() {
        let native = format!("{GUJARATI}\n{LATIN}");
        assert!(coverage_warning(2, &native, GUJARATI, None, || None).is_none());
        for span in [
            TextSpan {
                text: LATIN.into(),
                ..Default::default()
            },
            painted_span("Treasury Treasury Treasury Treasury XYZwidget"),
            painted_span("1560 3976 a b x W-2 irs.example.gov"),
        ] {
            assert!(coverage_warning(2, &native, GUJARATI, None, || Some(vec![span])).is_none());
        }
    }

    #[test]
    fn leaves_preserved_latin_and_single_script_pages_without_a_coverage_warning() {
        let native = format!("{GUJARATI}\n{LATIN}");
        let preserved = format!("{GUJARATI}\nDEPARTMENT-OF-THE-TREASURY AND REVENUE SERVICE");
        assert!(coverage_warning(1, &native, &preserved, None, || panic!("the text kept the words")).is_none());
        assert!(coverage_warning(1, GUJARATI, GUJARATI, None, || panic!("no native Latin")).is_none());
        assert!(coverage_warning(1, &native, LATIN, None, || panic!("no Gujarati replacement")).is_none());

        let mut document = InternalDocument::new("pdf");
        document.tables.push(Table {
            cells: vec![vec![LATIN.into()]],
            ..Default::default()
        });
        document.push_element(InternalElement::text(ElementKind::Table { table_index: 0 }, "", 0));
        assert!(
            coverage_warning(1, &native, GUJARATI, Some(&document), || panic!(
                "the published table kept the words"
            ))
            .is_none()
        );
    }
}
