//! Regression tests for a spacing tilde starting a wrapped line in a ruled table cell
//! (xberg-io/xberg#3924, #3925).
//!
//! Page 1 holds three bullets; page 2 holds a ruled table whose `Bladder` value wraps onto a
//! second line `~half full`. The tilde was folded into a combining mark on a later letter
//! (`hãlf`). With the `quality` feature, the final NFC pass then changed `content`, the pipeline
//! took that for a post-processor rewrite and rebuilt the elements from the pages, without list
//! items. `plain-cell-line.pdf` is the same document with `about half full` on that line.
//! `decomposed-accent.pdf` writes `Café` as `e` + U+0301 through `/ActualText`, so the final NFC
//! pass changes `content` whatever the tilde handling does.

#![cfg(feature = "pdf")]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::core::config::{ExtractionConfig, HierarchyConfig, PageConfig, PdfConfig};
use xberg::{ElementType, ExtractedDocument, OutputFormat, ResultFormat};

const TILDE: &[u8] = include_bytes!("fixtures/pdf_tilde_cell_line_3924/tilde-cell-line.pdf");
const PLAIN: &[u8] = include_bytes!("fixtures/pdf_tilde_cell_line_3924/plain-cell-line.pdf");
#[cfg(feature = "quality")]
const DECOMPOSED: &[u8] = include_bytes!("fixtures/pdf_tilde_cell_line_3924/decomposed-accent.pdf");

fn extract(pdf: &[u8], result_format: ResultFormat) -> ExtractedDocument {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        result_format,
        output_format: OutputFormat::Markdown,
        include_document_structure: true,
        pages: Some(PageConfig {
            extract_pages: true,
            insert_page_markers: true,
            ..Default::default()
        }),
        pdf_options: Some(PdfConfig {
            hierarchy: Some(HierarchyConfig {
                enabled: true,
                include_bbox: true,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    extract_bytes_document_blocking(pdf, "application/pdf", &config).unwrap()
}

fn list_items(document: &ExtractedDocument) -> Vec<&str> {
    document
        .elements
        .as_deref()
        .unwrap_or_default()
        .iter()
        .filter(|element| element.element_type == ElementType::ListItem)
        .map(|element| element.text.as_str())
        .collect()
}

#[test]
fn tilde_starting_a_cell_line_stays_a_spacing_tilde() {
    let document = extract(TILDE, ResultFormat::Unified);

    let line = document
        .content
        .lines()
        .find(|line| line.contains("Bladder"))
        .unwrap_or_else(|| panic!("no Bladder row: {}", document.content));
    assert!(line.contains("signals brain when \\~half full"), "{line}");

    let [table] = document.tables.as_slice() else {
        panic!("expected one table, got {}", document.tables.len());
    };
    assert_eq!(
        table.cells[1][1],
        "Stretchy muscular sac; holds 400-600 mL of urine; signals brain when ~half full"
    );
}

#[test]
fn tilde_cell_line_keeps_every_list_item() {
    let expected = [
        "The body has trillions of cells.",
        "Red blood cells have no nucleus.",
        "Nerve cells can be very long.",
    ];
    assert_eq!(list_items(&extract(PLAIN, ResultFormat::ElementBased)), expected);

    let document = extract(TILDE, ResultFormat::ElementBased);
    assert_eq!(list_items(&document), expected, "{:#?}", document.elements);

    let elements = document.elements.as_deref().unwrap_or_default();
    let tables: Vec<_> = elements
        .iter()
        .filter(|element| element.element_type == ElementType::Table)
        .collect();
    let [table] = tables.as_slice() else {
        panic!("expected one table element, got {elements:#?}");
    };
    assert!(table.metadata.coordinates.is_some(), "{table:#?}");
}

/// The final NFC pass, which changes `content` here, runs only with the `quality` feature.
#[cfg(feature = "quality")]
#[test]
fn decomposed_accent_keeps_the_element_structure_in_nfc() {
    let document = extract(DECOMPOSED, ResultFormat::ElementBased);
    assert_eq!(
        list_items(&document),
        [
            "Black tea with lemon.",
            "Green tea without sugar.",
            "Fresh orange juice."
        ],
        "{:#?}",
        document.elements
    );

    let elements = document.elements.as_deref().unwrap_or_default();
    let paragraph = elements
        .iter()
        .find(|element| element.text.contains("au lait"))
        .unwrap_or_else(|| panic!("no paragraph: {elements:#?}"));
    assert!(paragraph.text.starts_with("Caf\u{e9} au lait"), "{:?}", paragraph.text);
    assert!(paragraph.metadata.coordinates.is_some(), "{paragraph:#?}");
}
