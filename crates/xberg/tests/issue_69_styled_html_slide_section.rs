//! Regression test for defect #69 — styled HTML emitted an unclosed `<section>` per slide.
//!
//! Styled HTML wrote an opening `<section class="kb-slide" …>` for every
//! `ElementKind::Slide` but never wrote a closing tag and never rendered `elem.text`
//! (the slide title). `Slide` is a marker, not a container — there is no `SlideEnd`
//! kind — so every presentation rendered to styled HTML produced malformed markup and
//! silently lost its slide titles. The djot and comrak renderers both emit a break
//! followed by the title as a level-2 heading; styled HTML is that renderer's output.
//!
//! Run with:
//!   cargo test -p xberg --features office --test issue_69_styled_html_slide_section

// `html`: `HtmlOutputConfig`, `HtmlTheme` and `ExtractionConfig::html_output` are all
// gated on it, so without this guard the whole test target fails to compile under the
// default feature set and takes `cargo clippy --all-targets` down with it.
// `office`: the fixture is an ODP. That requirement was documented in the header above
// but not enforced, and an unenforced requirement fails as a red run rather than as a
// skip whenever someone builds a narrower feature set. ~keep
#![cfg(all(feature = "html", feature = "office"))]

mod helpers;
use helpers::{extract_uri_document_blocking, get_test_documents_dir};

use xberg::core::config::{ExtractionConfig, HtmlOutputConfig, HtmlTheme, OutputFormat};

/// Extract a fixture as styled HTML with structural markup only (no embedded CSS),
/// so assertions see the element tree and nothing else.
fn styled_html(fixture: &str) -> String {
    let path = get_test_documents_dir().join(fixture);
    assert!(path.exists(), "fixture missing: {}", path.display());

    let config = ExtractionConfig {
        output_format: OutputFormat::Html,
        html_output: Some(HtmlOutputConfig {
            theme: HtmlTheme::Unstyled,
            embed_css: false,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };

    let result = extract_uri_document_blocking(path, None, &config).expect("extraction must succeed");
    result.formatted_content.unwrap_or(result.content)
}

/// The fixture has two slides (`page1`, `page2`) with two paragraphs between them,
/// which pins down title rendering, tag balance, and sibling ordering at once.
#[test]
fn should_render_slide_break_and_slide_title() {
    let html = styled_html("odp/libreoffice_impress.odp");

    assert_eq!(
        html,
        concat!(
            r#"<div class="kb-doc"><main class="kb-content">"#,
            "<hr class=\"kb-slide\" />\n<h2 class=\"kb-h kb-h2\">page1</h2>\n",
            "<p class=\"kb-p\">This is</p>\n",
            "<p class=\"kb-p\">An example Impress file</p>\n",
            "<hr class=\"kb-slide\" />\n<h2 class=\"kb-h kb-h2\">page2</h2>\n",
            r#"</main></div>"#,
        ),
        "each slide must render its break and title"
    );
}

/// Guards the structural invariant directly: no `<section>` may be left open.
#[test]
fn should_emit_balanced_section_tags_for_every_presentation_fixture() {
    for fixture in [
        "odp/simple_text.odp",
        "odp/libreoffice_impress.odp",
        "odp/with_table.odp",
        "odp/with_images.odp",
    ] {
        let html = styled_html(fixture);
        let slides = html.matches(r#"<hr class="kb-slide" />"#).count();
        let opened = html.matches("<section").count();
        let closed = html.matches("</section>").count();

        assert!(slides > 0, "{fixture}: expected at least one slide, got none");
        assert_eq!(
            opened, closed,
            "{fixture}: {opened} <section> tags opened but {closed} closed — output is malformed"
        );
    }
}

/// The slide must not swallow the content that follows it.
#[test]
fn should_render_post_slide_content_as_a_sibling_not_a_child() {
    let html = styled_html("odp/libreoffice_impress.odp");

    assert!(
        html.contains("<h2 class=\"kb-h kb-h2\">page1</h2>\n<p class=\"kb-p\">This is</p>"),
        "the paragraph must follow the slide title as a sibling, got: {html}"
    );
}
