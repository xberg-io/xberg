use super::*;

const NOTES: &str = "GENERAL NOTES\n\n1. All lot lines are shown for\n\n1\n\nplanning purposes only.";

fn plain(backend: &str) -> String {
    let mut recovery = PipelineXObjectRecoveryOutcome::new(1);
    recovery.page_texts[0] = NOTES.to_owned();
    let config = ExtractionConfig {
        output_format: crate::core::config::OutputFormat::Plain,
        ocr: Some(crate::core::config::OcrConfig {
            backend: backend.to_owned(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let document = plain_budget_recovery_list_document(&recovery, &config).expect("the notes hold a list item");
    crate::extraction::derive::derive_extraction_result(document, false, crate::core::config::OutputFormat::Plain)
        .content
}

/// The built-in Tesseract's default route reads each page through the synthesized
/// Tesseract-to-Paddle pipeline when Paddle is compiled in; that route keeps every recovered
/// block its own paragraph, so a numbered note is not joined to the next block.
#[test]
fn recovered_notes_keep_the_paragraphs_of_the_default_route_of_their_backend() {
    let listed = "GENERAL NOTES\n\n1. All lot lines are shown for\n1\n\nplanning purposes only.";
    let tesseract = if cfg!(paddle_ocr) { NOTES } else { listed };
    assert_eq!(plain("tesseract"), tesseract);
    assert_eq!(plain("budget-recovery-custom-backend"), listed);
}
