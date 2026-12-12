use super::*;

/// The `images` settings each test of built page content runs with: `append_ocr_text` on (the
/// default) and off.
const APPEND_ON_AND_OFF: [(&str, bool); 2] = [("append_ocr_text on", true), ("append_ocr_text off", false)];

/// Extract [`text_page_with_picture`] with page extraction on, so the result returns the content
/// of page 1. A result carries pages only when they are requested (#3868), so the pages the
/// pipeline builds from elements when the extractor stores none are no longer observable.
fn extract_with_page_content_built_from_elements(
    backend: &'static str,
    output_format: OutputFormat,
    append_ocr_text: bool,
) -> Run {
    let run = extract(backend, &text_page_with_picture(), WORDS_FROM_THE_PICTURE, |config| {
        config.output_format = output_format;
        config.pages = Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        });
        config.images = Some(ImageExtractionConfig {
            append_ocr_text,
            ..Default::default()
        });
    });
    assert_eq!(run.picture_calls, 1, "{backend}: one OCR call, on the picture");
    assert!(
        run.page_content(1).contains(NATIVE_HEADING),
        "{backend}, page 1: {:?}",
        run.page_content(1)
    );
    run
}

#[test]
fn plain_page_content_built_from_elements_has_the_picture_words_as_plain_content_has() {
    let run = extract_with_page_content_built_from_elements(
        "picture-text-built-page-plain-append-off",
        OutputFormat::Plain,
        false,
    );

    assert_eq!(words_in(&run.document.content), 1, "{:?}", run.document.content);
    assert_eq!(words_in(run.page_content(1)), 1, "page 1: {:?}", run.page_content(1));
}

#[test]
fn a_custom_format_name_with_no_renderer_gives_plain_page_content_built_from_elements_with_the_words() {
    let backends = [
        "picture-text-built-page-no-renderer-append-on",
        "picture-text-built-page-no-renderer-append-off",
    ];

    for ((setting, append_ocr_text), backend) in APPEND_ON_AND_OFF.into_iter().zip(backends) {
        let run = extract_with_page_content_built_from_elements(
            backend,
            OutputFormat::Custom("no-such-renderer".to_string()),
            append_ocr_text,
        );

        assert_eq!(
            words_in(&run.document.content),
            1,
            "{setting}: {:?}",
            run.document.content
        );
        assert_eq!(
            words_in(run.page_content(1)),
            1,
            "{setting}, page 1: {:?}",
            run.page_content(1)
        );
    }
}
