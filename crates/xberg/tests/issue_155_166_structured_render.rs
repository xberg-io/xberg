//! Regression tests for #155 (structural rendering for YAML/TOML/JSONL and
//! top-level JSON arrays) and #166 (structured-data values stay in `content`
//! and are not copied into `metadata.additional`).

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test/bench binaries print by design; org logging policy exempts tests

use xberg::core::config::{ExtractionConfig, OutputFormat};

mod helpers;
use helpers::extract_bytes_document;

/// #155: a top-level JSON array of objects must render its fields, not one opaque
/// code block, keep its records apart, and not invent "Item N" labels the source lacks.
#[tokio::test]
async fn should_render_structure_for_top_level_json_array() {
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        ..ExtractionConfig::default()
    };
    let json = br#"[{"name": "Ada"}, {"name": "Grace"}]"#;

    let extraction = extract_bytes_document(json, "application/json", &config)
        .await
        .expect("json extraction should succeed");

    assert!(
        !extraction.content.contains("Item 1") && !extraction.content.contains("Item 2"),
        "expected no synthetic per-item labels, got: {}",
        extraction.content
    );
    let ada = extraction.content.find("name: Ada").expect("first record missing");
    let grace = extraction.content.find("name: Grace").expect("second record missing");
    assert!(
        extraction.content[ada..grace].contains("\n-----\n"),
        "expected the records to be separated by a thematic break, got: {}",
        extraction.content
    );
    assert!(
        !extraction.content.trim_start().starts_with('['),
        "content should not be a raw JSON code block: {}",
        extraction.content
    );
}

/// #155: YAML must render structure (headings), not fall through to a raw code block.
#[tokio::test]
async fn should_render_structure_for_yaml() {
    let config = ExtractionConfig::default();
    let yaml = b"name: Alice\nrole: Engineer\n";

    let extraction = extract_bytes_document(yaml, "application/yaml", &config)
        .await
        .expect("yaml extraction should succeed");

    assert!(
        extraction.content.contains("name: Alice"),
        "expected rendered field, got: {}",
        extraction.content
    );
    assert!(
        !extraction.content.contains("name: Alice\nrole: Engineer"),
        "content should not be the verbatim raw YAML code block: {}",
        extraction.content
    );
}

/// #155: TOML must render structure (headings) for a table, not fall through to a raw
/// code block.
#[tokio::test]
async fn should_render_structure_for_toml() {
    let config = ExtractionConfig::default();
    let toml = b"[user]\nname = \"Alice\"\nrole = \"Engineer\"\n";

    let extraction = extract_bytes_document(toml, "application/toml", &config)
        .await
        .expect("toml extraction should succeed");

    assert!(
        extraction.content.contains("user"),
        "expected a heading for the [user] table, got: {}",
        extraction.content
    );
    assert!(
        extraction.content.contains("name: Alice"),
        "expected rendered field, got: {}",
        extraction.content
    );
}

/// #155: JSONL (an array of records) must render per-record structure, each record set
/// apart, instead of one opaque code block.
#[tokio::test]
async fn should_render_structure_for_jsonl() {
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        ..ExtractionConfig::default()
    };
    let jsonl = b"{\"name\": \"Alice\"}\n{\"name\": \"Bob\"}";

    let extraction = extract_bytes_document(jsonl, "application/x-ndjson", &config)
        .await
        .expect("jsonl extraction should succeed");

    assert!(
        !extraction.content.contains("Item 1") && !extraction.content.contains("Item 2"),
        "expected no synthetic per-record labels, got: {}",
        extraction.content
    );
    let alice = extraction.content.find("name: Alice").expect("first record missing");
    let bob = extraction.content.find("name: Bob").expect("second record missing");
    assert!(
        extraction.content[alice..bob].contains("\n-----\n"),
        "expected the records to be separated by a thematic break, got: {}",
        extraction.content
    );
}

/// Keys the extraction pipeline adds to every document, whatever its format.
const PIPELINE_KEYS: [&str; 1] = ["extraction_method"];

/// Structured formats keep every leaf value in `content` and copy none of it into
/// `metadata.additional`: only the format and text-field count are reported.
async fn assert_values_in_content_only(input: &[u8], mime: &str, values: &[&str], field_count: u64, format: &str) {
    let extraction = extract_bytes_document(input, mime, &ExtractionConfig::default())
        .await
        .expect("structured extraction should succeed");

    for value in values {
        assert!(
            extraction.content.contains(value),
            "{mime}: leaf value {value:?} missing from content: {}",
            extraction.content
        );
    }
    assert!(extraction.metadata.source.is_some(), "{mime}: metadata.source is unset");
    let mut keys: Vec<&str> = extraction
        .metadata
        .additional
        .keys()
        .map(|key| key.as_ref())
        .filter(|key| !PIPELINE_KEYS.contains(key))
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        ["data_format", "field_count"],
        "{mime}: unexpected metadata.additional keys"
    );
    assert_eq!(extraction.metadata.additional["data_format"], format);
    assert_eq!(extraction.metadata.additional["field_count"], field_count);
}

#[tokio::test]
async fn should_keep_json_object_values_in_content_only() {
    assert_values_in_content_only(
        br#"{"user": {"name": "Alice", "role": "Engineer"}, "count": 3, "ok": true}"#,
        "application/json",
        &["Alice", "Engineer", "3", "true"],
        1,
        "json",
    )
    .await;
}

#[tokio::test]
async fn should_keep_json_array_values_in_content_only() {
    assert_values_in_content_only(
        br#"[{"name": "Ada"}, {"name": "Grace"}, "plain", 4]"#,
        "application/json",
        &["Ada", "Grace", "plain", "4"],
        2,
        "json",
    )
    .await;
}

#[tokio::test]
async fn should_keep_jsonl_values_in_content_only() {
    assert_values_in_content_only(
        b"{\"name\": \"Alice\", \"n\": 1}\n{\"name\": \"Bob\", \"nested\": {\"id\": \"x7\"}}\n",
        "application/x-ndjson",
        &["Alice", "Bob", "x7", "1"],
        3,
        "jsonl",
    )
    .await;
}

#[tokio::test]
async fn should_keep_yaml_values_in_content_only() {
    assert_values_in_content_only(
        b"title: Report\nitems:\n  - alpha\n  - beta\nowner:\n  name: Ada\n",
        "application/yaml",
        &["Report", "alpha", "beta", "Ada"],
        2,
        "yaml",
    )
    .await;
}

#[tokio::test]
async fn should_keep_toml_values_in_content_only() {
    assert_values_in_content_only(
        b"title = \"Report\"\nversion = 7\n[owner]\nname = \"Ada\"\n",
        "application/toml",
        &["Report", "7", "Ada"],
        2,
        "toml",
    )
    .await;
}
