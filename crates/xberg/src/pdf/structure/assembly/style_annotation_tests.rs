//! The colour and font annotations of a paragraph stay out of the annotation walk and off page furniture.

use super::*;
use crate::pdf::hierarchy::SegmentData;
use xberg_native_pdf::layout::{Color, TextStyle, TextStyles};

fn segment(text: &str) -> SegmentData {
    let mut style = TextStyle::of_fill(Color::new(1.0, 0.0, 0.0), false);
    style.set_font("Helvetica");
    SegmentData {
        text: text.to_string(),
        x: 0.0,
        y: 0.0,
        width: 60.0,
        height: 12.0,
        font_size: 12.0,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y: 700.0,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        heading_text: None,
        ink_extent: None,
        inferred_space_offsets: Vec::new(),
        text_style: Some(TextStyles::new(style, text.chars().count())),
    }
}

/// A one-line paragraph whose only segment is red and set in Helvetica.
fn paragraph(text: &str, furniture: bool) -> PdfParagraph {
    let lines = vec![PdfLine {
        native_scripts: Vec::new(),
        segments: vec![segment(text)],
        baseline_y: Some(700.0),
        dominant_font_size: 12.0,
        is_bold: false,
        is_monospace: false,
    }];
    let word_count = PdfParagraph::compute_word_count("", &lines);
    PdfParagraph {
        text: String::new(),
        lines,
        dominant_font_size: 12.0,
        heading_level: None,
        is_bold: false,
        is_list_item: false,
        is_code_block: false,
        is_formula: false,
        is_page_furniture: furniture,
        layout_class: None,
        layout_region_path: None,
        ocr_source_spans: Vec::new(),
        caption_for: None,
        block_bbox: None,
        word_count,
    }
}

fn is_colour(annotation: &TextAnnotation) -> bool {
    matches!(&annotation.kind, AnnotationKind::Color { value } if value == "#ff0000")
}

fn is_font(annotation: &TextAnnotation) -> bool {
    matches!(&annotation.kind, AnnotationKind::Custom { name, value }
        if name == "xberg.font" && value.as_deref() == Some("Helvetica"))
}

#[test]
fn leak_styles_the_annotation_walk_never_holds_a_colour_or_a_font() {
    let paragraph = paragraph("coloured words", false);
    let hyphens = Default::default();
    let (text, annotations) = extract_text_and_annotations(&paragraph, &hyphens);
    assert_eq!(text, "coloured words");
    assert!(
        annotations.is_empty(),
        "a caller that tests the walk for annotations must not see a style: {annotations:?}"
    );

    let styles = text_style_annotations(&paragraph, &hyphens, &text);
    assert_eq!(
        styles.len(),
        2,
        "one colour and one font annotation for the two words: {styles:?}"
    );
    assert!(styles.iter().any(is_colour) && styles.iter().any(is_font), "{styles:?}");
    assert!(
        styles.iter().all(|a| (a.start, a.end) == (0, text.len() as u32)),
        "{styles:?}"
    );
}

#[test]
fn furniture_annotated_header_and_footer_text_carries_no_style_annotation() {
    let assemble = |paragraph| assemble_internal_document(vec![vec![paragraph]], &[], None, &[], &Default::default());

    let body = assemble(paragraph("coloured words", false));
    assert_eq!(body.elements[0].layer, ContentLayer::Body);
    assert!(
        body.elements[0].annotations.iter().any(is_colour) && body.elements[0].annotations.iter().any(is_font),
        "the same paragraph in the body carries both: {:?}",
        body.elements[0].annotations
    );

    let furniture = assemble(paragraph("coloured words", true));
    assert_eq!(furniture.elements[0].text, "coloured words");
    assert!(
        matches!(furniture.elements[0].layer, ContentLayer::Header | ContentLayer::Footer),
        "the paragraph took the furniture branch"
    );
    assert!(
        furniture.elements[0].annotations.is_empty(),
        "running headers and footers carry no style annotation: {:?}",
        furniture.elements[0].annotations
    );
}
