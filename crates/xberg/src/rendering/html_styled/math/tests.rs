use crate::types::document_structure::AnnotationKind;
use crate::types::internal::InternalDocument;

fn body(doc: &InternalDocument) -> String {
    super::classes::render_body(doc, "kb-", None).0
}

#[test]
fn should_render_issue_2123_nested_math_with_escaped_html() {
    let text = r"$\alpha  < b$";
    let mut builder = crate::types::internal_builder::InternalDocumentBuilder::new("test");
    builder.push_paragraph(
        text,
        vec![
            crate::types::TextAnnotation {
                start: 0,
                end: text.len() as u32,
                kind: AnnotationKind::math(false),
            },
            crate::types::TextAnnotation {
                start: 0,
                end: text.len() as u32,
                kind: AnnotationKind::Bold,
            },
            crate::types::TextAnnotation {
                start: 0,
                end: text.len() as u32,
                kind: AnnotationKind::Link {
                    url: "https://example.com".into(),
                    title: None,
                },
            },
        ],
        None,
        None,
    );
    let doc = builder.build();
    assert_eq!(
        body(&doc),
        concat!(
            r#"<p class="kb-p"><a class="kb-link" href="https://example.com"><strong>"#,
            r#"<span class="kb-math" data-math-style="inline">\alpha  &lt; b</span></strong></a></p>"#,
            "\n"
        )
    );
}

#[test]
fn should_keep_math_under_transparent_annotations_in_styled_html() {
    let text = "$x$";
    for kind in [
        AnnotationKind::Color {
            value: "red".to_string(),
        },
        AnnotationKind::FontSize {
            value: "12pt".to_string(),
        },
        AnnotationKind::Custom {
            name: "style".to_string(),
            value: None,
        },
    ] {
        let mut builder = crate::types::internal_builder::InternalDocumentBuilder::new("test");
        builder.push_paragraph(
            text,
            vec![
                crate::types::TextAnnotation {
                    start: 0,
                    end: text.len() as u32,
                    kind: AnnotationKind::math(false),
                },
                crate::types::TextAnnotation {
                    start: 0,
                    end: text.len() as u32,
                    kind,
                },
                crate::types::TextAnnotation {
                    start: 0,
                    end: text.len() as u32,
                    kind: AnnotationKind::Bold,
                },
            ],
            None,
            None,
        );
        let doc = builder.build();
        assert_eq!(
            body(&doc),
            concat!(
                r#"<p class="kb-p"><strong><span class="kb-math" data-math-style="inline">x</span></strong></p>"#,
                "\n"
            )
        );
    }
}
