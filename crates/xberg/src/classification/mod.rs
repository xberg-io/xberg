//! Text classification against caller labels: [`llm`] asks a hosted model, [`local`] runs
//! caller-pinned ONNX artifacts on the CPU.
#![cfg(any(feature = "classification", feature = "classification-ort-types"))]

#[cfg(feature = "classification")]
pub mod llm;

/// Experimental Rust-only CPU natural-language-inference classification with caller-pinned artifacts.
#[cfg(feature = "classification-ort-types")]
pub mod local;
