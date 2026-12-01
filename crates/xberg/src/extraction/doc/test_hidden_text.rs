//! Hidden text (`sprmCFVanish`) left out of `.doc` extraction on request, #3440.

use super::{CHAR_STYLE_ONE, CHAR_STYLE_TWO, NO_BASE, Style, character_style, paragraph_style, style_doc};
use crate::core::config::{ContentFilterConfig, ExtractionConfig, OutputFormat};

const VANISH: &[u8] = &[0x3c, 0x08, 1];
const VANISH_OFF: &[u8] = &[0x3c, 0x08, 0];
const VANISH_LIKE_STYLE: &[u8] = &[0x3c, 0x08, 0x80];
const VANISH_UNLIKE_STYLE: &[u8] = &[0x3c, 0x08, 0x81];

/// Plain and markdown output of `bytes` with hidden text kept or left out.
async fn outputs(bytes: &[u8], include_hidden_text: bool) -> Vec<String> {
    let mut outputs = Vec::new();
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let output = crate::extract(
            crate::ExtractInput::from_bytes(bytes.to_vec(), "application/msword", None),
            &ExtractionConfig {
                output_format,
                use_cache: false,
                content_filter: Some(ContentFilterConfig {
                    include_hidden_text,
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(output.errors.is_empty(), "{:?}", output.errors);
        outputs.push(output.results[0].content.trim_end().to_string());
    }
    outputs
}

/// One paragraph of `runs` in paragraph style 0.
fn one_paragraph(runs: &[(&str, &[u8])], styles: &[Style<'_>]) -> Vec<u8> {
    let length = runs.iter().map(|(text, _)| text.encode_utf16().count() as u32).sum();
    style_doc(runs, true, styles, &[(0, length, 0)], None)
}

#[tokio::test]
async fn should_drop_directly_hidden_text_only_when_asked() {
    let bytes = one_paragraph(
        &[("keep ", &[]), ("gone ", VANISH), ("end\r", &[])],
        &[paragraph_style(NO_BASE, &[])],
    );
    assert_eq!(outputs(&bytes, false).await, ["keep end", "keep end"]);
    assert_eq!(outputs(&bytes, true).await, ["keep gone end", "keep gone end"]);
}

#[tokio::test]
async fn should_drop_text_hidden_through_a_based_on_character_style() {
    let styles = [
        paragraph_style(NO_BASE, &[]),
        character_style(NO_BASE, VANISH),
        character_style(1, &[]),
    ];
    let bytes = one_paragraph(&[("keep ", &[]), ("gone ", CHAR_STYLE_TWO), ("end\r", &[])], &styles);
    assert_eq!(outputs(&bytes, false).await, ["keep end", "keep end"]);
    assert_eq!(outputs(&bytes, true).await, ["keep gone end", "keep gone end"]);
}

#[tokio::test]
async fn should_drop_a_paragraph_in_a_hidden_paragraph_style_with_its_mark() {
    let styles = [paragraph_style(NO_BASE, &[]), paragraph_style(NO_BASE, VANISH)];
    let hidden = style_doc(
        &[("shown\r", &[]), ("gone\r", &[]), ("last\r", &[])],
        true,
        &styles,
        &[(0, 6, 0), (6, 11, 1), (11, 16, 0)],
        None,
    );
    let reference = style_doc(
        &[("shown\r", &[]), ("last\r", &[])],
        true,
        &styles,
        &[(0, 6, 0), (6, 11, 0)],
        None,
    );
    assert_eq!(outputs(&hidden, false).await, outputs(&reference, true).await);
}

#[tokio::test]
async fn should_resolve_hidden_text_as_a_toggle_over_the_styles() {
    // In a hidden paragraph style: a hidden character style toggles the text back on, a
    // run that is unlike the style or explicitly off shows, and one like the style hides.
    let styles = [paragraph_style(NO_BASE, VANISH), character_style(NO_BASE, VANISH)];
    let bytes = one_paragraph(
        &[
            ("a ", CHAR_STYLE_ONE),
            ("b ", VANISH_UNLIKE_STYLE),
            ("c ", VANISH_LIKE_STYLE),
            ("d ", VANISH_OFF),
            ("e", &[]),
            ("\r", VANISH_OFF),
        ],
        &styles,
    );
    assert_eq!(outputs(&bytes, false).await, ["a b d", "a b d"]);
}
