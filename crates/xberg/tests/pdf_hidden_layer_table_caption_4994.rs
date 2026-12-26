#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

use sha2::{Digest, Sha256};
use xberg::core::config::{ExtractInput, ExtractionConfig, OcrConfig, OutputFormat};
use xberg::types::{ExtractedDocument, TesseractConfig};

const ONE_PAGE: &[u8] = include_bytes!("fixtures/ocr/hidden_layer_tables_4994/caption-over-table.pdf");
const SECOND_PAGE: &[u8] = include_bytes!("fixtures/ocr/hidden_layer_tables_4994/second-page-layer.pdf");

async fn extract(bytes: &[u8], sha: &str, output_format: OutputFormat) -> ExtractedDocument {
    assert_eq!(hex::encode(Sha256::digest(bytes)), sha);
    extract_with(bytes, output_format, Some(tesseract())).await
}

fn tesseract() -> OcrConfig {
    OcrConfig {
        backend: "tesseract".to_owned(),
        ..Default::default()
    }
}

async fn extract_with(bytes: &[u8], output_format: OutputFormat, ocr: Option<OcrConfig>) -> ExtractedDocument {
    let config = ExtractionConfig {
        use_cache: false,
        ocr,
        output_format,
        ..Default::default()
    };
    let output = xberg::extract(
        ExtractInput::from_bytes(bytes.to_vec(), "application/pdf", None),
        &config,
    )
    .await
    .expect("extract the hidden-layer scan");
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    let [document] = <[_; 1]>::try_from(output.results).expect("one document");
    document
}

fn table_pages(document: &ExtractedDocument) -> Vec<u32> {
    document.tables.iter().map(|table| table.page_number).collect()
}

#[tokio::test]
async fn a_caption_taken_into_a_table_header_keeps_the_read_of_the_page() {
    for format in [OutputFormat::Markdown, OutputFormat::Djot] {
        let document = extract(
            ONE_PAGE,
            "cd98225c1c556a8c80c935e828c2a85a2bec0e2ebc0e02ccbf95e24c60b14efa",
            format.clone(),
        )
        .await;
        assert_eq!(table_pages(&document), [1, 1], "{format:?}: {}", document.content);
        for once in ["| 10 | 470 | 583 | 696 | 809 | 922 |", "Depot Basis", "B-2."] {
            assert_eq!(
                document.content.matches(once).count(),
                1,
                "{format:?} {once:?}: {}",
                document.content
            );
        }
    }
}

/// The hidden-layer probe leaves the page in these configurations.
#[tokio::test]
async fn a_caption_taken_into_a_table_header_is_printed_once_without_the_probe() {
    let tuned = OcrConfig {
        tesseract_config: Some(TesseractConfig::default()),
        ..tesseract()
    };
    for (format, ocr) in [
        (OutputFormat::Markdown, None),
        (OutputFormat::Plain, None),
        (OutputFormat::Plain, Some(tesseract())),
        (OutputFormat::Markdown, Some(tuned)),
    ] {
        let case = format!("{format:?} {ocr:?}");
        let document = extract_with(ONE_PAGE, format, ocr).await;
        assert_eq!(table_pages(&document), [1, 1], "{case}: {}", document.content);
        for once in ["Straight Count Method", "Depot Basis", "B-2."] {
            assert_eq!(
                document.content.matches(once).count(),
                1,
                "{case} {once:?}: {}",
                document.content
            );
        }
    }
}

/// `ONE_PAGE` with one more line in its hidden layer.
fn with_hidden_line(text: &str) -> Vec<u8> {
    let mut doc = lopdf::Document::load_mem(ONE_PAGE).expect("load the scan");
    let page_id = *doc.get_pages().values().next().expect("one page");
    let hidden = format!("BT 3 Tr /F1 10 Tf 72 740 Td ({text}) Tj ET\n");
    doc.add_page_contents(page_id, hidden.into_bytes())
        .expect("add the line");
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).expect("save the page");
    bytes
}

/// The tables hold each word of the added line but the last one, and they print the caption.
#[tokio::test]
async fn a_hidden_line_that_no_table_prints_is_put_back_without_the_caption() {
    let bytes = with_hidden_line("Half-Year Depot Audit");
    for format in [OutputFormat::Markdown, OutputFormat::Plain] {
        let document = extract_with(&bytes, format.clone(), None).await;
        assert_eq!(table_pages(&document), [1, 1], "{format:?}: {}", document.content);
        for once in ["Half-Year Depot Audit", "Straight Count Method", "Depot Basis", "B-2."] {
            assert_eq!(
                document.content.matches(once).count(),
                1,
                "{format:?} {once:?}: {}",
                document.content
            );
        }
    }
}

/// One printed run of words in a table stands for one hidden line, not for each line with these words.
#[tokio::test]
async fn a_second_copy_of_a_hidden_line_that_a_table_prints_once_is_put_back() {
    let bytes = with_hidden_line("Straight Count Method");
    for format in [OutputFormat::Markdown, OutputFormat::Plain] {
        let document = extract_with(&bytes, format.clone(), None).await;
        assert_eq!(table_pages(&document), [1, 1], "{format:?}: {}", document.content);
        for (text, copies) in [("Straight Count Method", 2), ("Depot Basis", 1), ("B-2.", 1)] {
            assert_eq!(
                document.content.matches(text).count(),
                copies,
                "{format:?} {text:?}: {}",
                document.content
            );
        }
    }
}

/// The read of the page is tables alone, so the page has no text of its own beside its full-page picture.
#[tokio::test]
async fn a_page_read_as_tables_gives_no_warning_about_its_picture() {
    for (bytes, copies) in [(ONE_PAGE, 1), (SECOND_PAGE, 2)] {
        let config = ExtractionConfig {
            use_cache: false,
            include_document_structure: true,
            ocr: Some(tesseract()),
            ..Default::default()
        };
        let output = xberg::extract(
            ExtractInput::from_bytes(bytes.to_vec(), "application/pdf", None),
            &config,
        )
        .await
        .expect("extract the hidden-layer scan");
        let document = &output.results[0];
        let warnings: Vec<_> = document
            .processing_warnings
            .iter()
            .filter(|warning| warning.source == "image_ocr")
            .collect();
        assert!(warnings.is_empty(), "{copies} pages: {warnings:?}");
        for text in ["Straight Count Method", "Depot Basis", "B-2."] {
            assert_eq!(
                document.content.matches(text).count(),
                copies,
                "{text:?}: {}",
                document.content
            );
        }
    }
}

#[tokio::test]
async fn the_tables_of_a_second_page_keep_their_page_number() {
    let document = extract(
        SECOND_PAGE,
        "91f1d67ee5d939ebf35877095be604d8cc0928faece516055226417ae41d3bbc",
        OutputFormat::Markdown,
    )
    .await;
    assert_eq!(table_pages(&document), [1, 1, 2, 2], "{}", document.content);
    assert_eq!(
        document.content.matches("| 10 | 470 | 583 | 696 | 809 | 922 |").count(),
        2,
        "one copy for each page: {}",
        document.content
    );
}
