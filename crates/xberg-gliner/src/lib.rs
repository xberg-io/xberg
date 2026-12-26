//! GLiNER inference: span-mode ONNX Runtime backend plus an optional Candle
//! GLiNER2 backend (`candle` feature).
//!
//! This crate vendors the span-mode preprocessing and decoding path from the
//! `gline-rs` project (Apache-2.0, <https://github.com/fbilhaut/gline-rs>) and
//! replaces its pipeline wrapper with direct `ort` session management. The
//! `candle` module is ported from `anno` (MIT OR Apache-2.0,
//! <https://github.com/arclabs561/anno>). See `NOTICE` and the repository-root
//! `ATTRIBUTIONS.md` for licenses and modifications.
//!
//! Implementation detail of `xberg`: no stability guarantee outside the items `xberg` uses.

#![deny(clippy::print_stdout, clippy::print_stderr)]
#![cfg_attr(test, allow(clippy::print_stdout, clippy::print_stderr))]

/// Hash of this crate's sources, which `xberg` mixes into its extraction cache keys.
#[doc(hidden)]
pub const SOURCE_HASH: &str = env!("XBERG_SOURCE_HASH");

#[cfg(feature = "candle")]
pub mod candle;
mod config;
mod decode;
#[cfg(feature = "ort-backend")]
mod engine;
mod error;
#[cfg(feature = "ort-backend")]
mod fork_safety;
mod input;
#[cfg(feature = "ort-backend")]
mod preprocess;
#[cfg(feature = "ort-backend")]
mod session;
// Only used by the ORT engines (engine.rs, preprocess.rs); dead weight
// without ort-backend. ~keep
#[cfg(feature = "ort-backend")]
mod splitter;
#[cfg(feature = "ort-backend")]
mod tensor;
#[cfg(feature = "ort-backend")]
mod tokenizer;
// The V2 (GLiNER2) prompt encoding is only reachable through the candle
// backend. ~keep
#[cfg(feature = "candle")]
mod v2;

#[cfg(feature = "ort-backend")]
#[doc(hidden)]
pub use config::SessionHook;
pub use config::{Parameters, RuntimeConfig};
pub use decode::{Span, SpanOutput};
#[cfg(feature = "ort-backend")]
pub use engine::Gliner;
pub use error::{GlinerError, Result};
#[cfg(feature = "ort-backend")]
pub use input::TextInput;
pub use input::Token;
#[cfg(feature = "ort-backend")]
#[doc(hidden)]
pub use session::{
    adopt_environment as adopt_ort_environment, adopt_environment_with_shared_thread_pool, shared_thread_pool_active,
};

// The V2 prompt-encoding surface is used by the `candle` module but is
// not part of the crate's public API. ~keep
#[cfg(feature = "candle")]
pub(crate) use v2::preprocess::{V2Encoded, encode_v2};
#[cfg(feature = "candle")]
pub(crate) use v2::splitter::V2Splitter;
#[cfg(feature = "candle")]
pub(crate) use v2::tokenizer::V2Tokenizer;

#[cfg(feature = "ort-backend")]
pub(crate) use decode::EntityContext;
#[cfg(feature = "ort-backend")]
pub(crate) use preprocess::EncodedInput;

#[cfg(all(test, feature = "ort-backend"))]
mod tests;

#[cfg(all(doctest, any(feature = "ort-bundled", feature = "ort-dynamic")))]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
