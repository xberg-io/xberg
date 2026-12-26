//! Image captioning: [`llm`] asks a hosted vision model, [`local`] runs caller-pinned ONNX
//! artifacts on the CPU. The hosted functions are also re-exported here.
#![cfg(any(feature = "captioning", feature = "captioning-onnx-types"))]

#[cfg(feature = "captioning")]
pub mod llm;
#[cfg(feature = "captioning")]
pub use llm::*;

/// Experimental Rust-only CPU image captioning with caller-pinned artifacts.
#[cfg(feature = "captioning-onnx-types")]
pub mod local;
