//! # xberg-paddle-ocr
//!
//! PaddleOCR via ONNX Runtime for Xberg - high-performance text detection and recognition.
//!
//! This crate is vendored from [paddle-ocr-rs](https://github.com/mg-chao/paddle-ocr-rs)
//! by mg-chao, with modifications for Xberg integration.
//!
//! Implementation detail of `xberg`: no stability guarantee outside the items `xberg` uses.
//!
//! ## ONNX Runtime Requirement
//!
//! Requires **ONNX Runtime 1.24+** at runtime.
//!
//! ## Original License
//!
//! The original paddle-ocr-rs is licensed under Apache-2.0. Files derived from it remain
//! subject to Apache-2.0 and have been modified for Xberg; Xberg's own modifications and
//! additions are offered under MIT (see the crate `LICENSE`). See the repository-root
//! `ATTRIBUTIONS.md` section "paddle-ocr-rs" for the licensing status.

#![deny(clippy::print_stdout, clippy::print_stderr)]
#![cfg_attr(test, allow(clippy::print_stdout, clippy::print_stderr))]
#![allow(clippy::too_many_arguments)]
#![allow(missing_docs)]

#[cfg(not(any(feature = "ort", feature = "tract")))]
compile_error!(
    "xberg-paddle-ocr requires at least one inference backend feature: enable `ort` (native ONNX \
     Runtime) or `tract` (pure-Rust ONNX, for wasm32 / the Android x86_64 emulator)."
);

/// Hash of this crate's sources, which `xberg` mixes into its extraction cache keys.
#[doc(hidden)]
pub const SOURCE_HASH: &str = env!("XBERG_SOURCE_HASH");

pub mod angle_net;
pub mod base_net;
pub(crate) mod constants;
pub mod crnn_net;
pub mod db_net;
#[cfg(feature = "ort")]
mod fork_safety;
pub(crate) mod inference;
#[cfg(all(target_os = "linux", feature = "ort"))]
mod memory_proof;
pub mod ocr_error;
pub mod ocr_lite;
pub mod ocr_result;
pub mod ocr_utils;
pub mod scale_param;

/// Which concrete ONNX engine a model is loaded onto.
///
/// Re-exported so callers can pin an engine per load instead of taking
/// `inference::default_backend`'s compile-time choice, which always prefers `ort` when the
/// `ort` feature is on and so makes `tract` unreachable in a dual-engine build.
pub use inference::Backend as InferenceBackend;
#[cfg(feature = "ort")]
#[doc(hidden)]
pub use inference::ort_backend::{
    adopt_environment as adopt_ort_environment, adopt_environment_with_shared_thread_pool, shared_thread_pool_active,
};
pub use ocr_error::OcrError;
pub use ocr_lite::{DetectOptions, PaddleOcrEngine};
pub use ocr_result::{
    Angle, DetailedOcrResult, DetailedTextBlock, DetailedTextLine, OcrResult, Point, RecognizedWord, TextBlock,
    TextBox, TextLine, WordBlock,
};
