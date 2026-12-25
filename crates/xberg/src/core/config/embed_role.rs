//! The part a text plays in retrieval.

use serde::{Deserialize, Serialize};

/// What a text passed to an embedding call is, so the model receives the form it was trained on.
///
/// Dense presets may define an instruction prefix per side (`"query: "`, `"passage: "`); custom,
/// hosted and plugin models receive the text unchanged in every role. Late-interaction models mark
/// queries and documents with different tokens and pad queries to a fixed length.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmbedRole {
    /// A search query.
    Query,
    /// A text to be searched, such as a chunk.
    Document,
    /// The text exactly as given: no prefix, no marker token, no query padding.
    Raw,
}
