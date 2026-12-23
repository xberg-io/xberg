#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

#[path = "support/hidden_probe_capture.rs"]
mod probe_capture;

use sha2::{Digest, Sha256};
use xberg::core::config::{ExtractInput, ExtractionConfig, OcrConfig, OutputFormat};
use xberg::types::ExtractedDocument;

const GARBLED: &[u8] = include_bytes!("fixtures/ocr/hidden_layer_variants_49xx/garbled.pdf");
const PARTIAL_LONG: &[u8] = include_bytes!("fixtures/ocr/hidden_layer_variants_49xx/partial-long.pdf");
const PARTIAL_SHORT: &[u8] = include_bytes!("fixtures/ocr/hidden_layer_variants_49xx/partial-short.pdf");
const MIXED: &[u8] = include_bytes!("fixtures/ocr/hidden_layer_variants_49xx/mixed.pdf");

const HEADING: &str = "Annual Water Report";
const OCR_READ_EVENT: &str = "OCR batch size adaptation";

fn assert_fixture(bytes: &[u8], sha: &str) {
    assert_eq!(hex::encode(Sha256::digest(bytes)), sha);
}

fn config(output_format: OutputFormat) -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig {
            backend: "tesseract".to_owned(),
            ..Default::default()
        }),
        output_format,
        pages: Some(xberg::core::config::PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    }
}

async fn extract(bytes: &[u8], config: &ExtractionConfig) -> ExtractedDocument {
    let output = xberg::extract(
        ExtractInput::from_bytes(bytes.to_vec(), "application/pdf", None),
        config,
    )
    .await
    .expect("extract the hidden-layer scan");
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    let [document] = <[_; 1]>::try_from(output.results).expect("one document");
    document
}

fn assert_table_values(document: &ExtractedDocument) {
    let [table] = document.tables.as_slice() else {
        panic!("one OCR table survives: {:?}", document.content);
    };
    let cells = table.cells.iter().flatten().collect::<Vec<_>>();
    for value in [
        "Results Station by",
        "station Lead",
        "Copper",
        "Nitrate",
        "North",
        "229",
        "Depot",
    ] {
        assert!(
            cells.iter().any(|cell| cell.contains(value)),
            "table cell {value:?} missing from {:?}",
            table.cells
        );
    }
}

fn assert_heading_and_table(document: &ExtractedDocument, format: OutputFormat) {
    assert!(document.metadata.ocr_used, "{format:?}: {:?}", document.content);
    assert_table_values(document);
    match format {
        OutputFormat::Markdown | OutputFormat::Djot => {
            assert!(
                document
                    .content
                    .lines()
                    .any(|line| line.trim_start().starts_with("# ") && line.contains(HEADING)),
                "{format:?} lost the heading: {:?}",
                document.content
            );
            assert!(
                document.content.contains("| --- |"),
                "{format:?}: {:?}",
                document.content
            );
            assert!(
                document.content.contains("| North | 2 | 110 | 31 |"),
                "{format:?}: {:?}",
                document.content
            );
            assert!(
                document.content.contains("| Depot |  | 229 | 59 |"),
                "{format:?}: {:?}",
                document.content
            );
        }
        OutputFormat::Html => {
            assert!(
                document.content.contains(&format!(">{}<", HEADING)),
                "{format:?} lost the heading: {:?}",
                document.content
            );
            assert!(document.content.contains("<table>"), "{:?}", document.content);
            assert!(document.content.contains("<td>North</td>"), "{:?}", document.content);
            assert!(document.content.contains("<td>229</td>"), "{:?}", document.content);
        }
        other => panic!("unexpected structured format {other:?}"),
    }
}

#[tokio::test]
async fn garbled_hidden_layer_keeps_heading_and_table_in_structured_output() {
    assert_fixture(
        GARBLED,
        "bab339cc6b3d26702a24637e89ddabd998e40b16e29f3103aae440aa4613d353",
    );
    for format in [OutputFormat::Markdown, OutputFormat::Djot, OutputFormat::Html] {
        let config = config(format.clone());
        let (document, reads) = probe_capture::count_events(extract(GARBLED, &config), OCR_READ_EVENT).await;
        assert_eq!(reads, 1, "one OCR read for {format:?}");
        assert_heading_and_table(&document, format);
    }
}

#[tokio::test]
async fn long_partial_hidden_layer_keeps_heading_and_table_in_markdown() {
    assert_fixture(
        PARTIAL_LONG,
        "123870874572419cfc221287147695c962323b8c47bb499ddc7f0f6e11867020",
    );
    let config = config(OutputFormat::Markdown);
    let (document, reads) = probe_capture::count_events(extract(PARTIAL_LONG, &config), OCR_READ_EVENT).await;
    assert_eq!(reads, 1, "one OCR read for the long partial layer");
    assert_heading_and_table(&document, OutputFormat::Markdown);
}

#[tokio::test]
async fn short_partial_hidden_layer_is_read_once_in_structured_output() {
    assert_fixture(
        PARTIAL_SHORT,
        "d8f7703b0e9025f0db38eb319d9bd2f996fff3e3117368731e25c8e6da271dec",
    );
    for format in [OutputFormat::Markdown, OutputFormat::Djot, OutputFormat::Html] {
        let config = config(format.clone());
        let (document, reads) = probe_capture::count_events(extract(PARTIAL_SHORT, &config), OCR_READ_EVENT).await;
        assert_eq!(reads, 1, "one OCR read for {format:?}");
        assert_heading_and_table(&document, format);
    }
}

#[tokio::test]
async fn a_scanned_page_without_text_does_not_stop_partial_hidden_layer_recovery() {
    assert_fixture(
        MIXED,
        "06507e52edfc5dc963a54bf9551f5f829434a8c48f76a69ab432990697531974",
    );
    let markdown = config(OutputFormat::Markdown);
    let (document, reads) = probe_capture::count_events(extract(MIXED, &markdown), OCR_READ_EVENT).await;
    assert_eq!(reads, 2, "one OCR read for each page");
    assert!(document.metadata.ocr_used);
    let pages = document.pages.as_deref().expect("page output requested");
    assert_eq!(pages.len(), 2);
    let recovered = &pages[1].content;
    assert!(
        recovered
            .lines()
            .any(|line| line.trim_start().starts_with("# ") && line.contains(HEADING)),
        "page 2 lost its heading: {recovered:?}"
    );
    assert!(recovered.contains("| --- |"), "{recovered:?}");
    assert!(recovered.contains("| North | 2 | 110 | 31 |"), "{recovered:?}");
    assert!(recovered.contains("| Depot |  | 229 | 59 |"), "{recovered:?}");

    let plain = extract(MIXED, &config(OutputFormat::Plain)).await;
    let plain_pages = plain.pages.as_deref().expect("page output requested");
    assert_eq!(plain_pages.len(), 2);
    let plain_page_2 = &plain_pages[1].content;
    for word in ["Annual", "Water", "Report", "North", "Depot", "229"] {
        assert!(
            plain_page_2.split_whitespace().any(|token| token == word),
            "plain page 2 lost {word:?}: {plain_page_2:?}"
        );
    }
}
