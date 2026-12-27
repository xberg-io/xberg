#![cfg(feature = "pdf")]

mod helpers;

use xberg::{ExtractionConfig, OcrMode, OutputFormat};

#[test]
fn paragraphs_and_footnote_stay_apart_on_pages_drawn_through_a_form() {
    let bytes = std::fs::read(
        helpers::get_test_documents_dir()
            .join("pdf/a_comprehensive_study_of_convergent_and_commutative_replicated_data_types.pdf"),
    )
    .expect("fixture");
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: OcrMode::Disabled,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    let content = helpers::extract_bytes_document_blocking(&bytes, "application/pdf", &config)
        .expect("extract")
        .content;
    assert!(
        content.contains(
            "which differ by their liveness requirements.\n\nWhen these requirements are not met, GC may block."
        ),
        "paragraphs on page 40 must stay apart"
    );
    assert!(
        content.contains("2 C is a logical function, it is not part of the object."),
        "the page 9 footnote must stay a line of its own"
    );
    assert!(
        !content.contains("${}^{2}C$"),
        "the footnote marker must not be rewritten as a formula"
    );
}
