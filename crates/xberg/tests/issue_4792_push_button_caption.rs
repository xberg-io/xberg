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
}

impl Default for Button {
    fn default() -> Self {
        Button {
            appearance: Some(CAPTION),
            extra: "/F 4".to_string(),
            field_flags: PUSH_BUTTON,
            rect: "60 640 220 664",
        }
    }
}

fn stream(dictionary: &str, data: &str) -> String {
    format!("<< {dictionary} /Length {} >>\nstream\n{data}\nendstream", data.len())
}

/// A PDF of `pages` equal pages: rows above and below y=652, `page_text`, and the buttons.
///
/// Object 5 is the font, object 6 an optional content group that is off by default, object 7
/// a parent field that holds the type and flags of a push button.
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
                &format!("/Type /XObject /Subtype /Form /BBox [0 0 160 24] /Resources {font}"),
                &painted,
            ));
        }
    }
    objects[0] = "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [] >> \
                  /OCProperties << /OCGs [6 0 R] /D << /OFF [6 0 R] >> >> >>"
        .to_string();
    objects[1] = format!("<< /Type /Pages /Kids [{}] /Count {pages} >>", kids.join(" "));
    objects[2] = "<< >>".to_string();
    objects[3] = "<< >>".to_string();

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
    assert_eq!(reads(&[differ.clone()], CAPTION), 1);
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
