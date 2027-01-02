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
    let [header, filed, open, closed] = engine.cells.as_slice() else {
        panic!("expected a header and three rows, got {:?}", engine.cells);
    };
    assert_eq!(header, &["Item", "Reference", "Note"]);
    assert_eq!(filed, &["A", "§ 12", "Filed"]);
    assert_eq!(open, &["B", "§ 13", "Open"]);

    // The raw Tesseract read is C on macOS and Cc on the Linux repro (#5269).
    // Both must retain the section sign and row association through rendering.
    let [closed_item, closed_reference, closed_note] = closed.as_slice() else {
        panic!("expected three columns in the last row, got {closed:?}");
    };
    assert!(
        matches!(closed_item.as_str(), "C" | "Cc"),
        "unexpected OCR item: {closed_item:?}"
    );
    assert_eq!(closed_reference, "§ 14");
    assert_eq!(closed_note, "Closed");

    for row in [filed, open, closed] {
        let rendered = format!("| {} |", row.join(" | "));
        assert!(
            document.content.lines().any(|line| line.trim() == rendered),
            "missing row {rendered:?}"
        );
    }
}
