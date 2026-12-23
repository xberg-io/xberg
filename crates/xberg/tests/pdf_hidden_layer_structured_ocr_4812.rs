#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

use lopdf::{Document, dictionary};
use xberg::{ExtractInput, ExtractedDocument, ExtractionConfig, OcrConfig};

const HEADING: &str = "Cedar Company Ledger Summary For The March Quarter Report 2026";
const HEADING_TABLE: &[u8] = include_bytes!("fixtures/ocr/detached_heading_frame_2497/heading-table-0.pdf");
const CELLS: &str = include_str!("fixtures/ocr/detached_heading_frame_2497/cells.json");

/// The pinned heading-and-table scan with a partial invisible text layer: the heading and
/// first row are native render-mode-3 text, the rest of the picture is uncovered.
fn partial_hidden_layer_pdf() -> Vec<u8> {
    let mut pdf = Document::load_mem(HEADING_TABLE).expect("heading-table fixture parses");
    let font = pdf.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
        "Encoding" => "WinAnsiEncoding",
    });
    let page_id = *pdf.get_pages().get(&1).expect("one page");
    let resources = pdf
        .get_object_mut(page_id)
        .expect("page object")
        .as_dict_mut()
        .expect("page dictionary")
        .get_mut(b"Resources")
        .expect("page resources")
        .as_dict_mut()
        .expect("resources dictionary");
    resources.set("Font", dictionary! { "F1" => font });
    let [content_id] = <[_; 1]>::try_from(pdf.get_page_contents(page_id)).expect("one content stream");
    let hidden = format!(
        "BT /F1 10 Tf 3 Tr\n\
         1 0 0 1 30 742 Tm ({HEADING}) Tj\n\
         1 0 0 1 30 700 Tm (Supplies 100 41,190 87,678 81,333 Taxes 101 27,094 58,490 89,157) Tj\n\
         ET\n"
    );
    let stream = pdf
        .get_object_mut(content_id)
        .expect("content object")
        .as_stream_mut()
        .expect("content stream");
    let mut content = stream.content.clone();
    content.extend_from_slice(hidden.as_bytes());
    stream.set_content(content);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).expect("synthetic scan serializes");
    bytes
}

fn config() -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig::default()),
        pages: Some(xberg::core::config::PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    }
}

async fn extract(config: &ExtractionConfig) -> ExtractedDocument {
    let pdf = partial_hidden_layer_pdf();
    let output = xberg::extract(ExtractInput::from_bytes(pdf, "application/pdf", None), config)
        .await
        .expect("extract the heading/table scan with a partial hidden layer");
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    let [document] = <[_; 1]>::try_from(output.results).expect("one document");
    document
}

async fn assert_heading_and_table_survive(config: &ExtractionConfig) {
    let expected: Vec<Vec<String>> = serde_json::from_str(CELLS).expect("cells oracle");
    let document = extract(config).await;
    assert!(document.metadata.ocr_used);
    let expected_words = HEADING
        .split_whitespace()
        .chain(expected.iter().flatten().flat_map(|cell| cell.split_whitespace()))
        .collect::<Vec<_>>();
    assert_eq!(expected_words.len(), 470);
    assert_eq!(
        document
            .content
            .split_whitespace()
            .filter(|word| !matches!(*word, "|" | "---"))
            .collect::<Vec<_>>(),
        expected_words
    );
    assert!(
        document.content.contains(HEADING),
        "the heading text stays in content: {}",
        document.content
    );
    let [table] = document.tables.as_slice() else {
        panic!("one OCR table survives: {:?}", document.content);
    };
    assert_eq!(table.cells, expected);
    assert!(
        document
            .content
            .contains("| Supplies 100 | 41,190 | 87,678 | 81,333 | Taxes 101 | 27,094 | 58,490 | 89,157 |"),
        "the first table row renders as a Markdown row: {}",
        document.content
    );
    let [page] = document.pages.as_deref().expect("page output requested") else {
        panic!("one page");
    };
    assert_eq!(page.tables.len(), 1);
    assert_eq!(page.tables[0].cells, expected);
}

#[tokio::test]
async fn structured_ocr_read_with_partial_hidden_layer_keeps_heading_and_table() {
    assert_heading_and_table_survive(&config()).await;
}

#[cfg(feature = "layout-detection")]
#[tokio::test]
async fn structured_ocr_read_with_layout_detection_keeps_heading_and_table() {
    let mut config = config();
    config.layout = Some(xberg::core::config::layout::LayoutDetectionConfig {
        table_model: xberg::core::config::layout::TableModel::Disabled,
        ..Default::default()
    });
    assert_heading_and_table_survive(&config).await;
}
