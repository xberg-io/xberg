//! Pictures that lie over a text layer with the same words, as in a scan stored in pieces.
//!
//! Each PDF is built here: lines in a font whose characters all have one width, and grey pictures of
//! different pixel sizes. A stub OCR backend tells the pictures apart by that size and returns fixed
//! lines for each, with the box of each word.

#![cfg(all(feature = "pdf", feature = "ocr"))]

mod helpers;

use async_trait::async_trait;
use helpers::extract_bytes_document_blocking;
use lopdf::{Document, Object, Stream, dictionary};
#[cfg(feature = "office")]
use std::io::{Cursor, Write as _};
use std::sync::Arc;
use xberg::ExtractedDocument;
use xberg::core::config::{ExtractionConfig, ImageExtractionConfig, OcrConfig, OutputFormat, PageConfig};
use xberg::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};
use xberg::types::{OcrBoundingGeometry, OcrConfidence, OcrElement, OcrElementLevel};

const PAGE_WIDTH: i64 = 595;
const PAGE_HEIGHT: i64 = 842;
/// Where every line starts, and the width of a character and the height of a capital in it.
const LINE_LEFT: i64 = 72;
const CHAR_WIDTH: i64 = 6;
const CAPITAL_HEIGHT: i64 = 9;
const WIDE_GAP: &str = "                    ";
/// What the stub reads from a render of a whole page.
const PAGE_RENDER_WORDS: &str = "Signed pages arrive by courier every single Thursday morning";

/// A line of the text layer and the height of its baseline.
type Line = (i64, &'static str);

const UPPER: [Line; 2] = [
    (760, "The bridge on Harbor Street closes on Monday."),
    (700, "Drivers use Maple Avenue until October."),
];
const MIDDLE: Line = (421, "The ferry runs every twenty minutes.");
const LOWER: [Line; 2] = [
    (200, "A second crew paints the railings."),
    (140, "The council publishes the final cost."),
];

/// A picture: its size in pixels, where the page paints it, and the lines the stub reads from it.
#[derive(Clone)]
struct Picture {
    pixels: (i64, i64),
    /// Left, bottom, width and height in points.
    place: [i64; 4],
    read: Vec<Line>,
    /// Whether the stub reports the box of each word.
    boxed: bool,
    /// Whether the stub reports one box for each line instead.
    by_line: bool,
    /// Whether the file stores the picture with a quarter turn, so its rows run down the raster.
    sideways: bool,
}

impl Picture {
    /// The box of each word or line of the read, in the pixels of the picture as it is stored.
    fn word_boxes(&self) -> Vec<OcrElement> {
        let [left, bottom, width, height] = self.place;
        let mut words = Vec::new();
        for (baseline, text) in &self.read {
            let mut start = 0;
            let parts: Vec<&str> = if self.by_line {
                vec![*text]
            } else {
                text.split(' ').collect()
            };
            for token in parts {
                let from = LINE_LEFT + start * CHAR_WIDTH;
                let length = token.len() as i64;
                start += length + 1;
                if token.is_empty() {
                    continue;
                }
                let to = from + length * CHAR_WIDTH;
                let across = |x: i64, side: i64| ((x - left) * side / width) as u32;
                let down = |y: i64, side: i64| ((bottom + height - y) * side / height) as u32;
                let capital = baseline + CAPITAL_HEIGHT;
                let (wide, high) = self.pixels;
                let (x, y, right, end) = if self.sideways {
                    // The top of the picture is the right side of its raster.
                    let from_right = |y: i64| wide as u32 - down(y, wide);
                    (
                        from_right(*baseline),
                        across(from, high),
                        from_right(capital),
                        across(to, high),
                    )
                } else {
                    (
                        across(from, wide),
                        down(capital, high),
                        across(to, wide),
                        down(*baseline, high),
                    )
                };
                words.push(OcrElement {
                    text: token.to_string(),
                    geometry: OcrBoundingGeometry::Rectangle {
                        left: x,
                        top: y,
                        width: (right - x).max(1),
                        height: (end - y).max(1),
                    },
                    confidence: OcrConfidence {
                        detection: None,
                        recognition: 0.95,
                    },
                    level: if self.by_line {
                        OcrElementLevel::Line
                    } else {
                        OcrElementLevel::Word
                    },
                    page_number: 1,
                    ..Default::default()
                });
            }
        }
        words
    }
}

/// The upper part of the page, down to the height `bottom`.
fn upper_part(bottom: i64, read: Vec<Line>) -> Picture {
    Picture {
        pixels: (310, 110),
        place: [0, bottom, PAGE_WIDTH, PAGE_HEIGHT - bottom],
        read,
        boxed: true,
        by_line: false,
        sideways: false,
    }
}

/// The lower part of the page, up to the height `top`.
fn lower_part(top: i64, read: Vec<Line>) -> Picture {
    Picture {
        pixels: (320, 120),
        place: [0, 0, PAGE_WIDTH, top],
        read,
        boxed: true,
        by_line: false,
        sideways: false,
    }
}

fn text_of(lines: &[Line]) -> String {
    lines.iter().map(|(_, text)| *text).collect::<Vec<_>>().join("\n")
}

#[derive(Default)]
struct Page {
    /// The `/Rotate` of the page. The content is turned against it, so the page reads the same.
    rotate: i64,
    /// Whether the page leaves out its `/Rotate`, so the turned content stands on the displayed page.
    /// Each part of a line between wide gaps is then a string of its own.
    standing: bool,
    /// The lower left corner of the media box.
    origin: (i64, i64),
    lines: Vec<Line>,
    pictures: Vec<Picture>,
}

fn pdf(pages: &[Page]) -> Vec<u8> {
    let mut document = Document::with_version("1.5");
    let tree = document.new_object_id();
    let widths: Vec<Object> = vec![(CHAR_WIDTH * 1000 / 12).into(); 95];
    let font = document.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "EvenSans", "Encoding" => "WinAnsiEncoding",
        "FirstChar" => 32, "LastChar" => 126, "Widths" => widths,
    });
    let mut kids: Vec<Object> = Vec::new();
    for page in pages {
        let upright = match page.rotate {
            0 => "1 0 0 1 0 0 cm".to_string(),
            90 => format!("0 1 -1 0 {PAGE_HEIGHT} 0 cm"),
            180 => format!("-1 0 0 -1 {PAGE_WIDTH} {PAGE_HEIGHT} cm"),
            270 => format!("0 -1 1 0 0 {PAGE_WIDTH} cm"),
            other => panic!("no page rotation {other}"),
        };
        let (width, height) = if page.rotate % 180 == 0 {
            (PAGE_WIDTH, PAGE_HEIGHT)
        } else {
            (PAGE_HEIGHT, PAGE_WIDTH)
        };
        let (left, bottom) = page.origin;
        let mut content = format!("1 0 0 1 {left} {bottom} cm\n{upright}\n");
        let mut names = lopdf::Dictionary::new();
        for (index, picture) in page.pictures.iter().enumerate() {
            let (width, height) = picture.pixels;
            let image = document.add_object(Stream::new(
                dictionary! {
                    "Type" => "XObject", "Subtype" => "Image", "Width" => width, "Height" => height,
                    "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8,
                },
                vec![0xE0; (width * height) as usize],
            ));
            names.set(format!("Im{index}"), image);
            let [x, y, w, h] = picture.place;
            let matrix = if picture.sideways {
                format!("0 {h} -{w} 0 {} {y}", x + w)
            } else {
                format!("{w} 0 0 {h} {x} {y}")
            };
            content.push_str(&format!("q {matrix} cm /Im{index} Do Q\n"));
        }
        for (y, text) in &page.lines {
            let mut start = 0;
            for part in text.split(if page.standing { WIDE_GAP } else { "\n" }) {
                let x = LINE_LEFT + start * CHAR_WIDTH;
                content.push_str(&format!("BT /F1 12 Tf {x} {y} Td ({part}) Tj ET\n"));
                start += (part.len() + WIDE_GAP.len()) as i64;
            }
        }
        let content = document.add_object(Stream::new(dictionary! {}, content.into_bytes()));
        let page = document.add_object(dictionary! {
            "Type" => "Page", "Parent" => tree, "Contents" => content,
            "MediaBox" => vec![left.into(), bottom.into(), (left + width).into(), (bottom + height).into()],
            "Rotate" => if page.standing { 0 } else { page.rotate },
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font }, "XObject" => names },
        });
        kids.push(page.into());
    }
    let count = kids.len() as i64;
    document.objects.insert(
        tree,
        dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => count }.into(),
    );
    let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree });
    document.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("serialize the fixture");
    bytes
}

/// Returns the words of the picture whose pixel size the image has.
struct ReadBySize {
    name: &'static str,
    pictures: Vec<Picture>,
}

impl Plugin for ReadBySize {
    fn name(&self) -> &str {
        self.name
    }
    fn version(&self) -> String {
        "1.0.0".to_string()
    }
    fn initialize(&self) -> xberg::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> xberg::Result<()> {
        Ok(())
    }
}

#[async_trait]
impl OcrBackend for ReadBySize {
    async fn process_image(&self, image_bytes: &[u8], config: &OcrConfig) -> xberg::Result<ExtractedDocument> {
        let size = image::load_from_memory(image_bytes)
            .map(|image| (i64::from(image.width()), i64::from(image.height())))
            .expect("the backend gets a decodable image");
        let picture = self
            .pictures
            .iter()
            .find(|picture| picture.pixels == size || picture.pixels == (size.1, size.0));
        let mut document = ExtractedDocument::default();
        document.content = picture.map_or_else(|| PAGE_RENDER_WORDS.to_string(), |picture| text_of(&picture.read));
        let wants_boxes = config
            .element_config
            .as_ref()
            .is_some_and(|config| config.include_elements);
        document.ocr_elements = picture
            .filter(|picture| picture.boxed && wants_boxes)
            .map(Picture::word_boxes)
            .unwrap_or_default();
        Ok(document)
    }
    fn supports_language(&self, _language: &str) -> bool {
        true
    }
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
}

fn extract_as(backend: &'static str, pages: &[Page], format: OutputFormat) -> ExtractedDocument {
    let pictures = pages.iter().flat_map(|page| page.pictures.clone()).collect();
    extract_with(backend, pictures, &pdf(pages), "application/pdf", printed_as(format))
}

fn printed_as(output_format: OutputFormat) -> ExtractionConfig {
    ExtractionConfig {
        output_format,
        ..Default::default()
    }
}

fn extract_with(
    backend: &'static str,
    pictures: Vec<Picture>,
    bytes: &[u8],
    mime_type: &str,
    config: ExtractionConfig,
) -> ExtractedDocument {
    let _ = unregister_ocr_backend(backend);
    register_ocr_backend(Arc::new(ReadBySize {
        name: backend,
        pictures,
    }))
    .expect("the stub backend registers");
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: backend.to_string(),
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        use_cache: false,
        ..config
    };
    let document = extract_bytes_document_blocking(bytes, mime_type, &config);
    let _ = unregister_ocr_backend(backend);
    document.expect("the document extracts")
}

fn extract(backend: &'static str, pages: &[Page]) -> ExtractedDocument {
    extract_as(backend, pages, OutputFormat::Plain)
}

fn page_content(document: &ExtractedDocument, page_number: u32) -> &str {
    let pages = &document.pages;
    let page = pages.iter().find(|page| page.page_number == page_number);
    &page.expect("the result has the page").content
}

/// `text` is `count` times in the content and in the content of page 1.
#[track_caller]
fn assert_printed(document: &ExtractedDocument, text: &str, count: usize) {
    let content = &document.content;
    assert_eq!(content.matches(text).count(), count, "{text:?} in content {content:?}");
    let page = page_content(document, 1);
    assert_eq!(page.matches(text).count(), count, "{text:?} in page 1 {page:?}");
}

#[test]
fn a_picture_that_holds_only_layer_words_adds_nothing_in_any_text_format() {
    let pages = [Page {
        lines: [&UPPER[..], &LOWER[..]].concat(),
        pictures: vec![upper_part(600, UPPER.to_vec())],
        ..Default::default()
    }];
    for (backend, format) in [
        ("over-layer-copy-plain", OutputFormat::Plain),
        ("over-layer-copy-markdown", OutputFormat::Markdown),
        ("over-layer-copy-djot", OutputFormat::Djot),
        ("over-layer-copy-html", OutputFormat::Html),
    ] {
        let document = extract_as(backend, &pages, format);
        for (_, line) in UPPER.iter().chain(&LOWER) {
            assert_printed(&document, line, 1);
        }
    }
}

/// The layer lacks the sign of the second row. The sign of the first row does not stand for it.
#[test]
fn a_row_whose_sign_the_layer_lacks_keeps_its_sign_in_every_text_format() {
    let above: Line = (760, "Willow Bridge drains + 22.1 tons");
    let read: Line = (700, "Granite Bridge drains + 21.0 tons");
    let in_layer: Line = (700, "Granite Bridge drains   21.0 tons");
    for boxed in [true, false] {
        let mut picture = upper_part(600, vec![above, read]);
        picture.boxed = boxed;
        let pages = [Page {
            lines: [&[above, in_layer][..], &LOWER[..]].concat(),
            pictures: vec![picture],
            ..Default::default()
        }];
        for (backend, format) in [
            ("over-layer-sign-plain", OutputFormat::Plain),
            ("over-layer-sign-markdown", OutputFormat::Markdown),
            ("over-layer-sign-djot", OutputFormat::Djot),
            ("over-layer-sign-html", OutputFormat::Html),
        ] {
            let document = extract_as(backend, &pages, format);
            assert_printed(&document, "+ 21.0", 1);
            assert_printed(&document, "+ 22.1", 1);
            assert_printed(&document, "Willow Bridge", 1);
        }
    }
}

/// The rows of the stored picture run down, and the engine reads them without reporting a turn. A
/// box of a whole line has its middle in one word of the layer only, so the row must be the row of
/// the page.
#[test]
fn a_picture_stored_sideways_adds_only_its_new_words() {
    let read: Line = (640, "Gate code 4711 for deliveries");
    for (rotate, by_line, sideways, backend) in [
        (0, false, false, "over-layer-stored-0-word-upright"),
        (0, true, false, "over-layer-stored-0-line-upright"),
        (0, false, true, "over-layer-stored-0-word-sideways"),
        (0, true, true, "over-layer-stored-0-line-sideways"),
        (90, true, true, "over-layer-stored-90-line-sideways"),
        (180, true, true, "over-layer-stored-180-line-sideways"),
        (270, true, true, "over-layer-stored-270-line-sideways"),
    ] {
        let mut picture = upper_part(600, [&UPPER[..], &[read]].concat());
        (picture.by_line, picture.sideways) = (by_line, sideways);
        let pages = [Page {
            rotate,
            lines: [&UPPER[..], &LOWER[..]].concat(),
            pictures: vec![picture],
            ..Default::default()
        }];
        let document = extract(backend, &pages);
        let lines = || UPPER.iter().chain(&LOWER).chain([&read]).map(|(_, line)| *line);
        for line in lines() {
            let printed = document.content.matches(line).count();
            assert_eq!(printed, 1, "{backend}: {line:?} in {:?}", document.content);
        }
        // A second copy that lost one of its words is no whole line, so the words are counted too.
        let mut printed: Vec<&str> = document.content.split_whitespace().collect();
        let mut expected: Vec<&str> = lines().flat_map(str::split_whitespace).collect();
        printed.sort_unstable();
        expected.sort_unstable();
        assert_eq!(printed, expected, "{backend}: the words of {:?}", document.content);
    }
}

/// The text runs up the displayed page, so its rows run along the other axis than the rows of the
/// page. The middle of the box of the line lies in the gap between the two parts of the layer.
#[test]
fn a_picture_of_text_that_runs_up_the_page_adds_only_its_new_words() {
    let read: [Line; 2] = [
        (700, "Invoices                    Harbor fees"),
        (640, "Gate code 4711 for deliveries"),
    ];
    for (sideways, backend) in [
        (false, "over-layer-standing-turned"),
        (true, "over-layer-standing-level"),
    ] {
        let mut picture = upper_part(600, read.to_vec());
        (picture.by_line, picture.sideways) = (true, sideways);
        let pages = [Page {
            rotate: 90,
            standing: true,
            lines: [&read[..1], &LOWER[..]].concat(),
            pictures: vec![picture],
            ..Default::default()
        }];
        let document = extract(backend, &pages);
        for text in ["Invoices", "Harbor fees", read[1].1] {
            let printed = document.content.matches(text).count();
            assert_eq!(printed, 1, "{backend}: {text:?} in {:?}", document.content);
        }
    }
}

#[test]
fn a_picture_adds_only_the_words_that_the_layer_lacks_under_it() {
    let read = [&UPPER[..], &[(640, "Gate code 4711 for deliveries")]].concat();
    let document = extract(
        "over-layer-partly-new",
        &[Page {
            lines: UPPER.to_vec(),
            pictures: vec![upper_part(600, read)],
            ..Default::default()
        }],
    );

    for (_, line) in UPPER {
        assert_printed(&document, line, 1);
    }
    assert_printed(&document, "Gate code 4711 for deliveries", 1);
}

#[test]
fn a_new_word_inside_a_copied_line_stays() {
    let document = extract(
        "over-layer-new-word-in-line",
        &[Page {
            lines: vec![(760, "The     bridge on Harbor Street closes on Monday.")],
            pictures: vec![upper_part(
                600,
                vec![(760, "The old bridge on Harbor Street closes on Monday.")],
            )],
            ..Default::default()
        }],
    );

    assert_printed(&document, "old", 1);
    assert_printed(&document, "Harbor", 1);
    assert_printed(&document, "Monday", 1);
}

/// The two parts overlap, so both of them read the middle line.
#[test]
fn two_overlapping_halves_of_a_scan_print_each_line_once() {
    let upper = [&UPPER[..], &[MIDDLE]].concat();
    let lower = [&[MIDDLE], &LOWER[..]].concat();
    let document = extract(
        "over-layer-two-halves",
        &[Page {
            lines: [&UPPER[..], &[MIDDLE], &LOWER[..]].concat(),
            pictures: vec![upper_part(400, upper), lower_part(450, lower)],
            ..Default::default()
        }],
    );

    for (_, line) in UPPER.iter().chain(&[MIDDLE]).chain(&LOWER) {
        assert_printed(&document, line, 1);
    }
}

/// The page paints the same picture three times at one place, and once at another. Each place holds
/// a line of the layer.
#[test]
fn a_picture_painted_again_at_its_place_prints_its_new_words_once() {
    let words = "Gate code 4711 for deliveries";
    let here = upper_part(600, vec![(640, words)]);
    let elsewhere = Picture {
        place: [0, 250, PAGE_WIDTH, PAGE_HEIGHT - 600],
        ..here.clone()
    };
    let lines = [&UPPER[..], &[MIDDLE], &LOWER[..]].concat();
    for (backend, pictures, count) in [
        ("over-layer-painted-again", vec![here.clone(); 3], 1),
        ("over-layer-painted-elsewhere", vec![here.clone(), here, elsewhere], 2),
    ] {
        let lines = lines.clone();
        let document = extract(
            backend,
            &[Page {
                lines,
                pictures,
                ..Default::default()
            }],
        );
        assert_printed(&document, words, count);
    }
}

/// The print has a gap after the minus sign and the layer has none, so the word of the layer is
/// narrower than the print and ends before the middle of the word that the picture reads.
#[test]
fn a_formula_line_whose_layer_word_is_narrower_than_the_print_prints_once() {
    for (backend, format) in [
        ("over-layer-gap-after-sign-plain", OutputFormat::Plain),
        ("over-layer-gap-after-sign-markdown", OutputFormat::Markdown),
    ] {
        // The picture holds the formula line alone, so no run of words around it can find its copy.
        let document = extract_as(
            backend,
            &[Page {
                lines: [&UPPER[..], &[(640, "-B(I)")]].concat(),
                pictures: vec![upper_part(600, vec![(640, "-  B(I);")])],
                ..Default::default()
            }],
            format,
        );

        assert_printed(&document, UPPER[0].1, 1);
        assert_printed(&document, "-B(I)", 1);
        assert_printed(&document, "B(I);", 0);
    }
}

/// A stray letter that the picture reads over the gap takes less of the word of the layer than the
/// word itself, so the line still prints once.
#[test]
fn a_formula_line_with_a_stray_letter_over_its_layer_word_prints_once() {
    for (backend, format) in [
        ("over-layer-stray-letter-plain", OutputFormat::Plain),
        ("over-layer-stray-letter-markdown", OutputFormat::Markdown),
    ] {
        let document = extract_as(
            backend,
            &[Page {
                lines: [&UPPER[..], &[(640, "-B(I)")]].concat(),
                pictures: vec![upper_part(600, vec![(640, "-  B(I);"), (640, "  l")])],
                ..Default::default()
            }],
            format,
        );

        assert_printed(&document, "-B(I)", 1);
        assert_printed(&document, "B(I);", 0);
    }
}

/// The layer holds the line at the top of the page. The picture shows it again at the bottom.
#[test]
fn a_line_that_the_page_shows_twice_prints_twice() {
    let document = extract(
        "over-layer-repeat-elsewhere",
        &[Page {
            lines: UPPER.to_vec(),
            pictures: vec![lower_part(300, UPPER[..1].to_vec())],
            ..Default::default()
        }],
    );

    assert_printed(&document, UPPER[0].1, 2);
    assert_printed(&document, UPPER[1].1, 1);
}

/// A scanner that stores its pages turned sets `/Rotate`. The same page then prints the same text:
/// the picture over the lines adds nothing, and the one over the empty part adds its own line. The
/// lower left corner of the media box changes nothing.
#[test]
fn a_rotated_page_compares_each_picture_with_the_words_under_it() {
    for (backend, rotate, origin) in [
        ("over-layer-rotate-0", 0, (0, 0)),
        ("over-layer-rotate-90", 90, (0, 0)),
        ("over-layer-rotate-180", 180, (0, 0)),
        ("over-layer-rotate-270", 270, (0, 0)),
        ("over-layer-origin-0", 0, (300, 200)),
        ("over-layer-origin-90", 90, (300, 200)),
        ("over-layer-origin-180", 180, (300, 200)),
        ("over-layer-origin-270", 270, (300, 200)),
    ] {
        let document = extract(
            backend,
            &[Page {
                rotate,
                standing: false,
                origin,
                lines: UPPER.to_vec(),
                pictures: vec![upper_part(600, UPPER.to_vec()), lower_part(300, UPPER[..1].to_vec())],
            }],
        );
        let content = &document.content;
        assert_eq!(
            content.matches(UPPER[0].1).count(),
            2,
            "/Rotate {rotate} at {origin:?}: {content:?}"
        );
        assert_eq!(
            content.matches(UPPER[1].1).count(),
            1,
            "/Rotate {rotate} at {origin:?}: {content:?}"
        );
    }
}

/// The picture shows a word twice and the layer holds it once.
#[test]
fn a_repeated_word_loses_only_the_copies_that_the_layer_holds() {
    let document = extract(
        "over-layer-repeat-under-picture",
        &[Page {
            lines: [&[(700, "Warehouse report for Tuesday")], &LOWER[..]].concat(),
            pictures: vec![upper_part(
                600,
                vec![(700, "Warehouse report for Tuesday"), (670, "Warehouse")],
            )],
            ..Default::default()
        }],
    );

    assert_printed(&document, "Warehouse", 2);
    assert_printed(&document, "Tuesday", 1);
}

#[test]
fn an_amount_that_the_layer_writes_in_another_way_stays() {
    let document = extract(
        "over-layer-amount",
        &[Page {
            lines: vec![(700, "Balance due on Friday 1250 and credit 300")],
            pictures: vec![upper_part(
                600,
                vec![(700, "Balance due on Friday 12.50 and credit -300")],
            )],
            ..Default::default()
        }],
    );

    assert_printed(&document, "12.50", 1);
    assert_printed(&document, "-300", 1);
    assert_printed(&document, "Balance", 1);
}

/// Page 2 has no text layer, so page OCR reads it and the document is a mixed one.
#[test]
fn a_layer_page_beside_an_ocr_page_prints_its_lines_once() {
    let document = extract(
        "over-layer-mixed",
        &[
            Page {
                lines: UPPER.to_vec(),
                pictures: vec![upper_part(600, UPPER.to_vec())],
                ..Default::default()
            },
            Page {
                lines: Vec::new(),
                pictures: vec![Picture {
                    pixels: (330, 130),
                    place: [50, 300, 480, 400],
                    read: vec![(500, PAGE_RENDER_WORDS)],
                    boxed: true,
                    by_line: false,
                    sideways: false,
                }],
                ..Default::default()
            },
        ],
    );

    assert!(
        page_content(&document, 2).contains(PAGE_RENDER_WORDS),
        "page OCR reads page 2: {:?}",
        page_content(&document, 2)
    );
    for (_, line) in UPPER {
        assert_printed(&document, line, 1);
    }
}

/// With an `images` block the pictures are elements of the document, and each renderer reads their
/// text itself. The page still prints its lines once, and the picture keeps its whole read.
#[test]
fn an_images_block_prints_the_layer_lines_once_and_keeps_the_whole_read() {
    let pages = [Page {
        lines: [&UPPER[..], &LOWER[..]].concat(),
        pictures: vec![upper_part(600, [&UPPER[..], &[(640, "Gate code 4711")]].concat())],
        ..Default::default()
    }];
    for (backend, format, inject_placeholders, format_shows_pictures) in [
        ("over-layer-block-plain", OutputFormat::Plain, true, false),
        ("over-layer-block-markdown", OutputFormat::Markdown, true, true),
        ("over-layer-block-djot", OutputFormat::Djot, true, true),
        ("over-layer-block-html", OutputFormat::Html, true, false),
        ("over-layer-block-no-placeholder", OutputFormat::Markdown, false, true),
    ] {
        let pictures = pages[0].pictures.clone();
        let config = ExtractionConfig {
            images: Some(ImageExtractionConfig {
                inject_placeholders,
                ..Default::default()
            }),
            ..printed_as(format)
        };
        let whole_read = text_of(&pictures[0].read);
        let document = extract_with(backend, pictures, &pdf(&pages), "application/pdf", config);
        for (_, line) in UPPER.iter().chain(&LOWER) {
            assert_printed(&document, line, 1);
        }
        assert_printed(&document, "Gate code 4711", 1);
        let has_placeholder = document.content.contains("![");
        let shows_placeholder = inject_placeholders && format_shows_pictures;
        assert_eq!(has_placeholder, shows_placeholder, "{backend}: {:?}", document.content);
        let images = &document.images;
        let read = images[0].ocr_result.as_ref().expect("the picture was read");
        assert_eq!(read.content, whole_read, "{backend}");
        assert!(
            read.ocr_elements.is_empty(),
            "{backend}: the caller asked for no elements"
        );
    }
}

/// A letterhead that lies under the lines of a letter shares words with them.
#[test]
fn a_picture_with_text_of_its_own_keeps_the_words_that_it_shares_with_the_layer() {
    let letterhead = "The Harbor Company on Maple Avenue";
    let document = extract(
        "over-layer-letterhead",
        &[Page {
            lines: UPPER.to_vec(),
            pictures: vec![upper_part(600, vec![(800, letterhead)])],
            ..Default::default()
        }],
    );

    assert_printed(&document, letterhead, 1);
    assert_printed(&document, UPPER[0].1, 1);
    assert_printed(&document, UPPER[1].1, 1);
}

/// Without word boxes only a whole line shows that the layer holds it.
#[test]
fn a_read_without_word_boxes_loses_only_whole_lines_of_the_layer() {
    let document = extract(
        "over-layer-no-boxes",
        &[Page {
            lines: UPPER.to_vec(),
            pictures: vec![Picture {
                boxed: false,
                ..upper_part(600, vec![(800, "The Harbor Company"), UPPER[0]])
            }],
            ..Default::default()
        }],
    );

    assert_printed(&document, "The Harbor Company", 1);
    assert_printed(&document, UPPER[0].1, 1);
    assert_printed(&document, UPPER[1].1, 1);
}

/// Without word boxes too, a line of the layer counts only under the picture.
#[test]
fn a_read_without_word_boxes_keeps_a_line_that_the_layer_holds_elsewhere() {
    let document = extract(
        "over-layer-no-boxes-elsewhere",
        &[Page {
            lines: [&UPPER[..], &LOWER[..]].concat(),
            pictures: vec![Picture {
                boxed: false,
                ..lower_part(300, vec![UPPER[0], LOWER[0]])
            }],
            ..Default::default()
        }],
    );

    assert_printed(&document, UPPER[0].1, 2);
    assert_printed(&document, LOWER[0].1, 1);
}

/// An accounting negative in the picture and a positive amount in the layer are two values.
#[test]
fn an_amount_in_parentheses_is_not_the_amount_without_them() {
    let document = extract(
        "over-layer-parentheses",
        &[Page {
            lines: [&[(700, "Balance  300")], &LOWER[..]].concat(),
            pictures: vec![upper_part(600, vec![(700, "Balance (300)")])],
            ..Default::default()
        }],
    );

    assert_printed(&document, "(300)", 1);
    assert_printed(&document, "300", 2);
    assert_printed(&document, "Balance", 1);
}

/// A slide that shows the same picture twice in one box.
#[cfg(feature = "office")]
fn pptx_with_a_repeated_picture(png: &[u8]) -> Vec<u8> {
    let namespaces = r#"xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
    let relationships = r#"xmlns="http://schemas.openxmlformats.org/package/2006/relationships""#;
    let kind = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let picture = |id: u32| {
        format!(
            r#"<p:pic><p:nvPicPr><p:cNvPr id="{id}" name="scan"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed="rId1"/></p:blipFill><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="1000" cy="1000"/></a:xfrm></p:spPr></p:pic>"#
        )
    };
    let parts = [
        ("[Content_Types].xml", r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/></Types>"#.to_string()),
        ("ppt/presentation.xml", format!(r#"<p:presentation {namespaces}><p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst></p:presentation>"#)),
        ("ppt/_rels/presentation.xml.rels", format!(r#"<Relationships {relationships}><Relationship Id="rId1" Type="{kind}/slide" Target="slides/slide1.xml"/></Relationships>"#)),
        ("ppt/slides/slide1.xml", format!(r#"<p:sld {namespaces}><p:cSld><p:spTree>{}{}</p:spTree></p:cSld></p:sld>"#, picture(2), picture(3))),
        ("ppt/slides/_rels/slide1.xml.rels", format!(r#"<Relationships {relationships}><Relationship Id="rId1" Type="{kind}/image" Target="../media/image1.png"/></Relationships>"#)),
    ];
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for (name, text) in parts {
        writer.start_file(name, options).expect("a new part");
        writer.write_all(text.as_bytes()).expect("the part is written");
    }
    writer.start_file("ppt/media/image1.png", options).expect("a new part");
    writer.write_all(png).expect("the picture is written");
    writer.finish().expect("the package closes").into_inner()
}

/// The rule for pictures over a text layer is about PDF pages. A slide prints each of its pictures.
#[cfg(feature = "office")]
#[test]
fn a_repeated_picture_on_a_slide_prints_each_time() {
    let words = "Gate code 4711 for deliveries";
    let picture = upper_part(600, vec![(640, words)]);
    let mut png = Cursor::new(Vec::new());
    image::GrayImage::from_pixel(310, 110, image::Luma([0xE0]))
        .write_to(&mut png, image::ImageFormat::Png)
        .expect("the picture encodes");
    let without_placeholders = ImageExtractionConfig {
        inject_placeholders: false,
        ..Default::default()
    };
    for (backend, output_format, images) in [
        ("over-layer-slide", OutputFormat::Plain, None),
        (
            "over-layer-slide-block",
            OutputFormat::Markdown,
            Some(ImageExtractionConfig::default()),
        ),
        (
            "over-layer-slide-bare",
            OutputFormat::Markdown,
            Some(without_placeholders),
        ),
    ] {
        let document = extract_with(
            backend,
            vec![picture.clone()],
            &pptx_with_a_repeated_picture(png.get_ref()),
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            ExtractionConfig {
                output_format,
                images,
                ..Default::default()
            },
        );
        assert_eq!(
            document.content.matches(words).count(),
            2,
            "{backend}: {:?}",
            document.content
        );
    }
}

/// With `ocr_embedded_images: false` no picture is read, so the page prints its layer and no more.
#[test]
fn a_page_whose_pictures_are_not_read_prints_only_its_layer() {
    let pages = [Page {
        lines: UPPER.to_vec(),
        pictures: vec![upper_part(600, [&UPPER[..], &[(640, "Gate code 4711")]].concat())],
        ..Default::default()
    }];
    for (backend, images) in [
        ("over-layer-unread", None),
        ("over-layer-unread-block", Some(ImageExtractionConfig::default())),
    ] {
        let config = ExtractionConfig {
            images,
            ocr_embedded_images: Some(false),
            ..Default::default()
        };
        let document = extract_with(
            backend,
            pages[0].pictures.clone(),
            &pdf(&pages),
            "application/pdf",
            config,
        );
        for (_, line) in UPPER {
            assert_printed(&document, line, 1);
        }
        assert_printed(&document, "Gate code 4711", 0);
    }
}

/// Every public request that chooses pages prints a line of the layer once, as the plain request does.
#[cfg(all(feature = "layout-detection", feature = "tokio-runtime"))]
#[tokio::test]
async fn a_request_that_chooses_pages_prints_each_line_once() {
    use xberg::{ExtractInput, OcrMode, SplitConfig, SplitStrategy};

    let backend = "over-layer-chosen-pages";
    let pages = [
        Page {
            lines: UPPER.to_vec(),
            pictures: vec![upper_part(600, UPPER.to_vec())],
            ..Default::default()
        },
        Page {
            lines: LOWER.to_vec(),
            pictures: vec![lower_part(300, LOWER.to_vec())],
            ..Default::default()
        },
        Page {
            lines: vec![MIDDLE],
            ..Default::default()
        },
    ];
    let bytes = pdf(&pages);
    let _ = unregister_ocr_backend(backend);
    register_ocr_backend(Arc::new(ReadBySize {
        name: backend,
        pictures: pages.iter().flat_map(|page| page.pictures.clone()).collect(),
    }))
    .expect("the stub backend registers");
    let input = || ExtractInput::from_bytes(bytes.clone(), "application/pdf", None);

    let mut faults = Vec::new();
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let config = ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: backend.to_string(),
                ..Default::default()
            }),
            use_cache: false,
            ..printed_as(format.clone())
        };
        let mut printed = Vec::new();

        let whole = xberg::extract(input(), &config).await.expect("the document extracts");
        printed.push((
            "whole document",
            whole.results[0].content.clone(),
            [&UPPER[..], &LOWER[..]].concat(),
        ));

        let split = SplitConfig {
            strategy: SplitStrategy::PageRanges(vec![2..=2, 1..=2]),
            extraction: config.clone(),
        };
        let segments = xberg::split_and_extract(&bytes, &split, &Default::default())
            .await
            .expect("the pages split");
        printed.push(("page 2 alone", segments[0].document.content.clone(), LOWER.to_vec()));
        printed.push((
            "pages 1 to 2",
            segments[1].document.content.clone(),
            [&UPPER[..], &LOWER[..]].concat(),
        ));

        let mut limited = input();
        limited.pdf_page_limit = Some(1);
        let first = xberg::extract(limited, &config).await.expect("the first page extracts");
        printed.push(("a limit of 1 page", first.results[0].content.clone(), UPPER.to_vec()));

        let forced = ExtractionConfig {
            ocr_mode: OcrMode::ForcePages { pages: vec![3] },
            ..config.clone()
        };
        let forced = xberg::extract(input(), &forced).await.expect("the document extracts");
        printed.push((
            "OCR forced on page 3",
            forced.results[0].content.clone(),
            [&UPPER[..], &LOWER[..]].concat(),
        ));

        // An empty choice runs no layout model, and the request still takes the route of chosen pages. ~keep
        let layout = xberg::extract_with_layout_pages(input(), &config, Vec::new())
            .await
            .expect("the document extracts");
        printed.push((
            "layout on chosen pages",
            layout.results[0].content.clone(),
            [&UPPER[..], &LOWER[..]].concat(),
        ));

        for (request, content, lines) in printed {
            for (_, line) in lines {
                let count = content.matches(line).count();
                if count != 1 {
                    faults.push(format!("{format:?}, {request}: {line:?} prints {count} times"));
                }
            }
        }
    }
    let _ = unregister_ocr_backend(backend);
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

/// Markdown leaves a running header of the layer out, so the picture keeps the whole header, also
/// the word that the text below it prints. Plain text prints the header from the layer.
#[test]
fn a_running_header_prints_whole_on_each_page() {
    const HEADER: &str = "Quarterly Harbor Bulletin";
    let bodies: [[Line; 4]; 3] = [
        [
            (660, "The night boat reaches Harbor Island at seven."),
            (600, "Crews load the mail before the passengers board."),
            (300, "Tickets for the return trip cost nine crowns."),
            (240, "Dogs travel free on the lower deck."),
        ],
        [
            (660, "A new crane arrives at Harbor Point in April."),
            (600, "The old one moves to the museum yard."),
            (300, "Visitors see it from the public gallery."),
            (240, "School groups book a guide by telephone."),
        ],
        [
            (660, "Winter storms closed Harbor Road for two days."),
            (600, "Volunteers cleared the sand with shovels."),
            (300, "The town thanks every one of them."),
            (240, "Repairs of the sea wall begin in spring."),
        ],
    ];
    let pages: Vec<Page> = (0..)
        .zip(&bodies)
        .map(|(index, body)| {
            let read = [&[(800, HEADER)], &body[..2]].concat();
            Page {
                lines: [&[(800, HEADER)], &body[..]].concat(),
                pictures: vec![Picture {
                    pixels: (410 + index, 210),
                    ..upper_part(421, read)
                }],
                ..Default::default()
            }
        })
        .collect();
    for (backend, format) in [
        ("over-layer-header-plain", OutputFormat::Plain),
        ("over-layer-header-markdown", OutputFormat::Markdown),
    ] {
        let document = extract_as(backend, &pages, format);
        let content = &document.content;
        assert_eq!(content.matches(HEADER).count(), 3, "{backend}: {content:?}");
        for (_, line) in bodies.iter().flatten() {
            assert_eq!(content.matches(line).count(), 1, "{backend}, {line:?}: {content:?}");
        }
    }
}
