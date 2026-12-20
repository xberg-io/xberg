//! Issue #4350: with `annotations_in_content = false`, NER redaction must still detect a name
//! that occurs only in a PDF annotation.

#![cfg(all(feature = "pdf", feature = "redaction", feature = "ner-llm"))]

mod helpers;
use helpers::extract_bytes_document_blocking;

use serde_json::json;
use wiremock::matchers::{body_string_contains, method};
use wiremock::{Mock, MockServer, ResponseTemplate};
use xberg::core::config::ner::{NerBackendKind, NerConfig};
use xberg::core::config::{PdfConfig, RedactionConfig};
use xberg::types::ExtractedDocument;
use xberg::{ExtractionConfig, LlmConfig};

const NAME: &str = "Zarnak Quorlim";

/// Escape text for a PDF literal string.
fn pdf_literal(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)")
        .replace('\n', "\\n")
}

fn make_note_pdf_with_author(body: &str, author: &str, note: &str) -> Vec<u8> {
    let content = format!("BT /F1 12 Tf 72 700 Td ({}) Tj ET", pdf_literal(body));
    let stream = format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len());
    let annotation = format!(
        "<< /Type /Annot /Subtype /Text /Rect [72 650 92 670] /T ({}) /Contents ({}) >>",
        pdf_literal(author),
        pdf_literal(note)
    );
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

fn make_note_pdf(body: &str, note: &str) -> Vec<u8> {
    make_note_pdf_with_author(body, NAME, note)
}

fn completion(entities: serde_json::Value) -> ResponseTemplate {
    let entities = json!({ "entities": entities }).to_string();
    ResponseTemplate::new(200).set_body_json(json!({
        "id": "chatcmpl-ner", "object": "chat.completion", "created": 0, "model": "gpt-4o-mini",
        "choices": [{ "index": 0, "message": { "role": "assistant", "content": entities },
            "finish_reason": "stop" }],
        "usage": { "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 }
    }))
}

/// A provider that reports one mention with the given category for every request.
async fn start_mention_server(mention: &str, category: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(completion(json!([{ "text": mention, "category": category }])))
        .mount(&server)
        .await;
    server
}

/// A provider that reports `NAME` as a person, except for a request holding `not_a_person_in`.
async fn start_ner_server(not_a_person_in: Option<&str>) -> MockServer {
    let server = MockServer::start().await;
    if let Some(marker) = not_a_person_in {
        Mock::given(method("POST"))
            .and(body_string_contains(marker))
            .respond_with(completion(json!([])))
            .mount(&server)
            .await;
    }
    Mock::given(method("POST"))
        .respond_with(completion(json!([{ "text": NAME, "category": "person" }])))
        .mount(&server)
        .await;
    server
}

fn redact_with_ner(server_uri: String, pdf: &[u8]) -> ExtractedDocument {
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
                    base_url: Some(server_uri),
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

    extract_bytes_document_blocking(pdf, "application/pdf", &config).expect("note PDF must extract")
}

fn assert_redacted(result: ExtractedDocument) {
    let annotations = result.annotations.expect("annotations must still be returned");
    assert_eq!(annotations.len(), 1, "{annotations:?}");
    assert_eq!(annotations[0].author.as_deref(), Some("[REDACTED]"));
    assert_eq!(annotations[0].content.as_deref(), Some("Ask [REDACTED] first."));
}

#[test]
fn ner_redaction_reaches_a_name_that_only_an_annotation_holds() {
    let runtime = tokio::runtime::Runtime::new().expect("runtime for the mock provider");
    let server = runtime.block_on(start_ner_server(None));
    let pdf = make_note_pdf("Apply online at the town portal.", &format!("Ask {NAME} first."));

    let result = redact_with_ner(server.uri(), &pdf);

    assert!(!result.content.contains(NAME), "content: {:?}", result.content);
    assert_redacted(result);
}

/// Author and note both occur inside `content`, where the backend does not read the name as a person.
#[test]
fn ner_redaction_reads_an_annotation_whose_text_content_also_holds() {
    let runtime = tokio::runtime::Runtime::new().expect("runtime for the mock provider");
    let server = runtime.block_on(start_ner_server(Some("Memorial")));
    let body = format!("Visit the {NAME} Memorial portal.");
    let pdf = make_note_pdf(&body, "portal.");

    let result = redact_with_ner(server.uri(), &pdf);

    let annotations = result.annotations.expect("annotations must still be returned");
    assert_eq!(annotations.len(), 1, "{annotations:?}");
    assert_eq!(annotations[0].author.as_deref(), Some("[REDACTED]"));
}

/// #4593: the annotation text joins fields with a line break, so an NER mention that spans an
/// annotation's author and note fields is cut at that break and both parts are redacted in
/// the returned fields. The engine must call `split_at_field_breaks` for this to happen.
#[test]
fn ner_redaction_cuts_a_mention_spanning_two_annotation_fields_at_the_field_break() {
    const MENTION: &str = "Zarnak\nQuorlim";
    let runtime = tokio::runtime::Runtime::new().expect("runtime for the mock provider");
    let server = runtime.block_on(start_mention_server(MENTION, "person"));
    let pdf = make_note_pdf_with_author(
        "Apply online at the town portal.",
        "Zarnak",
        "Quorlim handles the application.",
    );

    let result = redact_with_ner(server.uri(), &pdf);

    let annotations = result.annotations.expect("annotations must still be returned");
    assert_eq!(annotations.len(), 1, "{annotations:?}");
    assert_eq!(annotations[0].author.as_deref(), Some("[REDACTED]"));
    assert_eq!(
        annotations[0].content.as_deref(),
        Some("[REDACTED] handles the application.")
    );
}

/// #4593 control: a line break inside one annotation field is not a field break, so a mention
/// containing it stays one entity and the field is redacted as a whole.
#[test]
fn ner_redaction_keeps_a_mention_with_a_line_break_inside_one_annotation_field_whole() {
    const MENTION: &str = "Bank of\nAmerica";
    let runtime = tokio::runtime::Runtime::new().expect("runtime for the mock provider");
    let server = runtime.block_on(start_mention_server(MENTION, "organization"));
    let pdf = make_note_pdf_with_author("Apply online at the town portal.", MENTION, "Loan file.");

    let result = redact_with_ner(server.uri(), &pdf);

    let annotations = result.annotations.expect("annotations must still be returned");
    assert_eq!(annotations.len(), 1, "{annotations:?}");
    assert_eq!(annotations[0].author.as_deref(), Some("[REDACTED]"));
    assert_eq!(annotations[0].content.as_deref(), Some("Loan file."));
}
