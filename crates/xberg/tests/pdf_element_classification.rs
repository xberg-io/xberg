//! Issue #961: numbered chapter headings in an untagged PDF must be classified as
//! Heading/Title elements, not ListItem, when extracting with `ElementBased` result
//! format.

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test/bench binaries print by design; org logging policy exempts tests
#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use lopdf::{Document, Object, Stream, dictionary};
use std::fmt::Write as _;
use xberg::types::{ElementType, ResultFormat};
use xberg::{ExtractionConfig, OutputFormat};

/// One untagged page with two numbered chapter titles in a larger bold face, each over body text.
fn numbered_chapters_pdf() -> Vec<u8> {
    let mut pdf = Document::with_version("1.4");
    let pages = pdf.new_object_id();
    let regular = pdf.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
    });
    let bold = pdf.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica-Bold", "Encoding" => "WinAnsiEncoding",
    });
    let mut operators = String::new();
    for (chapter, top) in [("1. Introduction", 720), ("2. Market Analysis", 560)] {
        writeln!(operators, "BT /F2 18 Tf 72 {top} Td ({chapter}) Tj ET").unwrap();
        for (line, text) in [
            "The company sells guided journeys to travellers who want to see more",
            "of the places they visit, and it plans each season a year ahead so that",
            "local partners can reserve rooms, guides and transport in good time.",
            "Each plan is reviewed against the bookings of the season before it.",
        ]
        .into_iter()
        .enumerate()
        {
            let y = top - 30 - 14 * line;
            writeln!(operators, "BT /F1 11 Tf 72 {y} Td ({text}) Tj ET").unwrap();
        }
    }
    let content = pdf.add_object(Stream::new(dictionary! {}, operators.into_bytes()));
    let page = pdf.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => regular, "F2" => bold } },
        "Contents" => content,
    });
    pdf.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }),
    );
    let catalog = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    pdf.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).expect("write synthetic PDF");
    bytes
}

/// Verifies that numbered chapter headings in an untagged PDF are classified as
/// Heading/Title, not ListItem (#961), in an element-based result of a plain-text extraction.
#[test]
fn numbered_chapters_in_untagged_pdf_become_headings() {
    let bytes = numbered_chapters_pdf();
    let config = ExtractionConfig {
        output_format: OutputFormat::Plain,
        result_format: ResultFormat::ElementBased,
        ..Default::default()
    };

    let result = extract_bytes_document_blocking(&bytes, "application/pdf", &config).expect("extraction failed");
    let elements = result.elements.unwrap_or_default();

    let chapter_list_items: Vec<_> = elements
        .iter()
        .filter(|e| {
            e.element_type == ElementType::ListItem && e.text.chars().next().is_some_and(|c| c.is_ascii_digit())
        })
        .collect();

    let numbered_headings: Vec<_> = elements
        .iter()
        .filter(|e| {
            matches!(e.element_type, ElementType::Heading | ElementType::Title)
                && e.text.chars().next().is_some_and(|c| c.is_ascii_digit())
        })
        .collect();

    assert!(
        chapter_list_items.is_empty(),
        "numbered chapter headings must not be ListItem; got: {:?}",
        chapter_list_items.iter().map(|e| &e.text).collect::<Vec<_>>()
    );
    assert!(
        !numbered_headings.is_empty(),
        "at least one numbered chapter heading must be promoted to Heading/Title"
    );
}
