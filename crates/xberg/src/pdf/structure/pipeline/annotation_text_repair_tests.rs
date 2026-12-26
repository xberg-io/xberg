use crate::types::internal::InternalElement;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::{AnnotationKind, TextAnnotation};

fn annotation(text: &str, token: &str, kind: AnnotationKind) -> TextAnnotation {
    let start = text.find(token).expect("source token is present") as u32;
    TextAnnotation {
        start,
        end: start + token.len() as u32,
        kind,
    }
}

fn normalized(text: &str, annotations: Vec<TextAnnotation>) -> InternalElement {
    normalized_from(text, annotations, false)
}

fn normalized_from(text: &str, annotations: Vec<TextAnnotation>, ocr_text: bool) -> InternalElement {
    let mut builder = InternalDocumentBuilder::new("pdf");
    builder.push_paragraph(text, annotations, None, None);
    let mut element = builder.build().elements.pop().unwrap();
    super::normalize_element_text(&mut element, ocr_text);
    element
}

#[test]
fn a_ligature_code_point_before_a_space_joins_its_word_only_in_ocr_text_on_both_repair_paths() {
    // Native text expands ligatures at decode, so this pass sees the code point only in OCR and
    // structure-tree text. OCR has no glyph geometry, so its space is absorbed; other text keeps it.
    for (ocr_text, expected) in [(true, "field"), (false, "fi eld")] {
        assert_eq!(normalized_from("\u{FB01} eld", Vec::new(), ocr_text).text, expected);
        let annotated = normalized_from(
            "\u{FB01} eld",
            vec![annotation("\u{FB01} eld", "eld", AnnotationKind::Bold)],
            ocr_text,
        );
        assert_eq!(annotated.text, expected);
        let witnesses = super::TextRepairWitnesses {
            ocr_text,
            ..Default::default()
        };
        assert_eq!(
            super::fused_text_repairs("\u{FB01} eld", &witnesses, false, &[]),
            expected
        );
    }
}

#[cfg(feature = "formula-recognition")]
#[test]
fn a_glyph_offset_follows_its_paragraph_through_sentinel_resolution() {
    use crate::pdf::native::math_latex::sentinels::{INLINE_CLOSE, INLINE_OPEN};
    let source = format!("so {INLINE_OPEN}x^{{2}}{INLINE_CLOSE} and V(\u{03c8}m) \u{2192} +\u{221e}.");
    let offset = source.find('V').unwrap();
    for element_text in [
        "so $x^{2}$ and V(\u{03c8}m) \u{2192} +\u{221e}.",
        "so x^{2} and V(\u{03c8}m) \u{2192} +\u{221e}.",
    ] {
        let moved = super::glyph_offset_in_element(&source, offset, element_text).expect("same paragraph");
        assert_eq!(&element_text[moved..moved + 1], "V");
    }
    assert_eq!(
        super::glyph_offset_in_element(&source, offset, "another paragraph"),
        None
    );
    assert_eq!(super::glyph_offset_in_element("plain V", 6, "plain V"), Some(6));
}

#[test]
fn unicode_hyphens_map_to_ascii_with_annotations_on_both_repair_paths() {
    let source = "a cross\u{2011}page \u{2010} ﬁ bold";
    let expected = "a cross-page - fi bold";
    assert_eq!(normalized(source, Vec::new()).text, expected);
    let result = normalized(
        source,
        vec![
            annotation(source, "cross\u{2011}page", AnnotationKind::Italic),
            annotation(source, "bold", AnnotationKind::Bold),
        ],
    );
    assert_eq!(result.text, expected);
    assert_eq!(
        result.annotations,
        vec![
            annotation(expected, "cross-page", AnnotationKind::Italic),
            annotation(expected, "bold", AnnotationKind::Bold),
        ]
    );
}

#[test]
fn expansion_preserves_script_and_overlapping_style_byte_ranges() {
    let source = "aﬁz mod (231-1)";
    let expected = "afiz mod (231-1)";
    let ranges = |text| {
        vec![
            annotation(text, "31", AnnotationKind::Superscript),
            annotation(text, text, AnnotationKind::Bold),
            annotation(
                text,
                if text == source { "aﬁz" } else { "afiz" },
                AnnotationKind::Italic,
            ),
            annotation(text, "mod", AnnotationKind::Underline),
        ]
    };
    let result = normalized(source, ranges(source));
    assert_eq!(result.text, expected);
    assert_eq!(result.annotations, ranges(expected));
}

#[test]
fn ascii_signs_between_letters_are_never_read_as_ligatures() {
    for text in [
        "Share it with #summer or #travel",
        "SELECT*FROM trips",
        "<stdio.h>#include",
        "system!pjw and !train",
        "公司(以下简称\"本公司\"或\"公司\")的客户",
        "作者把这种方法叫作\"慢读\",并在\"读书会\"上介绍",
    ] {
        assert_eq!(normalized(text, Vec::new()).text, text);
        let bold = vec![annotation(text, text, AnnotationKind::Bold)];
        let styled = normalized(text, bold.clone());
        assert_eq!((styled.text.as_str(), styled.annotations), (text, bold));
    }
    assert_eq!(normalized("叫作“山水”并", Vec::new()).text, "叫作\"山水\"并");
}

#[test]
fn contraction_and_ligature_expansion_preserve_script_ranges() {
    let source = "‘ﬁ eld’ 231";
    // The space stays: a known limit of extractor text, which cannot be told from an authored space.
    let expected = "'fi eld' 231";
    let result = normalized(
        source,
        vec![
            annotation(source, "31", AnnotationKind::Superscript),
            annotation(source, "‘ﬁ eld’", AnnotationKind::Bold),
            annotation(source, "eld", AnnotationKind::Italic),
        ],
    );
    assert_eq!(result.text, expected);
    assert_eq!(
        result.annotations,
        vec![
            annotation(expected, "31", AnnotationKind::Superscript),
            annotation(expected, "'fi eld'", AnnotationKind::Bold),
            annotation(expected, "eld", AnnotationKind::Italic),
        ]
    );
}

#[test]
fn ocr_space_absorption_remaps_annotation_ranges() {
    let source = "\u{FB01} eld 31";
    let result = normalized_from(
        source,
        vec![
            annotation(source, "eld", AnnotationKind::Italic),
            annotation(source, "31", AnnotationKind::Superscript),
        ],
        true,
    );
    assert_eq!(result.text, "field 31");
    assert_eq!(
        result.annotations,
        vec![
            annotation("field 31", "eld", AnnotationKind::Italic),
            annotation("field 31", "31", AnnotationKind::Superscript),
        ]
    );
}

#[test]
fn multibyte_prefix_and_unrelated_annotation_keep_their_boundaries() {
    let source = "é \u{FB01}ne 31";
    let expected = "é fine 31";
    let ranges = |text| {
        vec![
            annotation(text, "é", AnnotationKind::Italic),
            annotation(text, "31", AnnotationKind::Superscript),
            annotation(text, text, AnnotationKind::Bold),
        ]
    };
    let result = normalized(source, ranges(source));
    assert_eq!(result.text, expected);
    assert_eq!(result.annotations, ranges(expected));
}

#[test]
fn boundaries_inside_replaced_ligature_cover_the_expansion() {
    let source = "ﬃ x";
    let result = normalized(
        source,
        vec![
            TextAnnotation {
                start: 1,
                end: 2,
                kind: AnnotationKind::Superscript,
            },
            TextAnnotation {
                start: 3,
                end: 4,
                kind: AnnotationKind::Underline,
            },
            annotation(source, source, AnnotationKind::Bold),
        ],
    );
    assert_eq!(result.text, "ffi x");
    assert_eq!(
        result.annotations,
        vec![
            TextAnnotation {
                start: 0,
                end: 3,
                kind: AnnotationKind::Superscript
            },
            TextAnnotation {
                start: 3,
                end: 4,
                kind: AnnotationKind::Underline
            },
            TextAnnotation {
                start: 0,
                end: 5,
                kind: AnnotationKind::Bold
            },
        ]
    );
}

#[test]
fn unchanged_text_keeps_all_original_annotation_ranges() {
    let source = "é atom 31";
    let annotations = vec![
        annotation(source, "é", AnnotationKind::Italic),
        annotation(source, "31", AnnotationKind::Superscript),
    ];
    let result = normalized(source, annotations.clone());
    assert_eq!(result.text, source);
    assert_eq!(result.annotations, annotations);
}

#[test]
fn a_colour_or_font_run_ends_on_its_last_letter_after_the_text_is_repaired() {
    let text = "ab  \u{FB01}x";
    let styles = [
        AnnotationKind::Color {
            value: "#ff0000".to_string(),
        },
        AnnotationKind::Custom {
            name: "xberg.font".to_string(),
            value: Some("Arial".to_string()),
        },
    ];
    let annotations = styles
        .into_iter()
        .map(|kind| TextAnnotation { start: 0, end: 4, kind })
        .collect();

    let element = normalized(text, annotations);

    assert_eq!(element.text, "ab  fix");
    let ends: Vec<_> = element.annotations.iter().map(|a| (a.start, a.end)).collect();
    assert_eq!(ends, [(0, 2), (0, 2)]);
}
