//! Document-processing heuristics: confidence scoring, multi-document boundary detection,
//! and structured-extraction call-mode selection.
//!
//! Infrastructure only: the algorithms ship with generic, fully-overridable defaults.
//! Tuned threshold/weight values belong to downstream consumers via config, not here.
//!
//! # Modules
//!
//! | Module | Contents |
//! |--------|----------|
//! | [`multidoc`] | [`MultidocInput`], [`DocumentBoundary`], [`detect_boundaries`] |
//! | [`confidence`] | [`ConfidenceSignals`], [`ExtractionConfidence`], [`score_confidence`] |
//! | [`structured`] | [`StructuredCallMode`], [`StructuredInput`], [`StructuredThresholds`], [`choose_call_mode`] |

pub mod confidence;
pub mod multidoc;
pub mod structured;

pub use confidence::{ConfidenceSignals, ConfidenceWeights, ExtractionConfidence, SchemaCompliance, score_confidence};
pub use multidoc::{
    BoundaryReason, DocumentBoundary, MultidocInput, MultidocThresholds, PageSignals,
    boundaries_from_extraction_result, detect_boundaries,
};
pub use structured::{StructuredCallMode, StructuredInput, StructuredThresholds, choose_call_mode};
