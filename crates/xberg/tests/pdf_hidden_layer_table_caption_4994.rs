#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

use sha2::{Digest, Sha256};
use xberg::core::config::{ExtractInput, ExtractionConfig, OcrConfig, OutputFormat};
use xberg::types::ExtractedDocument;

const ONE_PAGE: &[u8] = include_bytes!("fixtures/ocr/hidden_layer_tables_4994/caption-over-table.pdf");
const SECOND_PAGE: &[u8] = include_bytes!("fixtures/ocr/hidden_layer_tables_4994/second-page-layer.pdf");

async fn extract(bytes: &[u8], sha: &str, output_format: OutputFormat) -> ExtractedDocument {
    assert_eq!(hex::encode(Sha256::digest(bytes)), sha);
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig {
            backend: "tesseract".to_owned(),
            ..Default::default()
        }),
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

#[cfg(feature = "layout-detection")]
#[tokio::test]
async fn with_layout_detection_the_lines_around_the_table_print_too() {
    let bytes = include_bytes!("fixtures/ocr/hidden_layer_tables_4994/paragraphs-above-table.pdf");
    assert_eq!(
        hex::encode(Sha256::digest(bytes)),
        "0cda95beaafa7367d75698241b1b903d3ab7d321d8c33ef635344430117be6c3"
    );
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig {
            backend: "tesseract".to_owned(),
            ..Default::default()
        }),
        output_format: OutputFormat::Markdown,
        layout: Some(Default::default()),
        ..Default::default()
    };
    let output = xberg::extract(
        ExtractInput::from_bytes(bytes.to_vec(), "application/pdf", None),
        &config,
    )
    .await
    .expect("extract the hidden-layer scan with layout detection");
    let [document] = <[_; 1]>::try_from(output.results).expect("one document");
    // Layout detection can be skipped with no warning. This run without it gives no table, so the one table
    // of the run with it proves that layout ran. ~keep
    let without_layout = xberg::extract(
        ExtractInput::from_bytes(bytes.to_vec(), "application/pdf", None),
        &ExtractionConfig {
            layout: None,
            ..config.clone()
        },
    )
    .await
    .expect("extract the hidden-layer scan without layout detection");
    let separators = |text: &str| text.lines().filter(|line| line.starts_with("| ---")).count();
    let plain = &without_layout.results[0].content;
    assert_eq!(separators(plain), 0, "{plain}");
    assert!(
        !document
            .processing_warnings
            .iter()
            .any(|warning| warning.source == "layout"),
        "layout detection must run for this test: {:?}",
        document.processing_warnings
    );
    // The repeated table values are a known limit (#4825). ~keep
    assert_eq!(separators(&document.content), 1, "{}", document.content);
    // The first line is in the hidden layer; the second is body text that only the read holds.
    for held in [
        "The property is 3-year property",
        "Qualified reuse and recycling property",
    ] {
        assert!(document.content.contains(held), "{held:?}: {}", document.content);
    }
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
