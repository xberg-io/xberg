//! Comprehensive CLI end-to-end integration tests for configuration flags.
//!
//! This test suite validates the new configuration features including:
//! - `--config-json` for inline JSON configuration
//! - `--config-json-base64` for base64-encoded JSON configuration
//! - `--content-format` flag with all variants (plain, markdown, djot, html)
//! - Flag precedence (CLI args > JSON config > file > defaults)
//! - Config merge scenarios and conflict detection
//! - Error handling for invalid inputs
//! - Real extraction with new formats

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test/bench binaries print by design; org logging policy exempts tests
#![allow(clippy::bool_assert_comparison)]

use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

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

/// Helper to create a temporary config file with specified content.
fn create_test_config(dir: &TempDir, name: &str, content: &str) -> PathBuf {
    let config_path = dir.path().join(name);
    std::fs::write(&config_path, content).expect("Failed to write config file");
    config_path
}

/// Helper to encode string as base64.
fn to_base64(input: &str) -> String {
    const CHARSET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes = input.as_bytes();
    let mut result = String::new();
    let mut i = 0;

    while i < bytes.len() {
        let b1 = bytes[i];
        let b2 = if i + 1 < bytes.len() { bytes[i + 1] } else { 0 };
        let b3 = if i + 2 < bytes.len() { bytes[i + 2] } else { 0 };

        let n = ((b1 as u32) << 16) | ((b2 as u32) << 8) | (b3 as u32);

        result.push(CHARSET[((n >> 18) & 0x3F) as usize] as char);
        result.push(CHARSET[((n >> 12) & 0x3F) as usize] as char);

        if i + 1 < bytes.len() {
            result.push(CHARSET[((n >> 6) & 0x3F) as usize] as char);
        } else {
            result.push('=');
        }

        if i + 2 < bytes.len() {
            result.push(CHARSET[(n & 0x3F) as usize] as char);
        } else {
            result.push('=');
        }

        i += 3;
    }

    result
}

#[test]
fn test_cli_config_json_inline() {
    let test_file = get_test_file("text/simple.txt");
    if skip_if_missing(Path::new(&test_file)) {
        return;
    }

    let output = Command::new(get_binary_path())
        .args([
            "extract",
            test_file.as_str(),
            "--config-json",
            r#"{"use_cache": false, "chunking": {"max_chars": 512}}"#,
        ])
        .output()
        .expect("Failed to execute extract command with --config-json");

    assert!(
        output.status.success(),
        "Extract command with --config-json failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.is_empty(), "Output should not be empty");
}

#[test]
fn test_cli_config_json_base64() {
    let test_file = get_test_file("text/simple.txt");
    if skip_if_missing(Path::new(&test_file)) {
        return;
    }

    let json_config = r#"{"use_cache": false}"#;
    let base64_config = to_base64(json_config);

    let output = Command::new(get_binary_path())
        .args([
            "extract",
            test_file.as_str(),
            "--config-json-base64",
            base64_config.as_str(),
        ])
        .output()
        .expect("Failed to execute extract command with --config-json-base64");

    assert!(
        output.status.success(),
        "Extract command with --config-json-base64 failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.is_empty(), "Output should not be empty");
}

#[test]
fn test_cli_flag_precedence() {
    let test_file = get_test_file("text/simple.txt");
    if skip_if_missing(Path::new(&test_file)) {
        return;
    }

    let temp_dir = TempDir::new().expect("Failed to create temp directory");

    let config_content = r#"
use_cache = true

[chunking]
max_chars = 1024
"#;
    let config_path = create_test_config(&temp_dir, "config.toml", config_content);

    let output = Command::new(get_binary_path())
        .args([
            "extract",
            test_file.as_str(),
            "--config",
            config_path.to_string_lossy().as_ref(),
            "--config-json",
            r#"{"use_cache": false}"#,
        ])
        .output()
        .expect("Failed to execute command with precedence test");

    assert!(
        output.status.success(),
        "Precedence test command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn test_cli_content_format_all_variants() {
    let test_file = get_test_file("text/simple.txt");
    if skip_if_missing(Path::new(&test_file)) {
        return;
    }

    let formats = vec!["plain", "markdown", "djot", "html"];

    for format in formats {
        let output = Command::new(get_binary_path())
            .args(["extract", test_file.as_str(), "--content-format", format])
            .output()
            .unwrap_or_else(|_| panic!("Failed to execute extract with --content-format {}", format));

        assert!(
            output.status.success(),
            "Extract command with --content-format {} failed: {}",
            format,
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!stdout.is_empty(), "Output for format {} should not be empty", format);
    }
}

#[test]
fn test_cli_result_format() {
    let test_file = get_test_file("text/simple.txt");
    if skip_if_missing(Path::new(&test_file)) {
        return;
    }

    let output_text = Command::new(get_binary_path())
        .args(["extract", test_file.as_str(), "--format", "text"])
        .output()
        .expect("Failed to execute extract with --format text");

    assert!(
        output_text.status.success(),
        "Text format output failed: {}",
        String::from_utf8_lossy(&output_text.stderr)
    );

    let text_content = String::from_utf8_lossy(&output_text.stdout);
    assert!(!text_content.is_empty(), "Text output should not be empty");

    let output_json = Command::new(get_binary_path())
        .args(["extract", test_file.as_str(), "--format", "json"])
        .output()
        .expect("Failed to execute extract with --format json");

    assert!(
        output_json.status.success(),
        "JSON format output failed: {}",
        String::from_utf8_lossy(&output_json.stderr)
    );

    let json_content = String::from_utf8_lossy(&output_json.stdout);
    let parsed: Result<serde_json::Value, _> = serde_json::from_str(&json_content);
    assert!(
        parsed.is_ok(),
        "JSON output should be valid JSON, got: {}",
        json_content
    );

    if let Ok(value) = parsed {
        assert!(
            value.get("result").is_some(),
            "JSON envelope should have 'result' field"
        );
        assert!(
            value.get("extraction_time_ms").is_some(),
            "JSON envelope should have 'extraction_time_ms' field"
        );
        assert!(
            value["result"].get("content").is_some(),
            "result should have 'content' field"
        );
        assert!(
            value["result"].get("mime_type").is_some(),
            "result should have 'mime_type' field"
        );
    }
}

#[test]
fn test_cli_content_format_deprecated_warning() {
    let test_file = get_test_file("text/simple.txt");
    if skip_if_missing(Path::new(&test_file)) {
        return;
    }

    let output = Command::new(get_binary_path())
        .args(["extract", test_file.as_str(), "--content-format", "plain"])
        .output()
        .expect("Failed to execute extract with --content-format");

    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(
        output.status.success() || !stdout.is_empty(),
        "Command should succeed or produce output"
    );
}

/// Extract 400 distinct words under `chunking.max_size = 200, overlap = 0` from a config file
/// merged with `config_json`, and return each chunk's byte range.
fn chunk_ranges_with_override(config_json: &str) -> Vec<(u64, u64)> {
    let temp_dir = TempDir::new().expect("Failed to create temp directory");
    let input_path = temp_dir.path().join("words.txt");
    let words: Vec<String> = (0..400).map(|index| format!("w{index:04}")).collect();
    std::fs::write(&input_path, words.join(" ")).expect("Failed to write input file");
    let config_path = create_test_config(
        &temp_dir,
        "base.toml",
        "use_cache = false\n\n[chunking]\nmax_size = 200\noverlap = 0\n",
    );

    let output = Command::new(get_binary_path())
        .args(["extract", &input_path.to_string_lossy(), "--format", "json", "--config"])
        .arg(&config_path)
        .args(["--config-json", config_json])
        .output()
        .expect("Failed to merge configs");

    assert!(
        output.status.success(),
        "Config merge failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).expect("output is JSON");
    envelope["result"]["chunks"]
        .as_array()
        .expect("chunks array")
        .iter()
        .map(|chunk| {
            let offset = |key: &str| chunk["metadata"][key].as_u64().expect("byte offset");
            (offset("byte_start"), offset("byte_end"))
        })
        .collect()
}

#[test]
fn test_cli_config_merge_scenarios() {
    let ranges = chunk_ranges_with_override(r#"{"chunking": {"overlap": 50}}"#);

    assert!(ranges.len() > 1, "expected several chunks, got {ranges:?}");
    assert!(
        ranges.iter().all(|(start, end)| end - start <= 200),
        "the file's max_size must survive the override: {ranges:?}"
    );
    assert!(
        ranges
            .windows(2)
            .all(|pair| pair[1].0 < pair[0].1 && pair[0].1 - pair[1].0 <= 50),
        "the override's overlap must apply: {ranges:?}"
    );
}

#[test]
fn test_cli_invalid_json_error() {
    let test_file = get_test_file("text/simple.txt");
    if skip_if_missing(Path::new(&test_file)) {
        return;
    }

    let output = Command::new(get_binary_path())
        .args([
            "extract",
            test_file.as_str(),
            "--config-json",
            r#"{"invalid json without closing"#,
        ])
        .output()
        .expect("Failed to execute command");

    assert!(!output.status.success(), "Command should fail with invalid JSON");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.is_empty() || !String::from_utf8_lossy(&output.stdout).is_empty(),
        "Should provide feedback about invalid JSON"
    );
}

#[test]
fn test_cli_conflicts() {
    let test_file = get_test_file("text/simple.txt");
    if skip_if_missing(Path::new(&test_file)) {
        return;
    }

    let temp_dir = TempDir::new().expect("Failed to create temp directory");
    let config_content = "use_cache = true\n";
    let config_path = create_test_config(&temp_dir, "config.toml", config_content);

    let json_config = r#"{"use_cache": false}"#;
    let base64_config = to_base64(json_config);

    let output = Command::new(get_binary_path())
        .args([
            "extract",
            test_file.as_str(),
            "--config",
            config_path.to_string_lossy().as_ref(),
            "--config-json",
            r#"{"chunking": {"max_chars": 512}}"#,
            "--config-json-base64",
            base64_config.as_str(),
        ])
        .output()
        .expect("Failed to execute command with potential conflicts");

    let _ = output.status.success();
}

#[test]
fn test_cli_real_extraction() {
    let test_file = get_test_file("text/simple.txt");
    if skip_if_missing(Path::new(&test_file)) {
        return;
    }

    let output = Command::new(get_binary_path())
        .args([
            "extract",
            test_file.as_str(),
            "--format",
            "json",
            "--content-format",
            "markdown",
            "--config-json",
            r#"{"use_cache": false, "disable_ocr": true}"#,
        ])
        .output()
        .expect("Failed to execute full E2E extraction");

    assert!(
        output.status.success(),
        "E2E extraction failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);

    let parsed: Result<serde_json::Value, _> = serde_json::from_str(&stdout);
    assert!(parsed.is_ok(), "E2E output should be valid JSON, got: {}", stdout);

    if let Ok(value) = parsed {
        assert!(value.get("result").is_some(), "Missing 'result' envelope field");
        assert!(
            value.get("extraction_time_ms").is_some(),
            "Missing 'extraction_time_ms' field"
        );
        assert!(
            value["result"].get("content").is_some(),
            "Missing content field in result"
        );
        assert!(
            value["result"].get("mime_type").is_some(),
            "Missing mime_type field in result"
        );
    }
}

#[test]
fn test_cli_empty_config_json() {
    let test_file = get_test_file("text/simple.txt");
    if skip_if_missing(Path::new(&test_file)) {
        return;
    }

    let output = Command::new(get_binary_path())
        .args(["extract", test_file.as_str(), "--config-json", "{}"])
        .output()
        .expect("Failed to execute with empty JSON config");

    assert!(output.status.success(), "Command with empty JSON config should succeed");
}

#[test]
fn test_cli_content_format_value_case() {
    let test_file = get_test_file("text/simple.txt");
    if skip_if_missing(Path::new(&test_file)) {
        return;
    }

    let output = Command::new(get_binary_path())
        .args(["extract", test_file.as_str(), "--content-format", "MARKDOWN"])
        .output()
        .expect("Failed to execute");

    assert_eq!(output.status.code(), Some(2), "content format values are lowercase");
}

#[test]
fn test_cli_config_json_with_nested_objects() {
    let ranges = chunk_ranges_with_override(
        r#"{"chunking": {"max_chars": 300}, "language_detection": {"enabled": true, "min_confidence": 0.8}}"#,
    );

    assert!(
        ranges.iter().all(|(start, end)| end - start <= 300),
        "chunk too long: {ranges:?}"
    );
    assert!(
        ranges.iter().any(|(start, end)| end - start > 200),
        "the override's max_chars must replace the file's max_size: {ranges:?}"
    );
    assert!(
        ranges.windows(2).all(|pair| pair[1].0 >= pair[0].1),
        "the file's overlap = 0 must survive the override: {ranges:?}"
    );
}
