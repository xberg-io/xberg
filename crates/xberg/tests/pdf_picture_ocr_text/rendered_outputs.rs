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

    fn capabilities(&self) -> xberg::RendererCapabilities {
        xberg::RendererCapabilities {
            picture_text: false,
            ..Default::default()
        }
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

/// A registered custom renderer that writes one fixed line and declares it keeps the text of a
/// picture but not the text of a paragraph.
struct PictureTextWithoutParagraphsRenderer;

impl xberg::plugins::Plugin for PictureTextWithoutParagraphsRenderer {
    fn name(&self) -> &str {
        "pdf-picture-text-without-paragraphs"
    }
}

impl xberg::plugins::Renderer for PictureTextWithoutParagraphsRenderer {
    fn render_result(&self, _result: &xberg::types::ExtractedDocument) -> xberg::Result<String> {
        Ok(FIXED_LINE.to_string())
    }

    fn capabilities(&self) -> xberg::RendererCapabilities {
        xberg::RendererCapabilities {
            paragraph_text: false,
            picture_text: true,
            page_content: false,
        }
    }
}

/// Keeping picture text without paragraph text is not enough to get the picture words into the
/// pages: the choice needs both, so page 1 has no more words than `content` (#4231).
#[test]
fn page_content_has_no_picture_words_when_a_custom_renderer_declares_picture_text_without_paragraphs() {
    register_renderer(Arc::new(PictureTextWithoutParagraphsRenderer)).expect("the renderer registers");
    let backends = [
        "picture-text-without-paragraphs-append-on",
        "picture-text-without-paragraphs-append-off",
    ];
    for ((setting, append_ocr_text), backend) in APPEND_ON_AND_OFF.into_iter().zip(backends) {
        let run = extract_with_page_content_built_from_elements(
            backend,
            OutputFormat::Custom("pdf-picture-text-without-paragraphs".to_string()),
            append_ocr_text,
        );
        assert_eq!(run.document.content, FIXED_LINE, "{setting}");
        assert_eq!(
            words_in(run.page_content(1)),
            words_in(&run.document.content),
            "{setting}: page 1 {:?}, content {:?}",
            run.page_content(1),
            run.document.content
        );
    }
}

/// A registered renderer that writes the pages of the document and declares only that.
struct PageContentOnlyRenderer;

impl xberg::plugins::Plugin for PageContentOnlyRenderer {
    fn name(&self) -> &str {
        "pdf-picture-text-page-content-only"
    }
}

impl xberg::plugins::Renderer for PageContentOnlyRenderer {
    fn render_result(&self, result: &xberg::types::ExtractedDocument) -> xberg::Result<String> {
        Ok(crate::helpers::pages_written(
            result.pages.as_deref().unwrap_or_default(),
        ))
    }

    fn capabilities(&self) -> xberg::RendererCapabilities {
        xberg::RendererCapabilities {
            paragraph_text: false,
            picture_text: false,
            page_content: true,
        }
    }
}

/// A renderer that declares it writes page content gets the picture words into its pages, even
/// when it writes no paragraph or picture element.
#[test]
fn renderer_that_writes_page_content_only_has_the_picture_words() {
    register_renderer(Arc::new(PageContentOnlyRenderer)).expect("the renderer registers");
    let run = extract_with_page_content_built_from_elements(
        "picture-text-page-content-only",
        OutputFormat::Custom("pdf-picture-text-page-content-only".to_string()),
        true,
    );

    assert_eq!(words_in(&run.document.content), 1, "{:?}", run.document.content);
}

/// A renderer that writes the pages of the document writes nothing for a document without pages.
/// Its `content` keeps the picture words (#4290).
#[test]
fn page_writing_custom_renderer_content_has_the_picture_words() {
    const NAME: &str = "pdf-picture-text-page-writing";
    register_renderer(Arc::new(PageWritingRenderer { name: NAME })).expect("the renderer registers");
    let run = extract_with_page_content_built_from_elements(
        "picture-text-page-writing",
        OutputFormat::Custom(NAME.to_string()),
        true,
    );

    assert_eq!(words_in(&run.document.content), 1, "{:?}", run.document.content);
    assert_eq!(words_in(run.page_content(1)), 1, "page 1: {:?}", run.page_content(1));
}

/// A registered renderer that counts its render calls.
struct CountingRenderer(Arc<AtomicUsize>);

impl xberg::plugins::Plugin for CountingRenderer {
    fn name(&self) -> &str {
        "pdf-picture-text-counting"
    }
}

impl xberg::plugins::Renderer for CountingRenderer {
    fn render_result(&self, result: &xberg::types::ExtractedDocument) -> xberg::Result<String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(result.content.clone())
    }
}

/// The renderer receives the extracted document only, never a document made up to learn what it
/// writes (#4292).
#[test]
fn custom_renderer_runs_once_per_extraction() {
    let calls = Arc::new(AtomicUsize::new(0));
    register_renderer(Arc::new(CountingRenderer(Arc::clone(&calls)))).expect("the renderer registers");
    extract_with_page_content_built_from_elements(
        "picture-text-counting",
        OutputFormat::Custom("pdf-picture-text-counting".to_string()),
        true,
    );

    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
