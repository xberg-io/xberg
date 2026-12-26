//! How an engine obtains its pinned model files.
//!
//! The caller resolves them, so every download goes through one downloader, cache and offline rule.

use std::path::PathBuf;

/// One checksum-pinned file of a Hugging Face repository.
#[derive(Debug, Clone, Copy)]
pub struct ArtifactRequest<'a> {
    pub repo_id: &'a str,
    pub filename: &'a str,
    pub revision: &'a str,
    /// Lowercase hex digest the returned file must have.
    pub sha256: &'a str,
}

/// Why a file could not be resolved. The engine reports its message.
pub type ResolveError = Box<dyn std::error::Error + Send + Sync>;

/// Returns the local path of a file whose bytes match [`ArtifactRequest::sha256`], or why it cannot.
///
/// The engine memory-maps the weights without hashing them again.
pub type ResolveArtifact<'r> = dyn Fn(&ArtifactRequest<'_>) -> Result<PathBuf, ResolveError> + 'r;
