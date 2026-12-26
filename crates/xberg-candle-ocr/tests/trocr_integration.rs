//! End-to-end integration test for the candle TrOCR engine.
//!
//! Marked `#[ignore]` because it pulls ~1.5 GB of safetensors from
//! HuggingFace Hub and the autoregressive decode on CPU takes ~30 s. Run
//! explicitly with:
//!
//! ```sh
//! XBERG_NETWORK_TESTS=1 cargo test -p xberg-candle-ocr \
//!     --features trocr --test trocr_integration -- --ignored
//! ```
//!
//! Skipped silently when `XBERG_NETWORK_TESTS` is unset, so CI can
//! invoke `cargo test -- --ignored` without unconditionally requiring
//! network and ~1.5 GB of model cache.

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test/bench binaries print by design; org logging policy exempts tests
#![cfg(all(feature = "trocr", not(target_arch = "wasm32")))]

mod common;

use std::path::PathBuf;

use candle_core::Device;
use xberg_candle_ocr::models::{TrocrEngine, TrocrVariant};

const ENV_GATE: &str = "XBERG_NETWORK_TESTS";

fn skip_unless_network_tests_opt_in() -> bool {
    match std::env::var(ENV_GATE) {
        Ok(v) if matches!(v.as_str(), "1" | "true" | "yes") => false,
        _ => {
            eprintln!(
                "Skipping TrOCR integration test; set {ENV_GATE}=1 to run (~1.5 GB download \
                 from HuggingFace, ~30 s on CPU)."
            );
            true
        }
    }
}

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../test_documents/images")
        .join(name)
}

#[test]
#[ignore = "pulls ~1.5 GB from HF Hub; gated on XBERG_NETWORK_TESTS=1"]
fn trocr_base_printed_recognises_single_line_fixture() {
    if skip_unless_network_tests_opt_in() {
        return;
    }

    let fixture = fixture_path("test_hello_world.png");
    let bytes = std::fs::read(&fixture).unwrap_or_else(|e| {
        panic!("failed to read fixture {}: {e}", fixture.display());
    });

    let engine = TrocrEngine::load(TrocrVariant::BasePrinted, Device::Cpu, None, &common::resolve)
        .expect("TrocrEngine::load should succeed with weights cached in $HOME/.cache/huggingface");

    let output = engine
        .process_image(&bytes)
        .expect("process_image should produce a CandleOcrOutput on a single-line printed fixture");

    let content = output.content.trim();
    assert!(
        !content.is_empty(),
        "TrOCR decoded an empty string for a single-line printed fixture; either the model failed \
         to load, the decode loop is broken, or the fixture is unreadable"
    );
    assert!(
        !output.is_structured_markdown,
        "TrOCR emits plain text, not markdown; is_structured_markdown should be false"
    );
}

#[test]
#[ignore = "pulls model weights from HF Hub"]
fn trocr_base_printed_engine_loads() {
    if skip_unless_network_tests_opt_in() {
        return;
    }

    let engine = TrocrEngine::load(TrocrVariant::BasePrinted, Device::Cpu, None, &common::resolve)
        .expect("Engine creation failed");

    assert_eq!(engine.variant(), TrocrVariant::BasePrinted);
}

#[test]
#[ignore = "pulls model weights from HF Hub"]
fn trocr_base_printed_reads_letters_from_a_real_image() {
    if skip_unless_network_tests_opt_in() {
        return;
    }

    let fixture = fixture_path("ocr_image.jpg");
    if !fixture.exists() {
        eprintln!("Test image not found at {}; skipping", fixture.display());
        return;
    }
    let bytes = std::fs::read(fixture).expect("Failed to read test image");
    let engine = TrocrEngine::load(TrocrVariant::BasePrinted, Device::Cpu, None, &common::resolve)
        .expect("Failed to create TrOCR engine");

    let result = engine.process_image(&bytes).expect("OCR inference failed");

    assert!(
        result.content.chars().any(|c| c.is_ascii_alphabetic()),
        "OCR output contains no ASCII letters. Got: {}",
        result.content
    );
}
