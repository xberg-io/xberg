//! Result types of keyword extraction.
//!
//! They exist in every build so that a result carrying keywords deserializes without the
//! extraction algorithms.

use serde::{Deserialize, Serialize};

/// Keyword algorithm selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum KeywordAlgorithm {
    /// YAKE (Yet Another Keyword Extractor) - statistical approach
    Yake,

    /// RAKE (Rapid Automatic Keyword Extraction) - co-occurrence based
    Rake,
}

impl Default for KeywordAlgorithm {
    /// YAKE, except in a build that has only the RAKE algorithm.
    fn default() -> Self {
        if cfg!(all(feature = "keywords-rake", not(feature = "keywords-yake"))) {
            Self::Rake
        } else {
            Self::Yake
        }
    }
}

/// Extracted keyword with metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct Keyword {
    /// The keyword text.
    pub text: String,

    /// Relevance score (higher is better, algorithm-specific range).
    pub score: f32,

    /// Algorithm that extracted this keyword.
    pub algorithm: KeywordAlgorithm,

    /// Optional positions where keyword appears in text (character offsets).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub positions: Option<Vec<usize>>,
}
