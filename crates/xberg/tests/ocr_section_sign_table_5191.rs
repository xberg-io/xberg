#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "layout-detection",
    feature = "tokio-runtime",
    feature = "ocr-tesseract-bundled-eng"
))]

mod helpers;

use xberg::{ExtractedDocument, ExtractionConfig, OcrConfig, OcrElementConfig, OcrMode, OutputFormat};

fn extract() -> ExtractedDocument {
    let path =
        helpers::get_test_documents_dir().join("pdf/regression_pages/synthetic-section-sign-3693-table-cells.pdf");
    let pdf = std::fs::read(&path).expect("section-sign fixture");
    let models = tempfile::tempdir().unwrap();
    let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English");
    std::fs::write(models.path().join("eng.traineddata"), english).unwrap();
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ocr_mode: OcrMode::Force,
        layout: Some(Default::default()),
        ocr: Some(OcrConfig {
            backend: "tesseract".into(),
            language: vec!["eng".into()],
            tessdata_path: Some(models.path().to_path_buf()),
            element_config: Some(OcrElementConfig {
                include_elements: true,
                min_level: xberg::types::OcrElementLevel::Word,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    helpers::extract_bytes_document_blocking(&pdf, "application/pdf", &config).expect("extraction")
}

#[test]
fn section_signs_of_ocr_table_cells_are_kept() {
    let document = extract();
    let rows = [
        ["Item", "Reference", "Note"],
        ["A", "§ 12", "Filed"],
        ["B", "§ 13", "Open"],
        ["C", "§ 14", "Closed"],
    ];
    let engine = document
        .tables
        .iter()
        .find(|table| {
            table
                .cells
                .first()
                .is_some_and(|header| header == &["Item", "Reference", "Note"])
        })
        .expect("the engine table keeps the header and rows");
    assert_eq!(engine.cells, rows);
    for row in ["| A | § 12 | Filed |", "| B | § 13 | Open |", "| C | § 14 | Closed |"] {
        assert!(document.content.contains(row), "missing row {row:?}");
    }
}
