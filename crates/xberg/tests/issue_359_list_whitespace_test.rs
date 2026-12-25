//! Regression test for https://github.com/xberg-io/xberg/issues/359
//!
//! DOCX list items with multiple text runs should preserve whitespace between runs.
//! e.g. "Sermocination ypsiliform" must not become "Sermocinationypsiliform".

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test/bench binaries print by design; org logging policy exempts tests
#![cfg(feature = "office")]

mod helpers;
use helpers::extract_uri_document;

use xberg::ExtractionConfig;

#[tokio::test]
async fn test_issue_359_docx_list_run_whitespace() {
    let workspace_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("parent")
        .parent()
        .expect("workspace root");
    let test_file = workspace_root.join("test_documents/docx/issue_359_list_whitespace.docx");

    if helpers::skip_if_missing("docx/issue_359_list_whitespace.docx") {
        return;
    }

    let result = extract_uri_document(&test_file, None, &ExtractionConfig::default())
        .await
        .expect("Should extract DOCX successfully");

    assert!(
        result.content.contains("Sermocination ypsiliform"),
        "Expected 'Sermocination ypsiliform' with space between runs, got: {:?}",
        result.content
    );
}
