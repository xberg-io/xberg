//! No dependency of the library, the CLI, the FFI/PHP crates or the Python and Node bindings
//! turns on tokio's `parking_lot` feature (GH#3849).
//!
//! That feature keeps a process-wide queue of waiting threads which survives `fork(2)` still
//! naming the parent's threads, so a forked child can lose a wakeup and hang. The hang is timing
//! dependent (see `fork_after_use.rs`); the feature graph that causes it is not.

#![cfg(unix)]

use std::process::Command;

#[test]
fn should_not_enable_tokio_parking_lot_in_forkable_packages() {
    let output = Command::new(env!("CARGO"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["tree", "--locked", "--edges", "features,no-dev", "--invert", "tokio"])
        .args(["--package", "xberg", "--package", "xberg-cli"])
        .args(["--package", "xberg-py", "--package", "xberg-node"])
        .args(["--package", "xberg-ffi", "--package", "xberg-php"])
        .args(["--features", "xberg/full"])
        .output()
        .expect("run cargo tree");
    assert!(
        output.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tree = String::from_utf8(output.stdout).expect("cargo tree prints UTF-8");

    assert!(
        tree.contains("liter-llm") && tree.contains(r#"tokio feature "rt-multi-thread""#),
        "the tree does not describe the packages under test:\n{tree}"
    );
    assert!(
        !tree.contains(r#"tokio feature "parking_lot""#),
        "tokio's parking_lot feature is enabled:\n{tree}"
    );
}
