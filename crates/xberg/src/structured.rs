//! Building blocks for LLM-driven structured extraction. Rust only.
//!
//! Each submodule is one step. The caller supplies every policy input (DPI, token budget,
//! thresholds, instruction text) and makes the model calls itself.
//!
//! | Submodule | Step | Features |
//! |---|---|---|
//! | `rasterize` | Render the pages a call mode needs to PNG | `heuristics`, `pdf` |
//! | `chunk` | Pack page images into batches within a token budget | `heuristics`, `pdf` |
//! | `prompts` | Build the first prompt and the vision-fallback prompt | `heuristics` |
//! | `schema` | Validate model responses against a JSON Schema and merge them | `heuristics`, `presets` |
//! | `citations` | Attach page, box and confidence to each field | `heuristics` |
//! | `finalize` | `schema` then `citations`, with an optional unvalidated candidate | `heuristics`, `presets` |
//!
//! # Stability
//!
//! The submodule names above and their public items are supported API under semantic versioning:
//! removing or changing one is a breaking change. The same items are still reachable under
//! `xberg::engine::structured`, which is internal layout; new code should not name it.
//!
//! The types these functions take from elsewhere are at the crate root: `StructuredCallMode`,
//! `ExtractionConfidence`, `MergeMode` and `SecurityLimits`.
//!
//! No language binding exposes this module.
//!
//! # Example
//!
//! ```
//! use serde_json::json;
//! use xberg::StructuredCallMode;
//! use xberg::structured::{citations::fuse, prompts::build_prompt};
//!
//! let prompt = build_prompt(
//!     "Return the invoice total as JSON.",
//!     None,
//!     "Total: 12 EUR",
//!     None,
//!     StructuredCallMode::TextOnly,
//!     None,
//!     4096,
//! );
//! // The excerpt sits between marker lines that carry a per-prompt nonce.
//! assert!(prompt.user_text.as_deref().is_some_and(|text| text.contains("\nTotal: 12 EUR\n")));
//!
//! // Send `prompt` to a model, then fuse its answer with the OCR elements of the document.
//! let answer = json!({ "total": "12 EUR" });
//! let output = fuse(answer.clone(), &[], false, 0.8, 0.9);
//! assert_eq!(output.structured_output_flat, answer);
//! ```

#![cfg(feature = "heuristics")]

pub use crate::engine::structured::{citations, prompts};

#[cfg(feature = "pdf")]
pub use crate::engine::structured::{chunk, rasterize};

#[cfg(feature = "presets")]
pub use crate::engine::structured::{finalize, schema};
