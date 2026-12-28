use super::*;
use crate::core::config::html_output::HtmlOutputConfig;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

fn make_doc(kind: ElementKind, text: &str) -> InternalDocument {
    let mut doc = InternalDocument::new("text/plain");
    doc.push_element(InternalElement::text(kind, text, 0));
    doc
}

fn render(config: HtmlOutputConfig, doc: &InternalDocument) -> String {
    StyledHtmlRenderer::new(config).unwrap().render(doc).unwrap()
}

/// A definition on the footnote layer (where `push_footnote_definition` puts it, and
/// where DOCX and ODT always moved theirs) is rendered once, next to its reference.
#[test]
fn footnote_layer_definition_is_rendered_once_with_its_reference() {
    let mut b = crate::types::internal_builder::InternalDocumentBuilder::new("test");
    b.push_paragraph("Body", vec![], None, None);
    b.push_footnote_ref("1", "fn1", None);
    b.push_footnote_definition("FOOT", "fn1", None);
    let doc = b.build();
    let out = render(HtmlOutputConfig::default(), &doc);
    assert!(out.contains(r##"href="#fn-1""##), "reference missing: {out}");
    assert!(
        out.contains(r#"<sup class="footnote-ref kb-footnote-ref">"#),
        "reference class missing: {out}"
    );
    assert_eq!(
        out.matches(r#"<li class="kb-li kb-footnote" id="fn-1">"#).count(),
        1,
        "definition not rendered once: {out}"
    );
    assert_eq!(out.matches("FOOT").count(), 1, "definition text missing: {out}");
}

#[test]
fn paragraph_emits_kb_p() {
    let doc = make_doc(ElementKind::Paragraph, "Hello");
    let out = render(HtmlOutputConfig::default(), &doc);
    assert!(out.contains(r#"<p class="kb-p">Hello</p>"#), "missing kb-p: {out}");
}

#[test]
fn heading_emits_level_classes() {
    let doc = make_doc(ElementKind::Heading { level: 2 }, "Section");
    let out = render(HtmlOutputConfig::default(), &doc);
    assert!(
        out.contains(r#"<h2 class="kb-h kb-h2">Section</h2>"#),
        "missing heading classes: {out}"
    );
}

#[test]
fn heading_writes_its_source_label_before_the_text() {
    let mut element = InternalElement::text(ElementKind::Heading { level: 2 }, "Prices", 0);
    element.set_list_item_source_label("1.1");
    let mut doc = InternalDocument::new("text/plain");
    doc.push_element(element);

    let out = render(HtmlOutputConfig::default(), &doc);

    assert!(
        out.contains(r#"<h2 class="kb-h kb-h2">1.1 Prices</h2>"#),
        "label missing: {out}"
    );
}

#[test]
fn heading_escapes_its_source_label_before_the_text() {
    let mut element = InternalElement::text(ElementKind::Heading { level: 2 }, "Prices", 0);
    element.set_list_item_source_label("<script>%1</script> & x");
    let mut doc = InternalDocument::new("text/plain");
    doc.push_element(element);

    let out = render(HtmlOutputConfig::default(), &doc);

    assert!(
        out.contains(r#"<h2 class="kb-h kb-h2">&lt;script&gt;%1&lt;/script&gt; &amp; x Prices</h2>"#),
        "escaped label missing: {out}"
    );
    assert!(!out.contains("<script>"), "raw label leaked into HTML: {out}");
}

#[test]
fn wrapper_always_present() {
    let doc = InternalDocument::new("text/plain");
    let out = render(HtmlOutputConfig::default(), &doc);
    assert!(out.contains(r#"class="kb-doc""#));
    assert!(out.contains(r#"class="kb-content""#));
}

#[test]
fn embed_css_true_includes_style_block() {
    let doc = InternalDocument::new("text/plain");
    let out = render(
        HtmlOutputConfig {
            embed_css: true,
            theme: HtmlTheme::Default,
            ..Default::default()
        },
        &doc,
    );
    assert!(out.contains("<style>"), "style block missing: {out}");
}

#[test]
fn embed_css_false_omits_style_block() {
    let doc = InternalDocument::new("text/plain");
    let out = render(
        HtmlOutputConfig {
            embed_css: false,
            ..Default::default()
        },
        &doc,
    );
    assert!(!out.contains("<style>"), "unexpected style block: {out}");
}

#[test]
fn user_css_appears_in_style_block() {
    let doc = InternalDocument::new("text/plain");
    let cfg = HtmlOutputConfig {
        css: Some(".kb-p { color: red; }".to_string()),
        embed_css: true,
        ..Default::default()
    };
    let out = render(cfg, &doc);
    assert!(out.contains(".kb-p { color: red; }"), "user css missing: {out}");
}

#[test]
fn custom_prefix_replaces_kb() {
    let doc = make_doc(ElementKind::Paragraph, "test");
    let cfg = HtmlOutputConfig {
        class_prefix: "my-".to_string(),
        embed_css: false,
        ..Default::default()
    };
    let out = render(cfg, &doc);
    assert!(out.contains(r#"class="my-doc""#), "custom prefix missing: {out}");
    assert!(out.contains(r#"class="my-p""#), "custom prefix on p missing: {out}");
    assert!(!out.contains("kb-"), "old prefix still present: {out}");
}

#[test]
fn formula_emits_dollar_math_not_code_block() {
    let doc = make_doc(ElementKind::Formula, "x^2 + y^2 = z^2");
    let out = render(
        HtmlOutputConfig {
            embed_css: false,
            ..Default::default()
        },
        &doc,
    );
    assert!(
        out.contains(r#"<span class="kb-formula kb-math" data-math-style="display">x^2 + y^2 = z^2</span>"#),
        "unexpected formula markup: {out}"
    );
    assert!(
        !out.contains("<pre"),
        "formula should not render as a code block: {out}"
    );
    assert!(
        !out.contains("<code"),
        "formula should not render as a code block: {out}"
    );
}

#[test]
fn formula_escapes_html_special_characters() {
    let doc = make_doc(ElementKind::Formula, "a < b & b > c");
    let out = render(
        HtmlOutputConfig {
            embed_css: false,
            ..Default::default()
        },
        &doc,
    );
    assert!(
        out.contains(">a &lt; b &amp; b &gt; c</span>"),
        "escaped formula missing: {out}"
    );
    assert!(!out.contains("a < b & b > c"), "raw unescaped formula leaked: {out}");
}

#[test]
fn text_content_is_escaped() {
    let doc = make_doc(ElementKind::Paragraph, "<script>alert(1)</script>");
    let out = render(
        HtmlOutputConfig {
            embed_css: false,
            ..Default::default()
        },
        &doc,
    );
    assert!(!out.contains("<script>"), "unescaped script tag: {out}");
    assert!(out.contains("&lt;script&gt;"), "escaped form missing: {out}");
}

#[test]
fn list_items_wrapped_in_ul() {
    let mut doc = InternalDocument::new("text/plain");
    doc.push_element(InternalElement::text(ElementKind::ListStart { ordered: false }, "", 0));
    doc.push_element(InternalElement::text(
        ElementKind::ListItem { ordered: false },
        "Item",
        1,
    ));
    doc.push_element(InternalElement::text(ElementKind::ListEnd, "", 0));
    let out = render(
        HtmlOutputConfig {
            embed_css: false,
            ..Default::default()
        },
        &doc,
    );
    assert!(out.contains(r#"class="kb-list kb-ul""#), "ul missing: {out}");
    assert!(out.contains(r#"class="kb-li""#), "li missing: {out}");
    assert!(out.contains("</ul>"), "closing ul missing: {out}");
}

#[test]
fn table_emits_thead_tbody() {
    use crate::types::tables::Table;
    let mut doc = InternalDocument::new("text/plain");
    let table = Table {
        cells: vec![
            vec!["H1".to_string(), "H2".to_string()],
            vec!["A".to_string(), "B".to_string()],
        ],
        columns: Some(vec!["H1".to_string(), "H2".to_string()]),
        has_header: true,
        page_number: 1,
        bounding_box: None,
        ..Default::default()
    };
    let idx = doc.push_table(table);
    doc.push_element(InternalElement::text(ElementKind::Table { table_index: idx }, "", 0));
    let out = render(
        HtmlOutputConfig {
            embed_css: false,
            ..Default::default()
        },
        &doc,
    );
    assert!(out.contains(r#"class="kb-table""#), "table class missing: {out}");
    assert!(out.contains(r#"class="kb-thead""#), "thead missing: {out}");
    assert!(out.contains(r#"class="kb-tbody""#), "tbody missing: {out}");
    assert!(out.contains("<th"), "th missing: {out}");
    assert!(out.contains("<td"), "td missing: {out}");
}

#[test]
fn table_cell_line_breaks_become_br_elements() {
    use crate::types::tables::Table;
    let mut doc = InternalDocument::new("text/plain");
    let idx = doc.push_table(Table {
        cells: vec![
            vec!["Head\nline".to_string()],
            vec!["One <1>\nTwo\r\nThree".to_string()],
        ],
        columns: Some(vec!["Head\nline".to_string()]),
        has_header: true,
        page_number: 1,
        ..Default::default()
    });
    doc.push_element(InternalElement::text(ElementKind::Table { table_index: idx }, "", 0));
    let out = render(
        HtmlOutputConfig {
            embed_css: false,
            ..Default::default()
        },
        &doc,
    );
    assert!(out.contains(r#"<th class="kb-th">Head<br>line</th>"#), "{out}");
    assert!(
        out.contains(r#"<td class="kb-td">One &lt;1&gt;<br>Two<br>Three</td>"#),
        "{out}"
    );
}

fn make_image_doc(ocr_text_only: bool, append_ocr_text: bool) -> InternalDocument {
    use crate::types::ExtractedImage;
    use std::borrow::Cow;
    let mut doc = InternalDocument::new("test");
    doc.ocr_text_only = ocr_text_only;
    doc.append_ocr_text = append_ocr_text;
    let idx = doc.push_image(ExtractedImage {
        data: bytes::Bytes::from_static(b"\x89PNG"),
        format: Cow::Borrowed("png"),
        image_index: 0,
        page_number: None,
        width: None,
        height: None,
        colorspace: None,
        bits_per_component: None,
        is_mask: false,
        description: Some("alt text".to_string()),
        ocr_result: Some(Box::new(crate::types::ExtractedDocument {
            content: "OCR caption".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        })),
        bounding_box: None,
        source_path: None,
        image_kind: None,
        kind_confidence: None,
        cluster_id: None,
        caption: None,
        qr_codes: Vec::new(),
    });
    doc.push_element(crate::types::internal::InternalElement::text(
        crate::types::internal::ElementKind::Image { image_index: idx },
        "alt text",
        0,
    ));
    doc
}

#[test]
fn image_no_flags_emits_image_without_figcaption() {
    let doc = make_image_doc(false, false);
    let out = render(
        HtmlOutputConfig {
            embed_css: false,
            ..Default::default()
        },
        &doc,
    );
    assert!(
        out.contains(r#"<p class="kb-p kb-figure"><img class="kb-img" src="image_0.png" alt="alt text" /></p>"#),
        "expected the image: {out}"
    );
    assert!(
        !out.contains("kb-figcaption"),
        "unexpected figcaption when both flags false: {out}"
    );
    assert!(
        !out.contains("OCR caption"),
        "unexpected OCR text when both flags false: {out}"
    );
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
fn image_internal_suppression_preserves_image_without_nested_ocr() {
    let mut doc = make_image_doc(false, true);
    doc.elements[0].suppress_image_ocr_rendering();

    let out = render(
        HtmlOutputConfig {
            embed_css: false,
            ..Default::default()
        },
        &doc,
    );

    assert!(out.contains(r#"<img class="kb-img""#));
    assert!(!out.contains("OCR caption"));
    assert!(doc.images[0].ocr_result.is_some());
}

#[test]
fn image_append_ocr_text_emits_figcaption() {
    let doc = make_image_doc(false, true);
    let out = render(
        HtmlOutputConfig {
            embed_css: false,
            ..Default::default()
        },
        &doc,
    );
    assert!(out.contains(r#"<img class="kb-img""#), "expected the image: {out}");
    assert!(
        out.contains(r#"<p class="kb-p kb-figcaption">OCR caption</p>"#),
        "expected the appended OCR text: {out}"
    );
}

#[test]
fn image_ocr_text_only_emits_paragraph_not_figure() {
    let doc = make_image_doc(true, false);
    let out = render(
        HtmlOutputConfig {
            embed_css: false,
            ..Default::default()
        },
        &doc,
    );
    assert!(!out.contains("<img"), "unexpected image when ocr_text_only=true: {out}");
    assert!(
        out.contains(r#"<p class="kb-p kb-ocr-text">OCR caption</p>"#),
        "expected OCR text as paragraph: {out}"
    );
}

#[test]
fn a_row_lines_paragraph_emits_one_paragraph_per_row() {
    use crate::types::internal::MARKDOWN_ROW_LINES_ATTRIBUTE;

    let mut paragraph = InternalElement::text(ElementKind::Paragraph, "Water .... 36\r\n\nA & B .... 17\n", 0);
    paragraph
        .attributes
        .get_or_insert_with(Default::default)
        .insert(MARKDOWN_ROW_LINES_ATTRIBUTE.to_string(), String::new());
    let mut doc = InternalDocument::new("image");
    doc.push_element(paragraph);
    let config = HtmlOutputConfig {
        embed_css: false,
        ..HtmlOutputConfig::default()
    };
    assert_eq!(
        render(config, &doc),
        concat!(
            r#"<div class="kb-doc"><main class="kb-content">"#,
            "<p class=\"kb-p\">Water .... 36</p>\n<p class=\"kb-p\">A &amp; B .... 17</p>\n",
            "</main></div>"
        )
    );
}

#[test]
fn styled_html_drops_script_link_href_and_keeps_text() {
    use crate::types::document_structure::{AnnotationKind, TextAnnotation};
    let mut b = crate::types::internal_builder::InternalDocumentBuilder::new("test");
    b.push_paragraph(
        "click me",
        vec![TextAnnotation {
            start: 0,
            end: 8,
            kind: AnnotationKind::Link {
                url: "javascript:alert(1)".into(),
                title: None,
            },
        }],
        None,
        None,
    );
    let out = render(HtmlOutputConfig::default(), &b.build());
    assert!(!out.contains("javascript"), "script URL must not reach HTML: {out}");
    assert!(
        !out.contains(r#"class="kb-link""#),
        "unsafe link must be dropped: {out}"
    );
    assert!(out.contains("click me"), "link text must survive: {out}");
}

#[test]
fn styled_html_drops_nested_markup_under_transparent_annotations() {
    use crate::types::document_structure::{AnnotationKind, TextAnnotation};
    for kind in [
        AnnotationKind::Color { value: "red".into() },
        AnnotationKind::FontSize { value: "12pt".into() },
        AnnotationKind::Custom {
            name: "style".into(),
            value: None,
        },
    ] {
        let mut b = crate::types::internal_builder::InternalDocumentBuilder::new("test");
        b.push_paragraph(
            "plain",
            vec![
                TextAnnotation {
                    start: 0,
                    end: 5,
                    kind: kind.clone(),
                },
                TextAnnotation {
                    start: 0,
                    end: 5,
                    kind: AnnotationKind::Bold,
                },
            ],
            None,
            None,
        );
        let out = render(HtmlOutputConfig::default(), &b.build());
        assert!(out.contains(r#"<p class="kb-p">plain</p>"#), "{kind:?}: {out}");
        assert!(!out.contains("<strong>"), "{kind:?}: {out}");
    }
}

#[test]
fn raw_block_is_escaped_unless_marked_verbatim() {
    use crate::types::internal::VERBATIM_HTML_ATTRIBUTE;

    let mut element = InternalElement::text(ElementKind::RawBlock, "<b>x", 0);
    element
        .attributes
        .get_or_insert_with(Default::default)
        .insert("format".to_string(), "html".to_string());
    let mut doc = InternalDocument::new("markdown");
    doc.push_element(element.clone());
    let config = || HtmlOutputConfig {
        embed_css: false,
        ..HtmlOutputConfig::default()
    };
    assert_eq!(
        render(config(), &doc),
        concat!(
            r#"<div class="kb-doc"><main class="kb-content">"#,
            "<pre class=\"kb-pre kb-raw\"><code class=\"kb-code\">&lt;b&gt;x\n</code></pre>\n",
            "</main></div>"
        )
    );

    element
        .attributes
        .get_or_insert_with(Default::default)
        .insert(VERBATIM_HTML_ATTRIBUTE.to_string(), "true".to_string());
    element.text = r#"<p><a href="x">y</a></p>"#.into();
    let mut doc = InternalDocument::new("markdown");
    doc.push_element(element);
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "tail", 0));
    assert_eq!(
        render(config(), &doc),
        concat!(
            r#"<div class="kb-doc"><main class="kb-content">"#,
            "<p><a href=\"x\">y</a></p>\n\n<p class=\"kb-p\">tail</p>\n",
            "</main></div>"
        )
    );
}

/// The HTML of `doc` with every class attribute removed.
fn without_classes(html: &str) -> String {
    let mut parts = html.split(" class=\"");
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        out.push_str(part.split_once('"').map_or("", |(_, rest)| rest));
    }
    out
}

#[test]
fn a_column_span_gives_the_same_table_with_and_without_styling() {
    use crate::types::internal::NATIVE_TABLE_GRID_ATTRIBUTE;
    use crate::types::tables::Table;
    use crate::types::{GridCell, TableGrid};

    let cell = |content: &str, row, col, col_span| GridCell {
        content: content.to_string(),
        row,
        col,
        row_span: 1,
        col_span,
        is_header: row == 0,
        bbox: None,
        heading_level: None,
        style_name: None,
    };
    let grid = TableGrid {
        rows: 2,
        cols: 2,
        cells: vec![cell("Wide", 0, 0, 2), cell("a", 1, 0, 1), cell("b", 1, 1, 1)],
    };
    let mut doc = InternalDocument::new("html");
    let table_index = doc.push_table(Table {
        cells: vec![
            vec!["Wide".to_string(), String::new()],
            vec!["a".to_string(), "b".to_string()],
        ],
        page_number: 1,
        ..Default::default()
    });
    let mut element = InternalElement::text(ElementKind::Table { table_index }, "", 0);
    element.attributes.get_or_insert_with(Default::default).insert(
        NATIVE_TABLE_GRID_ATTRIBUTE.to_string(),
        serde_json::to_string(&grid).unwrap(),
    );
    doc.push_element(element);

    let plain = crate::rendering::render_html(&doc);
    let styled = render(HtmlOutputConfig::default(), &doc);

    assert!(plain.contains(r#"<th colspan="2">Wide</th>"#), "{plain}");
    assert!(
        styled.contains(r#"<th class="kb-th" colspan="2">Wide</th>"#),
        "{styled}"
    );
    assert_eq!(without_classes(&styled), format!("<div><main>{plain}</main></div>"));
}

#[test]
fn document_annotations_are_listed_with_and_without_styling() {
    use crate::types::annotations::{PdfAnnotation, PdfAnnotationType};

    let mut doc = make_doc(ElementKind::Paragraph, "Body");
    doc.annotations = Some(vec![PdfAnnotation {
        annotation_type: PdfAnnotationType::Text,
        content: Some("a <note>".to_string()),
        page_number: 2,
        bounding_box: None,
        author: Some("Ann".to_string()),
        modified: None,
        color: None,
        subject: None,
        quad_points: None,
        marked_text: None,
        vertices: None,
        ink_list: None,
        measure: None,
    }]);

    let plain = crate::rendering::render_html(&doc);
    let styled = render(HtmlOutputConfig::default(), &doc);

    assert!(
        styled.contains(concat!(
            "<h2 class=\"kb-h kb-h2\">Annotations</h2>\n<ul class=\"kb-list kb-ul\">\n",
            "<li class=\"kb-li\"><strong>Text</strong> (page 2) by Ann: a &lt;note&gt;</li>\n</ul>\n"
        )),
        "{styled}"
    );
    assert_eq!(without_classes(&styled), format!("<div><main>{plain}</main></div>"));
}

#[test]
fn a_retained_grid_cell_newline_is_a_break_with_and_without_styling() {
    use crate::types::internal::NATIVE_TABLE_GRID_ATTRIBUTE;
    use crate::types::tables::Table;
    use crate::types::{GridCell, TableGrid};

    let contents = ["Head\nline", "One <1>\nTwo"];
    let grid = TableGrid {
        rows: 2,
        cols: 1,
        cells: contents
            .iter()
            .zip(0..)
            .map(|(content, row)| GridCell {
                content: content.to_string(),
                row,
                col: 0,
                row_span: 1,
                col_span: 1,
                is_header: row == 0,
                bbox: None,
                heading_level: None,
                style_name: None,
            })
            .collect(),
    };
    let mut doc = InternalDocument::new("html");
    let table_index = doc.push_table(Table {
        cells: contents.iter().map(|content| vec![content.to_string()]).collect(),
        page_number: 1,
        ..Default::default()
    });
    let mut element = InternalElement::text(ElementKind::Table { table_index }, "", 0);
    element.attributes.get_or_insert_with(Default::default).insert(
        NATIVE_TABLE_GRID_ATTRIBUTE.to_string(),
        serde_json::to_string(&grid).unwrap(),
    );
    doc.push_element(element);

    let plain = crate::rendering::render_html(&doc);
    let styled = render(
        HtmlOutputConfig {
            embed_css: false,
            ..Default::default()
        },
        &doc,
    );

    for expected in ["<th>Head<br />\nline</th>", "<td>One &lt;1&gt;<br />\nTwo</td>"] {
        assert!(plain.contains(expected), "{expected}: {plain}");
    }
    for expected in [
        "<th class=\"kb-th\">Head<br />\nline</th>",
        "<td class=\"kb-td\">One &lt;1&gt;<br />\nTwo</td>",
    ] {
        assert!(styled.contains(expected), "{expected}: {styled}");
    }
}

#[test]
fn definition_metadata_citation_and_comment_elements_take_their_classes() {
    let mut b = crate::types::internal_builder::InternalDocumentBuilder::new("test");
    b.push_definition_term("Term", None);
    b.push_definition_description("Meaning", None);
    b.push_metadata_block(&[("Author".to_string(), "Ada".to_string())], None);
    b.push_citation("A cited work", "smith", None);
    b.push_comment_definition("A remark", "c1", None);
    let out = render(
        HtmlOutputConfig {
            embed_css: false,
            ..Default::default()
        },
        &b.build(),
    );
    for expected in [
        r#"<p class="kb-p kb-dt">Term</p>"#,
        r#"<p class="kb-p kb-dd">: Meaning</p>"#,
        r#"<p class="kb-p kb-metadata"><strong>Author</strong>: Ada</p>"#,
        r#"<li class="kb-li kb-citation" id="fn-smith">"#,
        r#"<li class="kb-li kb-comment" id="fn-c1">"#,
    ] {
        assert!(out.contains(expected), "{expected}: {out}");
    }
}

#[test]
fn a_titled_admonition_without_a_body_writes_its_title_once() {
    let mut b = crate::types::internal_builder::InternalDocumentBuilder::new("test");
    b.push_admonition("warning", Some("Be careful"), None);
    b.push_admonition("seealso", Some("Elsewhere"), None);
    let same = b.push_admonition("note", Some("Same"), None);
    b.set_admonition_body(same, "Same");
    let out = render(
        HtmlOutputConfig {
            embed_css: false,
            ..Default::default()
        },
        &b.build(),
    );
    assert_eq!(
        out,
        concat!(
            r#"<div class="kb-doc"><main class="kb-content">"#,
            "<div class=\"markdown-alert markdown-alert-warning kb-admonition kb-admonition-warning\">\n",
            "<p class=\"markdown-alert-title kb-p kb-admonition-title\">Be careful</p>\n",
            "</div>\n",
            "<blockquote class=\"kb-blockquote kb-admonition kb-admonition-seealso\">\n",
            "<p class=\"kb-p\"><strong>Elsewhere</strong></p>\n",
            "</blockquote>\n",
            "<div class=\"markdown-alert markdown-alert-note kb-admonition kb-admonition-note\">\n",
            "<p class=\"markdown-alert-title kb-p kb-admonition-title\">Same</p>\n",
            "<p class=\"kb-p\">Same</p>\n",
            "</div>\n",
            "</main></div>"
        )
    );
}

#[test]
fn citation_renders_its_annotations() {
    let mut element = InternalElement::text(ElementKind::Citation, "See OECD", 0);
    element.annotations = vec![crate::types::document_structure::TextAnnotation {
        start: 4,
        end: 8,
        kind: crate::types::document_structure::AnnotationKind::Bold,
    }];
    let mut doc = InternalDocument::new("text/plain");
    doc.push_element(element);

    let out = render(HtmlOutputConfig::default(), &doc);

    assert!(out.contains(r#"<li class="kb-li kb-citation""#), "{out}");
    assert!(out.contains(r#"<p class="kb-p">See <strong>OECD</strong>"#), "{out}");
}

#[test]
fn element_classes_and_existing_classes_are_both_kept() {
    let mut b = crate::types::internal_builder::InternalDocumentBuilder::new("test");
    b.push_title("Name", None, None);
    b.push_code("x", Some("rust"), None, None);
    b.push_admonition("note", None, None);
    b.push_paragraph("tail", vec![], None, None);
    let out = render(
        HtmlOutputConfig {
            embed_css: false,
            ..Default::default()
        },
        &b.build(),
    );
    for expected in [
        r#"<h1 class="kb-h kb-h1 kb-doc-title">Name</h1>"#,
        r#"<pre class="kb-pre" lang="rust"><code class="kb-code kb-lang-rust">x"#,
        r#"class="markdown-alert markdown-alert-note kb-admonition kb-admonition-note""#,
        r#"class="markdown-alert-title kb-p kb-admonition-title""#,
    ] {
        assert!(out.contains(expected), "{expected}: {out}");
    }
}

fn css_configs_holding_an_angle_bracket(directory: &std::path::Path) -> [HtmlOutputConfig; 2] {
    let css_file = directory.join("site.css");
    std::fs::write(&css_file, "p {} </StYlE>").unwrap();
    [
        HtmlOutputConfig {
            css: Some("p {} </StYlE >".to_string()),
            ..Default::default()
        },
        HtmlOutputConfig {
            css_file: Some(css_file),
            ..Default::default()
        },
    ]
}

fn assert_angle_bracket_rejection(error: &crate::XbergError) {
    assert!(
        matches!(error, crate::XbergError::Validation { message, .. }
            if message == "html_output CSS must not contain `<`"),
        "{error:?}"
    );
}

#[test]
fn css_holding_an_angle_bracket_is_rejected() {
    let directory = tempfile::tempdir().unwrap();
    for config in css_configs_holding_an_angle_bracket(directory.path()) {
        let error = StyledHtmlRenderer::new(config)
            .err()
            .expect("renderer must refuse the CSS");
        assert_angle_bracket_rejection(&error);
    }
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn pipeline_rejects_css_holding_an_angle_bracket() {
    let directory = tempfile::tempdir().unwrap();
    for config in css_configs_holding_an_angle_bracket(directory.path()) {
        let extraction = crate::core::config::ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Html,
            html_output: Some(config),
            ..Default::default()
        };
        let error = crate::core::pipeline::run_pipeline(make_doc(ElementKind::Paragraph, "x"), &extraction)
            .await
            .expect_err("pipeline must not fall back");
        assert_angle_bracket_rejection(&error);
    }
}

#[test]
fn alert_with_a_body_of_blocks_holds_it_and_shows_its_label() {
    let mut b = crate::types::internal_builder::InternalDocumentBuilder::new("markdown");
    let alert = b.push_admonition("warning", None, None);
    b.push_paragraph("Be careful.", vec![], None, None);
    b.close_admonition_blocks(alert);
    b.push_paragraph("After.", vec![], None, None);
    let out = render(HtmlOutputConfig::default(), &b.build());
    assert!(
        out.contains(concat!(
            r#"<div class="markdown-alert markdown-alert-warning kb-admonition kb-admonition-warning">"#,
            "\n",
            r#"<p class="markdown-alert-title kb-p kb-admonition-title">Warning</p>"#,
            "\n",
            r#"<p class="kb-p">Be careful.</p>"#,
            "\n</div>"
        )),
        "{out}"
    );
}
