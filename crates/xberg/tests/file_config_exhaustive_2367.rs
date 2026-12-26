use xberg::{ExtractInput, ExtractInputKind, ExtractionConfig, FileExtractionConfig};

#[test]
fn old_exhaustive_input_and_file_config_literals_still_compile() {
    let file = FileExtractionConfig {
        mime_detection_policy: None,
        enable_quality_processing: None,
        ocr: None,
        ocr_mode: None,
        legacy_ocr_switches: None,
        chunking: None,
        content_filter: None,
        images: None,
        pdf_options: None,
        token_reduction: None,
        language_detection: None,
        pages: None,
        keywords: None,
        postprocessor: None,
        #[cfg(feature = "html")]
        html_options: None,
        html_output: None,
        result_format: None,
        output_format: None,
        spreadsheet_options: None,
        include_document_structure: None,
        strict_parse: None,
        layout: None,
        transcription: None,
        extraction_timeout_secs: None,
        tree_sitter: None,
        structured_extraction: None,
        url: None,
        ner: None,
        redaction: None,
        summarization: None,
        translation: None,
        page_classification: None,
        chunk_classification: None,
        captioning: None,
        qr_codes: None,
        image_classification: None,
        ocr_near_empty_fallback: None,
        ocr_scanned_page_quality_gate: None,
        ocr_embedded_images: None,
        escape_markdown: None,
        table_anchors: None,
        jupyter_cell_rendering: None,
        apply_notebook_cell_tags: None,
        email: None,
        csv: None,
        geojson: None,
    };
    let input = ExtractInput {
        kind: ExtractInputKind::Bytes,
        bytes: Some(b"old-client".as_slice().into()),
        uri: None,
        mime_type: Some("text/plain".into()),
        filename: None,
        config: Some(file),
        use_layout_for_markdown: None,
        pdf_page_limit: None,
    };
    let base = ExtractionConfig::default();
    assert!(!base.use_layout_for_markdown);
    drop(xberg::extract_batch(vec![input], &base));
}
