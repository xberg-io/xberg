//! Pins the key names of the machine-readable JSON the CLI prints, so changes to the extraction
//! types underneath (content format, table rendering, image encoding) cannot silently move the
//! envelope that scripts, container builds and frontends parse.
//!
//! Only key names and shapes are asserted, never extracted content. Inputs are written to a
//! temporary directory, so no corpus fixture is needed.

#![allow(clippy::print_stdout, clippy::print_stderr)] // ~keep: test binaries print by design; org logging policy exempts tests

use std::collections::BTreeSet;
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::tempdir;

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xberg"))
        .args(args)
        .env_remove("XBERG_EMIT_STAGE_TIMING")
        .output()
        .unwrap_or_else(|error| panic!("failed to run `xberg {}`: {error}", args.join(" ")))
}

fn stdout_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "stdout was not JSON ({error}); stdout={:?} stderr={:?}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn keys(value: &Value) -> BTreeSet<&str> {
    value
        .as_object()
        .unwrap_or_else(|| panic!("expected a JSON object, got {value}"))
        .keys()
        .map(String::as_str)
        .collect()
}

fn set<'a>(names: &[&'a str]) -> BTreeSet<&'a str> {
    names.iter().copied().collect()
}

#[test]
fn extract_json_has_result_and_extraction_time_ms() {
    let directory = tempdir().expect("temporary directory");
    let input = directory.path().join("input.txt");
    std::fs::write(&input, "contract input").expect("write input");

    let output = run(&["extract", &input.to_string_lossy(), "--format", "json"]);
    assert!(output.status.success(), "extract failed: {:?}", output.stderr);

    let envelope = stdout_json(&output);
    assert_eq!(
        keys(&envelope),
        set(&["result", "extraction_time_ms", "peak_memory_bytes"]),
        "extract envelope keys moved: {envelope}"
    );
    assert!(
        envelope["result"].is_object(),
        "`result` must be the extracted document object"
    );
    assert!(
        envelope["result"].get("content").is_some(),
        "`result` must carry `content`: {}",
        envelope["result"]
    );
    assert!(envelope["extraction_time_ms"].is_number());
    assert!(envelope["peak_memory_bytes"].is_u64());
}

#[test]
fn batch_json_has_results_per_file_ms_and_errors() {
    let directory = tempdir().expect("temporary directory");
    let first = directory.path().join("first.txt");
    let second = directory.path().join("second.txt");
    std::fs::write(&first, "first input").expect("write first input");
    std::fs::write(&second, "second input").expect("write second input");

    let output = run(&[
        "batch",
        &first.to_string_lossy(),
        &second.to_string_lossy(),
        "--format",
        "json",
    ]);
    assert!(output.status.success(), "batch failed: {:?}", output.stderr);

    let envelope = stdout_json(&output);
    assert_eq!(
        keys(&envelope),
        set(&["results", "total_ms", "per_file_ms"]),
        "a fully successful batch omits `errors`: {envelope}"
    );
    assert_eq!(envelope["results"].as_array().expect("results array").len(), 2);
    let timings = envelope["per_file_ms"].as_array().expect("per_file_ms array");
    assert_eq!(timings.len(), 2);
    assert!(timings.iter().all(Value::is_number));
    assert!(envelope["total_ms"].is_number());

    let missing = directory.path().join("broken.pdf");
    std::fs::write(&missing, b"%PDF-1.7\nbroken").expect("write broken input");
    let failing = run(&[
        "batch",
        &first.to_string_lossy(),
        &missing.to_string_lossy(),
        "--format",
        "json",
    ]);
    assert!(!failing.status.success(), "a failed input must exit non-zero");
    let envelope = stdout_json(&failing);
    assert_eq!(
        keys(&envelope),
        set(&["results", "total_ms", "per_file_ms", "errors"]),
        "a partially failed batch adds `errors`: {envelope}"
    );
    let errors = envelope["errors"].as_array().expect("errors array");
    assert_eq!(errors.len(), 1);
    assert_eq!(
        keys(&errors[0]),
        set(&["index", "code", "error_type", "source", "message"]),
        "error item keys moved: {}",
        errors[0]
    );
}

#[test]
fn formats_json_lists_extension_and_mime_keys() {
    let output = run(&["formats", "--format", "json"]);
    assert!(output.status.success(), "formats failed: {:?}", output.stderr);

    let formats = stdout_json(&output);
    let entries = formats.as_array().expect("formats output is a JSON array");
    assert!(!entries.is_empty(), "formats listed nothing");
    for entry in entries {
        assert_eq!(
            keys(entry),
            set(&["aliases", "extension", "mime_type"]),
            "format entry keys moved: {entry}"
        );
        assert!(entry["extension"].is_string() && entry["mime_type"].is_string());
    }
    assert!(
        entries.iter().any(|entry| entry["extension"] == "txt"),
        "txt is always extractable and must be listed"
    );
}

#[cfg(all(feature = "paddle-ocr", feature = "sceptre-ocr"))]
mod seed_classic_ocr {
    use super::*;

    const MANIFEST_KEYS: &[&str] = &[
        "schema_version",
        "xberg_version",
        "cache_dir",
        "catalog_count",
        "artifact_count",
        "total_size_bytes",
        "models",
    ];
    const MODEL_KEYS: &[&str] = &[
        "backend",
        "catalog_id",
        "role",
        "artifact_kind",
        "repo",
        "revision",
        "file",
        "sha256",
        "license",
        "size_bytes",
        "path",
    ];

    /// `seed-classic-ocr --format json` prints `serde_json::to_string_pretty` of this manifest
    /// type, so pinning its serialized keys pins the command's output without a model download.
    #[test]
    fn seed_classic_ocr_json_has_the_manifest_keys() {
        use xberg::classic_ocr_cache::{ClassicOcrCacheManifest, ClassicOcrModelEntry};

        let manifest = ClassicOcrCacheManifest {
            schema_version: 1,
            xberg_version: "0.0.0".to_string(),
            cache_dir: "/cache".into(),
            catalog_count: 1,
            artifact_count: 1,
            total_size_bytes: 1,
            models: vec![ClassicOcrModelEntry {
                backend: "sceptre".to_string(),
                catalog_id: "english_g2".to_string(),
                role: "recognizer".to_string(),
                artifact_kind: "model".to_string(),
                repo: "repo".to_string(),
                revision: "revision".to_string(),
                file: "file.onnx".to_string(),
                sha256: "0".repeat(64),
                license: "Apache-2.0".to_string(),
                size_bytes: 1,
                path: "/cache/file.onnx".into(),
            }],
        };

        let value = serde_json::to_value(&manifest).expect("manifest serializes");
        assert_eq!(keys(&value), set(MANIFEST_KEYS), "manifest keys moved: {value}");
        assert_eq!(keys(&value["models"][0]), set(MODEL_KEYS), "model entry keys moved");
    }

    /// Runs the real command against the network; opt in with `--ignored`.
    #[test]
    #[ignore = "downloads the full classic OCR model catalog"]
    fn seed_classic_ocr_command_prints_the_manifest_keys() {
        let directory = tempdir().expect("temporary directory");
        let output = run(&[
            "cache",
            "seed-classic-ocr",
            "--cache-dir",
            &directory.path().to_string_lossy(),
            "--format",
            "json",
        ]);
        assert!(output.status.success(), "seed failed: {:?}", output.stderr);
        let manifest = stdout_json(&output);
        assert_eq!(keys(&manifest), set(MANIFEST_KEYS));
        assert_eq!(keys(&manifest["models"][0]), set(MODEL_KEYS));
    }
}
