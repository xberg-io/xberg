//! Publish the selected read's OCR elements and formulas before embedded-image fallback.

use crate::core::config::ocr::OcrConfig;
use crate::core::diagnostics::push_warning_deduped;
use crate::extractors::pdf::ocr::document::{
    formula_bbox_to_page_points, ocr_margin_filter_capability_warning, public_ocr_elements_for_pdf_page,
};
use crate::extractors::pdf::ocr::rendering::FullPdfRenderState;
use crate::pdf::native::text::PageMarginFractions;
use crate::types::{ExtractedDocument, Formula, OcrElement, ProcessingWarning};

pub(super) struct Page<'a> {
    pub(super) index: usize,
    pub(super) number: u32,
    pub(super) margins: PageMarginFractions,
    pub(super) processed_raster: Option<(u32, u32)>,
    pub(super) render_raster: (u32, u32),
    pub(super) native_render: Option<&'a FullPdfRenderState>,
}

pub(super) struct Output<'a> {
    pub(super) elements: &'a mut Vec<OcrElement>,
    pub(super) formulas: &'a mut Vec<Formula>,
    pub(super) margin_warnings: &'a mut Vec<ProcessingWarning>,
}

pub(super) fn publish(read: &mut ExtractedDocument, config: &OcrConfig, page: Page<'_>, output: Output<'_>) {
    if !read.ocr_elements.is_empty() {
        let layout_height = page.processed_raster.map_or(page.render_raster.1, |(_, height)| height);
        let (elements, outcome) =
            public_ocr_elements_for_pdf_page(&mut read.ocr_elements, config, page.number, layout_height, page.margins);
        if outcome.missing_geometry && !elements.is_empty() {
            push_warning_deduped(output.margin_warnings, ocr_margin_filter_capability_warning());
        }
        output.elements.extend(elements);
    }

    for mut formula in std::mem::take(&mut read.formulas) {
        formula.page = Some(page.number);
        if let Some((doc, _, _)) = page.native_render {
            let (width, height) = page.render_raster;
            formula_bbox_to_page_points(&mut formula, doc, page.index, Some(&read.metadata), width, height);
        }
        output.formulas.push(formula);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{OcrBoundingGeometry, OcrElementConfig};

    #[test]
    fn publishes_selected_artifacts_in_the_processed_page_frame() {
        let element_at = |text: &str, top| OcrElement {
            text: text.to_string(),
            geometry: OcrBoundingGeometry::Rectangle {
                left: 10,
                top,
                width: 20,
                height: 5,
            },
            ..Default::default()
        };
        let mut read = ExtractedDocument {
            ocr_elements: vec![element_at("Body", 45), element_at("Footer", 90)],
            formulas: vec![Formula {
                latex: "a+b".to_string(),
                bbox: None,
                page: Some(1),
            }],
            ..Default::default()
        };
        let config = OcrConfig {
            element_config: Some(OcrElementConfig {
                include_elements: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut elements = Vec::new();
        let mut formulas = Vec::new();
        let mut margin_warnings = Vec::new();
        publish(
            &mut read,
            &config,
            Page {
                index: 6,
                number: 7,
                margins: PageMarginFractions { top: 0.0, bottom: 0.10 },
                processed_raster: Some((100, 100)),
                render_raster: (200, 200),
                native_render: None,
            },
            Output {
                elements: &mut elements,
                formulas: &mut formulas,
                margin_warnings: &mut margin_warnings,
            },
        );

        assert_eq!(read.ocr_elements.len(), 2);
        assert!(read.ocr_elements.iter().all(|element| element.page_number == 7));
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0].text, "Body");
        assert_eq!(elements[0].page_number, 7);
        assert!(margin_warnings.is_empty());
        assert!(read.formulas.is_empty());
        assert_eq!(formulas.len(), 1);
        assert_eq!(formulas[0].latex, "a+b");
        assert_eq!(formulas[0].page, Some(7));
    }
}
