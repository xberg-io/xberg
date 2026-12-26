//! Drift gate for the committed OpenAPI document.
//!
//! The documented schemas depend on the enabled features, so the document is generated with
//! `full` and `api-compat`. `mise run openapi:generate` rewrites it.

#![cfg(all(feature = "full", feature = "api-compat"))]

use serde_json::Value;

const SPEC_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs-site/public/openapi.json");

/// A version bump alone must not require regeneration.
fn without_version(mut document: Value) -> Value {
    let info = document["info"]
        .as_object_mut()
        .expect("the document has an info object");
    assert!(info.remove("version").is_some(), "info.version is missing");
    document
}

#[test]
fn committed_openapi_document_matches_the_generated_one() {
    let generated: Value = serde_json::from_str(&xberg::api::openapi::openapi_json())
        .expect("the generated OpenAPI document is valid JSON");
    if std::env::var("XBERG_WRITE_OPENAPI").is_ok_and(|value| value == "1") {
        let pretty = serde_json::to_string_pretty(&generated).expect("the OpenAPI document serializes");
        std::fs::write(SPEC_PATH, pretty + "\n").expect("the OpenAPI document can be written");
        return;
    }

    let committed = std::fs::read_to_string(SPEC_PATH)
        .expect("docs-site/public/openapi.json is missing; run `mise run openapi:generate`");
    let committed: Value = serde_json::from_str(&committed).expect("the committed OpenAPI document is valid JSON");

    assert!(
        without_version(committed) == without_version(generated),
        "docs-site/public/openapi.json is out of date; run `mise run openapi:generate`"
    );
}
