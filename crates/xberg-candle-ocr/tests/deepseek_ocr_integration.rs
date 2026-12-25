//! Network-gated integration smoke test for the DeepSeek-OCR backend.
//!
//! # Model
//!
//! HuggingFace model id: `deepseek-ai/DeepSeek-OCR`
//!
//! Disk footprint: ~2.7 GB (safetensors weights + tokenizer).
//!
//! ## Runtime expectations
//!
//! - CUDA is preferred; CPU inference is supported but slow (~minutes per image).
//! - BF16 weights are the production target on CUDA/Metal; F32 is used here for
//!   broad CPU portability.
//!
//! ## Running this test
//!
//! ```sh
//! XBERG_DEEPSEEK_OCR_MODEL_PATH=/path/to/deepseek-ocr \
//!   cargo test -p xberg-candle-ocr --features deepseek-ocr \
//!              --test deepseek_ocr_integration -- --ignored --nocapture
//! ```
//!
//! If the environment variable is unset the test prints a message and skips
//! without failing.
//!
//! ## Preprocessing note
//!
//! `process_image` feeds the 1024 px global view plus, for a page whose width or height
//! exceeds 640 px, a set of 640 px local-crop tiles selected the same way the reference
//! "Gundam" mode picks its tiling grid (`dynamic_preprocess`). A page that fits inside a
//! single 640 px tile takes the global-view-only path instead. The repeat-guard in
//! `xberg_candle_ocr::generation` catches a decode loop that starts repeating itself
//! regardless of which preprocessing path ran.

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test/bench binaries print by design; org logging policy exempts tests
#![cfg(feature = "deepseek-ocr")]

use xberg_candle_ocr::models::deepseek_ocr::DeepseekOCREngine;

/// Longest run of a repeated n-gram in `text`.
///
/// Returns the maximum number of consecutive identical n-grams found.
/// A healthy OCR output over a small fixture should never repeat the same
/// 3-gram more than 4 times consecutively.
fn longest_repeated_ngram_run(text: &str, n: usize) -> usize {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    if tokens.len() < n * 2 {
        return 0;
    }
    let mut max_run = 0usize;
    for start in 0..tokens.len().saturating_sub(n - 1) {
        let pattern = &tokens[start..start + n];
        let mut run = 1usize;
        let mut next = start + n;
        while next + n <= tokens.len() && &tokens[next..next + n] == pattern {
            run += 1;
            next += n;
        }
        max_run = max_run.max(run);
    }
    max_run
}

/// Compute device selected via `XBERG_CANDLE_DEVICE` (`"cpu"` (default), `"metal"`, `"cuda"`).
/// Mirrors `xberg_candle_ocr::DevicePreference::select`, but as a free function so this test
/// crate does not need the candle-ocr backend layer.
fn device_from_env() -> candle_core::Device {
    match std::env::var("XBERG_CANDLE_DEVICE").as_deref() {
        Ok("metal") => {
            candle_core::Device::new_metal(0).expect("Metal device must be available when XBERG_CANDLE_DEVICE=metal")
        }
        Ok("cuda") => {
            candle_core::Device::new_cuda(0).expect("CUDA device must be available when XBERG_CANDLE_DEVICE=cuda")
        }
        _ => candle_core::Device::Cpu,
    }
}

/// Weight dtype selected via `XBERG_CANDLE_DTYPE` (`"f32"` (default), `"f16"`, `"bf16"`).
fn dtype_from_env() -> candle_core::DType {
    match std::env::var("XBERG_CANDLE_DTYPE").as_deref() {
        Ok("f16") => candle_core::DType::F16,
        Ok("bf16") => candle_core::DType::BF16,
        _ => candle_core::DType::F32,
    }
}

/// Network-gated smoke test: load real DeepSeek-OCR weights and run inference
/// on a fixture image that contains recognizable text.
///
/// Skips gracefully when `XBERG_DEEPSEEK_OCR_MODEL_PATH` is not set. Device and dtype default
/// to CPU/F32 for broad portability; override with `XBERG_CANDLE_DEVICE`/`XBERG_CANDLE_DTYPE`
/// (e.g. `XBERG_CANDLE_DEVICE=metal XBERG_CANDLE_DTYPE=f16` on Apple Silicon). Run with
/// `--ignored` to exercise this test.
#[test]
#[ignore = "requires DeepSeek-OCR weights from HuggingFace; set XBERG_DEEPSEEK_OCR_MODEL_PATH and run with --ignored"]
fn deepseek_ocr_extracts_text_from_sample_image() {
    let model_path = match std::env::var("XBERG_DEEPSEEK_OCR_MODEL_PATH") {
        Ok(p) if !p.is_empty() => p,
        _ => {
            println!(
                "XBERG_DEEPSEEK_OCR_MODEL_PATH not set — skipping integration test.\n\
                 Download the model from huggingface.co/deepseek-ai/DeepSeek-OCR (~2.7 GB)\n\
                 and set the env var to its directory path."
            );
            return;
        }
    };

    let device = device_from_env();
    let dtype = dtype_from_env();

    let image_bytes = include_bytes!("../../../fixtures/images/test_hello_world.png");

    eprintln!("Loading DeepSeek-OCR engine from: {model_path} (device={device:?}, dtype={dtype:?})");

    let mut engine = DeepseekOCREngine::init(&model_path, device, dtype, 2)
        .expect("DeepseekOCREngine::init must succeed with a valid model path");

    eprintln!("Engine loaded. Running inference on fixture image …");

    let output = engine
        .process_image(image_bytes, None)
        .expect("process_image must not error on a valid PNG")
        .content;

    eprintln!("Output ({} chars):\n{output}", output.len());

    assert!(!output.is_empty(), "DeepSeek-OCR output must not be empty");
    assert!(
        output.len() > 3,
        "DeepSeek-OCR output must contain more than 3 characters, got {:?}",
        output
    );

    let repeat_run = longest_repeated_ngram_run(&output, 3);
    assert!(
        repeat_run < 5,
        "Detected degenerate-repeat output (longest 3-gram run = {repeat_run}): {}…",
        &output[..200.min(output.len())]
    );

    eprintln!("✓ DeepSeek-OCR smoke test passed (repeat_run={repeat_run})");
}
