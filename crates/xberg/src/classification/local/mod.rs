//! Experimental Rust-only local NLI classification from explicitly pre-staged immutable artifacts.
//! The experimental API may change between releases.
//!
//! This adapter is zero-shot: the request supplies arbitrary labels and a hypothesis template, and
//! the staged NLI cross-encoder scores every premise/hypothesis pair. A label is not a trained
//! class. [`LocalClassificationMode::TrainedTaxonomy`] is a different backend over a
//! classification head with its own label set, and [`LocalTextClassifier::classify_trained_taxonomy`]
//! rejects it while no fixed-taxonomy candidate is staged, rather than implying a taxonomy from
//! caller labels.
//!
//! The NLI-MiniLM2 candidate is unqualified and is selected only through
//! [`LocalNliModel::staged`] or an explicit caller-pinned descriptor. It is not a default, and
//! the provider-backed [`crate::text`] classification path is unchanged.

#[cfg(feature = "classification-ort")]
mod artifacts;
#[cfg(feature = "classification-ort")]
mod control {
    pub(super) use crate::local_control::{check_control, run_controlled, run_controlled_with_factory};
    pub(super) type RequestState = crate::local_control::RequestState<super::LocalClassificationOptions>;
    pub(super) type WorkerControl = crate::local_control::WorkerControl<super::LocalClassificationOptions>;
}
#[cfg(feature = "classification-ort")]
mod decoding;
#[cfg(feature = "classification-ort")]
mod execution;
#[cfg(feature = "classification-ort")]
mod inspection;
#[cfg(feature = "classification-ort")]
mod metadata;
#[cfg(feature = "classification-ort")]
mod policy;
#[cfg(feature = "classification-ort")]
mod preparation;
#[cfg(feature = "classification-ort")]
mod runtime;
#[cfg(feature = "classification-ort")]
mod schema;
#[cfg(feature = "classification-ort")]
mod tokenization;
mod types;

#[cfg(feature = "classification-ort")]
pub use inspection::{
    LocalClassificationArtifact, LocalClassificationArtifactReport, LocalClassificationArtifactState,
};
#[cfg(feature = "classification-ort")]
pub use runtime::LocalTextClassifier;

pub use types::{
    LocalClassificationBackend, LocalClassificationConfig, LocalClassificationLimits, LocalClassificationMode,
    LocalClassificationModelInfo, LocalClassificationOptions, LocalClassificationPrecision, LocalClassificationResult,
    LocalNliModel,
};

#[cfg(all(test, feature = "classification-ort"))]
mod tests;

#[cfg(all(test, feature = "classification-ort"))]
mod control_tests;
#[cfg(all(test, feature = "classification-ort"))]
mod metadata_tests;
#[cfg(all(test, feature = "classification-ort"))]
mod runtime_tests;
#[cfg(all(test, feature = "classification-ort"))]
mod tokenization_tests;
#[cfg(all(test, feature = "classification-ort"))]
mod toy_model;

#[cfg(all(test, feature = "classification-ort"))]
mod external_memory_tests;
#[cfg(all(test, feature = "classification-ort"))]
mod preparation_tests;
#[cfg(all(test, feature = "classification-ort"))]
mod schema_tests;

#[cfg(all(test, feature = "classification-ort"))]
mod artifacts_tests;

#[cfg(all(test, feature = "classification-ort"))]
mod candidate_tests;
