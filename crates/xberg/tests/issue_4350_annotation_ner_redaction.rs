//! Issue #4350: with `annotations_in_content = false`, NER redaction must still detect a name
//! that occurs only in a PDF annotation.

#![cfg(all(feature = "pdf", feature = "redaction", feature = "ner-llm"))]

mod helpers;
use helpers::extract_bytes_document_blocking;

use serde_json::json;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};
use xberg::core::config::ner::{NerBackendKind, NerConfig};
use xberg::core::config::{PdfConfig, RedactionConfig};
use xberg::{ExtractionConfig, LlmConfig};

const NAME: &str = "Zarnak Quorlim";

fn make_note_pdf() -> Vec<u8> {
    let content = "BT /F1 12 Tf 72 700 Td (Apply online at the town portal.) Tj ET";
    let stream = format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len());
    let annotation =
        format!("<< /Type /Annot /Subtype /Text /Rect [72 650 92 670] /T ({NAME}) /Contents (Ask {NAME} first.) >>");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 6 0 R >> >> /Annots [5 0 R] >>",
        &stream,
        &annotation,
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
    ];

    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    let size = objects.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \r\n").as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \r\n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    pdf
}

/// A provider that reports `NAME` as a person for every request.
async fn start_ner_server(runtime_name: &str) -> MockServer {
    let server = MockServer::start().await;
    let entities = json!({ "entities": [{ "text": runtime_name, "category": "person" }] }).to_string();
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "chatcmpl-ner", "object": "chat.completion", "created": 0, "model": "gpt-4o-mini",
            "choices": [{ "index": 0, "message": { "role": "assistant", "content": entities },
                "finish_reason": "stop" }],
            "usage": { "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 }
        })))
        .mount(&server)
        .await;
    server
}

#[test]
fn ner_redaction_reaches_a_name_that_only_an_annotation_holds() {
    let runtime = tokio::runtime::Runtime::new().expect("runtime for the mock provider");
    let server = runtime.block_on(start_ner_server(NAME));
    let config = ExtractionConfig {
        use_cache: false,
        pdf_options: Some(PdfConfig {
            extract_annotations: true,
            annotations_in_content: false,
            ..Default::default()
        }),
        redaction: Some(RedactionConfig {
            ner: Some(NerConfig {
                backend: NerBackendKind::Llm,
                llm: Some(LlmConfig {
                    model: "openai/gpt-4o-mini".to_owned(),
                    api_key: Some("test-key".to_owned()),
                    base_url: Some(server.uri()),
                    timeout_secs: Some(10),
                    max_retries: Some(0),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };

    let result =
        extract_bytes_document_blocking(&make_note_pdf(), "application/pdf", &config).expect("note PDF must extract");

    assert!(!result.content.contains(NAME), "content: {:?}", result.content);
    let annotations = result.annotations.expect("annotations must still be returned");
    assert_eq!(annotations.len(), 1, "{annotations:?}");
    assert_eq!(annotations[0].author.as_deref(), Some("[REDACTED]"));
    assert_eq!(annotations[0].content.as_deref(), Some("Ask [REDACTED] first."));
}
