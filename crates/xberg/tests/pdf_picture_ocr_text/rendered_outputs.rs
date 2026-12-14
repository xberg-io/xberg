use super::*;
use crate::helpers::{FixedLineRenderer, PageWritingRenderer};
use xberg::plugins::register_renderer;

/// The name of the registered custom renderer, whose output is one line without the words.
const FIXED_LINE_RENDERER: &str = "pdf-picture-text-fixed-line";
/// What that renderer renders for every document.
const FIXED_LINE: &str = "A rendering of the report.";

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

/// Pages are not requested, so the result has none and `content` is all there is to check: JSON
/// output, the built-in custom renderer `dot` and a registered custom renderer do not carry the
/// picture words, with `append_ocr_text` on and off.
#[test]
fn json_dot_and_custom_renderer_content_has_no_picture_words_when_pages_are_not_requested() {
    register_renderer(Arc::new(FixedLineRenderer {
        name: FIXED_LINE_RENDERER,
        line: FIXED_LINE,
    }))
    .expect("the renderer registers");
    let formats = [
        ("json", OutputFormat::Json),
        ("dot", OutputFormat::Custom("dot".to_string())),
        ("custom renderer", OutputFormat::Custom(FIXED_LINE_RENDERER.to_string())),
    ];
    let backends = [
        "picture-text-content-only-json-append-on",
        "picture-text-content-only-json-append-off",
        "picture-text-content-only-dot-append-on",
        "picture-text-content-only-dot-append-off",
        "picture-text-content-only-custom-append-on",
        "picture-text-content-only-custom-append-off",
    ];
    let mut backends = backends.into_iter();
    let mut counts = Vec::new();
    for (format_name, format) in formats {
        for (setting, append_ocr_text) in APPEND_ON_AND_OFF {
            let backend = backends.next().expect("one stub for each cell");
            let run = extract(backend, &text_page_with_picture(), WORDS_FROM_THE_PICTURE, |config| {
                config.output_format = format.clone();
                config.pages = None;
                config.images = Some(ImageExtractionConfig {
                    append_ocr_text,
                    ..Default::default()
                });
            });
            assert_eq!(
                run.picture_calls, 1,
                "{format_name}, {setting}: one OCR call, on the picture"
            );
            assert!(
                run.document.pages.is_none(),
                "{format_name}, {setting}: pages were not requested"
            );
            if format_name == "custom renderer" {
                assert_eq!(run.document.content, FIXED_LINE, "{setting}");
            }
            counts.push((format_name, setting, words_in(&run.document.content)));
        }
    }

    assert_eq!(
        counts,
        vec![
            ("json", "append_ocr_text on", 0),
            ("json", "append_ocr_text off", 0),
            ("dot", "append_ocr_text on", 0),
            ("dot", "append_ocr_text off", 0),
            ("custom renderer", "append_ocr_text on", 0),
            ("custom renderer", "append_ocr_text off", 0),
        ],
        "each row: format, setting, picture words in `content`"
    );
}

/// With pages requested, page 1 follows the rule `content` follows for the same output format
/// and `append_ocr_text` setting: JSON output, the built-in custom renderer `dot` and a
/// registered custom renderer carry no picture words in either (#4231).
#[test]
fn json_dot_and_custom_renderer_page_content_has_the_picture_words_content_has() {
    register_renderer(Arc::new(FixedLineRenderer {
        name: FIXED_LINE_RENDERER,
        line: FIXED_LINE,
    }))
    .expect("the renderer registers");
    let formats = [
        ("json", OutputFormat::Json),
        ("dot", OutputFormat::Custom("dot".to_string())),
        ("custom renderer", OutputFormat::Custom(FIXED_LINE_RENDERER.to_string())),
    ];
    let backends = [
        "picture-text-pages-json-append-on",
        "picture-text-pages-json-append-off",
        "picture-text-pages-dot-append-on",
        "picture-text-pages-dot-append-off",
        "picture-text-pages-custom-append-on",
        "picture-text-pages-custom-append-off",
    ];
    let mut backends = backends.into_iter();
    let mut counts = Vec::new();
    for (format_name, format) in formats {
        for (setting, append_ocr_text) in APPEND_ON_AND_OFF {
            let backend = backends.next().expect("one stub for each cell");
            let run = extract_with_page_content_built_from_elements(backend, format.clone(), append_ocr_text);
            counts.push((
                format_name,
                setting,
                words_in(&run.document.content),
                words_in(run.page_content(1)),
            ));
        }
    }

    assert_eq!(
        counts,
        vec![
            ("json", "append_ocr_text on", 0, 0),
            ("json", "append_ocr_text off", 0, 0),
            ("dot", "append_ocr_text on", 0, 0),
            ("dot", "append_ocr_text off", 0, 0),
            ("custom renderer", "append_ocr_text on", 0, 0),
            ("custom renderer", "append_ocr_text off", 0, 0),
        ],
        "each row: format, setting, picture words in `content`, in page 1"
    );
}

/// Markdown with `append_ocr_text` on writes the picture words into `content` and into page 1.
#[test]
fn markdown_page_content_and_content_both_have_the_picture_words_with_append_ocr_text_on() {
    let run = extract_with_page_content_built_from_elements(
        "picture-text-pages-markdown-append-on",
        OutputFormat::Markdown,
        true,
    );

    assert_eq!(words_in(&run.document.content), 1, "{:?}", run.document.content);
    assert_eq!(words_in(run.page_content(1)), 1, "page 1: {:?}", run.page_content(1));
}

/// With placeholders off the picture is an OCR text anchor, which folds into a paragraph of the
/// document. JSON, `dot` and a registered custom renderer then carry the words in `content` and
/// in page 1 alike, or in neither (#4231).
#[test]
fn page_content_has_the_words_of_an_anchored_picture_when_content_has_them() {
    register_renderer(Arc::new(FixedLineRenderer {
        name: FIXED_LINE_RENDERER,
        line: FIXED_LINE,
    }))
    .expect("the renderer registers");
    let formats = [
        ("json", OutputFormat::Json),
        ("dot", OutputFormat::Custom("dot".to_string())),
        ("custom renderer", OutputFormat::Custom(FIXED_LINE_RENDERER.to_string())),
    ];
    let backends = [
        "picture-text-anchored-json-append-on",
        "picture-text-anchored-json-append-off",
        "picture-text-anchored-dot-append-on",
        "picture-text-anchored-dot-append-off",
        "picture-text-anchored-custom-append-on",
        "picture-text-anchored-custom-append-off",
    ];
    let mut backends = backends.into_iter();
    let mut counts = Vec::new();
    for (format_name, format) in formats {
        for (setting, append_ocr_text) in APPEND_ON_AND_OFF {
            let backend = backends.next().expect("one stub for each cell");
            let run = extract(backend, &text_page_with_picture(), WORDS_FROM_THE_PICTURE, |config| {
                config.output_format = format.clone();
                config.pages = Some(PageConfig {
                    extract_pages: true,
                    ..Default::default()
                });
                config.images = Some(ImageExtractionConfig {
                    inject_placeholders: false,
                    append_ocr_text,
                    ..Default::default()
                });
            });
            assert_eq!(run.picture_calls, 1, "{format_name}, {setting}: one OCR call");
            counts.push((
                format_name,
                setting,
                words_in(&run.document.content),
                words_in(run.page_content(1)),
            ));
        }
    }

    for (format_name, setting, content_words, page_words) in &counts {
        assert_eq!(content_words, page_words, "{format_name}, {setting}: {counts:?}");
    }
    assert!(
        counts.iter().any(|(_, _, content_words, _)| *content_words > 0),
        "no cell has the words in content, so the test checks nothing: {counts:?}"
    );
}

/// A registered custom renderer that keeps the default `render_result` (its output is the plain
/// rendering of the document).
struct DefaultRenderResult;

impl xberg::plugins::Plugin for DefaultRenderResult {
    fn name(&self) -> &str {
        "pdf-picture-text-default-render"
    }
}

impl xberg::plugins::Renderer for DefaultRenderResult {}

/// Whether a renderer's output keeps the words decides page content, not that a renderer is
/// registered: a registered renderer that keeps the default `render_result` and the built-in
/// `djot` renderer write the picture words into `content`, so page 1 has them too (#4231).
#[test]
fn page_content_has_the_picture_words_when_a_custom_renderer_output_keeps_them() {
    register_renderer(Arc::new(DefaultRenderResult)).expect("the renderer registers");
    let formats = [
        (
            "default render_result",
            OutputFormat::Custom("pdf-picture-text-default-render".to_string()),
        ),
        ("djot", OutputFormat::Custom("djot".to_string())),
    ];
    let backends = [
        "picture-text-keeps-default-append-on",
        "picture-text-keeps-default-append-off",
        "picture-text-keeps-djot-append-on",
        "picture-text-keeps-djot-append-off",
    ];
    let mut backends = backends.into_iter();
    for (format_name, format) in formats {
        for (setting, append_ocr_text) in APPEND_ON_AND_OFF {
            let backend = backends.next().expect("one stub for each cell");
            let run = extract_with_page_content_built_from_elements(backend, format.clone(), append_ocr_text);
            assert_eq!(
                words_in(run.page_content(1)),
                words_in(&run.document.content),
                "{format_name}, {setting}: page 1 {:?}, content {:?}",
                run.page_content(1),
                run.document.content
            );
        }
    }
}

/// A registered custom renderer whose output is the text of the paragraphs of the document and
/// nothing else, so it keeps no text of a picture that has an image element.
struct ParagraphsOnlyRenderer;

impl xberg::plugins::Plugin for ParagraphsOnlyRenderer {
    fn name(&self) -> &str {
        "pdf-picture-text-paragraphs-only"
    }
}

impl xberg::plugins::Renderer for ParagraphsOnlyRenderer {
    fn render_result(&self, result: &xberg::types::ExtractedDocument) -> xberg::Result<String> {
        let nodes = result.document.as_ref().map(|document| document.nodes.as_slice());
        Ok(nodes
            .unwrap_or_default()
            .iter()
            .filter_map(|node| match &node.content {
                xberg::types::document_structure::NodeContent::Paragraph { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n"))
    }
}

/// A renderer that keeps the text of a paragraph but not the text of a picture with an image
/// element writes no picture words into `content`, so page 1 has none either (#4231).
#[test]
fn page_content_has_no_picture_words_when_a_custom_renderer_keeps_paragraphs_only() {
    register_renderer(Arc::new(ParagraphsOnlyRenderer)).expect("the renderer registers");
    let backends = [
        "picture-text-paragraphs-only-append-on",
        "picture-text-paragraphs-only-append-off",
    ];
    for ((setting, append_ocr_text), backend) in APPEND_ON_AND_OFF.into_iter().zip(backends) {
        let run = extract_with_page_content_built_from_elements(
            backend,
            OutputFormat::Custom("pdf-picture-text-paragraphs-only".to_string()),
            append_ocr_text,
        );
        assert!(
            run.document.content.contains(NATIVE_HEADING),
            "{setting}: the renderer wrote its paragraphs: {:?}",
            run.document.content
        );
        assert_eq!(
            words_in(run.page_content(1)),
            words_in(&run.document.content),
            "{setting}: page 1 {:?}, content {:?}",
            run.page_content(1),
            run.document.content
        );
    }
}

/// A registered custom renderer that writes only the text of the pages writes the picture words
/// into `content`, so page content keeps them (#4290).
#[test]
fn a_page_writing_renderer_keeps_the_picture_words_in_content() {
    register_renderer(Arc::new(PageWritingRenderer {
        name: "pdf-picture-text-page-writing",
    }))
    .expect("the renderer registers");
    let backends = [
        "picture-text-page-writing-append-on",
        "picture-text-page-writing-append-off",
    ];
    let mut contents = Vec::new();
    for ((setting, append_ocr_text), backend) in APPEND_ON_AND_OFF.into_iter().zip(backends) {
        let run = extract_with_page_content_built_from_elements(
            backend,
            OutputFormat::Custom("pdf-picture-text-page-writing".to_string()),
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
        contents.push(run.document.content.clone());
    }
    assert_eq!(contents[0], contents[1], "the setting changes no document content");
}

/// A custom format name that resolves to the built-in Markdown, HTML or plain renderer has the
/// picture words in page content as `content` has them.
#[test]
fn custom_names_of_built_in_renderers_have_the_picture_words_in_page_content() {
    let cases = [
        ("markdown", "picture-text-custom-name-markdown"),
        ("html", "picture-text-custom-name-html"),
        ("plain", "picture-text-custom-name-plain"),
    ];
    for (name, backend) in cases {
        let run = extract_with_page_content_built_from_elements(backend, OutputFormat::Custom(name.to_string()), true);
        assert_eq!(words_in(&run.document.content), 1, "{name}: {:?}", run.document.content);
        assert_eq!(
            words_in(run.page_content(1)),
            1,
            "{name}, page 1: {:?}",
            run.page_content(1)
        );
    }
}

/// A registered custom renderer whose render call fails.
struct FailingRenderer;

impl xberg::plugins::Plugin for FailingRenderer {
    fn name(&self) -> &str {
        "pdf-picture-text-failing"
    }
}

impl xberg::plugins::Renderer for FailingRenderer {
    fn render_result(&self, _result: &xberg::types::ExtractedDocument) -> xberg::Result<String> {
        Err(xberg::XbergError::Other("the renderer fails".to_string()))
    }
}

/// `content` falls back to the plain rendering when a renderer fails, so page content keeps the
/// picture words.
#[test]
fn a_failing_renderer_keeps_the_picture_words_in_page_content() {
    register_renderer(Arc::new(FailingRenderer)).expect("the renderer registers");
    let run = extract_with_page_content_built_from_elements(
        "picture-text-failing-renderer",
        OutputFormat::Custom("pdf-picture-text-failing".to_string()),
        true,
    );

    assert_eq!(words_in(&run.document.content), 1, "{:?}", run.document.content);
    assert_eq!(words_in(run.page_content(1)), 1, "page 1: {:?}", run.page_content(1));
}

/// A registered custom renderer that accepts a document without the heading of the PDF, as the
/// renderer probe is, and fails on the PDF itself.
struct RejectingRenderer;

impl xberg::plugins::Plugin for RejectingRenderer {
    fn name(&self) -> &str {
        "pdf-picture-text-rejecting"
    }
}

impl xberg::plugins::Renderer for RejectingRenderer {
    fn render_result(&self, result: &xberg::types::ExtractedDocument) -> xberg::Result<String> {
        if result.content.contains(NATIVE_HEADING) {
            Err(xberg::XbergError::Other(
                "the renderer rejects the document".to_string(),
            ))
        } else {
            Ok("A fixed line.".to_string())
        }
    }
}

/// The probe says that such a renderer writes no text, so the picture words stay out of the
/// prebuilt pages; the plain fallback of `content` has them, and page content gets them too.
#[test]
fn a_renderer_that_fails_on_the_document_only_keeps_the_picture_words_in_page_content() {
    register_renderer(Arc::new(RejectingRenderer)).expect("the renderer registers");
    let run = extract_with_page_content_built_from_elements(
        "picture-text-rejecting-renderer",
        OutputFormat::Custom("pdf-picture-text-rejecting".to_string()),
        true,
    );

    assert_eq!(words_in(&run.document.content), 1, "{:?}", run.document.content);
    assert_eq!(words_in(run.page_content(1)), 1, "page 1: {:?}", run.page_content(1));
}
