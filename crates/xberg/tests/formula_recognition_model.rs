//! Real-model integration test for formula recognition.
//!
//! Downloads the RapidLaTeXOCR model set (~180 MB) on first run, so it is
//! ignored by default. Run explicitly:
//! `cargo test -p xberg --features formula-recognition --test formula_recognition_model -- --ignored`

#![cfg(feature = "formula-recognition")]

use image::{Rgb, RgbImage};

#[path = "support/formula_crop.rs"]
mod formula_crop;

use formula_crop::render_test_formula;

/// Full pipeline: download, load, recognize. Asserts the machinery produces
/// SOME LaTeX for a formula-shaped crop, and that a blank crop produces none.
#[test]
#[ignore = "downloads ~180 MB of model weights"]
fn recognizes_a_formula_shaped_crop_end_to_end() {
    let img = render_test_formula();
    let result = xberg::formula_recognition::recognize_for_test(&img).expect("recognition pipeline must not fail");
    let latex = result.unwrap_or_default();
    assert!(
        !latex.is_empty(),
        "the model must produce LaTeX for a formula-shaped crop"
    );
    // The decoder caps at 512 TOKENS; one token can decode to several
    // characters, so the character bound is generous and only catches
    // runaway repetition.
    assert!(latex.len() < 4096, "runaway decode: {latex}");

    // The tokenizer file ships without a decoder; the loader must attach the
    // ByteLevel decoder so byte-level markers never reach the output.
    assert!(!latex.contains('Ġ'), "undecoded byte-level markers in output: {latex}");
    assert!(!latex.contains("[EOS]"), "special tokens in output: {latex}");

    let blank = RgbImage::from_pixel(96, 48, Rgb([255, 255, 255]));
    let blank_result = xberg::formula_recognition::recognize_for_test(&blank).expect("blank crop must not fail");
    assert!(
        blank_result.is_none(),
        "a blank crop must yield no formula: {blank_result:?}"
    );
}
