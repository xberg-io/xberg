use super::super::{AnnotationIndex, extract_document_parts_from_rtf};
use super::extract_rtf_formatting;
use crate::types::document_structure::AnnotationKind;

type Span = (usize, usize, bool, bool, bool, bool, u16);

fn spans(content: &str) -> Vec<Span> {
    extract_rtf_formatting(content)
        .spans
        .iter()
        .map(|span| {
            (
                span.start,
                span.end,
                span.bold,
                span.italic,
                span.underline,
                span.strikethrough,
                span.color_index,
            )
        })
        .collect()
}

#[test]
fn should_restore_nested_formats_at_unicode_byte_offsets() {
    assert_eq!(
        spans(r"{\rtf1 A{\b B{\i \u233?}}C}"),
        vec![
            (0, 1, false, false, false, false, 0),
            (1, 2, true, false, false, false, 0),
            (2, 4, true, true, false, false, 0),
        ]
    );
}

#[test]
fn should_restore_codepage_and_font_scopes_around_skipped_destinations() {
    assert_eq!(
        spans(concat!(
            r"{\rtf1\ansi\ansicpg1252\deff0",
            r"{\fonttbl{\f0\fcharset0 Latin;}{\f1\fcharset128 Japanese;}}",
            r"{\*\unknown hidden}{\b \'e9{\f1 \'82\'a0}\'e9}Z}"
        )),
        vec![(0, 7, true, false, false, false, 0),]
    );
}

#[test]
fn should_capture_field_result_offsets_and_header_footer_text() {
    let formatting = extract_rtf_formatting(concat!(
        r"{\rtf1{\header H\u233?}{\footer F}A",
        r#"{\field{\*\fldinst HYPERLINK "https://example.test"}{\fldrslt \b Link}}Z}"#
    ));
    assert_eq!(formatting.header_texts, vec!["Hé"]);
    assert_eq!(formatting.footer_texts, vec!["F"]);
    assert_eq!(formatting.hyperlinks, vec![(5, 9, "https://example.test".into())]);
    assert_eq!(
        formatting
            .spans
            .iter()
            .map(|span| (span.start, span.end, span.bold))
            .collect::<Vec<_>>(),
        vec![(0, 5, false), (5, 9, true)]
    );
}

#[test]
fn should_track_plain_reset_and_all_format_attributes() {
    assert_eq!(
        spans(r"{\rtf1\b\i\ul\strike\cf2 X\plain Y\b0\ulnone Z}"),
        vec![(0, 1, true, true, true, true, 2),]
    );
}

#[test]
fn should_preserve_literal_escape_and_control_character_byte_lengths() {
    assert_eq!(
        spans(r"{\rtf1\b \{\}\\\bullet\lquote\rquote\ldblquote\rdblquote\endash\emdash\tab\line\u-10179?\b0 Z}"),
        vec![(0, 26, true, false, false, false, 0)]
    );
}

#[test]
fn should_clip_annotations_and_preserve_attribute_and_link_order() {
    let formatting = extract_rtf_formatting(concat!(
        r"{\rtf1{\colortbl;\red255\green0\blue0;}",
        r#"{\field{\*\fldinst HYPERLINK "https://example.test"}"#,
        r"{\fldrslt \b\i\ul\strike\cf1 ABCD}}}"
    ));
    let index = AnnotationIndex::new(&formatting);
    let annotations = index.annotations(1, 3);
    assert_eq!(
        annotations
            .into_iter()
            .map(|annotation| (annotation.start, annotation.end, annotation.kind))
            .collect::<Vec<_>>(),
        vec![
            (0, 2, AnnotationKind::Bold),
            (0, 2, AnnotationKind::Italic),
            (0, 2, AnnotationKind::Underline),
            (0, 2, AnnotationKind::Strikethrough),
            (
                0,
                2,
                AnnotationKind::Color {
                    value: "#ff0000".into()
                }
            ),
            (
                0,
                2,
                AnnotationKind::Link {
                    url: "https://example.test".into(),
                    title: None
                }
            ),
        ]
    );
    assert_eq!(index.annotations(4, 8).len(), 0);
}

#[test]
fn should_not_count_deleted_text_in_span_offsets() {
    assert_eq!(
        spans(r"{\rtf1 A{\deleted XX}{\b B}}"),
        vec![
            (0, 1, false, false, false, false, 0),
            (1, 2, true, false, false, false, 0),
        ]
    );
}

#[test]
fn should_keep_spans_aligned_after_deleted_paragraph_break() {
    assert_eq!(
        spans(r"{\rtf1 A{\deleted X\par Y}{\b B}}"),
        vec![
            (0, 1, false, false, false, false, 0),
            (1, 2, true, false, false, false, 0),
        ]
    );
}

#[test]
fn should_capture_the_same_header_and_footer_text_in_the_text_pass() {
    for content in [
        r"{\rtf1{\header H\u233?}{\footer F}A}",
        r"{\rtf1{\header \b Bold\b0  {\i nested}\par second\line third}A}",
        r"{\rtf1{\headerl Caf\'e9\tab one}{\headerr Right \emdash two}{\footerf Same}{\footerl Same}A}",
        r"{\rtf1{\header a\~b\_c\-d\{e\}f\\g \bullet\lquote\rquote\ldblquote\rdblquote\endash}A}",
        r"{\rtf1{\header One {\v secret}two \v gone\plain  three{\deleted cut\u233?\par} four}A}",
        r"{\rtf1{\header \trowd\cellx3000\intbl Acme\cell Page\cell\row}A}",
        r#"{\rtf1{\header {\field{\*\fldinst HYPERLINK "https://example.test"}{\fldrslt link}} end}A}"#,
        r"{\rtf1{\header {\*\shppict{\pict\pngblip 89504e47}}{\nonshppict{\pict\pngblip 89504e47}}logo}A}",
        r"{\rtf1{\header {\shp{\*\shpinst{\shptxt hidden box}}}{\shptxt box} {\footnote note}}A}",
        r"{\rtf1\ansi\deff0{\fonttbl{\f0\fcharset0 Latin;}{\f1\fcharset128 Japanese;}}{\header {\f1 \'82\'a0} \'e9}A}",
        "{\\rtf1{\\header one\\\ntwo\nthree}A}",
        r"{\rtf1{\*\ignored{\header no}}A}",
    ] {
        let reference = extract_rtf_formatting(content);
        let (_, _, _, _, formatting) = extract_document_parts_from_rtf(content, true, false, true);
        assert_eq!(formatting.header_texts, reference.header_texts, "{content}");
        assert_eq!(formatting.footer_texts, reference.footer_texts, "{content}");
    }
}
