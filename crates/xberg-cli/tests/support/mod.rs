//! Corpus fixture guard shared by the CLI integration tests.

use std::path::Path;

/// Skip a missing local corpus fixture. When `XBERG_REQUIRE_TEST_FIXTURES=1`, a
/// missing fixture fails the test instead.
#[allow(clippy::print_stderr)]
pub fn skip_if_missing(path: &Path) -> bool {
    if path.is_file() {
        return false;
    }
    assert!(
        std::env::var_os("XBERG_REQUIRE_TEST_FIXTURES").is_none_or(|value| value != "1"),
        "required test fixture unavailable at {}",
        path.display()
    );
    eprintln!("SKIP: fixture {} not available", path.display());
    true
}
