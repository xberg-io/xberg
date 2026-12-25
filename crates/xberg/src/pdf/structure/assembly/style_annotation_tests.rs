//! The colour and font annotations of a paragraph stay out of the annotation walk and off page furniture.

use super::*;
use crate::pdf::hierarchy::SegmentData;
use xberg_native_pdf::layout::{Color, TextStyle, TextStyles};

fn segment(text: &str) -> SegmentData {
    let mut style = TextStyle::of_fill(Color::new(1.0, 0.0, 0.0), false);
    style.set_font("Helvetica");
    SegmentData {
        vertical_writing: false,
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
        end: Default::default(),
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

    let styles = text_style_annotations(&paragraph, &hyphens, &text, &[]);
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

const BLUE: (f32, f32, f32) = (0.0, 0.0, 1.0);

/// A segment in the colour `rgb` and the font `font`.
fn styled_segment(text: &str, (red, green, blue): (f32, f32, f32), font: &str) -> SegmentData {
    let mut style = TextStyle::of_fill(Color::new(red, green, blue), false);
    style.set_font(font);
    SegmentData {
        text_style: Some(TextStyles::new(style, text.chars().count())),
        ..segment(text)
    }
}

/// A paragraph of one line for each segment, one below the other.
fn paragraph_of_lines(segments: Vec<SegmentData>) -> PdfParagraph {
    let lines: Vec<PdfLine> = segments
        .into_iter()
        .enumerate()
        .map(|(index, segment)| {
            let baseline_y = 700.0 - 14.0 * index as f32;
            PdfLine {
                native_scripts: Vec::new(),
                segments: vec![SegmentData { baseline_y, ..segment }],
                baseline_y: Some(baseline_y),
                dominant_font_size: 12.0,
                is_bold: false,
                is_monospace: false,
                end: Default::default(),
            }
        })
        .collect();
    PdfParagraph {
        word_count: PdfParagraph::compute_word_count("", &lines),
        lines,
        ..paragraph("", false)
    }
}

fn is_colour_of(annotation: &TextAnnotation, wanted: &str) -> bool {
    matches!(&annotation.kind, AnnotationKind::Color { value } if value == wanted)
}

fn is_font_of(annotation: &TextAnnotation, wanted: &str) -> bool {
    matches!(&annotation.kind, AnnotationKind::Custom { name, value }
        if name == "xberg.font" && value.as_deref() == Some(wanted))
}

/// The text that `annotation` covers in `text`.
fn covered<'a>(text: &'a str, annotation: &TextAnnotation) -> &'a str {
    &text[annotation.start as usize..annotation.end as usize]
}

/// A paragraph whose own text is set, the shape that a paragraph with no script markup takes.
fn paragraph_with_text(text: &str, own_text: &str, bold: bool) -> PdfParagraph {
    PdfParagraph {
        text: own_text.to_string(),
        is_bold: bold,
        ..paragraph(text, false)
    }
}

#[test]
fn a_paragraph_with_its_own_text_carries_its_style_annotations_beside_a_bold_run() {
    for bold in [false, true] {
        let paragraph = paragraph_with_text("coloured words", "coloured words", bold);
        let document = assemble_internal_document(vec![vec![paragraph]], &[], None, &[], &Default::default());
        let annotations = &document.elements[0].annotations;

        assert!(
            annotations.iter().any(is_colour) && annotations.iter().any(is_font),
            "bold {bold}: the paragraph carries a colour and a font: {annotations:?}"
        );
        assert_eq!(
            annotations.iter().any(|a| a.kind == AnnotationKind::Bold),
            bold,
            "bold {bold}: {annotations:?}"
        );
    }
}

#[test]
fn style_annotations_are_dropped_when_the_paragraph_text_is_not_the_text_of_its_lines() {
    // The lines read `coloured words`; the paragraph text is another text of the same length, so a
    // style range that fits the lines would colour other characters.
    let paragraph = paragraph_with_text("coloured words", "different text", false);
    let document = assemble_internal_document(vec![vec![paragraph]], &[], None, &[], &Default::default());

    assert_eq!(document.elements[0].text, "different text");
    assert!(
        document.elements[0].annotations.is_empty(),
        "no style annotation fits another text: {:?}",
        document.elements[0].annotations
    );
}

#[test]
fn a_segment_whose_style_runs_cover_another_character_count_than_its_text_carries_none() {
    let mut segment = segment("coloured words");
    let style = segment
        .text_style
        .as_ref()
        .expect("a styled segment")
        .runs()
        .next()
        .expect("a run")
        .1
        .clone();
    segment.text_style = Some(TextStyles::new(style, 5));
    let mut paragraph = paragraph("coloured words", false);
    paragraph.lines[0].segments = vec![segment];

    let styles = text_style_annotations(&paragraph, &Default::default(), "coloured words", &[]);

    assert!(
        styles.is_empty(),
        "5 characters of runs do not fit 14 characters: {styles:?}"
    );
}

#[test]
fn a_welded_hyphen_ends_the_style_runs_of_its_line_before_the_next_line() {
    let paragraph = paragraph_of_lines(vec![
        styled_segment("coloured mem-", (1.0, 0.0, 0.0), "Helvetica"),
        styled_segment("ory follows", BLUE, "Courier"),
    ]);
    let hyphens = Default::default();
    let (text, _) = extract_text_and_annotations(&paragraph, &hyphens);
    assert_eq!(text, "coloured memory follows", "the line break hyphen is welded");

    let styles = text_style_annotations(&paragraph, &hyphens, &text, &[]);

    let red: Vec<&str> = styles
        .iter()
        .filter(|a| is_colour(a))
        .map(|a| covered(&text, a))
        .collect();
    let blue: Vec<&str> = styles
        .iter()
        .filter(|a| is_colour_of(a, "#0000ff"))
        .map(|a| covered(&text, a))
        .collect();
    assert_eq!(
        red,
        ["coloured mem"],
        "the red run ends where the hyphen was: {styles:?}"
    );
    assert_eq!(blue, ["ory follows"], "{styles:?}");
    let fonts: Vec<&str> = styles
        .iter()
        .filter(|a| is_font_of(a, "Helvetica") || is_font_of(a, "Courier"))
        .map(|a| covered(&text, a))
        .collect();
    assert_eq!(fonts, ["coloured mem", "ory follows"], "{styles:?}");
}

/// A list item and the line below it that continues it, the second in blue and Courier.
fn list_item_and_continuation() -> Vec<PdfParagraph> {
    let item = PdfParagraph {
        is_list_item: true,
        ..paragraph_of_lines(vec![styled_segment(
            "first item has five words",
            (1.0, 0.0, 0.0),
            "Helvetica",
        )])
    };
    let continuation = paragraph_of_lines(vec![SegmentData {
        baseline_y: 686.0,
        ..styled_segment("wraps onto the next line", BLUE, "Courier")
    }]);
    vec![item, continuation]
}

fn assert_continuation_is_styled(document: &InternalDocument) {
    let item = document
        .elements
        .iter()
        .find(|element| element.text.contains("wraps onto"))
        .expect("the continuation joined the list item");
    let blue: Vec<&str> = item
        .annotations
        .iter()
        .filter(|a| is_colour_of(a, "#0000ff"))
        .map(|a| covered(&item.text, a))
        .collect();
    let courier: Vec<&str> = item
        .annotations
        .iter()
        .filter(|a| is_font_of(a, "Courier"))
        .map(|a| covered(&item.text, a))
        .collect();
    assert_eq!(blue, ["wraps onto the next line"], "{:?}", item.annotations);
    assert_eq!(courier, ["wraps onto the next line"], "{:?}", item.annotations);
    assert!(item.annotations.iter().any(is_colour), "the item keeps its own colour");
}

#[test]
fn a_line_that_continues_a_list_item_keeps_its_style_annotations() {
    let document = assemble_internal_document(vec![list_item_and_continuation()], &[], None, &[], &Default::default());
    assert_continuation_is_styled(&document);
}

#[test]
fn a_line_that_continues_a_list_item_beside_a_table_keeps_its_style_annotations() {
    let table = crate::types::Table {
        cells: vec![vec!["cell".to_string()]],
        page_number: 1,
        bounding_box: Some(crate::types::BoundingBox {
            x0: 0.0,
            y0: 0.0,
            x1: 50.0,
            y1: 10.0,
        }),
        ..Default::default()
    };
    let document = assemble_internal_document(
        vec![list_item_and_continuation()],
        &[table],
        None,
        &[],
        &Default::default(),
    );
    assert!(!document.tables.is_empty(), "the page has a table");
    assert_continuation_is_styled(&document);
}

/// A one-line paragraph that is red throughout and bold in its middle word.
fn paragraph_with_a_bold_middle_word() -> PdfParagraph {
    let word = |text: &str, x: f32, bold: bool| SegmentData {
        x,
        is_bold: bold,
        ..segment(text)
    };
    let lines = vec![PdfLine {
        native_scripts: Vec::new(),
        segments: vec![
            word("before", 0.0, false),
            word("strong", 70.0, true),
            word("after", 140.0, false),
        ],
        baseline_y: Some(700.0),
        dominant_font_size: 12.0,
        is_bold: false,
        is_monospace: false,
        end: Default::default(),
    }];
    PdfParagraph {
        word_count: PdfParagraph::compute_word_count("", &lines),
        lines,
        ..paragraph("", false)
    }
}

#[test]
fn a_style_is_cut_at_the_boundaries_of_the_bold_run_it_would_contain() {
    let paragraph = paragraph_with_a_bold_middle_word();
    let hyphens = Default::default();
    let (text, markup) = extract_text_and_annotations(&paragraph, &hyphens);
    let bold = markup
        .iter()
        .find(|a| a.kind == AnnotationKind::Bold)
        .unwrap_or_else(|| panic!("the middle word is bold: {markup:?}"));

    let styles = text_style_annotations(&paragraph, &hyphens, &text, &markup);
    for style in &styles {
        let overlaps = style.start < bold.end && bold.start < style.end;
        let inside = bold.start <= style.start && style.end <= bold.end;
        assert!(
            !overlaps || inside,
            "style {style:?} contains or partly overlaps the bold run {bold:?}"
        );
    }
    let mut coloured = vec![false; text.len()];
    for style in styles.iter().filter(|a| is_colour(a)) {
        let run = &text[style.start as usize..style.end as usize];
        assert!(
            run == run.trim() && !run.is_empty(),
            "a colour run starts and ends on a letter: {style:?} {run:?}"
        );
        coloured[style.start as usize..style.end as usize].fill(true);
    }
    for (at, letter) in text.char_indices() {
        assert!(
            coloured[at] || letter.is_whitespace(),
            "the cuts keep every letter coloured: {styles:?}"
        );
    }
}

#[test]
fn a_bold_and_coloured_paragraph_keeps_its_bold_markup_in_markdown_and_djot() {
    let document = assemble_internal_document(
        vec![vec![paragraph_with_a_bold_middle_word()]],
        &[],
        None,
        &[],
        &Default::default(),
    );
    let markdown = crate::rendering::render_markdown(&document);
    let djot = crate::rendering::render_djot(&document);
    assert!(
        markdown.contains("**strong**"),
        "Markdown lost the bold run: {markdown:?}"
    );
    assert!(djot.contains("*strong*"), "Djot lost the bold run: {djot:?}");
}

/// A colour or font run that starts, ends or lies inside a formula must not stop the formula from
/// being set as math: the paragraph renders as it does with no style, and each style piece lies
/// beside the math annotation.
#[test]
fn a_style_that_crosses_a_formula_leaves_the_formula_math() {
    let text = "then x = 0 is true.";
    let red = AnnotationKind::Color {
        value: "#ff0000".to_string(),
    };
    let font = AnnotationKind::Custom {
        name: FONT_ANNOTATION.to_string(),
        value: Some("Times".to_string()),
    };
    let render = |annotations: Vec<TextAnnotation>| {
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.set_inline_math(true);
        push_text_with_inline_math(&mut builder, text, annotations, None, None);
        let document = builder.build();
        (
            crate::rendering::render_markdown(&document),
            crate::rendering::render_djot(&document),
            document,
        )
    };
    let plain = render(Vec::new());
    assert!(
        plain.0.contains("$x = 0$"),
        "the premise: the formula is math: {}",
        plain.0
    );

    // The red run crosses the start of the formula (5..10), the font run crosses its end, the red
    // run before the formula ends where it starts, and a font run of one space makes no piece.
    let styled = render(vec![
        TextAnnotation {
            start: 4,
            end: 5,
            kind: AnnotationKind::Custom {
                name: FONT_ANNOTATION.to_string(),
                value: Some("Symbol".to_string()),
            },
        },
        TextAnnotation {
            start: 2,
            end: 8,
            kind: red,
        },
        TextAnnotation {
            start: 7,
            end: 15,
            kind: font,
        },
    ]);
    assert_eq!(styled.0, plain.0, "Markdown");
    assert_eq!(styled.1, plain.1, "Djot");

    let element = &styled.2.elements[0];
    let math = element
        .annotations
        .iter()
        .find(|annotation| annotation.kind.math_display().is_some())
        .expect("the formula keeps its math annotation");
    let styles: Vec<_> = element
        .annotations
        .iter()
        .filter(|annotation| is_style_kind(&annotation.kind))
        .collect();
    assert_eq!(
        styles.len(),
        2,
        "each run keeps the part outside the formula: {styles:?}"
    );
    assert!(
        styles.iter().all(|style| style.start < style.end),
        "no piece is empty: {styles:?}"
    );
    for style in styles {
        let beside = style.end <= math.start || style.start >= math.end;
        assert!(beside, "{style:?} overlaps {math:?}");
    }
}

/// A colour run that continues into a formula with no space before it ends before the opening `$`, not on it.
#[test]
fn a_style_that_continues_into_a_formula_ends_before_its_delimiter() {
    let text = "then (x = 0 is true.";
    let mut builder = InternalDocumentBuilder::new("pdf");
    builder.set_inline_math(true);
    let red = TextAnnotation {
        start: 0,
        end: 8,
        kind: AnnotationKind::Color {
            value: "#ff0000".to_string(),
        },
    };
    push_text_with_inline_math(&mut builder, text, vec![red], None, None);
    let document = builder.build();

    let element = &document.elements[0];
    assert_eq!(
        element.text, "then ($x = 0$ is true.",
        "the premise: the formula is math"
    );
    let coloured: Vec<_> = element
        .annotations
        .iter()
        .filter(|annotation| is_colour(annotation))
        .map(|annotation| covered(&element.text, annotation))
        .collect();
    assert_eq!(coloured, ["then ("]);
}

/// A cut at the edge of a style leaves the style whole: no piece is empty, and a cut outside it or an
/// annotation that is not a style changes nothing.
#[test]
fn a_cut_at_the_edge_of_a_style_makes_no_empty_piece() {
    let red = AnnotationKind::Color {
        value: "#ff0000".to_string(),
    };
    let mut annotations = vec![
        TextAnnotation {
            start: 2,
            end: 8,
            kind: red,
        },
        TextAnnotation {
            start: 0,
            end: 9,
            kind: AnnotationKind::Bold,
        },
    ];

    cut_styles_at(&mut annotations, "abcdefghijkl", [2, 8, 4, 12]);

    let spans: Vec<_> = annotations
        .iter()
        .map(|annotation| (annotation.start, annotation.end))
        .collect();
    assert_eq!(spans, [(2, 4), (4, 8), (0, 9)]);
}

/// A piece of a cut style that holds only white space reports no style, and a style that was a run of
/// white space before the cut does not either.
#[test]
fn a_cut_leaves_no_style_piece_of_white_space() {
    let red = || AnnotationKind::Color {
        value: "#ff0000".to_string(),
    };
    let mut annotations = vec![
        TextAnnotation {
            start: 0,
            end: 5,
            kind: red(),
        },
        TextAnnotation {
            start: 5,
            end: 6,
            kind: red(),
        },
    ];

    cut_styles_at(&mut annotations, "aa bb ", [2, 3]);

    let spans: Vec<_> = annotations
        .iter()
        .map(|annotation| (annotation.start, annotation.end))
        .collect();
    assert_eq!(spans, [(0, 2), (3, 5)]);
}

/// A style that starts or ends inside a run of white space is shrunk to its letters, so a renderer
/// that folds the white space of each piece of text sees the run whole, as it does with no style.
#[test]
fn a_style_ends_on_its_last_letter_and_starts_on_its_first() {
    let font = || AnnotationKind::Custom {
        name: FONT_ANNOTATION.to_string(),
        value: Some("Arial".to_string()),
    };
    let mut annotations = vec![TextAnnotation {
        start: 0,
        end: 7,
        kind: font(),
    }];

    cut_styles_at(&mut annotations, "ab  cd  ", [3]);

    let spans: Vec<_> = annotations
        .iter()
        .map(|annotation| (annotation.start, annotation.end))
        .collect();
    assert_eq!(spans, [(0, 2), (4, 6)]);
}

/// The paragraph elements of a page with one paragraph, whose line `hard` ends its paragraph.
fn split_at_a_hard_end(segments: Vec<SegmentData>, hard: usize) -> InternalDocument {
    let mut paragraph = paragraph_of_lines(segments);
    paragraph.lines[hard].end = LineEnd::Hard;
    assemble_internal_document_with_inline_math(
        vec![vec![paragraph]],
        &[],
        &[],
        None,
        &[],
        &Default::default(),
        false,
        &[],
        &[],
    )
}

fn colours(document: &InternalDocument) -> Vec<Vec<(String, String)>> {
    document
        .elements
        .iter()
        .filter(|element| matches!(element.kind, ElementKind::Paragraph))
        .map(|element| {
            element
                .annotations
                .iter()
                .filter_map(|annotation| match &annotation.kind {
                    AnnotationKind::Color { value } => {
                        Some((value.clone(), covered(&element.text, annotation).to_string()))
                    }
                    _ => None,
                })
                .collect()
        })
        .collect()
}

/// One colour and one font over both sides of a hard end: each part carries them over its own text.
#[test]
fn a_style_that_crosses_a_hard_end_covers_the_text_of_each_part() {
    let red = (1.0, 0.0, 0.0);
    let document = split_at_a_hard_end(
        vec![
            styled_segment("Alpha one.", red, "Times"),
            styled_segment("Bravo two", red, "Times"),
            styled_segment("goes on.", red, "Times"),
        ],
        0,
    );
    let of = |text: &str| vec![("#ff0000".to_string(), text.to_string())];
    assert_eq!(colours(&document), [of("Alpha one."), of("Bravo two goes on.")]);
    for element in &document.elements {
        let fonts: Vec<&str> = element
            .annotations
            .iter()
            .filter(|annotation| is_font_of(annotation, "Times"))
            .map(|annotation| covered(&element.text, annotation))
            .collect();
        assert_eq!(fonts, [element.text.as_str()]);
    }
}

/// Each part of a split paragraph carries the colours of its own lines only, at offsets of its own text.
#[test]
fn a_part_after_a_hard_end_carries_only_the_colours_of_its_own_lines() {
    let document = split_at_a_hard_end(
        vec![
            styled_segment("Alpha one.", (1.0, 0.0, 0.0), "Times"),
            styled_segment("Bravo two", (0.0, 0.0, 1.0), "Times"),
            styled_segment("goes on.", (0.0, 1.0, 0.0), "Times"),
        ],
        0,
    );
    let pair = |colour: &str, text: &str| (colour.to_string(), text.to_string());
    assert_eq!(
        colours(&document),
        [
            vec![pair("#ff0000", "Alpha one.")],
            vec![pair("#0000ff", "Bravo two"), pair("#00ff00", "goes on.")],
        ]
    );
}

/// A style is cut at the bold run it holds in a split paragraph too, so the bold markup is printed.
#[test]
fn a_bold_line_after_a_hard_end_keeps_its_markup_beside_a_colour() {
    let red = (1.0, 0.0, 0.0);
    let mut bold = styled_segment("goes on.", red, "Times");
    bold.is_bold = true;
    let document = split_at_a_hard_end(
        vec![
            styled_segment("Alpha one.", red, "Times"),
            styled_segment("Bravo two", red, "Times"),
            bold,
        ],
        0,
    );
    assert_eq!(
        crate::rendering::render_markdown(&document).trim_end(),
        "Alpha one.\n\nBravo two **goes on.**"
    );
    let of = |text: &str| ("#ff0000".to_string(), text.to_string());
    assert_eq!(
        colours(&document),
        [vec![of("Alpha one.")], vec![of("Bravo two"), of("goes on.")]]
    );
}
