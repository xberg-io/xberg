//! `cache stats` and `cache clear` without `--cache-dir` act on the directory results are cached in.

use std::path::Path;
use std::process::Command;
use tempfile::tempdir;

fn run_cache(command: &str, cache: &Path, cwd: &Path) -> serde_json::Value {
    let output = Command::new(env!("CARGO_BIN_EXE_xberg"))
        .args(["cache", command, "--format", "json"])
        .env("XBERG_CACHE_DIR", cache)
        .current_dir(cwd)
        .output()
        .expect("failed to run xberg cache");
    assert!(
        output.status.success(),
        "cache {command} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("cache stdout must be JSON")
}

#[test]
fn cache_stats_and_clear_default_to_the_xberg_cache_directory() {
    let cache = tempdir().unwrap();
    let cwd = tempdir().unwrap();
    let extraction = cache.path().join("extraction");
    std::fs::create_dir_all(&extraction).unwrap();
    std::fs::write(extraction.join("entry.msgpack"), b"entry").unwrap();

    let stats = run_cache("stats", cache.path(), cwd.path());
    assert_eq!(stats["total_files"], 1, "{stats}");
    assert_eq!(stats["directory"], cache.path().to_str().unwrap(), "{stats}");

    let cleared = run_cache("clear", cache.path(), cwd.path());
    assert_eq!(cleared["removed_files"], 1, "{cleared}");
    assert!(!extraction.join("entry.msgpack").exists());
}
