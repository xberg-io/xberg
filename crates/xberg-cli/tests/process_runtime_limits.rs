//! Each command that loads a config hands its concurrency limits to the process.
//!
//! A limit of zero in a config file or inline JSON is refused only by `xberg::configure_runtime`,
//! so the refusal shows that the command called it.

use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::{TempDir, tempdir};

const INPUT: &str = "input.txt";
/// The documented exit code of an invalid config file or inline config.
const INVALID_CONFIG: i32 = 5;
const ZERO_THREADS_JSON: &str = r#"{"concurrency":{"max_threads":0}}"#;

fn workspace() -> TempDir {
    let dir = tempdir().expect("temporary directory");
    fs::write(dir.path().join(INPUT), "process runtime limits").expect("write the input");
    dir
}

fn workspace_with_zero_threads_file() -> TempDir {
    let dir = workspace();
    fs::write(dir.path().join("xberg.toml"), "[concurrency]\nmax_threads = 0\n").expect("write the config");
    dir
}

/// Run the binary and kill it if it is still running at the deadline, which a server that
/// accepted the limits would be.
fn run(dir: &Path, args: &[&str]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_xberg"))
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start xberg");
    let deadline = Instant::now() + Duration::from_secs(60);
    while child.try_wait().expect("poll xberg").is_none() {
        if Instant::now() >= deadline {
            child.kill().expect("kill xberg");
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output().expect("collect the output of xberg")
}

fn assert_limits_refused(dir: &TempDir, args: &[&str]) {
    let output = run(dir.path(), args);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(output.status.code(), Some(INVALID_CONFIG), "{args:?}: {stderr}");
    assert!(stderr.contains("max_threads must be at least 1"), "{args:?}: {stderr}");
}

#[test]
fn extract_applies_the_limits_of_inline_json() {
    assert_limits_refused(
        &workspace(),
        &[
            "extract",
            INPUT,
            "--no-config-discovery",
            "--config-json",
            ZERO_THREADS_JSON,
        ],
    );
}

#[test]
fn batch_applies_the_limits_of_inline_json() {
    assert_limits_refused(
        &workspace(),
        &[
            "batch",
            INPUT,
            "--no-config-discovery",
            "--config-json",
            ZERO_THREADS_JSON,
        ],
    );
}

#[test]
fn extract_applies_the_limits_of_a_discovered_file() {
    assert_limits_refused(&workspace_with_zero_threads_file(), &["extract", INPUT]);
}

#[test]
fn doctor_applies_the_limits_of_a_discovered_file() {
    assert_limits_refused(&workspace_with_zero_threads_file(), &["doctor"]);
}

#[cfg(feature = "core-cli")]
#[test]
fn chunk_applies_the_limits_of_a_discovered_file() {
    assert_limits_refused(&workspace_with_zero_threads_file(), &["chunk", "--text", "some text"]);
}

#[cfg(feature = "tree-sitter")]
#[test]
fn tree_sitter_download_applies_the_limits_of_a_discovered_file() {
    assert_limits_refused(
        &workspace_with_zero_threads_file(),
        &["tree-sitter", "download", "--from-config"],
    );
}

#[cfg(feature = "api")]
#[test]
fn serve_applies_the_limits_of_a_config_file() {
    assert_limits_refused(
        &workspace_with_zero_threads_file(),
        &["serve", "--config", "xberg.toml", "--port", "0"],
    );
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_applies_the_limits_of_a_config_file() {
    assert_limits_refused(&workspace_with_zero_threads_file(), &["mcp", "--config", "xberg.toml"]);
}
