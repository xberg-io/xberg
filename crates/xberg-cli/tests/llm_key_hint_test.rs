//! `extract` and `batch` name every source of a missing LLM key.

#![cfg(feature = "liter-llm")]

use std::fs;
use std::process::{Command, Stdio};

const CONFIG: &str = r#"{"use_cache":false,"structured_extraction":{"schema":{"type":"object","properties":{}},"llm":{"model":"openai/gpt-4o-mini"}}}"#;

/// Run `command` on a text file with an LLM stage and no key, and return its JSON output.
fn run_without_a_key(command: &str) -> String {
    let directory = tempfile::tempdir().expect("tempdir");
    fs::write(directory.path().join("doc.txt"), "Invoice 42").expect("write input");
    let output = Command::new(env!("CARGO_BIN_EXE_xberg"))
        .current_dir(directory.path())
        .args([
            command,
            "doc.txt",
            "--no-config-discovery",
            "--format",
            "json",
            "--config-json",
            CONFIG,
        ])
        .stdin(Stdio::null())
        .env_remove("OPENAI_API_KEY")
        .env_remove("XBERG_LLM_API_KEY")
        .env_remove("XBERG_LLM_MODEL")
        .env_remove("XBERG_LLM_BASE_URL")
        .output()
        .expect("run xberg");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    String::from_utf8(output.stdout).expect("UTF-8 output")
}

fn assert_names_every_key_source(command: &str) {
    let stdout = run_without_a_key(command);
    assert!(stdout.contains("Structured extraction failed"), "{stdout}");
    for source in ["OPENAI_API_KEY", "XBERG_LLM_API_KEY", "--api-key-file"] {
        assert!(stdout.contains(source), "{source} is missing from: {stdout}");
    }
}

#[test]
fn a_missing_llm_key_warning_of_extract_names_every_key_source() {
    assert_names_every_key_source("extract");
}

#[test]
fn a_missing_llm_key_warning_of_batch_names_every_key_source() {
    assert_names_every_key_source("batch");
}
