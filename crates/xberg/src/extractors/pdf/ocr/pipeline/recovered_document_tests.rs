use super::*;
use crate::types::internal::InternalDocument;

/// One page's embedded-image retry as the multi-page recovery receives it.
fn read(text: &str, document: Option<InternalDocument>, tables: Vec<crate::types::Table>) -> XObjectRecoveryOutcome {
    XObjectRecoveryOutcome {
        text: text.to_owned(),
        text_outside_tables: text.to_owned(),
        attempted: 1,
        images: Vec::new(),
        llm_usage: Vec::new(),
        tables,
        formulas: Vec::new(),
        image_preprocessing: None,
        tesseract_psm: None,
        failure_causes: Vec::new(),
        warnings: Vec::new(),
        mean_confidence: None,
        read_is_noise: false,
        document,
    }
}

fn parsed_page(heading: &str) -> InternalDocument {
    let mut builder = crate::types::internal_builder::InternalDocumentBuilder::new("pdf");
    builder.push_heading(1, heading, None, None);
    builder.build()
}

fn table_on(page_number: u32) -> crate::types::Table {
    crate::types::Table {
        cells: vec![vec!["Item".to_owned()]],
        page_number,
        ..Default::default()
    }
}

fn headings(document: &InternalDocument) -> Vec<&str> {
    document
        .elements
        .iter()
        .filter(|element| matches!(element.kind, crate::types::internal::ElementKind::Heading { .. }))
        .map(|element| element.text.as_str())
        .collect()
}

/// A page with text that kept only flat text would drop out of the joined document, so the page
/// set stays flat. A page with no text and no document does not count as flat text.
#[test]
fn a_page_set_with_an_unparsed_text_page_stays_flat() {
    let mut flat_beside_parsed = PipelineXObjectRecoveryOutcome::new(2);
    append_pipeline_xobject_page(
        &mut flat_beside_parsed,
        read("Minutes", Some(parsed_page("Minutes")), vec![]),
        0,
        0,
        false,
    );
    append_pipeline_xobject_page(
        &mut flat_beside_parsed,
        read("Flat second page.", None, vec![]),
        1,
        1,
        false,
    );
    assert!(flat_beside_parsed.recovered_document().is_none());

    let mut blank_beside_parsed = PipelineXObjectRecoveryOutcome::new(2);
    append_pipeline_xobject_page(
        &mut blank_beside_parsed,
        read("Minutes", Some(parsed_page("Minutes")), vec![]),
        0,
        0,
        false,
    );
    let joined = blank_beside_parsed
        .recovered_document()
        .expect("a blank page beside a parsed page does not keep the recovery flat");
    assert_eq!(headings(&joined), ["Minutes"]);

    let mut whitespace_beside_parsed = PipelineXObjectRecoveryOutcome::new(2);
    append_pipeline_xobject_page(
        &mut whitespace_beside_parsed,
        read("Minutes", Some(parsed_page("Minutes")), vec![]),
        0,
        0,
        false,
    );
    append_pipeline_xobject_page(
        &mut whitespace_beside_parsed,
        read("  \n\t ", None, vec![]),
        1,
        1,
        false,
    );
    let joined = whitespace_beside_parsed
        .recovered_document()
        .expect("a page of whitespace beside a parsed page does not keep the recovery flat");
    assert_eq!(headings(&joined), ["Minutes"]);

    let mut both_parsed = PipelineXObjectRecoveryOutcome::new(2);
    for (page, heading) in [(0, "First"), (1, "Second")] {
        append_pipeline_xobject_page(
            &mut both_parsed,
            read(heading, Some(parsed_page(heading)), vec![]),
            page,
            page,
            false,
        );
    }
    let joined = both_parsed
        .recovered_document()
        .expect("every page with text is parsed");
    assert_eq!(headings(&joined), ["First", "Second"]);
}

/// A recovered table of a page with no parsed document has no place in the joined document, so
/// the whole recovery stays flat. The same table on the parsed page does not.
#[test]
fn a_table_on_an_unparsed_page_keeps_the_recovery_flat() {
    let recovery = |table_page: u32| {
        let mut recovery = PipelineXObjectRecoveryOutcome::new(2);
        append_pipeline_xobject_page(
            &mut recovery,
            read("Minutes", Some(parsed_page("Minutes")), vec![]),
            0,
            0,
            false,
        );
        append_pipeline_xobject_page(&mut recovery, read("", None, vec![table_on(table_page)]), 1, 1, false);
        recovery
    };
    assert!(recovery(2).recovered_document().is_none());
    assert!(recovery(1).recovered_document().is_some());
}

/// The page document of a page read through a later slot of the recovery belongs to the page it
/// was read from: a table on document page 3 sits on a parsed page when the third page of the
/// document was read into the first slot.
#[test]
fn a_recovered_page_is_numbered_by_its_document_page() {
    let recovery = |table_page: u32| {
        let mut recovery = PipelineXObjectRecoveryOutcome::new(1);
        append_pipeline_xobject_page(
            &mut recovery,
            read("Minutes", Some(parsed_page("Minutes")), vec![table_on(table_page)]),
            2,
            0,
            false,
        );
        recovery
    };
    let joined = recovery(3)
        .recovered_document()
        .expect("the table is on the page that was read");
    assert_eq!(headings(&joined), ["Minutes"]);
    assert!(joined.elements.iter().all(|element| element.page == Some(3)));
    assert!(recovery(1).recovered_document().is_none());
}

const UNREAD_CAUSE: &str = "image 1: the OCR backend failed";

fn warning_messages(outcome: &PipelineXObjectRecoveryOutcome) -> Vec<&str> {
    outcome
        .warnings
        .iter()
        .map(|warning| warning.message.as_ref())
        .collect()
}

#[test]
fn a_page_with_some_unread_images_is_warned_about() {
    let mut recovery = read("Minutes", None, vec![]);
    recovery.failure_causes.push(UNREAD_CAUSE.to_owned());
    let mut outcome = PipelineXObjectRecoveryOutcome::new(1);

    append_pipeline_xobject_page(&mut outcome, recovery, 0, 0, false);

    let fallback = xobject_fallback_warning(0, 1, true);
    assert_eq!(
        warning_messages(&outcome),
        [
            fallback.message.as_ref(),
            "OCR of embedded images on page 1 left out some images (image 1: the OCR backend failed).",
        ]
    );
}

#[test]
fn a_page_with_no_read_image_reports_a_failed_page_only() {
    let mut recovery = read("", None, vec![]);
    recovery.failure_causes.push(UNREAD_CAUSE.to_owned());
    let mut outcome = PipelineXObjectRecoveryOutcome::new(1);

    append_pipeline_xobject_page(&mut outcome, recovery, 0, 0, false);

    assert!(
        warning_messages(&outcome).is_empty(),
        "{:?}",
        warning_messages(&outcome)
    );
    assert_eq!(outcome.page_failures.len(), 1);
}

#[cfg(all(pdf_ocr, feature = "ocr-pipeline"))]
#[test]
fn document_recovery_plan_keeps_structure_and_diagnostics_with_the_selected_read() {
    let mut recovery = PipelineXObjectRecoveryOutcome::new(1);
    append_pipeline_xobject_page(
        &mut recovery,
        read("Minutes", Some(parsed_page("Minutes")), vec![table_on(1)]),
        0,
        0,
        false,
    );
    recovery.text = "Minutes".into();
    recovery.page_failures.push(crate::types::OcrPageFailure {
        page: 1,
        error: "partial read".into(),
        recovered: true,
    });
    let config = crate::core::config::ExtractionConfig::default();
    let plan = super::xobject_document_plan::DocumentRecoveryPlan::plan(recovery, &config, false);
    let (recovery, document) = plan.apply(&["unavailable".into()], &[], &[]);
    let document = document.expect("the parsed page remains structured");
    assert_eq!(headings(&document), ["Minutes"]);
    assert_eq!(recovery.text, "Minutes");
    assert_eq!(recovery.tables.len(), 1);
    assert!(recovery.warnings.is_empty());
    assert!(recovery.page_failures.is_empty());
    assert_eq!(document.ocr_page_failures.len(), 1);
    assert_eq!(document.ocr_page_failures[0].page, 1);
    assert_eq!(document.processing_warnings[0].source.as_ref(), "ocr_pipeline");
    assert_eq!(document.processing_warnings[1].source.as_ref(), "ocr");
}

#[cfg(all(pdf_ocr, feature = "ocr-pipeline"))]
#[test]
fn document_recovery_plan_keeps_unparsed_text_flat_until_diagnostics_require_a_document() {
    let recovery = || {
        let mut recovery = PipelineXObjectRecoveryOutcome::new(1);
        recovery.text = "Flat text".into();
        recovery.page_texts[0] = "Flat text".into();
        recovery
    };
    let config = crate::core::config::ExtractionConfig::default();
    let plan = || super::xobject_document_plan::DocumentRecoveryPlan::plan(recovery(), &config, false);
    let (_, flat) = plan().apply(&[], &[], &[]);
    assert!(flat.is_none());
    let (_, annotated) = plan().apply(&["unavailable".into()], &[], &[]);
    let annotated = annotated.expect("diagnostics require a document");
    assert_eq!(annotated.elements[0].text, "Flat text");
    assert_eq!(annotated.processing_warnings.len(), 1);
}
