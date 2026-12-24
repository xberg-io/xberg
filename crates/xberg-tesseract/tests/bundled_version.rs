#![cfg(all(
    feature = "build-tesseract",
    not(feature = "dynamic-linking"),
    not(target_arch = "wasm32")
))]

use xberg_tesseract::TesseractAPI;

#[test]
fn should_link_the_pinned_tesseract_runtime() {
    assert_eq!(TesseractAPI::version(), "5.5.6");
}
