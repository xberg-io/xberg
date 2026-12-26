#[path = "../source_hash.rs"]
mod source_hash;
#[path = "../build_support/source_patch.rs"]
mod source_patch;

use source_patch::apply_patch;

const SHIPPED_PATCH: &str = include_str!("../patches/layout-regressions.diff");
const PATCH: &str = "--- a/src/a.txt\n+++ b/src/a.txt\n@@ -1,3 +1,3 @@\n one\n-two\n+2\n three\n";

fn tree(content: &str) -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("temporary source tree");
    std::fs::create_dir(root.path().join("src")).expect("source directory");
    std::fs::write(root.path().join("src/a.txt"), content).expect("source file");
    root
}

fn content(root: &tempfile::TempDir) -> String {
    std::fs::read_to_string(root.path().join("src/a.txt")).expect("patched file")
}

#[test]
fn should_apply_a_hunk_once_and_leave_an_applied_tree_alone() {
    let root = tree("zero\none\ntwo\nthree\n");
    apply_patch(root.path(), PATCH).expect("patch applies");
    assert_eq!(content(&root), "zero\none\n2\nthree\n");
    apply_patch(root.path(), PATCH).expect("applied patch is accepted");
    assert_eq!(content(&root), "zero\none\n2\nthree\n");
}

#[test]
fn should_fail_and_write_nothing_when_a_hunk_no_longer_matches() {
    let root = tree("one\nTWO\nthree\n");
    let error = apply_patch(root.path(), PATCH).expect_err("changed source must be rejected");
    assert!(error.contains("patch does not apply to src/a.txt"), "{error}");
    assert_eq!(content(&root), "one\nTWO\nthree\n");
}

#[test]
fn should_reject_a_patch_without_hunks() {
    let root = tree("one\n");
    assert_eq!(apply_patch(root.path(), ""), Err("patch holds no hunk".to_string()));
}

#[test]
fn should_parse_every_hunk_of_the_shipped_patch() {
    let root = tempfile::tempdir().expect("temporary source tree");
    let error = apply_patch(root.path(), SHIPPED_PATCH).expect_err("an empty tree has no source file");
    assert!(error.contains("baseapi.cpp"), "{error}");
}

#[test]
fn should_hash_the_shipped_patches_into_the_cache_generation() {
    let inputs = [
        "src",
        "build_support",
        "patches/layout-regressions.diff",
        "patches/tesseract.diff",
        "Cargo.toml",
        "build.rs",
        "source_hash.rs",
    ];
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    assert_eq!(xberg_tesseract::SOURCE_HASH, source_hash::source_hash(root, &inputs));
}
