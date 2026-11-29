use super::*;
use crate::types::{ErrorKind, FrameworkCapabilities, PerformanceMetrics};
use std::path::PathBuf;
use std::time::Duration;

fn result(framework: &str, document: &str, text: Option<&str>) -> BenchmarkResult {
    let success = text.is_some();
    BenchmarkResult {
        framework: framework.to_string(),
        output_format: OutputFormat::Markdown,
        file_path: PathBuf::from(document),
        file_size: 10,
        success,
        error_message: (!success).then(|| "failed".to_string()),
        error_kind: if success {
            ErrorKind::None
        } else {
            ErrorKind::FrameworkError
        },
        duration: Duration::from_millis(1),
        extraction_duration: None,
        subprocess_overhead: None,
        metrics: PerformanceMetrics::default(),
        quality: None,
        iterations: vec![],
        statistics: None,
        cold_start_duration: None,
        file_extension: "pdf".to_string(),
        framework_capabilities: FrameworkCapabilities::default(),
        pdf_metadata: None,
        ocr_status: Default::default(),
        extracted_text: text.map(str::to_string),
        system_load: None,
        fixture_family: None,
    }
}

#[test]
fn writes_outputs_and_a_manifest_of_every_result() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("dump");
    let results = vec![
        result("xberg-markdown-baseline", "/docs/page_a.pdf", Some("# A")),
        result("docling", "/docs/page_a.pdf", None),
    ];
    write_extractions(&results, &out, OutputFormat::Markdown).unwrap();

    assert_eq!(
        std::fs::read_to_string(out.join("xberg-markdown-baseline/page_a.md")).unwrap(),
        "# A"
    );
    let manifest: ExtractionManifest =
        serde_json::from_str(&std::fs::read_to_string(out.join(MANIFEST_FILE)).unwrap()).unwrap();
    assert_eq!(manifest.schema_version, MANIFEST_SCHEMA_VERSION);
    assert_eq!(manifest.output_format, OutputFormat::Markdown);
    assert_eq!(manifest.entries.len(), 2);
    assert_eq!(
        manifest.entries[0].file.as_deref(),
        Some("xberg-markdown-baseline/page_a.md")
    );
    assert_eq!(manifest.entries[1].file, None);
    assert!(!manifest.entries[1].success);
    assert_eq!(manifest.entries[1].error_kind, "FrameworkError");
    assert_eq!(manifest.entries[1].stem, "page_a");
}

#[test]
fn refuses_a_non_empty_directory_and_duplicate_stems() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("stale"), "x").unwrap();
    assert!(write_extractions(&[], dir.path(), OutputFormat::Markdown).is_err());

    let fresh = dir.path().join("fresh");
    let results = vec![
        result("docling", "/a/same.pdf", Some("1")),
        result("docling", "/b/same.pdf", Some("2")),
    ];
    assert!(write_extractions(&results, &fresh, OutputFormat::Markdown).is_err());
}

#[test]
fn sanitizes_framework_directories() {
    assert_eq!(framework_dir("xberg/a b:c"), "xberg_a_b_c");
}
