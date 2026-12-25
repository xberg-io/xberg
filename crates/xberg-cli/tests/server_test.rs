//! Integration tests for server commands (serve and mcp).

#[cfg(not(coverage))]
use std::path::PathBuf;
#[cfg(not(coverage))]
use std::process::{Command, Stdio};
#[cfg(not(coverage))]
use std::thread;
#[cfg(not(coverage))]
use std::time::Duration;

/// Resolves the target directory used by these tests' explicit `cargo build` invocations.
///
/// These tests rebuild the binary with `--features all` (a superset of the default features
/// this test target itself is compiled with, needed for the `serve`/`mcp` subcommands), so
/// `env!("CARGO_BIN_EXE_xberg")` cannot be used here — it points at the default-feature binary.
/// `CARGO_TARGET_DIR`, when set (the standing workaround for concurrent-agent target-dir
/// contention in this repo), is honored so the rebuilt binary is found where cargo actually
/// placed it.
#[cfg(not(coverage))]
fn target_dir() -> PathBuf {
    std::env::var("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"))
}

#[cfg(not(coverage))]
fn xberg_debug_binary() -> PathBuf {
    target_dir().join("debug").join("xberg")
}

#[cfg(not(coverage))]
#[test]
#[ignore = "builds the CLI with all features and starts a server on fixed port 18000"]
fn test_serve_command_starts() {
    let status = Command::new("cargo")
        .args(["build", "--bin", "xberg", "--features", "all"])
        .status()
        .expect("Failed to build binary");

    assert!(status.success(), "Failed to build xberg binary");

    let mut child = Command::new(xberg_debug_binary())
        .args(["serve", "-H", "127.0.0.1", "-p", "18000"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Failed to start server");

    thread::sleep(Duration::from_secs(3));

    let mut health_response = ureq::get("http://127.0.0.1:18000/health")
        .call()
        .expect("Failed to call health endpoint");

    assert_eq!(health_response.status(), 200);

    let health_json: serde_json::Value = health_response
        .body_mut()
        .read_json()
        .expect("Failed to parse health response");

    assert_eq!(health_json["status"], "healthy");
    assert!(health_json["version"].is_string());

    let mut version_response = ureq::get("http://127.0.0.1:18000/v2/version")
        .call()
        .expect("Failed to call version endpoint");

    assert_eq!(version_response.status(), 200);

    let version_json: serde_json::Value = version_response
        .body_mut()
        .read_json()
        .expect("Failed to parse version response");

    assert_eq!(version_json["version"], env!("CARGO_PKG_VERSION"));

    child.kill().expect("Failed to kill server");
    child.wait().expect("Failed to wait for server");
}

#[cfg(not(coverage))]
#[test]
#[ignore = "needs a prebuilt xberg binary and starts a server on fixed port 18001"]
fn test_serve_command_with_config() {
    use std::fs;

    let config_content = r#"
use_cache = true
enable_quality_processing = true

[ocr]
backend = "tesseract"
language = "eng"
"#;

    fs::write("test_config.toml", config_content).expect("Failed to write test config");

    let mut child = Command::new(xberg_debug_binary())
        .args(["serve", "-H", "127.0.0.1", "-p", "18001", "-c", "test_config.toml"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Failed to start server");

    thread::sleep(Duration::from_secs(3));

    let health_response = ureq::get("http://127.0.0.1:18001/health").call();

    assert!(health_response.is_ok(), "Server should be running with custom config");

    child.kill().expect("Failed to kill server");
    child.wait().expect("Failed to wait for server");

    fs::remove_file("test_config.toml").ok();
}

#[cfg(not(coverage))]
#[test]
fn test_serve_command_help() {
    let build_status = Command::new("cargo")
        .args(["build", "--bin", "xberg", "--features", "all"])
        .status()
        .expect("Failed to build binary");

    assert!(build_status.success(), "Failed to build xberg binary");

    let output = Command::new(xberg_debug_binary())
        .args(["serve", "--help"])
        .output()
        .expect("Failed to execute command");

    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Start the API server"));
    assert!(stdout.contains("--host"));
    assert!(stdout.contains("--port"));
    assert!(stdout.contains("--config"));
    assert!(stdout.contains("--warm"));
}

#[cfg(not(coverage))]
#[test]
fn test_mcp_command_help() {
    let build_status = Command::new("cargo")
        .args(["build", "--bin", "xberg", "--features", "all"])
        .status()
        .expect("Failed to build binary");

    assert!(build_status.success(), "Failed to build xberg binary");

    let output = Command::new(xberg_debug_binary())
        .args(["mcp", "--help"])
        .output()
        .expect("Failed to execute command");

    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Start the MCP (Model Context Protocol) server"));
    assert!(stdout.contains("--config"));
}

#[cfg(not(coverage))]
fn ensure_serve_binary() {
    use std::sync::OnceLock;

    static BUILD: OnceLock<()> = OnceLock::new();
    BUILD.get_or_init(|| {
        let status = Command::new("cargo")
            .args(["build", "--bin", "xberg", "--no-default-features", "--features", "api"])
            .status()
            .expect("Failed to build xberg binary");
        assert!(status.success(), "Failed to build xberg binary");
    });
}

#[cfg(not(coverage))]
fn free_loopback_port() -> u16 {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind an ephemeral loopback port");
    listener.local_addr().expect("ephemeral port address").port()
}

#[cfg(not(coverage))]
fn wait_for_exit(
    mut child: std::process::Child,
    output_paths: (&std::path::Path, &std::path::Path),
    label: &str,
) -> std::process::ExitStatus {
    let started = std::time::Instant::now();
    loop {
        if let Some(status) = child.try_wait().expect("poll child process") {
            return status;
        }
        if started.elapsed() >= Duration::from_secs(15) {
            child.kill().ok();
            child.wait().ok();
            let stdout = std::fs::read_to_string(output_paths.0).unwrap_or_default();
            let stderr = std::fs::read_to_string(output_paths.1).unwrap_or_default();
            panic!("{label} did not exit within 15s\nstdout:\n{stdout}\nstderr:\n{stderr}");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// `serve --warm` reaches startup and overrides an invalid `XBERG_WARM`; an empty value disables
/// warming so `/ready` opens immediately.
#[cfg(not(coverage))]
#[test]
fn test_serve_command_warm_flag_overrides_invalid_env_and_opens_ready() {
    ensure_serve_binary();
    let dir = tempfile::tempdir().expect("temp dir");
    let (stdout_path, stderr_path) = (dir.path().join("stdout"), dir.path().join("stderr"));
    let port = free_loopback_port();
    let mut child = Command::new(xberg_debug_binary())
        .current_dir(dir.path())
        .env("XBERG_WARM", "not-a-model-family")
        .args(["serve", "-H", "127.0.0.1", "-p", &port.to_string(), "--warm", ""])
        .stdout(Stdio::from(
            std::fs::File::create(&stdout_path).expect("capture stdout"),
        ))
        .stderr(Stdio::from(
            std::fs::File::create(&stderr_path).expect("capture stderr"),
        ))
        .spawn()
        .expect("Failed to start server");

    let ready_url = format!("http://127.0.0.1:{port}/ready");
    let started = std::time::Instant::now();
    loop {
        if let Some(status) = child.try_wait().expect("poll server") {
            let stdout = std::fs::read_to_string(&stdout_path).unwrap_or_default();
            let stderr = std::fs::read_to_string(&stderr_path).unwrap_or_default();
            panic!("serve exited before /ready ({status})\nstdout:\n{stdout}\nstderr:\n{stderr}");
        }
        if let Ok(response) = ureq::get(&ready_url).call()
            && response.status() == 200
        {
            let mut response = response;
            let body: serde_json::Value = response.body_mut().read_json().expect("parse /ready body");
            assert_eq!(body["status"], "ready");
            break;
        }
        if started.elapsed() >= Duration::from_secs(30) {
            child.kill().ok();
            child.wait().ok();
            let stdout = std::fs::read_to_string(&stdout_path).unwrap_or_default();
            let stderr = std::fs::read_to_string(&stderr_path).unwrap_or_default();
            panic!("serve never reported /ready 200\nstdout:\n{stdout}\nstderr:\n{stderr}");
        }
        thread::sleep(Duration::from_millis(50));
    }

    child.kill().expect("Failed to kill server");
    child.wait().expect("Failed to wait for server");
}

#[cfg(not(coverage))]
#[test]
fn test_serve_command_invalid_warm_names_the_flag() {
    ensure_serve_binary();
    let dir = tempfile::tempdir().expect("temp dir");
    let (stdout_path, stderr_path) = (dir.path().join("stdout"), dir.path().join("stderr"));
    let port = free_loopback_port();
    let child = Command::new(xberg_debug_binary())
        .current_dir(dir.path())
        .env_remove("XBERG_WARM")
        .args([
            "serve",
            "-H",
            "127.0.0.1",
            "-p",
            &port.to_string(),
            "--warm",
            "unknown-family",
        ])
        .stdout(Stdio::from(
            std::fs::File::create(&stdout_path).expect("capture stdout"),
        ))
        .stderr(Stdio::from(
            std::fs::File::create(&stderr_path).expect("capture stderr"),
        ))
        .spawn()
        .expect("Failed to start server");

    let status = wait_for_exit(
        child,
        (stdout_path.as_path(), stderr_path.as_path()),
        "serve --warm unknown-family",
    );
    assert_eq!(status.code(), Some(2), "an invalid --warm value is a usage error");
    let stdout = std::fs::read_to_string(&stdout_path).unwrap_or_default();
    let stderr = std::fs::read_to_string(&stderr_path).unwrap_or_default();
    let output = format!("{stdout}\n{stderr}");
    assert!(
        output.contains("--warm: unknown model family 'unknown-family'"),
        "the validation error must name --warm, got:\n{output}"
    );
    assert!(
        !output.contains("server.warm (XBERG_WARM)"),
        "the CLI value must win over the environment, got:\n{output}"
    );
}

/// `[server]` of a `--config` file sets the port, `localhost` is accepted as the bind host, and
/// `--host` wins over the file.
#[cfg(not(coverage))]
#[test]
fn test_serve_command_reads_the_server_table_of_the_named_config_file() {
    ensure_serve_binary();
    let dir = tempfile::tempdir().expect("temp dir");
    let port = free_loopback_port();
    let config = dir.path().join("named.toml");
    std::fs::write(&config, format!("[server]\nhost = \"192.0.2.1\"\nport = {port}\n")).expect("write config");
    let stderr_path = dir.path().join("stderr");
    let mut child = Command::new(xberg_debug_binary())
        .current_dir(dir.path())
        .env_remove("XBERG_HOST")
        .env_remove("XBERG_PORT")
        .env_remove("XBERG_WARM")
        .arg("serve")
        .args(["--host", "localhost", "--config"])
        .arg(&config)
        .stdout(Stdio::null())
        .stderr(Stdio::from(
            std::fs::File::create(&stderr_path).expect("capture stderr"),
        ))
        .spawn()
        .expect("Failed to start server");

    let health_url = format!("http://localhost:{port}/health");
    let started = std::time::Instant::now();
    loop {
        if let Some(status) = child.try_wait().expect("poll server") {
            let stderr = std::fs::read_to_string(&stderr_path).unwrap_or_default();
            panic!("serve exited before /health ({status})\n{stderr}");
        }
        if let Ok(response) = ureq::get(&health_url).call()
            && response.status() == 200
        {
            break;
        }
        if started.elapsed() >= Duration::from_secs(30) {
            child.kill().ok();
            child.wait().ok();
            let stderr = std::fs::read_to_string(&stderr_path).unwrap_or_default();
            panic!("serve never answered /health on the configured port\n{stderr}");
        }
        thread::sleep(Duration::from_millis(50));
    }

    child.kill().expect("Failed to kill server");
    child.wait().expect("Failed to wait for server");
}
