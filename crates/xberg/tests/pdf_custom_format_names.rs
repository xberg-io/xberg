//! `OutputFormat::Custom(name)` on a PDF: the name of a built-in markup renderer gives the output of that
//! built-in format, an unknown name gives plain text, and a registered renderer gets the page once (#4609).

#![cfg(all(feature = "pdf", feature = "tokio-runtime"))]

mod helpers;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use helpers::extract_bytes_document_blocking;
use lopdf::{Document, Object, Stream, dictionary};
use xberg::plugins::{Plugin, Renderer, register_renderer};
use xberg::{ExtractedDocument, ExtractionConfig, OutputFormat};

const HEADING: &str = "Harbour depot report";
const PROSE: [&str; 3] = [
    "The depot keeps a record of every pallet that leaves the harbour on a weekday,",
    "and the clerk at the gate signs the record before the driver takes the road to",
    "the inland stores.",
];
const LIST: [&str; 3] = [
    "\u{2022} Weigh the pallet",
    "\u{2022} Sign the record",
    "\u{2022} Close the gate",
];
const TABLE: [[&str; 3]; 4] = [
    ["Region", "Pallets", "Trucks"],
    ["North", "120", "14"],
    ["South", "95", "11"],
    ["West", "310", "27"],
];

/// One page with a heading, a paragraph, a bullet list and a ruled table.
fn page_stream() -> Vec<u8> {
    let mut content: Vec<u8> = Vec::new();
    let mut text = |font: &str, size: u32, x: usize, y: usize, text: &str| {
        content.extend_from_slice(format!("BT /{font} {size} Tf {x} {y} Td (").as_bytes());
        // The bullet is 0x95 in WinAnsiEncoding.
        content.extend(text.chars().map(|ch| if ch == '\u{2022}' { 0x95 } else { ch as u8 }));
        content.extend_from_slice(b") Tj ET\n");
    };
    text("Bold", 20, 72, 720, HEADING);
    for (index, line) in PROSE.iter().enumerate() {
        text("Regular", 11, 72, 680 - index * 14, line);
    }
    for (index, line) in LIST.iter().enumerate() {
        text("Regular", 11, 72, 620 - index * 14, line);
    }
    for (row, cells) in TABLE.iter().enumerate() {
        let font = if row == 0 { "Bold" } else { "Regular" };
        for (column, cell) in cells.iter().enumerate() {
            text(font, 11, 80 + column * 140, 526 - row * 20, cell);
        }
    }
    content.extend_from_slice(b"0 G 1 w\n");
    for row in 0..=TABLE.len() {
        let y = 540 - row * 20;
        content.extend_from_slice(format!("72 {y} m 492 {y} l S\n").as_bytes());
    }
    for column in 0..=TABLE[0].len() {
        let x = 72 + column * 140;
        content.extend_from_slice(format!("{x} 460 m {x} 540 l S\n").as_bytes());
    }
    content
}

fn report_pdf() -> Vec<u8> {
    let mut pdf = Document::with_version("1.4");
    let pages = pdf.new_object_id();
    let mut font = |name: &str| {
        pdf.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => name, "Encoding" => "WinAnsiEncoding",
        })
    };
    let regular = font("Helvetica");
    let bold = font("Helvetica-Bold");
    let content = pdf.add_object(Stream::new(dictionary! {}, page_stream()));
    let page = pdf.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => content,
        "Resources" => dictionary! { "Font" => dictionary! { "Regular" => regular, "Bold" => bold } },
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });
    pdf.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }),
    );
    let catalog = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    pdf.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).expect("the PDF is written");
    bytes
}

fn extract(output_format: OutputFormat) -> ExtractedDocument {
    let config = ExtractionConfig {
        output_format,
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        ..Default::default()
    };
    extract_bytes_document_blocking(&report_pdf(), "application/pdf", &config).expect("the PDF extracts")
}

fn custom(name: &str) -> OutputFormat {
    OutputFormat::Custom(name.to_string())
}

/// Each marker is the markup that the format writes for the heading, a list item and the table.
fn assert_custom_name_matches(name: &str, builtin: OutputFormat, markers: [&str; 3]) {
    let reference = extract(builtin).content;
    for marker in markers {
        assert!(reference.contains(marker), "{name}: no {marker:?} in {reference}");
    }
    assert_eq!(extract(custom(name)).content, reference, "{name}");
}

#[test]
fn custom_name_markdown_gives_the_markdown_output() {
    assert_custom_name_matches(
        "markdown",
        OutputFormat::Markdown,
        ["# Harbour depot report", "- Weigh the pallet", "| North"],
    );
}

#[test]
fn custom_name_html_gives_the_html_output() {
    assert_custom_name_matches("html", OutputFormat::Html, ["<h1", "<li>", "<table"]);
}

#[test]
fn custom_name_djot_gives_the_djot_output() {
    assert_custom_name_matches(
        "djot",
        OutputFormat::Djot,
        ["# Harbour depot report", "- Weigh the pallet", "| North"],
    );
}

#[test]
fn custom_name_doctags_gives_the_doctags_output() {
    assert_custom_name_matches(
        "doctags",
        OutputFormat::DocTags,
        ["<section_header", "<list_item>", "<otsl>"],
    );
}

#[test]
fn unknown_custom_name_is_a_validation_error() {
    for name in ["markdwon", "Markdown", "my-format"] {
        let config = ExtractionConfig {
            output_format: custom(name),
            ..Default::default()
        };
        let error = extract_bytes_document_blocking(&report_pdf(), "application/pdf", &config)
            .expect_err("an unregistered renderer name is rejected");
        assert!(
            matches!(error, xberg::XbergError::Validation { ref message, .. } if message.contains(&format!("`{name}`"))),
            "{name}: {error}"
        );
    }
}

/// Counts its calls and returns the text it receives.
struct EchoRenderer(Arc<AtomicUsize>);

impl Plugin for EchoRenderer {
    fn name(&self) -> &str {
        "pdf-custom-format-names-echo"
    }
}

impl Renderer for EchoRenderer {
    fn render_result(&self, result: &ExtractedDocument) -> xberg::Result<String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(result.content.clone())
    }
}

#[test]
fn registered_renderer_is_called_once_and_gets_the_text_once() {
    let calls = Arc::new(AtomicUsize::new(0));
    register_renderer(Arc::new(EchoRenderer(Arc::clone(&calls)))).expect("the renderer registers");

    let content = extract(custom("pdf-custom-format-names-echo")).content;

    assert_eq!(calls.load(Ordering::SeqCst), 1);
    for text in [HEADING, "signs the record", "Weigh the pallet", "310"] {
        assert_eq!(content.matches(text).count(), 1, "{text:?} in {content}");
    }
}
