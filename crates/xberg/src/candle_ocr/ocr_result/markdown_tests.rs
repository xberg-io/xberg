//! Markdown output from the candle backends becomes the page document (#3493).

use super::*;
use crate::core::config::OutputFormat;
use crate::types::FormatMetadata;

fn markdown_backend_document(
    content: &str,
    mime_type: &'static str,
    output_format: Option<OutputFormat>,
) -> ExtractedDocument {
    let config = OcrConfig {
        output_format,
        ..Default::default()
    };
    build_ocr_document(
        content.to_string(),
        Vec::new(),
        &[],
        &config,
        OcrDocumentContext {
            mime_type: Cow::Borrowed(mime_type),
            backend_name: "candle-glm-ocr",
            plain_text_task: true,
        },
    )
    .unwrap()
}

const PAGE: &str = "# Title\n\n- one\n- two\n\n| H | V |\n|---|---|\n| a | 1 |\n\nAfter.";

/// #3493: with Markdown output, a Markdown answer becomes the page document, so its heading
/// and list are structure and its table is in place, once, and not also in `tables`.
#[test]
fn should_parse_markdown_into_the_page_document_for_markdown_output() {
    let doc = markdown_backend_document(PAGE, "text/markdown", Some(OutputFormat::Markdown));

    assert_eq!(doc.content, PAGE);
    assert!(
        doc.tables.is_empty(),
        "the table travels in the page document: {:?}",
        doc.tables
    );
    let page = doc.ocr_internal_document.as_ref().expect("page document");
    assert_eq!(page.tables.len(), 1);
    assert_eq!(page.tables[0].cells, [["H", "V"], ["a", "1"]]);
    assert_eq!(page.tables[0].page_number, 1);
    assert_eq!(
        crate::rendering::render_markdown(page),
        "# Title\n\n- one\n- two\n\n| H | V |\n| --- | --- |\n| a | 1 |\n\nAfter.\n"
    );
    let Some(FormatMetadata::Ocr(ocr_metadata)) = &doc.metadata.format else {
        panic!("expected FormatMetadata::Ocr; got: {:?}", doc.metadata.format);
    };
    assert_eq!(ocr_metadata.table_count, 1);
}

/// #3494: Djot and HTML output render the same page document, so they parse the answer too.
#[test]
fn should_parse_markdown_into_the_page_document_for_djot_and_html_output() {
    let markdown = markdown_backend_document(PAGE, "text/markdown", Some(OutputFormat::Markdown));
    let kinds = |doc: &ExtractedDocument| -> Vec<_> {
        let page = doc.ocr_internal_document.as_ref().expect("page document");
        page.elements.iter().map(|element| element.kind).collect()
    };
    for output_format in [OutputFormat::Djot, OutputFormat::Html] {
        let doc = markdown_backend_document(PAGE, "text/markdown", Some(output_format.clone()));
        assert!(doc.tables.is_empty(), "{output_format:?}: {:?}", doc.tables);
        let page = doc.ocr_internal_document.as_ref().expect("page document");
        assert_eq!(page.tables[0].cells, [["H", "V"], ["a", "1"]], "{output_format:?}");
        assert_eq!(kinds(&doc), kinds(&markdown), "{output_format:?}");
    }
}

/// #3493: other output formats, and a backend whose output is plain text, keep the old
/// shape: the content as is and its GFM tables in `tables`.
#[test]
fn should_keep_tables_in_tables_for_other_output_formats_and_plain_text_backends() {
    for (mime_type, output_format) in [
        ("text/markdown", None),
        ("text/markdown", Some(OutputFormat::Plain)),
        ("text/markdown", Some(OutputFormat::Json)),
        ("text/plain", Some(OutputFormat::Markdown)),
    ] {
        let doc = markdown_backend_document(PAGE, mime_type, output_format.clone());
        assert!(doc.ocr_internal_document.is_none(), "{mime_type} {output_format:?}");
        assert_eq!(doc.tables.len(), 1, "{mime_type} {output_format:?}");
    }
}

/// Plain prose with Markdown output has no structure to keep and takes the old route.
#[test]
fn should_leave_plain_prose_unstructured_for_markdown_output() {
    let doc = markdown_backend_document("Just prose.", "text/markdown", Some(OutputFormat::Markdown));
    assert!(doc.ocr_internal_document.is_none());
    assert!(doc.tables.is_empty());
}

/// The page's tables are held to the configured cell limit, as the VLM backend's are.
#[test]
fn should_fail_when_the_parsed_tables_exceed_the_cell_limit() {
    let config = OcrConfig {
        output_format: Some(OutputFormat::Markdown),
        security_limits: Some(crate::extractors::security::SecurityLimits {
            max_table_cells: 1,
            ..Default::default()
        }),
        ..Default::default()
    };
    let result = build_ocr_document(
        PAGE.to_string(),
        Vec::new(),
        &[],
        &config,
        OcrDocumentContext {
            mime_type: Cow::Borrowed("text/markdown"),
            backend_name: "candle-paddleocr-vl",
            plain_text_task: true,
        },
    );
    assert!(matches!(result, Err(crate::XbergError::Security { .. })), "{result:?}");
}
