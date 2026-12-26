//! Rust-only engine extension seams.
//!
//! Cache, progress and the LLM transport are injectable through
//! [`EngineBuilder`](super::EngineBuilder).
//!
//! These are deliberately **not** part of the language-binding surface: the
//! whole `engine` module is a bare `pub mod engine;` in `lib.rs` whose files are
//! not listed in `alef.toml` `sources`, so the binding generator emits nothing
//! for them. The trait names and public seam types are also listed in
//! `alef.toml` `[crates.exclude] types` as belt-and-suspenders.
//!

mod cache;
mod disk_cache;
mod progress;

#[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
mod llm_client;
pub use cache::{CacheBackend, CacheKey, NoopCache};
pub use disk_cache::DiskCache;
// ~keep Liveness is configuration-dependent: the only consumers are compiled out on
// narrow feature legs, so `-D dead-code` fires there and nowhere else. A hand-kept
// union-of-consumers `cfg` is what drifted here and failed the 1.3.0 publish (GH#1951).
#[cfg(any(test, feature = "ocr", feature = "ocr-pipeline"))]
#[allow(unused_imports)]
pub(crate) use progress::emit_ocr_page;
#[cfg(all(feature = "tokio-runtime", any(feature = "ocr", feature = "ocr-pipeline")))]
#[allow(unused_imports)]
pub(crate) use progress::inherit_progress;
#[cfg(feature = "tokio-runtime")]
pub(crate) use progress::scope_progress;
pub use progress::{NoopProgressSink, ProgressEvent, ProgressSink};

#[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
pub use llm_client::{
    ChatPart, ChatRequest, ChatResponse, ChatResponseFormat, EmbedRequest, EmbedResponse, LiterLlmClient, LlmClient,
    RerankRequest, RerankResponse,
};
