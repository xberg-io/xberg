//! Regression test for issue #4880: a CLI build without OCR support must reject forced-OCR
//! requests instead of silently returning the native text layer.

#![cfg(feature = "ocr-surface")]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const OCR_UNAVAILABLE: &str = "ocr_mode forces OCR, but this build was compiled without OCR support";

fn fixture() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../xberg/tests/fixtures/ocr/scanned_hello.pdf");
    let path = path.to_string_lossy().into_owned();
    assert!(Path::new(&path).is_file(), "tracked scanned PDF fixture: {path}");
    path
}

fn xberg() -> Command {
    Command::new(env!("CARGO_BIN_EXE_xberg"))
}

fn assert_rejected(output: &Output, context: &str) {
    assert!(
        !output.status.success(),
        "{context}: a no-OCR build must reject the request"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(OCR_UNAVAILABLE), "{context}: stderr: {stderr}");
    assert!(
        String::from_utf8_lossy(&output.stdout).is_empty(),
        "{context}: a rejected forced-OCR request must not print a text layer: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn extract_rejects_force_ocr_flag_without_ocr_support() {
    if xberg::ocr_support_compiled() {
        return;
    }
    let output = xberg()
        .args(["extract", &fixture(), "--force-ocr", "true", "--no-config-discovery"])
        .output()
        .expect("run xberg");
    assert_rejected(&output, "--force-ocr true");
}

#[test]
fn extract_rejects_config_json_forced_ocr_without_ocr_support() {
    if xberg::ocr_support_compiled() {
        return;
    }
    for config in [r#"{"force_ocr": true}"#, r#"{"force_ocr_pages": [1]}"#] {
        let output = xberg()
            .args(["extract", &fixture(), "--config-json", config, "--no-config-discovery"])
            .output()
            .expect("run xberg");
        assert_rejected(&output, &format!("--config-json {config}"));
    }
}

#[test]
fn extract_rejects_config_file_force_ocr_without_ocr_support() {
    if xberg::ocr_support_compiled() {
        return;
    }
    let dir = tempfile::tempdir().expect("temporary directory");
    let config_path = dir.path().join("xberg.toml");
    std::fs::write(&config_path, "force_ocr = true\n").expect("write config file");
    let config_path = config_path.to_string_lossy().into_owned();
    let output = xberg()
        .args(["extract", &fixture(), "--config", &config_path])
        .output()
        .expect("run xberg");
    assert_rejected(&output, "config file force_ocr = true");
}

#[test]
fn extract_allows_force_ocr_false_without_ocr_support() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let note = dir.path().join("note.txt");
    std::fs::write(&note, "hello from native text\n").expect("write text fixture");
    let note = note.to_string_lossy().into_owned();
    let output = xberg()
        .args(["extract", &note, "--force-ocr", "false", "--no-config-discovery"])
        .output()
        .expect("run xberg");
    assert!(
        output.status.success(),
        "--force-ocr false must not force OCR: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("hello from native text"), "stdout: {stdout}");
}

#[test]
fn extract_rejects_forced_ocr_on_stdin_without_ocr_support() {
    if xberg::ocr_support_compiled() {
        return;
    }
    let mut child = xberg()
        .args(["extract", "--stdin", "--force-ocr", "true", "--no-config-discovery"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn xberg");
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(b"hello")
        .expect("write stdin");
    let output = child.wait_with_output().expect("wait for xberg");
    assert_rejected(&output, "--stdin --force-ocr true");
}

#[test]
fn batch_rejects_per_file_forced_ocr_without_ocr_support() {
    if xberg::ocr_support_compiled() {
        return;
    }
    let fixture = fixture();
    for overrides in [
        serde_json::json!({"force_ocr_pages": [1]}),
        serde_json::json!({"ocr_mode": {"mode": "force"}}),
    ] {
        let dir = tempfile::tempdir().expect("temporary directory");
        let file_configs_path = dir.path().join("file_configs.json");
        let mut map = serde_json::Map::new();
        map.insert(fixture.clone(), overrides.clone());
        std::fs::write(
            &file_configs_path,
            serde_json::to_string(&map).expect("serialize file configs"),
        )
        .expect("write file configs");
        let file_configs_path = file_configs_path.to_string_lossy().into_owned();

        let output = xberg()
            .args([
                "batch",
                &fixture,
                "--file-configs",
                &file_configs_path,
                "--no-config-discovery",
            ])
            .output()
            .expect("run xberg");
        assert!(
            !output.status.success(),
            "per-file {overrides} must reject forced OCR in a no-OCR build"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(OCR_UNAVAILABLE),
            "per-file {overrides}: stderr: {stderr}"
        );
    }
}
