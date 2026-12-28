//! The vendored Tesseract must not carry a build-machine tessdata fallback directory.

// The same condition under which `build.rs` compiles Tesseract from source. A system
// Tesseract keeps whatever fallback its distributor compiled in. ~keep
#![cfg(all(
    any(
        feature = "build-tesseract-wasm",
        all(feature = "build-tesseract", not(feature = "dynamic-linking"))
    ),
    not(target_arch = "wasm32")
))]

use std::hint::black_box;
use std::path::Path;

use xberg_tesseract::TesseractAPI;

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle.as_bytes())
}

#[test]
fn should_not_compile_the_build_directory_in_as_the_tessdata_fallback() {
    // `init` links the native code that reads the compiled-in fallback.
    let api = TesseractAPI::new().expect("create engine");
    let missing = tempfile::tempdir().expect("empty tessdata directory");
    assert!(api.init(black_box(missing.path()), "eng").is_err());

    let binary = std::fs::read(std::env::current_exe().expect("test executable path")).expect("read test executable");

    // Needles are assembled at run time so that this test does not put them in the binary.
    let control = [black_box("does not exist, "), black_box("ignore it")].concat();
    assert!(
        contains(&binary, &control),
        "Tesseract's data path resolution is not linked into this binary, so the check below proves nothing"
    );

    // Only the last two components: symlink resolution and Windows separator rewriting
    // change the front of the path that `build.rs` hands to CMake.
    let out_dir = Path::new(env!("OUT_DIR"));
    let mut tail: Vec<_> = out_dir
        .components()
        .rev()
        .take(2)
        .map(|component| component.as_os_str().to_str().expect("UTF-8 OUT_DIR"))
        .collect();
    tail.reverse();
    let fallback = [tail.join("/").as_str(), black_box("/tessdata/")].concat();
    assert!(
        !contains(&binary, &fallback),
        "Tesseract was built with a fallback data directory ending in {fallback}"
    );
}
