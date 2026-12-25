//! Regression test for https://github.com/xberg-io/xberg/issues/350
//!
//! Tests with real DOCX files that were reported to be detected as ZIP.
//! The files are supplied by the operator, so the tests are ignored by default.

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test/bench binaries print by design; org logging policy exempts tests

use std::path::Path;

#[test]
#[ignore = "requires the operator-supplied #350 fixtures in /tmp/docx-test"]
fn test_issue_350_libreoffice_docx() {
    let path = Path::new("/tmp/docx-test/minimal_libreoffice.docx");
    let content = std::fs::read(path).unwrap();
    let mime = xberg::core::mime::detect_mime_type_from_bytes(&content).unwrap();

    assert_eq!(
        mime, "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "LibreOffice DOCX should be detected as DOCX, not ZIP (issue #350)"
    );
    println!("✅ minimal_libreoffice.docx: {}", mime);
}

#[test]
#[ignore = "requires the operator-supplied #350 fixtures in /tmp/docx-test"]
fn test_issue_350_chatgpt_docx() {
    let path = Path::new("/tmp/docx-test/Acme_Inc_Organizational_Data.docx");
    let content = std::fs::read(path).unwrap();
    let mime = xberg::core::mime::detect_mime_type_from_bytes(&content).unwrap();

    assert_eq!(
        mime, "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "ChatGPT-generated DOCX should be detected as DOCX, not ZIP (issue #350)"
    );
    println!("✅ Acme_Inc_Organizational_Data.docx: {}", mime);
}
