//! With `include_document_structure`, a PDF text run carries its fill colour as a `color` annotation
//! and its font as an `xberg.font` custom annotation, by the rule RTF, ODT and DOCX follow. No option
//! turns it on, and the text of every output stays the same.
//!
//! The tests whose names hold `black_by_hex`, `emit_black`, `subset_tag`, `alias_font`, `no_merge`,
//! `leak_styles` and `opaque_renderer` each pin one design decision. Each fails when its decision is undone.

#![cfg(all(feature = "pdf", feature = "tokio-runtime"))]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::types::document_structure::{AnnotationKind, NodeContent};
use xberg::{ExtractedDocument, ExtractionConfig};

const FONT_NAMES: [(&str, &str); 4] = [
    ("F1", "Helvetica"),
    ("F2", "Helvetica-Bold"),
    ("F3", "Times-Roman"),
    ("F4", "Courier"),
];
const SUBSET_BASE_FONT: &str = "ABCDEF+LiberationSerif-Bold";
const RED: Fill = Fill::Rgb(0.705_882, 0.117_647, 0.117_647);
const BLUE: Fill = Fill::Rgb(0.121_569, 0.305_882, 0.474_510);
const TEXT_FORMATS: [&str; 4] = ["plain", "markdown", "html", "djot"];

#[derive(Clone, Copy)]
enum Fill {
    Black,
    Rgb(f32, f32, f32),
    Gray(f32),
    Cmyk(f32, f32, f32, f32),
}

impl Fill {
    fn operator(self) -> String {
        match self {
            Fill::Black => "0 g".to_string(),
            Fill::Rgb(r, g, b) => format!("{r:.6} {g:.6} {b:.6} rg"),
            Fill::Gray(level) => format!("{level} g"),
            Fill::Cmyk(c, m, y, k) => format!("{c} {m} {y} {k} k"),
        }
    }
}

/// A line of runs: the text, its font resource and its fill colour.
type Run<'a> = (&'a str, &'a str, Fill);

fn line(x: f32, y: f32, size: f32, runs: &[Run]) -> String {
    let mut ops = format!("BT {x} {y} Td\n");
    let mut current_font = "";
    for (text, font, fill) in runs {
        if *font != current_font {
            ops.push_str(&format!("/{font} {size} Tf\n"));
            current_font = font;
        }
        let escaped = text.replace('\\', "\\\\").replace('(', "\\(").replace(')', "\\)");
        ops.push_str(&format!("{}\n({escaped}) Tj\n", fill.operator()));
    }
    ops.push_str("ET\n");
    ops
}

/// A hand-built PDF whose pages hold `contents`, with four standard fonts, a subset TrueType font
/// (`F5`) and a Type3 font with no `/BaseFont` (`F6`).
fn pdf(contents: &[String]) -> Vec<u8> {
    let mut objects: Vec<Vec<u8>> = vec![Vec::new(), Vec::new()];
    let add = |body: Vec<u8>, objects: &mut Vec<Vec<u8>>| {
        objects.push(body);
        objects.len()
    };
    let stream = |data: &[u8]| {
        let mut out = format!("<< /Length {} >>\nstream\n", data.len()).into_bytes();
        out.extend_from_slice(data);
        out.extend_from_slice(b"\nendstream");
        out
    };
    let mut fonts = Vec::new();
    for (resource, base) in FONT_NAMES {
        let body = format!("<< /Type /Font /Subtype /Type1 /BaseFont /{base} /Encoding /WinAnsiEncoding >>");
        fonts.push((resource, add(body.into_bytes(), &mut objects)));
    }
    let descriptor = add(
        format!(
            "<< /Type /FontDescriptor /FontName /{SUBSET_BASE_FONT} /Flags 34 /FontBBox [-200 -250 1000 900] \
             /ItalicAngle 0 /Ascent 900 /Descent -250 /CapHeight 700 /StemV 90 >>"
        )
        .into_bytes(),
        &mut objects,
    );
    let widths = vec!["500"; 95].join(" ");
    let subset = format!(
        "<< /Type /Font /Subtype /TrueType /BaseFont /{SUBSET_BASE_FONT} /FirstChar 32 /LastChar 126 \
         /Widths [{widths}] /Encoding /WinAnsiEncoding /FontDescriptor {descriptor} 0 R >>"
    );
    fonts.push(("F5", add(subset.into_bytes(), &mut objects)));
    let letters = " abcdeilnorstu";
    let glyph_name = |letter: char| {
        if letter == ' ' {
            "space".to_string()
        } else {
            letter.to_string()
        }
    };
    let mut procs = Vec::new();
    for letter in letters.chars() {
        let body: &[u8] = if letter == ' ' {
            b"600 0 d0"
        } else {
            b"600 0 0 0 500 700 d1\n50 0 450 700 re f"
        };
        procs.push((letter, add(stream(body), &mut objects)));
    }
    let char_procs: Vec<String> = procs
        .iter()
        .map(|(letter, object)| format!("/{} {object} 0 R", glyph_name(*letter)))
        .collect();
    let mut sorted: Vec<char> = letters.chars().collect();
    sorted.sort_unstable();
    let differences: Vec<String> = sorted
        .iter()
        .map(|letter| format!("{} /{}", *letter as u32, glyph_name(*letter)))
        .collect();
    let (first, last) = (sorted[0] as u32, sorted[sorted.len() - 1] as u32);
    let type3_widths = vec!["600"; (last - first + 1) as usize].join(" ");
    let type3 = format!(
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 600 700] /FontMatrix [0.001 0 0 0.001 0 0] \
         /CharProcs << {} >> /Encoding << /Type /Encoding /Differences [{}] >> /FirstChar {first} \
         /LastChar {last} /Widths [{type3_widths}] >>",
        char_procs.join(" "),
        differences.join(" ")
    );
    fonts.push(("F6", add(type3.into_bytes(), &mut objects)));
    let font_dictionary: Vec<String> = fonts
        .iter()
        .map(|(name, object)| format!("/{name} {object} 0 R"))
        .collect();
    let mut kids = Vec::new();
    for content in contents {
        let content_object = add(stream(content.as_bytes()), &mut objects);
        let page = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {content_object} 0 R \
             /Resources << /Font << {} >> >> >>",
            font_dictionary.join(" ")
        );
        kids.push(add(page.into_bytes(), &mut objects));
    }
    objects[0] = b"<< /Type /Catalog /Pages 2 0 R >>".to_vec();
    let kid_refs: Vec<String> = kids.iter().map(|kid| format!("{kid} 0 R")).collect();
    objects[1] = format!(
        "<< /Type /Pages /Kids [{}] /Count {} >>",
        kid_refs.join(" "),
        kids.len()
    )
    .into_bytes();

    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn config(include_document_structure: bool, output_format: &str) -> ExtractionConfig {
    let json = format!(
        r#"{{"use_cache": false, "disable_ocr": true, "include_document_structure": {include_document_structure},
            "output_format": "{output_format}", "pdf_options": {{"backend": "native"}}}}"#
    );
    serde_json::from_str(&json).expect("the extraction config parses")
}

fn extract_as(bytes: &[u8], include_document_structure: bool, output_format: &str) -> ExtractedDocument {
    extract_bytes_document_blocking(
        bytes,
        "application/pdf",
        &config(include_document_structure, output_format),
    )
    .expect("native PDF extraction")
}

/// The extraction the rule applies to: document structure on, Markdown content.
fn extract(bytes: &[u8]) -> ExtractedDocument {
    extract_as(bytes, true, "markdown")
}

/// What a node's annotations say about its text: the annotated slice, `color` or `xberg.font`, the value.
type Styled = (String, &'static str, String);

fn node_kind(content: &NodeContent) -> &'static str {
    match content {
        NodeContent::Heading { .. } => "heading",
        NodeContent::Paragraph { .. } => "paragraph",
        NodeContent::ListItem { .. } => "list_item",
        NodeContent::Code { .. } => "code",
        NodeContent::Table { .. } => "table",
        _ => "other",
    }
}

/// The colour and font annotations of every text node, with the node kind.
fn styled_nodes(document: &ExtractedDocument) -> Vec<(&'static str, Vec<Styled>)> {
    let structure = document.document.as_ref().expect("document structure");
    structure
        .nodes
        .iter()
        .filter_map(|node| {
            let kind = node_kind(&node.content);
            if kind == "other" {
                return None;
            }
            let text = node.content.text().unwrap_or_default();
            let styled = node
                .annotations
                .iter()
                .filter_map(|annotation| {
                    let slice = text
                        .get(annotation.start as usize..annotation.end as usize)?
                        .to_string();
                    match &annotation.kind {
                        AnnotationKind::Color { value } => Some((slice, "color", value.clone())),
                        AnnotationKind::Custom { name, value } if name == "xberg.font" => {
                            Some((slice, "xberg.font", value.clone().unwrap_or_default()))
                        }
                        _ => None,
                    }
                })
                .collect();
            Some((kind, styled))
        })
        .collect()
}

fn styled(document: &ExtractedDocument, kind: &str) -> Vec<(String, String)> {
    styled_nodes(document)
        .into_iter()
        .flat_map(|(_, found)| found)
        .filter(|(_, found_kind, _)| *found_kind == kind)
        .map(|(slice, _, value)| (slice, value))
        .collect()
}

fn pair(text: &str, value: &str) -> (String, String) {
    (text.to_string(), value.to_string())
}

/// The text of every node, in order.
fn node_texts(document: &ExtractedDocument) -> Vec<Option<String>> {
    let structure = document.document.as_ref().expect("document structure");
    structure
        .nodes
        .iter()
        .map(|node| node.content.text().map(str::to_string))
        .collect()
}

fn rgb_page_with(red: Fill, blue: Fill) -> Vec<u8> {
    pdf(&[line(
        72.0,
        700.0,
        12.0,
        &[
            ("The warning is shown in ", "F1", Fill::Black),
            ("red", "F1", red),
            (" and the note in ", "F1", Fill::Black),
            ("blue", "F1", blue),
            (", then ", "F1", Fill::Black),
            ("plain", "F1", Fill::Rgb(0.0, 0.0, 0.0)),
            (" black.", "F1", Fill::Black),
        ],
    )])
}

fn rgb_page() -> Vec<u8> {
    rgb_page_with(RED, BLUE)
}

/// A page of every kind of node the rule names: a header and footer line, a heading, a paragraph that
/// wraps, two list items, two code lines and a ruled table, each with one run in `red`.
fn contexts_with(red: Fill) -> Vec<u8> {
    let pages: Vec<String> = (0..2)
        .map(|_| {
            let mut page = String::new();
            page.push_str(&line(72.0, 740.0, 9.0, &[("Running header text", "F1", red)]));
            page.push_str(&line(72.0, 40.0, 9.0, &[("Running footer text", "F1", red)]));
            page.push_str(&line(
                72.0,
                690.0,
                22.0,
                &[
                    ("Heading with ", "F2", Fill::Black),
                    ("coloured", "F2", red),
                    (" words", "F2", Fill::Black),
                ],
            ));
            page.push_str(&line(
                72.0,
                650.0,
                11.0,
                &[
                    ("Paragraph body with a ", "F1", Fill::Black),
                    ("coloured", "F1", red),
                    (" word inside the sentence.", "F1", Fill::Black),
                ],
            ));
            page.push_str(&line(
                72.0,
                634.0,
                11.0,
                &[(
                    "A second line of the paragraph continues here for the wrap.",
                    "F1",
                    Fill::Black,
                )],
            ));
            page.push_str(&line(
                72.0,
                600.0,
                11.0,
                &[
                    ("1. First ", "F1", Fill::Black),
                    ("coloured", "F1", red),
                    (" item", "F1", Fill::Black),
                ],
            ));
            page.push_str(&line(72.0, 584.0, 11.0, &[("2. Second plain item", "F1", Fill::Black)]));
            page.push_str(&line(
                72.0,
                540.0,
                10.0,
                &[
                    ("int x = 1; // ", "F4", Fill::Black),
                    ("coloured", "F4", red),
                    (" code", "F4", Fill::Black),
                ],
            ));
            page.push_str(&line(72.0, 528.0, 10.0, &[("int y = 2;", "F4", Fill::Black)]));
            page.push_str("72 440 200 40 re S 172 440 m 172 480 l S 72 460 m 272 460 l S\n");
            page.push_str(&line(
                80.0,
                466.0,
                10.0,
                &[("cell ", "F1", Fill::Black), ("coloured", "F1", red)],
            ));
            page.push_str(&line(180.0, 466.0, 10.0, &[("cell two", "F1", Fill::Black)]));
            page.push_str(&line(80.0, 446.0, 10.0, &[("cell three", "F1", Fill::Black)]));
            page.push_str(&line(180.0, 446.0, 10.0, &[("cell four", "F1", Fill::Black)]));
            page
        })
        .collect();
    pdf(&pages)
}

fn contexts_pdf() -> Vec<u8> {
    contexts_with(RED)
}

/// Two sentences in one colour, with a bold word inside the first.
fn bold_inside_colour_with(colour: Fill) -> Vec<u8> {
    pdf(&[format!(
        "{}{}",
        line(
            72.0,
            700.0,
            11.0,
            &[
                ("A coloured sentence with a ", "F1", colour),
                ("bold", "F2", colour),
                (" word inside it.", "F1", colour),
            ]
        ),
        line(
            72.0,
            680.0,
            11.0,
            &[("A second coloured sentence follows here.", "F1", colour)]
        ),
    )])
}

/// Every fixture of this file, once with its colour and once with plain black runs in the same fonts.
fn twins() -> Vec<(&'static str, Vec<u8>, Vec<u8>)> {
    vec![
        ("rgb", rgb_page_with(RED, BLUE), rgb_page_with(Fill::Black, Fill::Black)),
        ("contexts", contexts_with(RED), contexts_with(Fill::Black)),
        (
            "bold inside colour",
            bold_inside_colour_with(RED),
            bold_inside_colour_with(Fill::Black),
        ),
    ]
}

#[test]
fn pdf_text_style_structure_off_reads_no_style_and_keeps_the_text() {
    for (name, coloured, black) in twins() {
        for format in TEXT_FORMATS {
            let off = extract_as(&coloured, false, format);
            assert!(off.document.is_none(), "{name}: structure off builds no structure");
            assert_eq!(
                off.content,
                extract_as(&black, false, format).content,
                "{name}: with structure off the colour of a run changes no {format} text"
            );
        }
    }
}

#[test]
fn pdf_text_style_rgb_and_gray_runs_get_their_colour_and_black_gets_none() {
    let document = extract(&rgb_page());
    assert_eq!(
        styled(&document, "color"),
        vec![pair("red", "#b41e1e"), pair("blue", "#1f4e79")]
    );

    let gray = pdf(&[format!(
        "0 g 60 600 300 40 re f\n{}{}",
        line(
            72.0,
            700.0,
            12.0,
            &[
                ("Gray levels ", "F1", Fill::Black),
                ("dark", "F1", Fill::Gray(0.2)),
                (" and ", "F1", Fill::Black),
                ("mid", "F1", Fill::Gray(0.4)),
                (" and ", "F1", Fill::Black),
                ("zero", "F1", Fill::Gray(0.0)),
                (" end.", "F1", Fill::Black),
            ]
        ),
        line(72.0, 615.0, 12.0, &[("White on a dark box", "F1", Fill::Gray(1.0))]),
    )]);
    let document = extract(&gray);
    assert_eq!(
        styled(&document, "color"),
        vec![
            pair("dark", "#333333"),
            pair("mid", "#666666"),
            pair("White on a dark box", "#ffffff")
        ]
    );
}

#[test]
fn pdf_text_style_emit_black_the_default_black_of_each_colour_space_gets_no_colour() {
    let bytes = pdf(&[line(
        72.0,
        700.0,
        12.0,
        &[
            ("Black in three spaces: ", "F1", Fill::Black),
            ("gray", "F1", Fill::Gray(0.0)),
            (" and ", "F1", Fill::Black),
            ("rgb", "F1", Fill::Rgb(0.0, 0.0, 0.0)),
            (" and ", "F1", Fill::Black),
            ("process", "F1", Fill::Cmyk(0.0, 0.0, 0.0, 1.0)),
            (" and ", "F1", Fill::Black),
            ("cyan", "F1", Fill::Cmyk(1.0, 0.0, 0.0, 0.0)),
            (" and ", "F1", Fill::Black),
            ("red", "F1", RED),
            (" end.", "F1", Fill::Black),
        ],
    )]);
    assert_eq!(
        styled(&extract(&bytes), "color"),
        vec![pair("cyan", "#00adef"), pair("red", "#b41e1e")],
        "gray 0, RGB 0 0 0 and CMYK 0 0 0 1 are the default text colour and carry no annotation"
    );
}

#[test]
fn pdf_text_style_black_by_hex_near_black_fill_keeps_its_colour() {
    let bytes = pdf(&[line(
        72.0,
        700.0,
        12.0,
        &[
            ("Near black fills: ", "F1", Fill::Black),
            ("rgbink", "F1", Fill::Rgb(0.137_255, 0.121_569, 0.125_490)),
            (" and ", "F1", Fill::Black),
            ("nearblack", "F1", Fill::Gray(0.01)),
            (" and ", "F1", Fill::Black),
            ("process", "F1", Fill::Cmyk(0.0, 0.0, 0.0, 1.0)),
            (" end.", "F1", Fill::Black),
        ],
    )]);
    assert_eq!(
        styled(&extract(&bytes), "color"),
        vec![pair("rgbink", "#231f20"), pair("nearblack", "#030303")],
        "the verdict reads the source colour: CMYK black converts to #231f20 and an RGB ink of the same value is not black"
    );
}

#[test]
fn pdf_text_style_cmyk_inks_get_their_process_colour() {
    let bytes = pdf(&[line(
        72.0,
        700.0,
        12.0,
        &[
            ("Process inks ", "F1", Fill::Black),
            ("cyan", "F1", Fill::Cmyk(1.0, 0.0, 0.0, 0.0)),
            (" and ", "F1", Fill::Black),
            ("magenta", "F1", Fill::Cmyk(0.0, 1.0, 0.0, 0.0)),
            (" and ", "F1", Fill::Black),
            ("yellow", "F1", Fill::Cmyk(0.0, 0.0, 1.0, 0.0)),
            (" end.", "F1", Fill::Black),
        ],
    )]);
    assert_eq!(
        styled(&extract(&bytes), "color"),
        vec![
            pair("cyan", "#00adef"),
            pair("magenta", "#ec008c"),
            pair("yellow", "#fff200")
        ]
    );
}

#[test]
fn pdf_text_style_colour_split_mid_word_keeps_text() {
    let bytes = pdf(&[format!(
        "{}{}",
        line(
            72.0,
            700.0,
            12.0,
            &[
                ("A word split in two colours: Colo", "F1", Fill::Black),
                ("ur", "F1", RED),
                (" and then more plain text follows.", "F1", Fill::Black),
            ]
        ),
        line(
            72.0,
            680.0,
            12.0,
            &[
                ("Split ", "F1", Fill::Black),
                ("mid", "F1", RED),
                ("word", "F1", BLUE),
                (" again.", "F1", Fill::Black),
            ]
        ),
    )]);
    let on = extract(&bytes);
    assert!(on.content.contains("Colour"), "{:?}", on.content);
    assert_eq!(
        styled(&on, "color"),
        vec![pair("ur", "#b41e1e"), pair("mid", "#b41e1e"), pair("word", "#1f4e79")]
    );
}

#[test]
fn pdf_text_style_font_runs_split_at_the_change_and_colour_runs_ignore_it() {
    let bytes = pdf(&[format!(
        "{}{}{}",
        line(
            72.0,
            700.0,
            12.0,
            &[
                ("A serif phrase ", "F3", Fill::Black),
                ("then a sans phrase ", "F1", Fill::Black),
                ("and a bold phrase ", "F2", Fill::Black),
                ("and mono code ", "F4", Fill::Black),
                ("end.", "F1", Fill::Black),
            ]
        ),
        line(
            72.0,
            680.0,
            12.0,
            &[
                ("Bold", "F2", Fill::Black),
                ("ness", "F1", Fill::Black),
                (" splits a word between fonts.", "F1", Fill::Black)
            ]
        ),
        line(
            72.0,
            660.0,
            12.0,
            &[
                ("Same colour ", "F1", RED),
                ("across fonts", "F3", RED),
                (" stays one colour run.", "F1", Fill::Black)
            ]
        ),
    )]);
    let on = extract(&bytes);
    let fonts: Vec<String> = styled(&on, "xberg.font").into_iter().map(|(_, value)| value).collect();
    for name in ["Times-Roman", "Helvetica", "Helvetica-Bold", "Courier"] {
        assert!(fonts.iter().any(|font| font == name), "{name} in {fonts:?}");
    }
    assert!(
        styled(&on, "xberg.font").contains(&pair("Bold", "Helvetica-Bold")),
        "a font change inside a word splits the run: {:?}",
        styled(&on, "xberg.font")
    );
    assert_eq!(
        styled(&on, "color"),
        vec![pair("Same colour across fonts", "#b41e1e")],
        "one colour run across two fonts"
    );
}

#[test]
fn pdf_text_style_no_merge_equal_runs_share_one_annotation() {
    let bytes = pdf(&[line(
        72.0,
        700.0,
        12.0,
        &[
            ("Plain words then ", "F1", Fill::Black),
            ("red", "F1", RED),
            (" and plain again", "F1", Fill::Black),
        ],
    )]);
    let on = extract(&bytes);
    assert_eq!(
        styled(&on, "xberg.font"),
        vec![pair("Plain words then red and plain again", "Helvetica")],
        "the colour change splits the run, and the two halves of one font join again"
    );
    assert_eq!(styled(&on, "color"), vec![pair("red", "#b41e1e")]);
}

#[test]
fn pdf_text_style_subset_tag_is_removed() {
    let bytes = pdf(&[line(
        72.0,
        700.0,
        12.0,
        &[
            ("Body text in Helvetica then ", "F1", Fill::Black),
            ("subset serif bold words", "F5", Fill::Black),
            (" and Helvetica again.", "F1", Fill::Black),
        ],
    )]);
    let fonts = styled(&extract(&bytes), "xberg.font");
    assert!(
        fonts.contains(&pair("subset serif bold words", "LiberationSerif-Bold")),
        "{fonts:?}"
    );
    assert!(
        fonts.iter().all(|(_, value)| !value.contains('+')),
        "no font name keeps its subset tag: {fonts:?}"
    );
}

#[test]
fn pdf_text_style_alias_font_type3_gets_no_font() {
    let bytes = pdf(&[line(
        72.0,
        700.0,
        12.0,
        &[
            ("Body text in Helvetica then ", "F1", Fill::Black),
            ("rule not run", "F6", Fill::Black),
            (" and Helvetica again.", "F1", Fill::Black),
        ],
    )]);
    let fonts = styled(&extract(&bytes), "xberg.font");
    assert!(!fonts.is_empty(), "the Helvetica runs keep their font");
    assert!(
        fonts.iter().all(|(_, value)| value == "Helvetica"),
        "a font with no BaseFont gets no annotation, and its resource name is never one: {fonts:?}"
    );
    assert!(
        fonts.iter().all(|(slice, _)| !slice.contains("rule not run")),
        "the Type3 run carries no font: {fonts:?}"
    );
}

#[test]
fn pdf_text_style_heading_paragraph_and_list_item_carry_the_annotations() {
    let nodes = styled_nodes(&extract(&contexts_pdf()));
    for kind in ["heading", "paragraph", "list_item"] {
        let carried = nodes
            .iter()
            .filter(|(node, found)| {
                *node == kind
                    && found.iter().any(|(slice, annotation, value)| {
                        *annotation == "color" && slice == "coloured" && value == "#b41e1e"
                    })
            })
            .count();
        assert!(carried > 0, "a {kind} node carries the colour of its run: {nodes:?}");
    }
}

#[test]
fn pdf_text_style_code_and_table_carry_none() {
    let nodes = styled_nodes(&extract(&contexts_pdf()));
    for kind in ["code", "table"] {
        assert!(
            nodes.iter().any(|(node, _)| *node == kind),
            "the fixture produces a {kind} node: {:?}",
            nodes.iter().map(|(node, _)| *node).collect::<Vec<_>>()
        );
    }
    assert!(
        nodes
            .iter()
            .filter(|(node, _)| matches!(*node, "code" | "table"))
            .all(|(_, found)| found.is_empty()),
        "{nodes:?}"
    );
}

#[test]
fn pdf_text_style_leak_styles_keep_the_text_of_every_output_and_node() {
    for (name, coloured, black) in twins() {
        let on = extract(&coloured);
        assert!(
            !styled(&on, "color").is_empty() && !styled(&on, "xberg.font").is_empty(),
            "{name}: the coloured page carries style annotations"
        );
        assert_eq!(
            node_texts(&on),
            node_texts(&extract(&black)),
            "{name}: the colour of a run changes no node text"
        );
        for format in TEXT_FORMATS {
            assert_eq!(
                extract_as(&coloured, true, format).content,
                extract_as(&black, true, format).content,
                "{name}: the colour of a run changes no {format} text"
            );
        }
    }
}

#[test]
fn pdf_text_style_opaque_renderer_bold_inside_a_colour_run_keeps_its_markup() {
    let coloured = bold_inside_colour_with(RED);
    let on = extract(&coloured);
    assert!(
        styled(&on, "color").iter().any(|(slice, _)| slice.contains("bold")),
        "the colour run holds the bold word: {:?}",
        styled(&on, "color")
    );
    assert!(on.content.contains("**bold**"), "{:?}", on.content);
    assert!(
        extract_as(&coloured, true, "html")
            .content
            .contains("<strong>bold</strong>")
    );
    assert!(extract_as(&coloured, true, "djot").content.contains("*bold*"));
}

#[test]
fn pdf_text_style_a_run_ends_on_its_last_letter_so_a_gap_of_spaces_stays_whole() {
    let bytes = pdf(&[line(
        72.0,
        700.0,
        11.0,
        &[
            ("A word  ", "F1", RED),
            ("  bold", "F2", RED),
            (" and more text.", "F1", BLUE),
        ],
    )]);

    let on = extract(&bytes);

    let nodes = styled_nodes(&on);
    for (_, found) in &nodes {
        for (slice, kind, _) in found {
            assert_eq!(
                slice.as_str(),
                slice.trim(),
                "a {kind} run starts and ends on a letter: {nodes:?}"
            );
        }
    }
    let off = extract_as(&bytes, false, "markdown");
    assert_eq!(
        extract_as(&bytes, true, "markdown").content,
        off.content,
        "the text is the same with and without the structure"
    );
}

/// The Markdown escape of an underscore depends on the characters beside it. A change of font or colour next to an
/// underscore writes no markup, so the escape is the one of the text without a style.
#[test]
fn pdf_text_style_a_change_beside_an_underscore_keeps_its_escape() {
    let cases: [(&str, Vec<Run>); 4] = [
        (
            "YMMi_H",
            vec![("the name YMMi", "F1", Fill::Black), ("_H is set", "F3", Fill::Black)],
        ),
        (
            "(5\"_1)",
            vec![("a pipe (5\"", "F1", Fill::Black), ("_1) of steel", "F1", RED)],
        ),
        (
            "(_)",
            vec![
                ("a blank (", "F1", Fill::Black),
                ("_", "F3", RED),
                (") to fill", "F1", Fill::Black),
            ],
        ),
        ("a_b", vec![("the name a_", "F1", BLUE), ("b is set", "F1", RED)]),
    ];
    for (needle, runs) in cases {
        let bytes = pdf(&[line(72.0, 700.0, 12.0, &runs)]);
        let on = extract_as(&bytes, true, "plain");
        assert!(on.content.contains(needle), "the premise: {:?}", on.content);
        assert!(
            styled(&on, "xberg.font").len() + styled(&on, "color").len() > 1,
            "the premise: {needle} has a style boundary"
        );
        for format in TEXT_FORMATS {
            assert_eq!(
                extract_as(&bytes, true, format).content,
                extract_as(&bytes, false, format).content,
                "{needle} {format}"
            );
        }
    }
}
