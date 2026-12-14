//! `cache warm --tessdata-only` end to end: the flag must reach the warm run and keep it to Tesseract data.

#![cfg(all(
    feature = "ocr",
    any(
        feature = "embeddings",
        feature = "layout-detection",
        feature = "paddle-ocr",
        feature = "tree-sitter",
        feature = "ner-onnx",
        feature = "classification-onnx",
        feature = "captioning-onnx"
    )
))]

use std::process::Command;
use tempfile::tempdir;

#[test]
fn tessdata_only_warm_reports_only_tessdata_and_no_hugging_face_cache() {
    let cache = tempdir().unwrap();
    let tessdata = cache.path().join("tessdata").join("fast");
    std::fs::create_dir_all(&tessdata).unwrap();
    std::fs::write(tessdata.join("eng.traineddata"), b"cached").unwrap();

    // A dead proxy makes any download the flag fails to suppress an error instead of a fetch.
    let output = Command::new(env!("CARGO_BIN_EXE_xberg"))
        .args(["cache", "warm", "--format", "json", "--tessdata-only"])
        .args(["--tessdata-model", "fast", "--tessdata-languages", "eng", "--cache-dir"])
        .arg(cache.path())
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .env("HTTP_PROXY", "http://127.0.0.1:1")
        .env("ALL_PROXY", "http://127.0.0.1:1")
        .output()
        .expect("failed to run xberg cache warm");
    assert!(
        output.status.success(),
        "warm failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("warm stdout must be JSON");
    assert_eq!(report["already_cached"], serde_json::json!(["tessdata_fast (eng)"]));
    assert_eq!(report["downloaded"], serde_json::json!([]));
    assert!(report["hugging_face_cache_dir"].is_null(), "{report}");
}
