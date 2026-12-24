//! Issue #4792: the caption of a push button is page text that only the button's
//! normal appearance holds. It reads once, at the place of the button.

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use xberg::ExtractionConfig;
use xberg::core::config::OutputFormat;

const PUSH_BUTTON: u32 = 1 << 16;
const CAPTION: &str = "Return to timetable index";

/// One push button widget and what its normal appearance paints.
#[derive(Clone)]
struct Button {
    /// The text the appearance paints; empty for an icon only, `None` for no appearance.
    appearance: Option<&'static str>,
    /// Entries added to the widget dictionary.
    extra: String,
    field_flags: u32,
    rect: &'static str,
    /// The `/BBox` of the appearance.
    bbox: &'static str,
}

impl Default for Button {
    fn default() -> Self {
        Button {
            appearance: Some(CAPTION),
            extra: "/F 4".to_string(),
            field_flags: PUSH_BUTTON,
            rect: "60 640 220 664",
            bbox: "0 0 160 24",
        }
    }
}

fn stream(dictionary: &str, data: &str) -> String {
    format!("<< {dictionary} /Length {} >>\nstream\n{data}\nendstream", data.len())
}

/// A PDF of `pages` equal pages: rows above and below y=652, `page_text`, and the buttons.
///
/// Object 5 is the font, object 6 an optional content group that is off by default, object 7
/// a parent field that holds the type and flags of a push button, object 8 a group that is on.
fn pdf(pages: usize, page_text: &str, buttons: &[Button]) -> Vec<u8> {
    let font = "<< /Font << /F1 5 0 R >> >>";
    let mut body: String = (0..4)
        .map(|row| {
            let y = if row < 2 { 720 - 13 * row } else { 600 - 13 * row };
            format!("BT /F1 10 Tf 60 {y} Td (Row {row}: the ferry leaves the north quay at noon.) Tj ET\n")
        })
        .collect();
    body.push_str(page_text);

    let mut objects = vec![
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /OCG /Name (Drafts) >>".to_string(),
        format!("<< /FT /Btn /Ff {PUSH_BUTTON} /T (parent) >>"),
        "<< /Type /OCG /Name (Notes) >>".to_string(),
    ];
    let mut kids = Vec::new();
    for _ in 0..pages {
        let page = objects.len() + 1;
        let content = page + 1;
        let widgets: Vec<usize> = (0..buttons.len()).map(|index| content + 1 + 2 * index).collect();
        let annots: String = widgets.iter().map(|number| format!("{number} 0 R ")).collect();
        kids.push(format!("{page} 0 R"));
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {content} 0 R \
             /Resources {font} /Annots [{annots}] >>"
        ));
        objects.push(stream("", &body));
        for (button, widget) in buttons.iter().zip(&widgets) {
            let form = widget + 1;
            let field = if button.field_flags == 0 && button.extra.contains("/Parent") {
                String::new()
            } else {
                format!("/FT /Btn /Ff {} /T (b{widget})", button.field_flags)
            };
            let appearance = button
                .appearance
                .map(|_| format!("/AP << /N {form} 0 R >>"))
                .unwrap_or_default();
            objects.push(format!(
                "<< /Type /Annot /Subtype /Widget {field} /P {page} 0 R /Rect [{}] {} {appearance} >>",
                button.rect, button.extra
            ));
            let mut painted = "0.9 g 0 0 160 24 re f 0 g".to_string();
            if let Some(text) = button.appearance.filter(|text| !text.is_empty()) {
                painted.push_str(&format!(" BT /F1 10 Tf 8 8 Td ({text}) Tj ET"));
            }
            objects.push(stream(
                &format!(
                    "/Type /XObject /Subtype /Form /BBox [{}] /Resources {font}",
                    button.bbox
                ),
                &painted,
            ));
        }
    }
    objects[0] = "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [] >> \
                  /OCProperties << /OCGs [6 0 R 8 0 R] /D << /OFF [6 0 R] >> >> >>"
        .to_string();
    objects[1] = format!("<< /Type /Pages /Kids [{}] /Count {pages} >>", kids.join(" "));
    objects[2] = "<< >>".to_string();
    objects[3] = "<< >>".to_string();

    write_pdf(&objects)
}

/// The file of `objects`, numbered from 1, with object 1 as the catalog.
fn write_pdf(objects: &[String]) -> Vec<u8> {
    let mut out = b"%PDF-1.6\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = out.len();
    let size = objects.len() + 1;
    out.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    out
}

fn text_of(pdf: &[u8], format: OutputFormat) -> String {
    let config = ExtractionConfig {
        output_format: format,
        use_cache: false,
        ..Default::default()
    };
    extract_bytes_document_blocking(pdf, "application/pdf", &config)
        .expect("the PDF extracts")
        .content
}

fn count(text: &str, needle: &str) -> usize {
    text.matches(needle).count()
}

/// How often `needle` reads in the plain output of one page holding `buttons`.
fn reads(buttons: &[Button], needle: &str) -> usize {
    let text = text_of(&pdf(1, "", buttons), OutputFormat::Plain);
    assert!(text.contains("Row 3"), "the page text is read: {text}");
    count(&text, needle)
}

#[test]
fn a_caption_reads_once_at_the_place_of_the_button() {
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let text = text_of(&pdf(1, "", &[Button::default()]), format.clone());
        assert_eq!(count(&text, CAPTION), 1, "{format:?}: {text}");
        let at = |needle: &str| text.find(needle).unwrap_or_else(|| panic!("{needle}: {text}"));
        assert!(at("Row 1") < at(CAPTION), "{format:?}: {text}");
        assert!(at(CAPTION) < at("Row 2"), "{format:?}: {text}");
    }
}

#[test]
fn a_caption_leaves_the_layout_of_the_page_as_it_is() {
    // A heading with one button on its line, and two more buttons beside the rows.
    let heading = "BT /F1 16 Tf 60 744 Td (9. Ferry crossings) Tj ET\n";
    let buttons = ["300 740 460 764", "380 718 540 742", "380 596 540 620"].map(|rect| Button {
        rect,
        ..Default::default()
    });
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let lines = |buttons: &[Button]| -> Vec<String> {
            text_of(&pdf(1, heading, buttons), format.clone())
                .lines()
                .filter(|line| !line.is_empty() && *line != CAPTION)
                .map(str::to_string)
                .collect()
        };
        let with_buttons = text_of(&pdf(1, heading, &buttons), format.clone());
        assert_eq!(count(&with_buttons, CAPTION), 3, "{format:?}: {with_buttons}");
        assert_eq!(lines(&buttons), lines(&[]), "{format:?}");
    }
}

#[test]
fn a_caption_reads_on_every_page_that_shows_the_button() {
    let text = text_of(&pdf(3, "", &[Button::default()]), OutputFormat::Plain);
    assert_eq!(count(&text, CAPTION), 3, "{text}");
}

#[test]
fn the_appearance_decides_the_caption_and_the_mk_dictionary_does_not() {
    let dictionary = "/F 4 /MK << /CA (Words of the dictionary) >>".to_string();
    let differ = Button {
        extra: dictionary.clone(),
        ..Default::default()
    };
    assert_eq!(reads(std::slice::from_ref(&differ), CAPTION), 1);
    assert_eq!(reads(&[differ], "dictionary"), 0);
    for appearance in [None, Some("")] {
        let button = Button {
            appearance,
            extra: dictionary.clone(),
            ..Default::default()
        };
        assert_eq!(reads(&[button], "dictionary"), 0, "appearance {appearance:?}");
    }
}

#[test]
fn a_button_the_viewer_does_not_show_adds_nothing() {
    // Invisible, Hidden, NoView, NoView with Print, and a layer that is off.
    for extra in ["/F 1", "/F 2", "/F 32", "/F 36", "/F 4 /OC 6 0 R"] {
        let button = Button {
            extra: extra.to_string(),
            ..Default::default()
        };
        assert_eq!(reads(&[button], CAPTION), 0, "{extra}");
    }
    let screen_only = Button {
        extra: "/F 0".to_string(),
        ..Default::default()
    };
    assert_eq!(reads(&[screen_only], CAPTION), 1);
}

#[test]
fn a_button_outside_the_page_adds_nothing() {
    let button = Button {
        rect: "700 640 860 664",
        ..Default::default()
    };
    assert_eq!(reads(&[button], CAPTION), 0);
}

#[test]
fn a_caption_the_page_already_prints_at_the_button_reads_once() {
    // Drawn as two runs, so only the words and not the spacing match.
    let printed = "BT /F1 10 Tf 68 648 Td (Return to) Tj ET BT /F1 10 Tf 120 648 Td (timetable index) Tj ET\n";
    let text = text_of(&pdf(1, printed, &[Button::default()]), OutputFormat::Plain);
    assert_eq!(count(&text, "timetable index"), 1, "{text}");
}

#[test]
fn a_caption_printed_elsewhere_on_the_page_still_reads_at_the_button() {
    let printed = format!("BT /F1 10 Tf 60 500 Td ({CAPTION}) Tj ET\n");
    let text = text_of(&pdf(1, &printed, &[Button::default()]), OutputFormat::Plain);
    assert_eq!(count(&text, CAPTION), 2, "{text}");
}

#[test]
fn two_buttons_stacked_at_one_place_read_once() {
    assert_eq!(reads(&[Button::default(), Button::default()], CAPTION), 1);
}

#[test]
fn only_a_push_button_has_a_caption() {
    // A check box paints a mark in its appearance; its state is not set.
    let check_box = Button {
        appearance: Some("Mark of the box"),
        field_flags: 0,
        ..Default::default()
    };
    let text = text_of(&pdf(1, "", &[check_box]), OutputFormat::Plain);
    assert_eq!(count(&text, "Mark of the box"), 0, "{text}");
}

#[test]
fn a_button_that_inherits_its_type_has_a_caption() {
    let kid = Button {
        extra: "/F 4 /Parent 7 0 R".to_string(),
        field_flags: 0,
        ..Default::default()
    };
    assert_eq!(reads(&[kid], CAPTION), 1);
}

#[test]
fn the_native_text_read_takes_the_caption_from_the_appearance() {
    let button = Button {
        extra: "/F 4 /MK << /CA (Words of the dictionary) >>".to_string(),
        ..Default::default()
    };
    let document = xberg_native_pdf::document::PdfDocument::from_bytes(pdf(1, "", &[button])).expect("the PDF parses");
    let text = document.extract_text(0).expect("the page text reads");
    assert_eq!(count(&text, CAPTION), 1, "{text}");
    assert_eq!(count(&text, "dictionary"), 0, "{text}");
}

fn native_document(page_text: &str, buttons: &[Button]) -> xberg_native_pdf::document::PdfDocument {
    xberg_native_pdf::document::PdfDocument::from_bytes(pdf(1, page_text, buttons)).expect("the PDF parses")
}

#[test]
fn the_native_text_read_applies_the_same_rules() {
    let printed = format!("BT /F1 10 Tf 68 648 Td ({CAPTION}) Tj ET\n");
    let off_page = Button {
        rect: "700 640 860 664",
        ..Default::default()
    };
    let cases = [
        ("", vec![off_page], 0),
        (printed.as_str(), vec![Button::default()], 1),
        ("", vec![Button::default(), Button::default()], 1),
    ];
    for (page_text, buttons, expected) in cases {
        let text = native_document(page_text, &buttons)
            .extract_text(0)
            .expect("the page text reads");
        assert_eq!(count(&text, CAPTION), expected, "{text}");
    }
}

#[test]
fn a_layer_the_caller_excludes_hides_the_caption() {
    let button = Button {
        extra: "/F 4 /OC 8 0 R".to_string(),
        ..Default::default()
    };
    let document = native_document("", &[button]);
    assert_eq!(document.push_button_captions(0, &Default::default(), Vec::new).len(), 1);
    let excluded = std::collections::HashSet::from(["Notes".to_string()]);
    assert!(document.push_button_captions(0, &excluded, Vec::new).is_empty());
}

#[test]
fn only_whole_printed_words_replace_a_caption() {
    let ok = Button {
        appearance: Some("OK"),
        ..Default::default()
    };
    let inside_a_word = "BT /F1 10 Tf 68 648 Td (BOOK) Tj ET\n";
    let text = text_of(&pdf(1, inside_a_word, &[ok]), OutputFormat::Plain);
    assert_eq!(count(&text, "OK"), 2, "{text}");
    // One run that starts left of the button and ends right of it.
    let longer = format!("BT /F1 10 Tf 20 648 Td (Use {CAPTION} to go back to the start) Tj ET\n");
    let text = text_of(&pdf(1, &longer, &[Button::default()]), OutputFormat::Plain);
    assert_eq!(count(&text, CAPTION), 1, "{text}");
}

#[test]
fn text_outside_the_box_of_the_appearance_is_not_a_caption() {
    // The appearance draws its text from x=8; the box starts at x=200.
    let clipped = Button {
        bbox: "200 0 360 24",
        ..Default::default()
    };
    assert_eq!(reads(&[clipped], CAPTION), 0);
}

#[test]
fn a_caption_that_runs_past_its_box_still_reads() {
    // The viewer shows the start of the text; most of its width is outside the box.
    let narrow = Button {
        bbox: "0 0 40 24",
        ..Default::default()
    };
    assert_eq!(reads(&[narrow], CAPTION), 1);
}

#[test]
fn one_page_reads_at_most_512_push_buttons() {
    let rects: Vec<String> = (0..600)
        .map(|index| {
            let (x, y) = (20 + 28 * (index % 20), 20 + 18 * (index / 20));
            format!("{x} {y} {} {}", x + 24, y + 14)
        })
        .collect();
    let buttons: Vec<Button> = rects
        .into_iter()
        .map(|rect| Button {
            appearance: Some("Go"),
            rect: rect.leak(),
            ..Default::default()
        })
        .collect();
    let captions = native_document("", &buttons).push_button_captions(0, &Default::default(), Vec::new);
    assert_eq!(captions.len(), 512);
}

/// One page, turned by `rotate`, with `content` as its text and one button at `rect`.
fn one_button_page(rotate: i32, content: &str, rect: &str) -> Vec<u8> {
    let font = "<< /Font << /F1 5 0 R >> >>";
    write_pdf(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [] >> >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Rotate {rotate} /Contents 4 0 R \
             /Resources {font} /Annots [6 0 R] >>"
        ),
        stream("", content),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        format!(
            "<< /Type /Annot /Subtype /Widget /FT /Btn /Ff {PUSH_BUTTON} /T (b) /F 4 /Rect [{rect}] \
             /AP << /N 7 0 R >> >>"
        ),
        stream(
            &format!("/Type /XObject /Subtype /Form /BBox [0 0 160 24] /Resources {font}"),
            &format!("BT /F1 10 Tf 8 8 Td ({CAPTION}) Tj ET"),
        ),
    ])
}

#[test]
fn a_filtered_read_leaves_out_the_caption_of_an_excluded_layer() {
    let button = Button {
        extra: "/F 4 /OC 8 0 R".to_string(),
        ..Default::default()
    };
    let document = native_document("", &[button]);
    let region = xberg_native_pdf::geometry::Rect::new(0.0, 0.0, 612.0, 792.0);
    for (layer, expected) in [("Notes", 0), ("Another layer", 1)] {
        let excluded = std::collections::HashSet::from([layer.to_string()]);
        let page = document
            .extract_text_filtered(0, excluded.clone(), Default::default())
            .expect("the page text reads");
        assert_eq!(count(&page, CAPTION), expected, "{layer}: {page}");
        let mode = xberg_native_pdf::layout::RectFilterMode::Intersects;
        let in_region = document
            .extract_text_filtered_in_rect(0, excluded, Default::default(), region, mode)
            .expect("the region reads");
        assert_eq!(count(&in_region, CAPTION), expected, "{layer}: {in_region}");
    }
}

/// A page of columns of `lines` level rows at `xs`, with a button in a two-row gap in the
/// middle of column `side`, and the caption read between the rows around the gap.
fn assert_caption_reads_in_its_column(xs: &[u32], lines: usize, side: usize, words: &str) {
    let gap = lines / 2;
    let rows: String = xs
        .iter()
        .enumerate()
        .flat_map(|(column, x)| (0..lines).map(move |row| (column, *x, row)))
        .filter(|&(column, _, row)| column != side || !(row == gap || row == gap + 1))
        .map(|(column, x, row)| {
            let y = 700 - 16 * row;
            format!("BT /F1 10 Tf {x} {y} Td (C{column}{row:02} {words}) Tj ET\n")
        })
        .collect();
    let (x, y) = (xs[side], 700 - 16 * gap - 16);
    let rect = format!("{x} {y} {} {}", x + 130, y + 24);
    let text = text_of(&one_button_page(0, &rows, &rect), OutputFormat::Plain);
    let at = |row: usize| {
        let name = format!("C{side}{row:02}");
        text.find(&name).unwrap_or_else(|| panic!("{name} is read: {text}"))
    };
    let caption = text
        .find(CAPTION)
        .unwrap_or_else(|| panic!("the caption is read: {text}"));
    assert_eq!(count(&text, CAPTION), 1, "{text}");
    assert!(at(gap - 1) < caption && caption < at(gap + 2), "{text}");
}

#[test]
fn a_caption_reads_in_its_own_column_of_two() {
    assert_caption_reads_in_its_column(&[40, 320], 8, 1, "the ferry leaves the north quay");
}

#[test]
fn a_caption_reads_in_its_own_column_of_three() {
    assert_caption_reads_in_its_column(&[30, 220, 410], 30, 1, "the ferry leaves at noon");
}

#[test]
fn a_caption_reads_in_its_own_column_of_short_lines() {
    assert_caption_reads_in_its_column(&[60, 360], 8, 1, "boat");
}

#[test]
fn a_button_adds_no_read_of_the_page() {
    let reads = |buttons: &[Button]| {
        let document = native_document("", buttons);
        document.begin_page_passes();
        document.extract_text(0).expect("the page text reads");
        let stats = document.page_pass_stats();
        (stats.interpretations, stats.hits, stats.uncached_reads)
    };
    assert_eq!(reads(&[Button::default()]), reads(&[]));
}

#[test]
fn a_caption_the_turned_page_already_prints_reads_once() {
    let upside_down = format!("BT /F1 10 Tf 68 648 Td ({CAPTION}) Tj ET\n");
    let turned = format!("BT /F1 10 Tf 0 1 -1 0 150 70 Tm ({CAPTION}) Tj ET\n");
    for page in [
        one_button_page(180, &upside_down, "60 640 220 664"),
        one_button_page(90, &turned, "130 60 154 220"),
    ] {
        let document = xberg_native_pdf::document::PdfDocument::from_bytes(page).expect("the PDF parses");
        let text = document.extract_text(0).expect("the page text reads");
        assert_eq!(count(&text, CAPTION), 1, "{text}");
    }
}

#[test]
fn the_native_reader_leaves_out_a_layer_that_is_off_by_default() {
    let button = Button {
        extra: "/F 4 /OC 6 0 R".to_string(),
        ..Default::default()
    };
    let document = native_document("", &[button]);
    assert!(
        document
            .push_button_captions(0, &Default::default(), Vec::new)
            .is_empty()
    );
}

/// A page of `content` with a full-page picture and one push button per caption, or a
/// FreeText annotation holding `note` when there is one.
fn sparse_pdf(content: &str, note: Option<&str>, captions: &[&str]) -> Vec<u8> {
    let resources = "<< /Font << /F1 5 0 R >> /XObject << /Scan 6 0 R >> >>";
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [] >> >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        String::new(),
        stream("", &format!("q 612 0 0 792 0 0 cm /Scan Do Q\n{content}")),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        stream(
            "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray \
             /BitsPerComponent 8 /Filter /ASCIIHexDecode",
            "00ffff00>",
        ),
    ];
    let mut annots = String::new();
    for (index, caption) in captions.iter().enumerate() {
        let widget = objects.len() + 1;
        let form = widget + 1;
        // One below the other, or a grid when there are many.
        let (x, y, width) = if captions.len() > 8 {
            (60 + 40 * (index % 12), 640 - 30 * (index / 12), 30)
        } else {
            (60, 700 - 40 * index, 400)
        };
        annots.push_str(&format!("{widget} 0 R "));
        objects.push(format!(
            "<< /Type /Annot /Subtype /Widget /FT /Btn /Ff {PUSH_BUTTON} /T (b{widget}) /F 4 \
             /Rect [{x} {y} {} {}] /AP << /N {form} 0 R >> >>",
            x + width,
            y + 24
        ));
        objects.push(stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 400 24] /Resources << /Font << /F1 5 0 R >> >>",
            &format!("BT /F1 10 Tf 8 8 Td ({caption}) Tj ET"),
        ));
    }
    if let Some(note) = note {
        annots.push_str(&format!("{} 0 R", objects.len() + 1));
        objects.push(format!(
            "<< /Type /Annot /Subtype /FreeText /Rect [60 100 460 124] /F 4 /DA (/F1 10 Tf) /Contents ({note}) >>"
        ));
    }
    objects[2] = format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources {resources} \
         /Annots [{annots}] >>"
    );
    write_pdf(&objects)
}

/// Captions long and many enough to pass the OCR quality gate if they counted as page text.
const SPARE_CAPTIONS: [&str; 4] = [
    "Return to the timetable index",
    "Print every crossing of the week",
    "Send the booking form to the harbour",
    "Clear all answers and start again",
];

#[test]
fn a_caption_is_not_the_only_text_of_an_empty_page() {
    let pdf = sparse_pdf("", Some("The harbour office is closed on Sunday."), &SPARE_CAPTIONS);
    let text = text_of(&pdf, OutputFormat::Plain);
    assert!(text.contains("harbour office is closed"), "{text}");
}

#[test]
fn a_sparse_form_page_keeps_its_captions_when_no_page_is_routed_to_ocr() {
    let title = "BT /F1 16 Tf 60 740 Td (Booking form) Tj ET\n";
    let pdf = sparse_pdf(title, None, &SPARE_CAPTIONS);
    let disabled = ExtractionConfig {
        ocr: Some(Default::default()),
        ocr_mode: xberg::OcrMode::Disabled,
        output_format: OutputFormat::Plain,
        use_cache: false,
        ..Default::default()
    };
    let without_ocr = extract_bytes_document_blocking(&pdf, "application/pdf", &disabled)
        .expect("the PDF extracts")
        .content;
    for text in [text_of(&pdf, OutputFormat::Plain), without_ocr] {
        assert!(text.contains("Booking form"), "{text}");
        for caption in SPARE_CAPTIONS {
            assert_eq!(count(&text, caption), 1, "{text}");
        }
    }
}

#[cfg(feature = "ocr")]
mod scanned_page {
    use super::*;
    use async_trait::async_trait;
    use xberg::core::config::OcrConfig;
    use xberg::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend};
    use xberg::types::ExtractedDocument;

    const READ: &str = "The scanned timetable lists the winter crossings of the ferry.";
    const BACKEND: &str = "gh4792-fixed-text-ocr";

    struct FixedText;

    #[async_trait]
    impl OcrBackend for FixedText {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> xberg::Result<ExtractedDocument> {
            let mut document = ExtractedDocument::default();
            document.content = READ.to_string();
            Ok(document)
        }
    }

    impl Plugin for FixedText {
        fn name(&self) -> &str {
            BACKEND
        }
        fn version(&self) -> String {
            "0.0.0".to_string()
        }
        fn initialize(&self) -> xberg::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> xberg::Result<()> {
            Ok(())
        }
    }

    fn scanned_text(content: &str) -> String {
        routed_text(content, &SPARE_CAPTIONS)
    }

    /// The text of [`sparse_pdf`] under a configuration that routes single pages to OCR.
    fn routed_text(content: &str, captions: &[&str]) -> String {
        static REGISTER: std::sync::Once = std::sync::Once::new();
        REGISTER.call_once(|| register_ocr_backend(std::sync::Arc::new(FixedText)).expect("registers"));
        let config = ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: BACKEND.to_string(),
                ..Default::default()
            }),
            use_cache: false,
            ..Default::default()
        };
        extract_bytes_document_blocking(&sparse_pdf(content, None, captions), "application/pdf", &config)
            .expect("the PDF extracts")
            .content
    }

    #[test]
    fn a_caption_does_not_stop_ocr_of_a_scanned_page() {
        let stamp = "BT /F1 10 Tf 480 20 Td (FRY-000123) Tj ET\n";
        for content in ["", stamp] {
            let text = scanned_text(content);
            assert!(text.contains(READ), "{content:?}: {text}");
        }
    }

    #[test]
    fn a_caption_does_not_stop_ocr_of_a_scanned_page_whose_layer_is_one_symbol() {
        let words = "(? ?? ??? ???? ????? ?????? ??????? ????????) Tj";
        let layer: String = (0..4)
            .map(|line| format!("BT /F1 11 Tf 3 Tr 36 {} Td {words} ET\n", 400 - 16 * line))
            .collect();
        for captions in [&[][..], &SPARE_CAPTIONS[..2]] {
            let text = routed_text(&layer, captions);
            assert!(text.contains(READ), "{captions:?}: {text}");
        }
    }

    #[test]
    fn captions_that_would_send_a_readable_page_to_ocr_stay_out() {
        let rows = "BT /F1 10 Tf 60 740 Td (The ferry leaves the north quay at noon every weekday.) Tj ET\n\
                    BT /F1 10 Tf 60 727 Td (Tickets are sold at the harbour office until the evening.) Tj ET\n";
        let text = routed_text(rows, &["a"; 120]);
        assert!(text.contains("harbour office"), "{text}");
        assert!(!text.lines().any(|line| line.trim() == "a"), "{text}");
    }
}
