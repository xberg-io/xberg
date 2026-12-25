//! How `serve`, `mcp` and the other commands treat the config file they load.

use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// Run the binary in `directory`, which is marked as a repository root so discovery stops there.
fn run_in(directory: &Path, arguments: &[&str]) -> Output {
    fs::create_dir_all(directory.join(".git")).expect("repository marker");
    Command::new(env!("CARGO_BIN_EXE_xberg"))
        .current_dir(directory)
        .args(arguments)
        .stdin(Stdio::null())
        .env("NO_COLOR", "1")
        .env_remove("RUST_LOG")
        .env_remove("XBERG_API_TOKEN")
        .env_remove("XBERG_ALLOW_UNAUTHENTICATED")
        .output()
        .expect("run xberg")
}

/// Assert that the command stopped because the discovered `xberg.toml` has `table`.
#[cfg(any(feature = "api", feature = "mcp"))]
fn assert_refused_for_table(output: &Output, table: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(5), "{stderr}");
    let expected = format!("has a [{table}] table, which is read only from a file passed with --config");
    assert!(stderr.contains(&expected), "{stderr}");
    assert!(stderr.contains("xberg.toml"), "{stderr}");
}

#[cfg(feature = "mcp")]
#[test]
fn should_stop_mcp_when_the_discovered_file_sets_mcp_roots() {
    let directory = tempfile::tempdir().expect("tempdir");
    fs::write(
        directory.path().join("xberg.toml"),
        "[mcp]\nroots = [\"/srv/documents\"]\n",
    )
    .expect("write config");

    let output = run_in(directory.path(), &["mcp"]);

    assert_refused_for_table(&output, "mcp");
}

// The non-loopback host without a token makes `serve` exit instead of listening if the
// file is accepted. ~keep
#[cfg(feature = "api")]
#[test]
fn should_stop_serve_when_the_discovered_file_sets_server_settings() {
    let directory = tempfile::tempdir().expect("tempdir");
    fs::write(
        directory.path().join("xberg.toml"),
        "[server]\ncors_origins = [\"https://app.example.com\"]\n",
    )
    .expect("write config");

    let output = run_in(directory.path(), &["serve", "--host", "0.0.0.0"]);

    assert_refused_for_table(&output, "server");
}

#[cfg(feature = "api")]
#[test]
fn should_fail_doctor_when_the_discovered_file_sets_server_settings() {
    let directory = tempfile::tempdir().expect("tempdir");
    fs::write(directory.path().join("xberg.toml"), "[server]\nport = 9000\n").expect("write config");

    let output = run_in(directory.path(), &["doctor", "--format", "json"]);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(5), "{stderr}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("doctor prints JSON");
    let check = report["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .find(|check| check["name"] == "server.config")
        .expect("a server.config check");
    assert_eq!(check["status"], "fail");
    let message = check["message"].as_str().expect("message");
    assert!(
        message.contains("has a [server] table, which is read only from a file passed with --config"),
        "{message}"
    );
}

/// Assert that the discovered file was loaded and the command then failed with `later_error`,
/// which it reaches only after accepting the file.
#[cfg(any(feature = "api", feature = "mcp"))]
fn assert_discovered_file_accepted(output: &Output, later_error: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Loaded extraction config"), "{stderr}");
    assert!(stderr.contains(later_error), "{stderr}");
    assert!(
        !stderr.contains("which is read only from a file passed with"),
        "{stderr}"
    );
}

// The closed stdin ends the MCP server as soon as it starts. ~keep
#[cfg(feature = "mcp")]
#[test]
fn should_start_mcp_when_the_discovered_file_only_sets_server_settings() {
    let directory = tempfile::tempdir().expect("tempdir");
    fs::write(
        directory.path().join("xberg.toml"),
        "[server]\ncors_origins = [\"https://app.example.com\"]\n",
    )
    .expect("write config");

    let output = run_in(directory.path(), &["mcp"]);

    assert_discovered_file_accepted(&output, "Failed to start MCP server");
}

// The non-loopback host without a token makes `serve` exit instead of listening. ~keep
#[cfg(feature = "api")]
#[test]
fn should_start_serve_when_the_discovered_file_only_sets_mcp_settings() {
    let directory = tempfile::tempdir().expect("tempdir");
    fs::write(
        directory.path().join("xberg.toml"),
        "[mcp]\nroots = [\"/srv/documents\"]\n",
    )
    .expect("write config");

    let output = run_in(directory.path(), &["serve", "--host", "0.0.0.0"]);

    assert_discovered_file_accepted(&output, "Refusing to bind 0.0.0.0 without authentication");
    assert_eq!(output.status.code(), Some(5));
}

#[test]
fn should_log_the_path_of_the_named_config_file() {
    let directory = tempfile::tempdir().expect("tempdir");
    let config = directory.path().join("named.toml");
    fs::write(&config, "use_cache = false\n").expect("write config");
    fs::write(directory.path().join("input.txt"), "hello\n").expect("write input");
    let config = config.to_str().expect("UTF-8 path");

    let output = run_in(directory.path(), &["extract", "input.txt", "--config", config]);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let line = stderr
        .lines()
        .find(|line| line.contains("Loaded extraction config"))
        .unwrap_or_else(|| panic!("no load line in {stderr}"));
    assert!(line.ends_with(&format!("path={config}")), "{line}");
}
