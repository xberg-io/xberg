//! Integration tests for CLI commands (extract, detect, batch).
//!
//! These tests verify that the CLI commands work correctly end-to-end,
//! including input validation, file processing, and output formatting.

use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::tempdir;

mod support;
use support::skip_if_missing;

/// Get the path to the xberg binary.
fn get_binary_path() -> String {
    env!("CARGO_BIN_EXE_xberg").to_string()
}

/// Get the test_documents directory path.
fn get_test_documents_dir() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir.parent().unwrap().parent().unwrap().join("test_documents")
}

/// Get a test file path relative to test_documents/.
fn get_test_file(relative_path: &str) -> String {
    get_test_documents_dir()
        .join(relative_path)
        .to_string_lossy()
        .to_string()
}

#[test]
fn doctor_json_reports_sorted_ocr_capabilities_and_layout_checks() {
    let output = Command::new(get_binary_path())
        .args(["doctor", "--no-config-discovery", "--format", "json"])
        .output()
        .expect("failed to execute doctor command");
    assert!(
        output.status.success(),
        "doctor failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("doctor stdout must be valid JSON");
    let checks = report["checks"].as_array().expect("doctor JSON must contain checks");
    let ocr_names: Vec<_> = checks
        .iter()
        .filter_map(|check| check["name"].as_str())
        .filter(|name| name.starts_with("ocr."))
        .collect();
    let mut sorted = ocr_names.clone();
    sorted.sort_unstable();
    assert_eq!(ocr_names, sorted, "OCR capability checks must have deterministic order");
    assert!(!ocr_names.is_empty(), "doctor must describe the OCR capability shape");
    #[cfg(feature = "ocr")]
    assert!(checks.iter().any(|check| check["name"] == "ocr.tesseract"));
    #[cfg(feature = "layout-detection")]
    assert!(checks.iter().any(|check| check["name"] == "layout.rtdetr"));
}

#[test]
fn test_extract_text_file() {
    let test_file = get_test_file("text/simple.txt");
    if skip_if_missing(Path::new(&test_file)) {
        return;
    }

    let output = Command::new(get_binary_path())
        .args(["extract", test_file.as_str()])
        .output()
        .expect("Failed to execute extract command");

    assert!(
        output.status.success(),
        "Extract command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.is_empty(), "Extract output should not be empty");
}

#[test]
fn test_extract_with_json_output() {
    let test_file = get_test_file("text/simple.txt");
    if skip_if_missing(Path::new(&test_file)) {
        return;
    }

    let output = Command::new(get_binary_path())
        .args(["extract", test_file.as_str(), "--format", "json"])
        .output()
        .expect("Failed to execute extract command");

    assert!(
        output.status.success(),
        "Extract command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);

    let json_result: serde_json::Result<serde_json::Value> = serde_json::from_str(&stdout);
    assert!(json_result.is_ok(), "Output should be valid JSON, got: {}", stdout);

    let json = json_result.unwrap();
    assert!(json.get("result").is_some(), "JSON envelope should have 'result' field");
    assert!(
        json.get("extraction_time_ms").is_some(),
        "JSON envelope should have 'extraction_time_ms' field"
    );
    assert!(
        json["result"].get("content").is_some(),
        "result should have 'content' field"
    );
    assert!(
        json["result"].get("mime_type").is_some(),
        "result should have 'mime_type' field"
    );
}

#[cfg(any(feature = "core-cli", feature = "analysis"))]
#[test]
fn test_extract_with_chunking() {
    let test_file = get_test_file("text/simple.txt");
    if skip_if_missing(Path::new(&test_file)) {
        return;
    }

    let output = Command::new(get_binary_path())
        .args([
            "extract",
            test_file.as_str(),
            "--chunk",
            "--chunk-size",
            "100",
            "--chunk-overlap",
            "20",
            "--format",
            "json",
        ])
        .output()
        .expect("Failed to execute extract command");

    assert!(
        output.status.success(),
        "Extract with chunking failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let json: serde_json::Value = serde_json::from_str(&stdout).expect("Should be valid JSON");

    assert!(
        json["result"].get("chunks").is_some(),
        "result should have 'chunks' field"
    );
    assert!(json["result"]["chunks"].is_array(), "'chunks' should be an array");
}

#[test]
fn test_extract_file_not_found() {
    let output = Command::new(get_binary_path())
        .args(["extract", "/nonexistent/file.txt"])
        .output()
        .expect("Failed to execute extract command");

    assert!(!output.status.success(), "Extract should fail for nonexistent file");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("File not found"),
        "Error should mention file not found, got: {}",
        stderr
    );
}

#[test]
fn test_extract_directory_not_file() {
    let tmp_dir = tempdir().expect("Failed to create temp dir");
    let dir_path = tmp_dir.path().to_string_lossy().to_string();

    let output = Command::new(get_binary_path())
        .args(["extract", dir_path.as_str()])
        .output()
        .expect("Failed to execute extract command");

    assert!(!output.status.success(), "Extract should fail for directory");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("not a file") || stderr.contains("regular file"),
        "Error should mention path is not a file, got: {}",
        stderr
    );
}

#[cfg(any(feature = "core-cli", feature = "analysis"))]
#[test]
fn test_extract_invalid_chunk_size_zero() {
    let test_file = get_test_file("text/simple.txt");
    if skip_if_missing(Path::new(&test_file)) {
        return;
    }

    let output = Command::new(get_binary_path())
        .args(["extract", test_file.as_str(), "--chunk-size", "0"])
        .output()
        .expect("Failed to execute extract command");

    assert!(!output.status.success(), "Extract should fail for chunk size 0");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Invalid chunk size") || stderr.contains("must be greater than 0"),
        "Error should mention invalid chunk size, got: {}",
        stderr
    );
}

#[cfg(any(feature = "core-cli", feature = "analysis"))]
#[test]
fn test_extract_invalid_chunk_size_too_large() {
    let test_file = get_test_file("text/simple.txt");
    if skip_if_missing(Path::new(&test_file)) {
        return;
    }

    let output = Command::new(get_binary_path())
        .args(["extract", test_file.as_str(), "--chunk-size", "2000000"])
        .output()
        .expect("Failed to execute extract command");

    assert!(!output.status.success(), "Extract should fail for chunk size > 1M");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Invalid chunk size") || stderr.contains("1,000,000"),
        "Error should mention chunk size limit, got: {}",
        stderr
    );
}

#[cfg(any(feature = "core-cli", feature = "analysis"))]
#[test]
fn test_extract_invalid_overlap_equals_chunk_size() {
    let test_file = get_test_file("text/simple.txt");
    if skip_if_missing(Path::new(&test_file)) {
        return;
    }

    let output = Command::new(get_binary_path())
        .args([
            "extract",
            test_file.as_str(),
            "--chunk-size",
            "100",
            "--chunk-overlap",
            "100",
        ])
        .output()
        .expect("Failed to execute extract command");

    assert!(
        !output.status.success(),
        "Extract should fail when overlap equals chunk size"
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Invalid chunk overlap") || stderr.contains("must be less than chunk size"),
        "Error should mention overlap constraint, got: {}",
        stderr
    );
}

#[test]
fn test_detect_mime_type() {
    let test_file = get_test_file("text/simple.txt");
    if skip_if_missing(Path::new(&test_file)) {
        return;
    }

    let output = Command::new(get_binary_path())
        .args(["detect", test_file.as_str()])
        .output()
        .expect("Failed to execute detect command");

    assert!(
        output.status.success(),
        "Detect command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.is_empty(), "Detect output should not be empty");
    assert!(
        stdout.contains("text/plain") || stdout.contains("text"),
        "Should detect text MIME type, got: {}",
        stdout
    );
}

#[test]
fn test_detect_judges_a_misnamed_file_by_its_content() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("misnamed.txt");
    std::fs::write(&path, b"%PDF-1.7\n").expect("write");

    let output = Command::new(get_binary_path())
        .args(["detect", "--format", "json"])
        .arg(&path)
        .output()
        .expect("Failed to execute detect command");

    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("detect stdout must be JSON");
    assert_eq!(report["mime_type"], "application/pdf");
}

#[test]
fn test_detect_with_json_output() {
    let test_file = get_test_file("text/simple.txt");
    if skip_if_missing(Path::new(&test_file)) {
        return;
    }

    let output = Command::new(get_binary_path())
        .args(["detect", test_file.as_str(), "--format", "json"])
        .output()
        .expect("Failed to execute detect command");

    assert!(
        output.status.success(),
        "Detect command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);

    let json_result: serde_json::Result<serde_json::Value> = serde_json::from_str(&stdout);
    assert!(json_result.is_ok(), "Output should be valid JSON, got: {}", stdout);

    let json = json_result.unwrap();
    assert!(json.get("mime_type").is_some(), "JSON should have 'mime_type' field");
    assert!(json.get("path").is_some(), "JSON should have 'path' field");
}

#[test]
fn test_detect_file_not_found() {
    let output = Command::new(get_binary_path())
        .args(["detect", "/nonexistent/file.txt"])
        .output()
        .expect("Failed to execute detect command");

    assert!(!output.status.success(), "Detect should fail for nonexistent file");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("File not found"),
        "Error should mention file not found, got: {}",
        stderr
    );
}

#[test]
fn test_batch_multiple_files() {
    let file1 = get_test_file("text/simple.txt");
    let file2 = get_test_file("text/simple.txt");

    if skip_if_missing(Path::new(&file1)) {
        return;
    }

    let output = Command::new(get_binary_path())
        .args(["batch", file1.as_str(), file2.as_str(), "--format", "json"])
        .output()
        .expect("Failed to execute batch command");

    assert!(
        output.status.success(),
        "Batch command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);

    let json_result: serde_json::Result<serde_json::Value> = serde_json::from_str(&stdout);
    assert!(json_result.is_ok(), "Output should be valid JSON, got: {}", stdout);

    let json = json_result.unwrap();
    assert!(
        json.get("results").is_some(),
        "Batch envelope should have 'results' field"
    );
    assert!(json["results"].is_array(), "'results' should be a JSON array");
    assert_eq!(json["results"].as_array().unwrap().len(), 2, "Should have 2 results");
    assert_eq!(
        json.get("errors"),
        None,
        "all-success output must keep the existing envelope shape"
    );
}

#[test]
fn test_batch_with_missing_file() {
    let valid_file = get_test_file("text/simple.txt");

    if skip_if_missing(Path::new(&valid_file)) {
        return;
    }

    let output = Command::new(get_binary_path())
        .args(["batch", valid_file.as_str(), "/nonexistent/file.txt"])
        .output()
        .expect("Failed to execute batch command");

    assert!(!output.status.success(), "Batch should fail when one file is missing");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("File not found") || stderr.contains("Invalid file"),
        "Error should mention file not found, got: {}",
        stderr
    );
}

#[test]
fn batch_json_should_preserve_successes_and_report_every_extraction_error() {
    let directory = tempdir().expect("failed to create temporary directory");
    let valid = directory.path().join("valid.txt");
    let invalid_one = directory.path().join("invalid-one.pdf");
    let invalid_two = directory.path().join("invalid-two.pdf");
    std::fs::write(&valid, "successful batch input").expect("failed to write valid input");
    std::fs::write(&invalid_one, b"%PDF-1.7\ninvalid one").expect("failed to write first invalid input");
    std::fs::write(&invalid_two, b"%PDF-1.7\ninvalid two").expect("failed to write second invalid input");

    let output = Command::new(get_binary_path())
        .arg("batch")
        .arg(&valid)
        .arg(&invalid_one)
        .arg(&invalid_two)
        .args(["--format", "json"])
        .output()
        .expect("failed to execute batch command");

    assert!(
        !output.status.success(),
        "a partial batch failure must return a non-zero status"
    );

    let json: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("partial batch stdout must remain a valid JSON envelope");
    let results = json["results"].as_array().expect("batch envelope must contain results");
    assert_eq!(
        results.len(),
        1,
        "the successful input must remain in the batch envelope"
    );
    assert_eq!(results[0]["content"], "successful batch input\n");

    let timings = json["per_file_ms"]
        .as_array()
        .expect("batch envelope must contain per-input timings");
    assert_eq!(timings.len(), 3, "timings must stay aligned with all requested inputs");
    assert!(timings[0].is_number(), "the successful input must retain its timing");
    assert_eq!(timings[1], serde_json::Value::Null);
    assert_eq!(timings[2], serde_json::Value::Null);

    let errors = json["errors"]
        .as_array()
        .expect("partial batch envelope must contain errors");
    let actual_errors: Vec<(u64, &str)> = errors
        .iter()
        .map(|error| {
            (
                error["index"]
                    .as_u64()
                    .expect("error index must be an unsigned integer"),
                error["source"].as_str().expect("error source must be a string"),
            )
        })
        .collect();
    assert_eq!(
        actual_errors,
        vec![(1, invalid_one.to_str().unwrap()), (2, invalid_two.to_str().unwrap())],
        "errors must retain input order and source attribution"
    );

    let stderr = String::from_utf8(output.stderr).expect("stderr must be UTF-8");
    assert!(
        stderr.contains("input 1"),
        "stderr must attribute the first failed input index"
    );
    assert!(
        stderr.contains(invalid_one.to_str().unwrap()),
        "stderr must attribute the first failed source"
    );
    assert!(
        stderr.contains("input 2"),
        "stderr must attribute the second failed input index"
    );
    assert!(
        stderr.contains(invalid_two.to_str().unwrap()),
        "stderr must attribute the second failed source"
    );
}

#[test]
fn batch_text_should_preserve_successes_and_report_every_extraction_error() {
    let directory = tempdir().expect("failed to create temporary directory");
    let valid = directory.path().join("valid.txt");
    let invalid_one = directory.path().join("invalid-one.pdf");
    let invalid_two = directory.path().join("invalid-two.pdf");
    std::fs::write(&valid, "successful batch input").expect("failed to write valid input");
    std::fs::write(&invalid_one, b"%PDF-1.7\ninvalid one").expect("failed to write first invalid input");
    std::fs::write(&invalid_two, b"%PDF-1.7\ninvalid two").expect("failed to write second invalid input");

    let output = Command::new(get_binary_path())
        .arg("batch")
        .arg(&valid)
        .arg(&invalid_one)
        .arg(&invalid_two)
        .args(["--format", "text"])
        .output()
        .expect("failed to execute batch command");

    assert!(
        !output.status.success(),
        "a partial batch failure must return a non-zero status"
    );

    let stdout = String::from_utf8(output.stdout).expect("stdout must be UTF-8");
    assert_eq!(
        stdout.matches("successful batch input").count(),
        1,
        "the successful input must be emitted once"
    );

    let stderr = String::from_utf8(output.stderr).expect("stderr must be UTF-8");
    assert!(
        stderr.contains("input 1"),
        "stderr must attribute the first failed input index"
    );
    assert!(
        stderr.contains(invalid_one.to_str().unwrap()),
        "stderr must attribute the first failed source"
    );
    assert!(
        stderr.contains("input 2"),
        "stderr must attribute the second failed input index"
    );
    assert!(
        stderr.contains(invalid_two.to_str().unwrap()),
        "stderr must attribute the second failed source"
    );
}

#[test]
fn batch_toon_should_preserve_successes_and_report_every_extraction_error() {
    let directory = tempdir().expect("failed to create temporary directory");
    let valid = directory.path().join("valid.txt");
    let invalid = directory.path().join("invalid.pdf");
    std::fs::write(&valid, "successful batch input").expect("failed to write valid input");
    std::fs::write(&invalid, b"%PDF-1.7\ninvalid").expect("failed to write invalid input");

    let output = Command::new(get_binary_path())
        .arg("batch")
        .arg(&valid)
        .arg(&invalid)
        .args(["--format", "toon"])
        .output()
        .expect("failed to execute batch command");

    assert!(
        !output.status.success(),
        "a partial batch failure must return a non-zero status"
    );

    let stdout = String::from_utf8(output.stdout).expect("stdout must be UTF-8");
    for expected in [
        "results",
        "successful batch input",
        "per_file_ms",
        "errors",
        "index",
        "source",
    ] {
        assert!(
            stdout.contains(expected),
            "partial batch TOON must contain {expected:?}; got {stdout:?}"
        );
    }
    assert!(
        stdout.contains(invalid.to_str().unwrap()),
        "TOON error must retain source attribution"
    );
}

#[test]
fn test_extract_help() {
    let output = Command::new(get_binary_path())
        .args(["extract", "--help"])
        .output()
        .expect("Failed to execute extract --help");

    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Extract text from a document"));
    #[cfg(any(feature = "core-cli", feature = "analysis"))]
    {
        assert!(stdout.contains("--chunk-size"));
        assert!(stdout.contains("--chunk-overlap"));
    }
}

#[test]
fn test_detect_help() {
    let output = Command::new(get_binary_path())
        .args(["detect", "--help"])
        .output()
        .expect("Failed to execute detect --help");

    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Detect MIME type"));
}

#[test]
fn test_batch_help() {
    let output = Command::new(get_binary_path())
        .args(["batch", "--help"])
        .output()
        .expect("Failed to execute batch --help");

    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Batch extract from multiple documents"));
}

/// Flags every build exposes, plus those whose feature is compiled in; a flag missing from
/// `--help` while its feature is on still fails the tests below.
fn extraction_override_flags() -> Vec<&'static str> {
    let mut flags = shared_extract_batch_flags();
    flags.extend(["--include-structure"]);
    #[cfg(feature = "ocr-surface")]
    flags.extend(["--ocr-auto-rotate"]);
    #[cfg(any(feature = "core-cli", feature = "analysis"))]
    flags.extend(["--chunking-tokenizer"]);
    flags
}

fn shared_extract_batch_flags() -> Vec<&'static str> {
    let mut flags = vec![
        "--no-cache",
        "--content-format",
        "--acceleration",
        "--max-concurrent",
        "--max-threads",
        "--extract-pages",
        "--page-markers",
        "--extract-images",
        "--target-dpi",
        "--msg-codepage",
    ];
    #[cfg(feature = "ocr-surface")]
    flags.extend(["--ocr", "--ocr-backend", "--ocr-language", "--force-ocr"]);
    #[cfg(any(feature = "core-cli", feature = "analysis"))]
    flags.extend(["--chunk", "--chunk-size", "--chunk-overlap"]);
    #[cfg(feature = "analysis")]
    flags.extend(["--quality", "--detect-language", "--token-reduction"]);
    #[cfg(feature = "layout-detection")]
    flags.extend(["--layout", "--layout-confidence", "--layout-table-model"]);
    #[cfg(feature = "pdf-surface")]
    flags.extend(["--pdf-password"]);
    flags
}

#[test]
fn test_extract_help_shows_all_extraction_override_flags() {
    let output = Command::new(get_binary_path())
        .args(["extract", "--help"])
        .output()
        .expect("Failed to execute extract --help");

    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);

    let expected_flags = extraction_override_flags();

    for flag in &expected_flags {
        assert!(
            stdout.contains(flag),
            "Extract --help should show flag '{}', but it was not found in output:\n{}",
            flag,
            stdout
        );
    }
}

#[test]
fn test_batch_has_same_extraction_flags_as_extract() {
    let extract_output = Command::new(get_binary_path())
        .args(["extract", "--help"])
        .output()
        .expect("Failed to execute extract --help");

    let batch_output = Command::new(get_binary_path())
        .args(["batch", "--help"])
        .output()
        .expect("Failed to execute batch --help");

    assert!(extract_output.status.success());
    assert!(batch_output.status.success());

    let extract_help = String::from_utf8_lossy(&extract_output.stdout);
    let batch_help = String::from_utf8_lossy(&batch_output.stdout);

    let shared_flags = shared_extract_batch_flags();

    for flag in &shared_flags {
        assert!(
            extract_help.contains(flag),
            "Extract should have flag '{}' but it's missing",
            flag
        );
        assert!(
            batch_help.contains(flag),
            "Batch should have flag '{}' (parity with extract) but it's missing",
            flag
        );
    }
}

// NOTE: The CLI validates file existence *before* override validation,

/// Create a temporary file and return its path as a String.
/// The caller must keep the returned `tempfile::TempDir` alive for the
/// duration of the test so the file is not deleted.
fn create_temp_file() -> (tempfile::TempDir, String) {
    let dir = tempdir().expect("Failed to create temp dir");
    let file_path = dir.path().join("dummy.pdf");
    std::fs::write(&file_path, b"dummy content").expect("Failed to write temp file");
    let path_str = file_path.to_string_lossy().to_string();
    (dir, path_str)
}

#[cfg(any(feature = "core-cli", feature = "analysis"))]
#[test]
fn test_extract_chunk_size_zero_error() {
    let (_dir, file_path) = create_temp_file();

    let output = Command::new(get_binary_path())
        .args(["extract", "--chunk-size", "0", &file_path])
        .output()
        .expect("Failed to execute extract command");

    assert!(!output.status.success(), "Should fail when chunk size is 0");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("chunk size") || stderr.contains("Chunk size") || stderr.contains("Invalid chunk size"),
        "Error should mention chunk size, got: {}",
        stderr
    );
}

#[cfg(any(feature = "core-cli", feature = "analysis"))]
#[test]
fn test_extract_chunk_overlap_exceeds_size_error() {
    let (_dir, file_path) = create_temp_file();

    let output = Command::new(get_binary_path())
        .args(["extract", "--chunk-size", "10", "--chunk-overlap", "20", &file_path])
        .output()
        .expect("Failed to execute extract command");

    assert!(!output.status.success(), "Should fail when overlap exceeds chunk size");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("overlap") || stderr.contains("Overlap") || stderr.contains("Invalid chunk overlap"),
        "Error should mention overlap constraint, got: {}",
        stderr
    );
}

#[test]
fn test_extract_layout_confidence_out_of_range_error() {
    let (_dir, file_path) = create_temp_file();

    let output = Command::new(get_binary_path())
        .args(["extract", "--layout-confidence", "2.0", &file_path])
        .output()
        .expect("Failed to execute extract command");

    assert!(
        !output.status.success(),
        "Should fail for layout confidence out of range"
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("confidence") || stderr.contains("layout") || stderr.contains("unexpected argument"),
        "Error should mention confidence or layout, got: {}",
        stderr
    );
}

#[test]
fn test_extract_layout_false_with_confidence_error() {
    let (_dir, file_path) = create_temp_file();

    let output = Command::new(get_binary_path())
        .args(["extract", "--no-layout", "--layout-confidence", "0.5", &file_path])
        .output()
        .expect("Failed to execute extract command");

    assert!(
        !output.status.success(),
        "Should fail when --no-layout is combined with --layout-confidence"
    );
}

#[test]
fn test_extract_target_dpi_zero_error() {
    let (_dir, file_path) = create_temp_file();

    let output = Command::new(get_binary_path())
        .args(["extract", "--target-dpi", "0", &file_path])
        .output()
        .expect("Failed to execute extract command");

    assert!(!output.status.success(), "Should fail when target DPI is 0");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("DPI") || stderr.contains("dpi") || stderr.contains("target") || stderr.contains("Invalid"),
        "Error should mention DPI range, got: {}",
        stderr
    );
}

#[test]
fn test_completions_bash_produces_output() {
    let output = Command::new(get_binary_path())
        .args(["completions", "bash"])
        .output()
        .expect("Failed to execute completions command");

    assert!(
        output.status.success(),
        "Completions command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.is_empty(), "Completions output should not be empty");
    assert!(
        stdout.contains("xberg"),
        "Bash completions should reference 'xberg', got: {}",
        &stdout[..stdout.len().min(200)]
    );
}

#[test]
fn test_completions_zsh_produces_output() {
    let output = Command::new(get_binary_path())
        .args(["completions", "zsh"])
        .output()
        .expect("Failed to execute completions command");

    assert!(
        output.status.success(),
        "Completions command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.is_empty(), "Zsh completions output should not be empty");
}

#[test]
fn test_completions_fish_produces_output() {
    let output = Command::new(get_binary_path())
        .args(["completions", "fish"])
        .output()
        .expect("Failed to execute completions command");

    assert!(
        output.status.success(),
        "Completions command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.is_empty(), "Fish completions output should not be empty");
}

#[test]
fn test_embed_help_shows_correct_flags() {
    let output = Command::new(get_binary_path())
        .args(["embed", "--help"])
        .output()
        .expect("Failed to execute embed --help");

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("unrecognized subcommand") || stderr.contains("invalid subcommand") {
            return;
        }
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("--text"),
        "Embed help should show --text flag, got: {}",
        stdout
    );
    assert!(
        stdout.contains("--preset"),
        "Embed help should show --preset flag, got: {}",
        stdout
    );
    assert!(
        stdout.contains("--format"),
        "Embed help should show --format flag, got: {}",
        stdout
    );
    assert!(
        stdout.contains("Generate embeddings"),
        "Embed help should describe embedding generation, got: {}",
        stdout
    );
    assert!(
        !stdout.contains("--plugin"),
        "Embed help should not offer --plugin, got: {}",
        stdout
    );
}

#[cfg(any(feature = "core-cli", feature = "analysis"))]
#[test]
fn test_chunk_help_shows_correct_flags() {
    let output = Command::new(get_binary_path())
        .args(["chunk", "--help"])
        .output()
        .expect("Failed to execute chunk --help");

    assert!(
        output.status.success(),
        "Chunk --help failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("--text"),
        "Chunk help should show --text flag, got: {}",
        stdout
    );
    assert!(
        stdout.contains("--chunk-size"),
        "Chunk help should show --chunk-size flag, got: {}",
        stdout
    );
    assert!(
        stdout.contains("--chunk-overlap"),
        "Chunk help should show --chunk-overlap flag, got: {}",
        stdout
    );
    assert!(
        stdout.contains("--chunker-type"),
        "Chunk help should show --chunker-type flag, got: {}",
        stdout
    );
    assert!(
        stdout.contains("--format"),
        "Chunk help should show --format flag, got: {}",
        stdout
    );
    assert!(
        stdout.contains("Chunk text"),
        "Chunk help should describe text chunking, got: {}",
        stdout
    );
}

// Split for file-too-long (#1567): the module continues below via `include!`,
// not a sibling tests/*_part2.rs file -- Cargo auto-discovers every *.rs file
// directly under tests/ as its own test binary, so a sibling would fail to
// compile on its own and, if it somehow did, run every #[test] in it twice.
// A subdirectory is not auto-discovered. ~keep
include!("commands_test/part2.rs");

/// Run the binary in an empty repository, so no config file of this one is discovered.
fn exit_code_in(directory: &Path, arguments: &[&str]) -> Option<i32> {
    std::fs::create_dir_all(directory.join(".git")).expect("repository marker");
    let output = Command::new(get_binary_path())
        .current_dir(directory)
        .args(arguments)
        .output()
        .expect("failed to execute xberg");
    output.status.code()
}

#[test]
fn should_exit_with_the_documented_code() {
    let directory = tempdir().expect("tempdir");
    let path = directory.path();
    std::fs::write(path.join("good.txt"), "hello\n").expect("write input");
    std::fs::write(path.join("broken.pdf"), b"%PDF-1.7\nbroken").expect("write input");
    std::fs::write(path.join("unknown-key.toml"), "no_such_key = 1\n").expect("write config");

    std::fs::write(path.join("configs.json"), r#"{"good.txt": {"pdf_page_limit": "one"}}"#).expect("write config");

    let cases: [(&[&str], i32); 12] = [
        (&["extract", "good.txt"], 0),
        (&["extract", "broken.pdf"], 1),
        (&["extract", "good.txt", "--nope"], 2),
        (&["batch", "good.txt", "broken.pdf", "--format", "json"], 3),
        (&["batch", "good.txt", "broken.pdf", "--format", "json", "--stream"], 3),
        (&["batch", "good.txt", "broken.pdf", "--format", "text"], 3),
        (&["batch", "good.txt", "broken.pdf", "--format", "toon"], 3),
        (&["batch", "broken.pdf", "--format", "json"], 1),
        (&["extract", "good.txt", "--config", "unknown-key.toml"], 5),
        (&["extract", "good.txt", "--config-json", "{"], 5),
        (&["batch", "good.txt", "--file-configs", "configs.json"], 5),
        (
            &["batch", "good.txt", "--format", "text", "--content-format", "docx"],
            2,
        ),
    ];
    for (arguments, expected) in cases {
        assert_eq!(exit_code_in(path, arguments), Some(expected), "{arguments:?}");
    }
}

#[cfg(feature = "mcp-http")]
#[test]
fn should_exit_5_when_the_mcp_server_refuses_its_settings() {
    let directory = tempdir().expect("tempdir");
    std::fs::create_dir_all(directory.path().join(".git")).expect("repository marker");
    let code = |host: &str, variables: &[(&str, &str)]| {
        Command::new(get_binary_path())
            .current_dir(directory.path())
            .args(["mcp", "--transport", "http", "--host", host, "--port", "0"])
            .env_remove("XBERG_API_TOKEN")
            .env_remove("XBERG_ALLOW_UNAUTHENTICATED")
            .envs(variables.iter().copied())
            .output()
            .expect("failed to execute xberg")
            .status
            .code()
    };

    assert_eq!(code("0.0.0.0", &[]), Some(5));
    assert_eq!(code("127.0.0.1", &[("XBERG_MAX_REQUEST_BODY_BYTES", "lots")]), Some(5));
}

#[cfg(feature = "ocr-surface")]
#[test]
fn should_exit_2_for_a_flag_the_cli_itself_rejects() {
    let directory = tempdir().expect("tempdir");
    std::fs::write(directory.path().join("good.txt"), "hello\n").expect("write input");

    let code = exit_code_in(directory.path(), &["extract", "good.txt", "--ocr-backend", "vlm"]);

    assert_eq!(code, Some(2));
}
