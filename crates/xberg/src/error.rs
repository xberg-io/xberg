//! Error types for Xberg.
//!
//! This module defines all error types used throughout the library. All errors
//! inherit from `XbergError` and follow Rust error handling best practices:
//!
//! - Use `thiserror` for automatic `Error` trait implementation
//! - Preserve error chains with `#[source]` attributes
//! - Include context in error messages (file paths, config values, etc.)
//!
//! # Error Handling Philosophy
//!
//! **System errors MUST always bubble up unchanged:**
//! - `XbergError::Io` (from `std::io::Error`) - File system errors, permission errors
//! - These indicate real system problems that users need to know about
//! - Never wrap or suppress these - they must surface to enable bug reports
//!
//! **Application errors are wrapped with context:**
//! - `Parsing` - Document format errors, corrupt files
//! - `Validation` - Invalid configuration or parameters
//! - `Ocr` - OCR processing failures
//! - `MissingDependency` - Missing optional system dependencies
//!
//! # Example
//!
//! ```rust
//! use xberg::{XbergError, Result};
//!
//! fn process_image_file(path: &str) -> Result<String> {
//!     // IO errors bubble up automatically via ?
//!     let content = std::fs::read_to_string(path)?;
//!
//!     // Application errors include context
//!     if content.is_empty() {
//!         return Err(XbergError::validation(
//!             format!("File is empty: {}", path)
//!         ));
//!     }
//!
//!     Ok(content)
//! }
//! ```
use thiserror::Error;

use crate::core::config::ExtractionErrorType;

/// Result type alias using `XbergError`.
///
/// This is the standard return type for all fallible operations in Xberg.
pub type Result<T> = std::result::Result<T, XbergError>;

/// Stable classification of an [`XbergError`], with its numeric code and snake_case label.
///
/// The codes are append-only and never reused. A kind can describe a condition that has no
/// variant of its own: [`ErrorKind::AllPagesOcrFailed`] is carried by [`XbergError::Ocr`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[cfg_attr(alef, alef(skip))]
pub enum ErrorKind {
    /// A file system or I/O operation failed.
    Io,
    /// Document parsing failed.
    Parsing,
    /// An OCR engine failed or produced unusable output.
    Ocr,
    /// Configuration or input parameters were invalid.
    Validation,
    /// A cache read or write failed.
    Cache,
    /// An image manipulation failed.
    ImageProcessing,
    /// Serialization or deserialization failed.
    Serialization,
    /// An optional system dependency was not found.
    MissingDependency,
    /// A registered plugin returned an error.
    Plugin,
    /// An internal lock was poisoned.
    LockPoisoned,
    /// The MIME type or file format is not supported.
    UnsupportedFormat,
    /// The embedding pipeline failed.
    Embedding,
    /// The reranking pipeline failed.
    Reranking,
    /// Audio or video transcription failed.
    Transcription,
    /// A time limit was exceeded.
    Timeout,
    /// The caller cancelled the operation.
    Cancelled,
    /// A security policy was violated.
    Security,
    /// An error that fits no other kind.
    Other,
    /// A plugin registry is in use by an active extraction.
    RegistryBusy,
    /// The document is password protected.
    Encrypted,
    /// The async runtime or a worker task failed.
    Runtime,
    /// A model or inference engine failed.
    Inference,
    /// OCR failed on every page of a document.
    AllPagesOcrFailed,
    /// A network request failed.
    Network,
}

impl ErrorKind {
    /// Returns the numeric code of this kind.
    #[cfg_attr(alef, alef(skip))]
    pub const fn code(self) -> u32 {
        match self {
            Self::Io => 1000,
            Self::Parsing => 1001,
            Self::Ocr => 1002,
            Self::Validation => 1003,
            Self::Cache => 1004,
            Self::ImageProcessing => 1005,
            Self::Serialization => 1006,
            Self::MissingDependency => 1007,
            Self::Plugin => 1008,
            Self::LockPoisoned => 1009,
            Self::UnsupportedFormat => 1010,
            Self::Embedding => 1011,
            Self::Reranking => 1012,
            Self::Transcription => 1013,
            Self::Timeout => 1014,
            Self::Cancelled => 1015,
            Self::Security => 1016,
            Self::Other => 1017,
            Self::RegistryBusy => 1018,
            Self::Encrypted => 1019,
            Self::Runtime => 1020,
            Self::Inference => 1021,
            Self::AllPagesOcrFailed => 1022,
            Self::Network => 1023,
        }
    }

    /// Returns the snake_case label of this kind.
    #[cfg_attr(alef, alef(skip))]
    pub const fn error_type(self) -> &'static str {
        match self {
            Self::Io => "io",
            Self::Parsing => "parsing",
            Self::Ocr => "ocr",
            Self::Validation => "validation",
            Self::Cache => "cache",
            Self::ImageProcessing => "image_processing",
            Self::Serialization => "serialization",
            Self::MissingDependency => "missing_dependency",
            Self::Plugin => "plugin",
            Self::LockPoisoned => "lock_poisoned",
            Self::UnsupportedFormat => "unsupported_format",
            Self::Embedding => "embedding",
            Self::Reranking => "reranking",
            Self::Transcription => "transcription",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::Security => "security",
            Self::Other => "other",
            Self::RegistryBusy => "registry_busy",
            Self::Encrypted => "encrypted",
            Self::Runtime => "runtime",
            Self::Inference => "inference",
            Self::AllPagesOcrFailed => "ocr_all_pages_failed",
            Self::Network => "network",
        }
    }

    /// Returns the kind with the given numeric code, or `None` for an unassigned code.
    #[cfg_attr(alef, alef(skip))]
    pub const fn from_code(code: u32) -> Option<Self> {
        match code {
            1000 => Some(Self::Io),
            1001 => Some(Self::Parsing),
            1002 => Some(Self::Ocr),
            1003 => Some(Self::Validation),
            1004 => Some(Self::Cache),
            1005 => Some(Self::ImageProcessing),
            1006 => Some(Self::Serialization),
            1007 => Some(Self::MissingDependency),
            1008 => Some(Self::Plugin),
            1009 => Some(Self::LockPoisoned),
            1010 => Some(Self::UnsupportedFormat),
            1011 => Some(Self::Embedding),
            1012 => Some(Self::Reranking),
            1013 => Some(Self::Transcription),
            1014 => Some(Self::Timeout),
            1015 => Some(Self::Cancelled),
            1016 => Some(Self::Security),
            1017 => Some(Self::Other),
            1018 => Some(Self::RegistryBusy),
            1019 => Some(Self::Encrypted),
            1020 => Some(Self::Runtime),
            1021 => Some(Self::Inference),
            1022 => Some(Self::AllPagesOcrFailed),
            1023 => Some(Self::Network),
            _ => None,
        }
    }
}

impl From<ErrorKind> for ExtractionErrorType {
    fn from(kind: ErrorKind) -> Self {
        match kind {
            ErrorKind::Io => Self::Io,
            ErrorKind::Parsing => Self::Parsing,
            ErrorKind::Ocr => Self::Ocr,
            ErrorKind::Validation => Self::Validation,
            ErrorKind::Cache => Self::Cache,
            ErrorKind::ImageProcessing => Self::ImageProcessing,
            ErrorKind::Serialization => Self::Serialization,
            ErrorKind::MissingDependency => Self::MissingDependency,
            ErrorKind::Plugin => Self::Plugin,
            ErrorKind::LockPoisoned => Self::LockPoisoned,
            ErrorKind::UnsupportedFormat => Self::UnsupportedFormat,
            ErrorKind::Embedding => Self::Embedding,
            ErrorKind::Reranking => Self::Reranking,
            ErrorKind::Transcription => Self::Transcription,
            ErrorKind::Timeout => Self::Timeout,
            ErrorKind::Cancelled => Self::Cancelled,
            ErrorKind::Security => Self::Security,
            ErrorKind::Other => Self::Other,
            ErrorKind::RegistryBusy => Self::RegistryBusy,
            ErrorKind::Encrypted => Self::Encrypted,
            ErrorKind::Runtime => Self::Runtime,
            ErrorKind::Inference => Self::Inference,
            ErrorKind::AllPagesOcrFailed => Self::OcrAllPagesFailed,
            ErrorKind::Network => Self::Network,
        }
    }
}

/// Why a call to a model or a remote provider failed, as reported by
/// [`XbergError::failure_kind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[cfg_attr(alef, alef(skip))]
pub enum FailureKind {
    /// The request did not complete: a network or server-side failure.
    Transport,
    /// The provider refused the request because of a rate limit or quota.
    RateLimited,
    /// The request was refused and fails the same way if repeated.
    Rejected,
    /// A response arrived but could not be read or did not have the expected content.
    Decode,
    /// A time limit was exceeded.
    Timeout,
    /// A model could not be downloaded or initialised.
    ModelLoad,
}

/// Source-chain marker that records a [`FailureKind`] without changing the variant or message of
/// the error that carries it.
///
/// `summary` repeats the carrying error's message, so renderers that append a cause the message
/// does not already end with append nothing. ~keep
#[derive(Debug, Error)]
#[error("{summary}")]
pub(crate) struct ClassifiedFailure {
    kind: FailureKind,
    summary: String,
    #[source]
    source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl ClassifiedFailure {
    // Every caller sits behind a model or provider feature. ~keep
    #[allow(dead_code)]
    pub(crate) fn new(
        kind: FailureKind,
        summary: impl Into<String>,
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    ) -> Self {
        Self {
            kind,
            summary: summary.into(),
            source,
        }
    }
}

/// Main error type for all Xberg operations.
///
/// All errors in Xberg use this enum, which preserves error chains
/// and provides context for debugging.
///
/// # Variants
///
/// - `Io` - File system and I/O errors (always bubble up)
/// - `Parsing` - Document parsing errors (corrupt files, unsupported features)
/// - `Ocr` - OCR processing errors
/// - `Validation` - Input validation errors (invalid paths, config, parameters)
/// - `Cache` - Cache operation errors (non-fatal, can be ignored)
/// - `ImageProcessing` - Image manipulation errors
/// - `Serialization` - JSON/MessagePack serialization errors
/// - `MissingDependency` - Missing optional dependencies (tesseract, etc.)
/// - `Plugin` - Plugin-specific errors
/// - `LockPoisoned` - Mutex/RwLock poisoning (should not happen in normal operation)
/// - `UnsupportedFormat` - Unsupported MIME type or file format
/// - `RegistryBusy` - A plugin registry is in use by an active extraction (retryable)
/// - `Encrypted` - The document is encrypted
/// - `Runtime` - The async runtime or a worker task failed
/// - `Inference` - A model or inference engine failed
/// - `Network` - Fetching a URL failed (see [`XbergError::failure_kind`])
/// - `Other` - Catch-all for uncommon errors
/// # FFI error codes — a stable public contract
///
/// Each variant carries `#[cfg_attr(alef, alef(error_code = N))]`. Without it alef has no stable
/// numeric taxonomy to bind to, so `alef_ffi_error_code()` collapses every variant to a single
/// unknown code and EVERY language binding loses the ability to tell error kinds apart --
/// `errors.Is(err, ErrOcr)` in Go, the `checkLastError` switch in Java, and Zig's typed error sets
/// all degrade to one catch-all. Refusing to guess is correct on alef's part; supplying the codes
/// is our job.
///
/// The block is `XbergError` 1000-1021 and 1023 (1022 is [`ErrorKind::AllPagesOcrFailed`]), chosen
/// to leave room to grow and to stay clear of alef's own reserved 0-4
/// (`None`/`Conversion`/`Unknown`/`Panic`/`InvalidHandle`). Codes 1100-1101, 1200-1205 and 1300
/// belonged to removed error types and stay reserved.
///
/// These numbers cross the FFI boundary and are compiled into released bindings, so they are
/// append-only: **never renumber or reuse a code**, and give a new variant the next free number in
/// its block rather than inserting one in declaration order. ~keep
///
/// The enum is `#[non_exhaustive]`: a downstream `match` needs a wildcard arm, so a new variant is
/// not a breaking change.
///
/// ```compile_fail,E0004
/// use xberg::XbergError;
///
/// fn code(error: XbergError) -> u8 {
///     match error {
///         XbergError::Io(_) => 1,
///         XbergError::Parsing { .. } => 2,
///         XbergError::Ocr { .. } => 3,
///         XbergError::Validation { .. } => 4,
///         XbergError::Cache { .. } => 5,
///         XbergError::ImageProcessing { .. } => 6,
///         XbergError::Serialization { .. } => 7,
///         XbergError::MissingDependency(_) => 8,
///         XbergError::Plugin { .. } => 9,
///         XbergError::LockPoisoned(_) => 10,
///         XbergError::UnsupportedFormat(_) => 11,
///         XbergError::Embedding { .. } => 12,
///         XbergError::Reranking { .. } => 13,
///         XbergError::Transcription { .. } => 14,
///         XbergError::Timeout { .. } => 15,
///         XbergError::Cancelled => 16,
///         XbergError::Security { .. } => 17,
///         XbergError::Other(_) => 18,
///         XbergError::RegistryBusy { .. } => 19,
///         XbergError::Runtime { .. } => 20,
///         XbergError::Inference { .. } => 21,
///         XbergError::Encrypted { .. } => 22,
///         XbergError::Network { .. } => 23,
///     }
/// }
/// ```
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum XbergError {
    /// A file system or I/O operation failed. These errors always bubble up unchanged.
    #[error("IO error: {0}")]
    #[cfg_attr(alef, alef(error_code = 1000))]
    Io(
        #[from]
        #[cfg_attr(alef, alef(skip))]
        std::io::Error,
    ),

    /// Document parsing failed (e.g. corrupt file, unsupported format feature).
    #[error("Parsing error: {message}")]
    #[cfg_attr(alef, alef(error_code = 1001))]
    Parsing {
        /// Human-readable description of what failed during parsing.
        message: String,
        #[source]
        /// Underlying error that caused the parsing failure, if available.
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },

    /// An OCR engine returned an error or produced unusable output.
    #[error("OCR error: {message}")]
    #[cfg_attr(alef, alef(error_code = 1002))]
    Ocr {
        /// Human-readable description of the OCR failure.
        message: String,
        #[source]
        /// Underlying error from the OCR backend, if available.
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },

    /// Invalid configuration or input parameters were supplied.
    #[error("Validation error: {message}")]
    #[cfg_attr(alef, alef(error_code = 1003))]
    Validation {
        /// Human-readable description of the validation failure.
        message: String,
        #[source]
        /// Underlying error that triggered validation failure, if available.
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },

    /// A cache read or write operation failed.
    #[error("Cache error: {message}")]
    #[cfg_attr(alef, alef(error_code = 1004))]
    Cache {
        /// Human-readable description of the cache failure.
        message: String,
        #[source]
        /// Underlying error from the cache layer, if available.
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },

    /// An image manipulation operation (resize, decode, DPI conversion) failed.
    #[error("Image processing error: {message}")]
    #[cfg_attr(alef, alef(error_code = 1005))]
    ImageProcessing {
        /// Human-readable description of the image processing failure.
        message: String,
        #[source]
        /// Underlying error from the image library, if available.
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },

    /// JSON or MessagePack serialization/deserialization failed.
    #[error("Serialization error: {message}")]
    #[cfg_attr(alef, alef(error_code = 1006))]
    Serialization {
        /// Human-readable description of the serialization failure.
        message: String,
        #[source]
        /// Underlying serde error, if available.
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },

    /// A required optional system dependency (e.g. `tesseract`) was not found.
    #[error("Missing dependency: {0}")]
    #[cfg_attr(alef, alef(error_code = 1007))]
    MissingDependency(String),

    /// A registered plugin returned an error during extraction.
    #[error("Plugin error in '{plugin_name}': {message}")]
    #[cfg_attr(alef, alef(error_code = 1008))]
    Plugin {
        /// Human-readable description of what the plugin failed to do.
        message: String,
        /// Name of the plugin that reported the error.
        plugin_name: String,
    },

    /// An internal `Mutex` or `RwLock` was found in a poisoned state.
    #[error("Lock poisoned: {0}")]
    #[cfg_attr(alef, alef(error_code = 1009))]
    LockPoisoned(String),

    /// The document's MIME type is not supported by any registered extractor.
    #[error("Unsupported format: {0}")]
    #[cfg_attr(alef, alef(error_code = 1010))]
    UnsupportedFormat(String),

    /// The embedding model or embedding pipeline returned an error.
    #[error("Embedding error: {message}")]
    #[cfg_attr(alef, alef(error_code = 1011))]
    Embedding {
        /// Human-readable description of the embedding failure.
        message: String,
        #[source]
        /// Underlying error from the embedding backend, if available.
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },

    /// The reranker model or reranking pipeline returned an error.
    ///
    #[error("Reranking error: {message}")]
    #[cfg_attr(alef, alef(error_code = 1012))]
    Reranking {
        /// Human-readable description of the reranking failure.
        message: String,
        #[source]
        /// Underlying error from the reranker backend, if available.
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },

    /// Audio/video transcription failed.
    #[error("Transcription error: {message}")]
    #[cfg_attr(alef, alef(error_code = 1013))]
    Transcription {
        /// Human-readable description of the transcription failure.
        message: String,
        #[source]
        /// Underlying error from the transcription backend, if available.
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },

    /// The extraction operation exceeded the configured time limit.
    #[error("Timed out after {elapsed_ms}ms (limit: {limit_ms}ms)")]
    #[cfg_attr(alef, alef(error_code = 1014))]
    Timeout {
        /// Wall-clock milliseconds elapsed before the timeout was detected.
        elapsed_ms: u64,
        /// Configured timeout limit in milliseconds.
        limit_ms: u64,
    },

    /// The extraction stopped after a cooperative cancellation request.
    ///
    /// Rust callers can request cancellation through
    /// [`crate::cancellation::CancellationToken`]. The REST async-jobs API uses the
    /// same mechanism. Generated language bindings do not currently expose
    /// in-process cancellation.
    #[error("Extraction cancelled")]
    #[cfg_attr(alef, alef(error_code = 1015))]
    Cancelled,

    /// A security policy was violated (e.g. zip bomb, oversized archive).
    #[error("Security violation: {message}")]
    #[cfg_attr(alef, alef(error_code = 1016))]
    Security {
        /// Human-readable description of the security violation.
        message: String,
        #[source]
        /// Underlying security error, if available.
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },

    /// A catch-all for uncommon errors that do not fit another variant.
    #[error("{0}")]
    #[cfg_attr(alef, alef(error_code = 1017))]
    Other(String),

    /// A lifecycle mutation was refused because an active extraction is using the registry.
    #[error(
        "{registry} registry is in use by an active extraction; retry the lifecycle mutation after extraction completes"
    )]
    #[cfg_attr(alef, alef(error_code = 1018))]
    RegistryBusy {
        /// The busy registry, e.g. `"post-processor"`.
        registry: &'static str,
    },

    /// The document is encrypted, so its content cannot be read.
    #[error("Encrypted document: {message}")]
    #[cfg_attr(alef, alef(error_code = 1019))]
    Encrypted {
        /// The document format, e.g. `"docx"`, or `"ooxml"` when the container does not say which.
        format: String,
        /// Whether extraction accepts a password for this format.
        password_supported: bool,
        /// Human-readable description of what is encrypted.
        message: String,
    },

    /// The async runtime could not be built, or a worker task panicked or was aborted.
    #[error("Runtime error: {message}")]
    #[cfg_attr(alef, alef(error_code = 1020))]
    Runtime {
        /// Human-readable description of the runtime failure.
        message: String,
        #[source]
        /// Underlying join or runtime error, if available.
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },

    /// A built-in model or inference engine failed to load or to run.
    #[error("Inference error in '{component}': {message}")]
    #[cfg_attr(alef, alef(error_code = 1021))]
    Inference {
        /// The failing component, e.g. `"ner-gliner"`.
        component: &'static str,
        /// Human-readable description of the inference failure.
        message: String,
        #[source]
        /// Underlying engine error, if available.
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },

    /// Fetching a URL failed: the server, the network or the remote host refused or broke the
    /// request.
    #[error("Network error: {message}")]
    #[cfg_attr(alef, alef(error_code = 1023))]
    Network {
        /// Human-readable description of the failure.
        message: String,
        /// HTTP status of the response, when a response caused the failure.
        status: Option<u16>,
        #[source]
        /// Underlying fetch error, if available.
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },
}

impl From<crate::extractors::security::SecurityError> for XbergError {
    fn from(err: crate::extractors::security::SecurityError) -> Self {
        if matches!(err, crate::extractors::security::SecurityError::Cancelled) {
            return XbergError::Cancelled;
        }
        let message = err.to_string();
        XbergError::Security {
            message,
            source: Some(Box::new(err)),
        }
    }
}

#[cfg(any(feature = "excel", feature = "excel-wasm"))]
impl From<calamine::Error> for XbergError {
    fn from(err: calamine::Error) -> Self {
        XbergError::Parsing {
            message: err.to_string(),
            source: Some(Box::new(err)),
        }
    }
}

impl From<serde_json::Error> for XbergError {
    fn from(err: serde_json::Error) -> Self {
        XbergError::Serialization {
            message: err.to_string(),
            source: Some(Box::new(err)),
        }
    }
}

impl From<rmp_serde::encode::Error> for XbergError {
    fn from(err: rmp_serde::encode::Error) -> Self {
        XbergError::Serialization {
            message: err.to_string(),
            source: Some(Box::new(err)),
        }
    }
}

impl From<rmp_serde::decode::Error> for XbergError {
    fn from(err: rmp_serde::decode::Error) -> Self {
        XbergError::Serialization {
            message: err.to_string(),
            source: Some(Box::new(err)),
        }
    }
}

#[cfg(feature = "pdf")]
impl From<crate::pdf::error::PdfError> for XbergError {
    fn from(err: crate::pdf::error::PdfError) -> Self {
        if matches!(err, crate::pdf::error::PdfError::Cancelled) {
            return XbergError::Cancelled;
        }
        XbergError::Parsing {
            message: err.to_string(),
            source: Some(Box::new(err)),
        }
    }
}

macro_rules! error_constructor {
    ($name:ident, $variant:ident) => {
        pastey::paste! {
            #[doc = "Create a " $variant " error"]
            pub fn $name<S: Into<String>>(message: S) -> Self {
                Self::$variant {
                    message: message.into(),
                    source: None,
                }
            }

            #[doc = "Create a " $variant " error with source"]
            pub fn [<$name _with_source>]<S: Into<String>, E: std::error::Error + Send + Sync + 'static>(
                message: S,
                source: E,
            ) -> Self {
                Self::$variant {
                    message: message.into(),
                    source: Some(Box::new(source)),
                }
            }
        }
    };
}

impl XbergError {
    error_constructor!(parsing, Parsing);
    error_constructor!(ocr, Ocr);
    error_constructor!(validation, Validation);
    error_constructor!(cache, Cache);
    error_constructor!(image_processing, ImageProcessing);
    error_constructor!(serialization, Serialization);
    error_constructor!(embedding, Embedding);
    error_constructor!(reranking, Reranking);
    error_constructor!(security, Security);
    error_constructor!(transcription, Transcription);
    error_constructor!(runtime, Runtime);

    /// How the text of a [`Self::contained_panic`] error starts.
    pub(crate) const CONTAINED_PANIC_PREFIX: &str = "internal error in ";

    /// The error for a panic caught at an internal boundary.
    #[cfg_attr(alef, alef(skip))]
    pub(crate) fn contained_panic(stage: &str, payload: &(dyn std::any::Any + Send)) -> Self {
        // A panic message can quote the text being processed, so it is bounded. ~keep
        const MAX_MESSAGE_BYTES: usize = 200;
        let message = payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("unknown panic");
        let message = &message[..message.floor_char_boundary(MAX_MESSAGE_BYTES)];
        Self::Other(format!("{}{stage}: {message}", Self::CONTAINED_PANIC_PREFIX))
    }

    /// An Encrypted error for a format that no password can be given for.
    // Every caller sits behind a document format feature. ~keep
    #[allow(dead_code)]
    #[cfg_attr(alef, alef(skip))]
    pub(crate) fn encrypted<S: Into<String>>(format: &str, message: S) -> Self {
        Self::Encrypted {
            format: format.to_string(),
            password_supported: false,
            message: message.into(),
        }
    }

    /// Create an Inference error for the named component.
    #[cfg_attr(alef, alef(skip))]
    pub fn inference<S: Into<String>>(component: &'static str, message: S) -> Self {
        Self::Inference {
            component,
            message: message.into(),
            source: None,
        }
    }

    /// An Inference error whose [`Self::failure_kind`] is [`FailureKind::ModelLoad`].
    // Every caller sits behind a model feature. ~keep
    #[allow(dead_code)]
    #[cfg_attr(alef, alef(skip))]
    pub(crate) fn model_load(component: &'static str, message: String) -> Self {
        let cause = ClassifiedFailure::new(FailureKind::ModelLoad, message.clone(), None);
        Self::inference_with_source(component, message, cause)
    }

    /// Create an Inference error for the named component with source.
    #[cfg_attr(alef, alef(skip))]
    pub fn inference_with_source<S: Into<String>, E: std::error::Error + Send + Sync + 'static>(
        component: &'static str,
        message: S,
        source: E,
    ) -> Self {
        Self::Inference {
            component,
            message: message.into(),
            source: Some(Box::new(source)),
        }
    }
}

/// Marks a PDF OCR aggregate's private diagnostic cause while preserving the backend error
/// itself as the next link in the typed source chain. ~keep
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[derive(Debug, Error)]
#[error("PDF OCR backend failure")]
struct PdfOcrFailureCause {
    #[source]
    backend: XbergError,
    // Constructed from aggregate counts and fixed text. ~keep
    cli_message: String,
}

impl XbergError {
    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    #[cfg_attr(alef, alef(skip))]
    pub(crate) fn all_page_ocr_failure(message: String, cli_message: String, first_error: Self) -> Self {
        Self::Ocr {
            message,
            source: Some(Box::new(PdfOcrFailureCause {
                backend: first_error,
                cli_message,
            })),
        }
    }

    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    pub(crate) fn ocr_pipeline_failure(message: String, cli_message: &str, first_error: Option<Self>) -> Self {
        Self::Parsing {
            message,
            source: first_error.map(|backend| {
                Box::new(PdfOcrFailureCause {
                    backend,
                    cli_message: cli_message.to_owned(),
                }) as _
            }),
        }
    }

    #[cfg_attr(alef, alef(skip))]
    pub(crate) fn is_all_page_ocr_failure(&self) -> bool {
        #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
        {
            matches!(self, Self::Ocr { source: Some(source), .. } if source.is::<PdfOcrFailureCause>())
        }
        #[cfg(not(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))))]
        {
            false
        }
    }

    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    #[cfg_attr(alef, alef(skip))]
    pub(crate) fn pdf_ocr_trace_category(&self) -> String {
        use std::error::Error as _;

        match self
            .source()
            .and_then(|source| source.downcast_ref::<PdfOcrFailureCause>())
        {
            Some(cause) => cause.backend.extraction_diagnostic_category(),
            None => self.extraction_diagnostic_category(),
        }
    }

    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    #[cfg_attr(alef, alef(skip))]
    fn extraction_diagnostic_category(&self) -> String {
        use std::error::Error as _;

        let category = self.error_type();
        let io_error = match self {
            Self::Io(error) => Some(error),
            _ => self.source().and_then(|source| source.downcast_ref::<std::io::Error>()),
        };
        match io_error {
            Some(error) => format!("{category} ({:?})", error.kind()),
            None => category.to_owned(),
        }
    }

    /// Prepare an extraction error for the CLI renderer using the aggregate's safe summary.
    #[doc(hidden)]
    #[cfg_attr(alef, alef(skip))]
    pub fn into_cli_extraction_diagnostic(self) -> Self {
        #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
        {
            let mut error = self;
            if let Self::Ocr { message, source } | Self::Parsing { message, source } = &mut error
                && let Some(cause) = source
                    .as_ref()
                    .and_then(|cause| cause.downcast_ref::<PdfOcrFailureCause>())
            {
                let headline = &cause.cli_message;
                let category = cause.backend.extraction_diagnostic_category();
                *message = format!("{headline}; first failure category: {category}");
                *source = None;
            }
            error
        }
        #[cfg(not(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))))]
        self
    }
}

/// Convert a [`crawlberg::CrawlError`] from a URL fetch or crawl into an [`XbergError`].
///
/// `request_timeout` is the crawl configuration's per-request limit. crawlberg does not report
/// the elapsed time, so a [`XbergError::Timeout`] carries the limit as both numbers.
#[cfg(feature = "url-ingestion")]
pub(crate) fn map_crawl_error(error: crawlberg::CrawlError, request_timeout: std::time::Duration) -> XbergError {
    use crawlberg::CrawlError;

    let message = format!("crawlberg URL extraction failed: {error}");
    let (status, kind) = match error {
        CrawlError::Timeout { .. } | CrawlError::BrowserTimeout { .. } => {
            let limit_ms = u64::try_from(request_timeout.as_millis()).unwrap_or(u64::MAX);
            return XbergError::Timeout {
                elapsed_ms: limit_ms,
                limit_ms,
            };
        }
        // crawlberg resolves the host during SSRF validation and reports a lookup failure as a policy
        // violation with no typed source, so only the reason text tells the two apart.
        CrawlError::SsrfPolicyViolation { ref reason, .. } if reason.starts_with("dns resolution failed:") => {
            (None, FailureKind::Transport)
        }
        CrawlError::SsrfPolicyViolation { .. } => return XbergError::security_with_source(message, error),
        CrawlError::InvalidConfig { .. } | CrawlError::Unsupported { .. } => {
            return XbergError::validation_with_source(message, error);
        }
        CrawlError::ConversionFailed { .. } => return XbergError::parsing_with_source(message, error),
        CrawlError::NotFound { .. } => (Some(404), FailureKind::Rejected),
        CrawlError::Unauthorized { .. } => (Some(401), FailureKind::Rejected),
        CrawlError::Forbidden { .. } => (Some(403), FailureKind::Rejected),
        CrawlError::WafBlocked { status, .. } => (status, FailureKind::Rejected),
        CrawlError::Gone { .. } => (Some(410), FailureKind::Rejected),
        CrawlError::Ssl { .. } | CrawlError::TooManyRedirects { .. } => (None, FailureKind::Rejected),
        CrawlError::RateLimited { .. } => (Some(429), FailureKind::RateLimited),
        CrawlError::ServerError { .. } => (Some(500), FailureKind::Transport),
        CrawlError::BadGateway { .. } => (Some(502), FailureKind::Transport),
        _ => (None, FailureKind::Transport),
    };
    let cause = ClassifiedFailure::new(kind, message.clone(), Some(Box::new(error)));
    XbergError::Network {
        message,
        status,
        source: Some(Box::new(cause)),
    }
}

/// HTTP status category for [`XbergError`], used to select the REST API response status.
///
/// This is not part of the public API: it exists solely so `api::error::ApiError`'s
/// `From<XbergError>` conversion has a single canonical source for its status-code grouping
/// instead of a private copy of the match.
#[cfg(feature = "api")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(alef, alef(skip))]
pub(crate) enum ApiStatusCategory {
    /// Maps to HTTP 400 Bad Request.
    Validation,
    /// Maps to HTTP 422 Unprocessable Entity.
    Unprocessable,
    /// Maps to HTTP 499 Client Closed Request (non-standard, nginx convention).
    ClientClosedRequest,
    /// Maps to HTTP 501 Not Implemented.
    NotImplemented,
    /// Maps to HTTP 502 Bad Gateway.
    BadGateway,
    /// Maps to HTTP 504 Gateway Timeout.
    GatewayTimeout,
    /// Maps to HTTP 500 Internal Server Error.
    Internal,
}

/// JSON-RPC error category for [`XbergError`], used to select the MCP error code.
///
/// This is not part of the public API: it exists solely so `mcp::errors::map_xberg_error_to_mcp`
/// has a single canonical source for its error-code grouping instead of a private copy of the
/// match.
#[cfg(feature = "mcp")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(alef, alef(skip))]
pub(crate) enum McpErrorCategory {
    /// Maps to JSON-RPC code -32602 (`INVALID_PARAMS`).
    InvalidParams,
    /// Maps to the server-defined code -32001 (`MCP_DOCUMENT_PARSE_ERROR`).
    DocumentParse,
    /// Maps to JSON-RPC code -32800 (`REQUEST_CANCELLED`).
    Cancelled,
    /// Maps to JSON-RPC code -32603 (`INTERNAL_ERROR`).
    Internal,
}

impl XbergError {
    /// Returns the canonical HTTP status category used by the REST API error conversion.
    ///
    /// This is the single source of truth for `api::error::ApiError`'s `From<XbergError>`
    /// status-code selection; do not duplicate this match elsewhere.
    #[cfg(feature = "api")]
    #[cfg_attr(alef, alef(skip))]
    pub(crate) fn api_status_category(&self) -> ApiStatusCategory {
        match self {
            XbergError::Validation { .. } | XbergError::UnsupportedFormat(_) => ApiStatusCategory::Validation,
            XbergError::Ocr { .. } if self.is_all_page_ocr_failure() => ApiStatusCategory::Internal,
            XbergError::Parsing { .. }
            | XbergError::Ocr { .. }
            | XbergError::Security { .. }
            | XbergError::Encrypted { .. } => ApiStatusCategory::Unprocessable,
            XbergError::Timeout { .. } => ApiStatusCategory::GatewayTimeout,
            XbergError::Network { .. } => ApiStatusCategory::BadGateway,
            XbergError::Cancelled => ApiStatusCategory::ClientClosedRequest,
            XbergError::MissingDependency(_) => ApiStatusCategory::NotImplemented,
            _ => ApiStatusCategory::Internal,
        }
    }

    /// Returns the stable classification of this error.
    #[cfg_attr(alef, alef(skip))]
    pub fn kind(&self) -> ErrorKind {
        if self.is_all_page_ocr_failure() {
            return ErrorKind::AllPagesOcrFailed;
        }
        match self {
            XbergError::Io(_) => ErrorKind::Io,
            XbergError::Parsing { .. } => ErrorKind::Parsing,
            XbergError::Ocr { .. } => ErrorKind::Ocr,
            XbergError::Validation { .. } => ErrorKind::Validation,
            XbergError::Cache { .. } => ErrorKind::Cache,
            XbergError::ImageProcessing { .. } => ErrorKind::ImageProcessing,
            XbergError::Serialization { .. } => ErrorKind::Serialization,
            XbergError::MissingDependency(_) => ErrorKind::MissingDependency,
            XbergError::Plugin { .. } => ErrorKind::Plugin,
            XbergError::LockPoisoned(_) => ErrorKind::LockPoisoned,
            XbergError::UnsupportedFormat(_) => ErrorKind::UnsupportedFormat,
            XbergError::Embedding { .. } => ErrorKind::Embedding,
            XbergError::Reranking { .. } => ErrorKind::Reranking,
            XbergError::Transcription { .. } => ErrorKind::Transcription,
            XbergError::Timeout { .. } => ErrorKind::Timeout,
            XbergError::Cancelled => ErrorKind::Cancelled,
            XbergError::Security { .. } => ErrorKind::Security,
            XbergError::Other(_) => ErrorKind::Other,
            XbergError::RegistryBusy { .. } => ErrorKind::RegistryBusy,
            XbergError::Runtime { .. } => ErrorKind::Runtime,
            XbergError::Inference { .. } => ErrorKind::Inference,
            XbergError::Encrypted { .. } => ErrorKind::Encrypted,
            XbergError::Network { .. } => ErrorKind::Network,
        }
    }

    /// Returns the numeric code of [`Self::kind`].
    ///
    /// It equals the FFI code of the variant, except for an all-page OCR failure, which reports
    /// [`ErrorKind::AllPagesOcrFailed`] here.
    #[cfg_attr(alef, alef(skip))]
    pub fn code(&self) -> u32 {
        self.kind().code()
    }

    /// Returns the snake_case label of [`Self::kind`].
    #[cfg_attr(alef, alef(skip))]
    pub fn error_type(&self) -> &'static str {
        self.kind().error_type()
    }

    /// Returns why a model or provider call failed, or `None` when the error does not come from
    /// one.
    ///
    /// The source chain is searched, so the answer survives wrapping only while the wrapper keeps
    /// the original error as its source.
    #[cfg_attr(alef, alef(skip))]
    pub fn failure_kind(&self) -> Option<FailureKind> {
        if matches!(self, XbergError::Timeout { .. }) {
            return Some(FailureKind::Timeout);
        }
        let mut current = std::error::Error::source(self);
        while let Some(cause) = current {
            if let Some(failure) = cause.downcast_ref::<ClassifiedFailure>() {
                return Some(failure.kind);
            }
            #[cfg(feature = "liter-llm")]
            if let Some(failure) = cause.downcast_ref::<crate::llm::provider_failure::ProviderCallFailure>() {
                return Some(failure.kind());
            }
            if matches!(cause.downcast_ref::<XbergError>(), Some(XbergError::Timeout { .. })) {
                return Some(FailureKind::Timeout);
            }
            current = cause.source();
        }
        None
    }

    /// Reports whether repeating the same operation may succeed.
    ///
    /// True for:
    ///
    /// - [`XbergError::Timeout`]: a deadline expired, and a later attempt may finish in time.
    /// - [`XbergError::RegistryBusy`]: the registry frees up when the active extraction ends.
    /// - An error whose [`Self::failure_kind`] is [`FailureKind::Transport`],
    ///   [`FailureKind::RateLimited`] or [`FailureKind::Timeout`].
    ///
    /// False for every other error, including [`XbergError::Io`].
    #[cfg_attr(alef, alef(skip))]
    pub fn is_retryable(&self) -> bool {
        matches!(self, XbergError::Timeout { .. } | XbergError::RegistryBusy { .. })
            || matches!(
                self.failure_kind(),
                Some(FailureKind::Transport | FailureKind::RateLimited | FailureKind::Timeout)
            )
    }

    /// Returns the canonical JSON-RPC error category used by the MCP error conversion.
    ///
    /// This is the single source of truth for `mcp::errors::map_xberg_error_to_mcp`'s error-code
    /// selection; do not duplicate this match elsewhere.
    #[cfg(feature = "mcp")]
    #[cfg_attr(alef, alef(skip))]
    pub(crate) fn mcp_error_category(&self) -> McpErrorCategory {
        match self {
            XbergError::Validation { .. }
            | XbergError::UnsupportedFormat(_)
            | XbergError::MissingDependency(_)
            | XbergError::Security { .. } => McpErrorCategory::InvalidParams,
            XbergError::Parsing { .. } | XbergError::Encrypted { .. } => McpErrorCategory::DocumentParse,
            XbergError::Cancelled => McpErrorCategory::Cancelled,
            _ => McpErrorCategory::Internal,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_contained_panic_names_the_stage_and_bounds_the_message() {
        let cases: [(Box<dyn std::any::Any + Send>, String); 4] = [
            (Box::new("literal"), "literal".to_string()),
            (Box::new(String::from("formatted")), "formatted".to_string()),
            (Box::new(7_u8), "unknown panic".to_string()),
            // Byte 200 falls inside a two-byte character.
            (
                Box::new(format!("a{}", "é".repeat(150))),
                format!("a{}", "é".repeat(99)),
            ),
        ];
        for (payload, message) in cases {
            let error = XbergError::contained_panic("stage", payload.as_ref());
            assert!(
                matches!(&error, XbergError::Other(text) if *text == format!("internal error in stage: {message}")),
                "{error:?}"
            );
        }
    }

    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    #[test]
    fn cli_diagnostic_omits_raw_pdf_ocr_sources_from_debug() {
        use std::error::Error as _;

        const PATH: &str = "/tmp/PATH_SENTINEL/model.onnx";
        const SECRET: &str = "SECRET_SENTINEL";
        let backend_failure =
            || XbergError::ocr_with_source("page read failed", std::io::Error::other(format!("{PATH} {SECRET}")));
        let ordinary_failure =
            XbergError::parsing_with_source("ordinary failure", std::io::Error::other("invalid header"));
        let ordinary_debug = format!("{ordinary_failure:?}");
        assert_eq!(
            format!("{:?}", ordinary_failure.into_cli_extraction_diagnostic()),
            ordinary_debug
        );
        assert!(ordinary_debug.contains("invalid header"));

        let raw_message = format!("backend failed opening {PATH}");
        for (error, raw_prefix, safe_message) in [
            (
                XbergError::all_page_ocr_failure(raw_message.clone(), "every page failed".into(), backend_failure()),
                "OCR error",
                "OCR error: every page failed; first failure category: ocr (Other)",
            ),
            (
                XbergError::ocr_pipeline_failure(raw_message.clone(), "every stage failed", Some(backend_failure())),
                "Parsing error",
                "Parsing error: every stage failed; first failure category: ocr (Other)",
            ),
        ] {
            let raw = format!("{error:?}");
            assert!(raw.contains(PATH) && raw.contains(SECRET), "{raw}");
            assert_eq!(error.to_string(), format!("{raw_prefix}: {raw_message}"));
            let diagnostic = error.into_cli_extraction_diagnostic();
            assert_eq!(diagnostic.to_string(), safe_message);
            assert!(diagnostic.source().is_none());
            let rendered = format!("{diagnostic:?}");
            assert!(!rendered.contains(PATH) && !rendered.contains(SECRET), "{rendered}");
        }
    }

    #[test]
    fn test_io_error_from() {
        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "file not found");
        let krz_err: XbergError = io_err.into();
        assert!(matches!(krz_err, XbergError::Io(_)));
        assert!(krz_err.to_string().contains("IO error"));
    }

    #[test]
    fn test_parsing_error() {
        let err = XbergError::parsing("invalid format");
        assert_eq!(err.to_string(), "Parsing error: invalid format");
    }

    #[test]
    fn test_parsing_error_with_source() {
        let source = std::io::Error::new(std::io::ErrorKind::InvalidData, "bad data");
        let err = XbergError::parsing_with_source("invalid format", source);
        assert_eq!(err.to_string(), "Parsing error: invalid format");
        assert!(std::error::Error::source(&err).is_some());
    }

    #[test]
    fn test_ocr_error() {
        let err = XbergError::ocr("OCR failed");
        assert_eq!(err.to_string(), "OCR error: OCR failed");
    }

    #[test]
    fn test_ocr_error_with_source() {
        let source = std::io::Error::other("tesseract failed");
        let err = XbergError::ocr_with_source("OCR failed", source);
        assert_eq!(err.to_string(), "OCR error: OCR failed");
        assert!(std::error::Error::source(&err).is_some());
    }

    #[test]
    fn test_validation_error() {
        let err = XbergError::validation("invalid input");
        assert_eq!(err.to_string(), "Validation error: invalid input");
    }

    #[test]
    fn test_validation_error_with_source() {
        let source = std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad param");
        let err = XbergError::validation_with_source("invalid input", source);
        assert_eq!(err.to_string(), "Validation error: invalid input");
        assert!(std::error::Error::source(&err).is_some());
    }

    #[test]
    fn test_cache_error() {
        let err = XbergError::cache("cache write failed");
        assert_eq!(err.to_string(), "Cache error: cache write failed");
    }

    #[test]
    fn test_cache_error_with_source() {
        let source = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "cannot write");
        let err = XbergError::cache_with_source("cache write failed", source);
        assert_eq!(err.to_string(), "Cache error: cache write failed");
        assert!(std::error::Error::source(&err).is_some());
    }

    #[test]
    fn test_image_processing_error() {
        let err = XbergError::image_processing("resize failed");
        assert_eq!(err.to_string(), "Image processing error: resize failed");
    }

    #[test]
    fn test_image_processing_error_with_source() {
        let source = std::io::Error::other("image decode failed");
        let err = XbergError::image_processing_with_source("resize failed", source);
        assert_eq!(err.to_string(), "Image processing error: resize failed");
        assert!(std::error::Error::source(&err).is_some());
    }

    #[test]
    fn test_serialization_error() {
        let err = XbergError::serialization("JSON parse error");
        assert_eq!(err.to_string(), "Serialization error: JSON parse error");
    }

    #[test]
    fn test_serialization_error_with_source() {
        let source = std::io::Error::new(std::io::ErrorKind::InvalidData, "bad format");
        let err = XbergError::serialization_with_source("JSON parse error", source);
        assert_eq!(err.to_string(), "Serialization error: JSON parse error");
        assert!(std::error::Error::source(&err).is_some());
    }

    #[test]
    fn test_missing_dependency_error() {
        let err = XbergError::MissingDependency("tesseract not found".to_string());
        assert_eq!(err.to_string(), "Missing dependency: tesseract not found");
    }

    #[test]
    fn test_plugin_error() {
        let err = XbergError::Plugin {
            message: "extraction failed".to_string(),
            plugin_name: "pdf-extractor".to_string(),
        };
        assert_eq!(err.to_string(), "Plugin error in 'pdf-extractor': extraction failed");
    }

    #[test]
    fn test_unsupported_format_error() {
        let err = XbergError::UnsupportedFormat("application/unknown".to_string());
        assert_eq!(err.to_string(), "Unsupported format: application/unknown");
    }

    #[test]
    fn test_other_error() {
        let err = XbergError::Other("unexpected error".to_string());
        assert_eq!(err.to_string(), "unexpected error");
    }

    #[test]
    #[cfg(any(feature = "excel", feature = "excel-wasm"))]
    fn test_calamine_error_conversion() {
        let cal_err = calamine::Error::Msg("invalid Excel file");
        let krz_err: XbergError = cal_err.into();
        assert!(matches!(krz_err, XbergError::Parsing { .. }));
        assert!(krz_err.to_string().contains("Parsing error"));
    }

    #[test]
    fn test_serde_json_error_conversion() {
        let json_err = serde_json::from_str::<serde_json::Value>("invalid json").unwrap_err();
        let krz_err: XbergError = json_err.into();
        assert!(matches!(krz_err, XbergError::Serialization { .. }));
        assert!(krz_err.to_string().contains("Serialization error"));
    }

    #[test]
    fn test_rmp_encode_error_conversion() {
        use std::collections::HashMap;
        let mut map: HashMap<Vec<u8>, String> = HashMap::new();
        map.insert(vec![255, 255], "test".to_string());

        let result = rmp_serde::to_vec(&map);
        if let Err(rmp_err) = result {
            let krz_err: XbergError = rmp_err.into();
            assert!(matches!(krz_err, XbergError::Serialization { .. }));
        }
    }

    #[test]
    fn test_rmp_decode_error_conversion() {
        let invalid_msgpack = vec![0xFF, 0xFF, 0xFF];
        let rmp_err = rmp_serde::from_slice::<String>(&invalid_msgpack).unwrap_err();
        let krz_err: XbergError = rmp_err.into();
        assert!(matches!(krz_err, XbergError::Serialization { .. }));
    }

    #[test]
    #[cfg(feature = "pdf")]
    fn test_pdf_error_conversion() {
        let pdf_err = crate::pdf::error::PdfError::InvalidPdf("corrupt PDF".to_string());
        let krz_err: XbergError = pdf_err.into();
        assert!(matches!(krz_err, XbergError::Parsing { .. }));
    }

    #[test]
    fn test_error_debug() {
        let err = XbergError::validation("test");
        let debug_str = format!("{:?}", err);
        assert!(debug_str.contains("Validation"));
    }

    #[test]
    fn test_lock_poisoned_error() {
        let err = XbergError::LockPoisoned("Registry lock poisoned".to_string());
        assert_eq!(err.to_string(), "Lock poisoned: Registry lock poisoned");
    }

    #[test]
    fn test_io_error_bubbles_unchanged() {
        fn read_file() -> Result<String> {
            let content = std::fs::read_to_string("/nonexistent/file.txt")?;
            Ok(content)
        }

        let result = read_file();
        assert!(result.is_err());
        assert!(matches!(result.unwrap_err(), XbergError::Io(_)));
    }

    #[test]
    fn test_io_error_not_found() {
        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "file not found");
        let krz_err: XbergError = io_err.into();
        assert!(matches!(krz_err, XbergError::Io(_)));
        assert!(krz_err.to_string().contains("file not found"));
    }

    #[test]
    fn test_io_error_permission_denied() {
        let io_err = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "permission denied");
        let krz_err: XbergError = io_err.into();
        assert!(matches!(krz_err, XbergError::Io(_)));
        assert!(krz_err.to_string().contains("permission denied"));
    }

    #[test]
    fn test_io_error_invalid_data_vs_parsing() {
        let io_err = std::io::Error::new(std::io::ErrorKind::InvalidData, "corrupted data");
        let krz_err: XbergError = io_err.into();
        assert!(matches!(krz_err, XbergError::Io(_)));

        let parse_err = XbergError::parsing("corrupted format");
        assert!(matches!(parse_err, XbergError::Parsing { .. }));
    }

    fn plugin_error() -> XbergError {
        XbergError::Plugin {
            message: "plugin failed".to_string(),
            plugin_name: "test-plugin".to_string(),
        }
    }

    #[cfg(feature = "api")]
    #[test]
    fn should_categorize_validation_and_unsupported_format_as_bad_request() {
        assert_eq!(
            XbergError::validation("t").api_status_category(),
            ApiStatusCategory::Validation
        );
        assert_eq!(
            XbergError::UnsupportedFormat("t".to_string()).api_status_category(),
            ApiStatusCategory::Validation
        );
    }

    #[cfg(feature = "api")]
    #[test]
    fn should_categorize_parsing_and_ocr_as_unprocessable_entity() {
        assert_eq!(
            XbergError::parsing("t").api_status_category(),
            ApiStatusCategory::Unprocessable
        );
        assert_eq!(
            XbergError::ocr("t").api_status_category(),
            ApiStatusCategory::Unprocessable
        );
        assert_eq!(
            XbergError::encrypted("docx", "t").api_status_category(),
            ApiStatusCategory::Unprocessable
        );
    }

    #[cfg(feature = "api")]
    #[test]
    fn should_default_remaining_variants_to_internal_server_error() {
        assert_eq!(
            XbergError::Io(std::io::Error::other("t")).api_status_category(),
            ApiStatusCategory::Internal
        );
        assert_eq!(
            XbergError::Other("t".to_string()).api_status_category(),
            ApiStatusCategory::Internal
        );
        assert_eq!(plugin_error().api_status_category(), ApiStatusCategory::Internal);
    }

    #[test]
    fn should_keep_the_frozen_code_table() {
        // Exhaustive, so a new kind does not compile until it has a row below. ~keep
        fn row(kind: ErrorKind) -> usize {
            match kind {
                ErrorKind::Io => 0,
                ErrorKind::Parsing => 1,
                ErrorKind::Ocr => 2,
                ErrorKind::Validation => 3,
                ErrorKind::Cache => 4,
                ErrorKind::ImageProcessing => 5,
                ErrorKind::Serialization => 6,
                ErrorKind::MissingDependency => 7,
                ErrorKind::Plugin => 8,
                ErrorKind::LockPoisoned => 9,
                ErrorKind::UnsupportedFormat => 10,
                ErrorKind::Embedding => 11,
                ErrorKind::Reranking => 12,
                ErrorKind::Transcription => 13,
                ErrorKind::Timeout => 14,
                ErrorKind::Cancelled => 15,
                ErrorKind::Security => 16,
                ErrorKind::Other => 17,
                ErrorKind::RegistryBusy => 18,
                ErrorKind::Encrypted => 19,
                ErrorKind::Runtime => 20,
                ErrorKind::Inference => 21,
                ErrorKind::AllPagesOcrFailed => 22,
                ErrorKind::Network => 23,
            }
        }
        let table: [(ErrorKind, u32, &str); 24] = [
            (ErrorKind::Io, 1000, "io"),
            (ErrorKind::Parsing, 1001, "parsing"),
            (ErrorKind::Ocr, 1002, "ocr"),
            (ErrorKind::Validation, 1003, "validation"),
            (ErrorKind::Cache, 1004, "cache"),
            (ErrorKind::ImageProcessing, 1005, "image_processing"),
            (ErrorKind::Serialization, 1006, "serialization"),
            (ErrorKind::MissingDependency, 1007, "missing_dependency"),
            (ErrorKind::Plugin, 1008, "plugin"),
            (ErrorKind::LockPoisoned, 1009, "lock_poisoned"),
            (ErrorKind::UnsupportedFormat, 1010, "unsupported_format"),
            (ErrorKind::Embedding, 1011, "embedding"),
            (ErrorKind::Reranking, 1012, "reranking"),
            (ErrorKind::Transcription, 1013, "transcription"),
            (ErrorKind::Timeout, 1014, "timeout"),
            (ErrorKind::Cancelled, 1015, "cancelled"),
            (ErrorKind::Security, 1016, "security"),
            (ErrorKind::Other, 1017, "other"),
            (ErrorKind::RegistryBusy, 1018, "registry_busy"),
            (ErrorKind::Encrypted, 1019, "encrypted"),
            (ErrorKind::Runtime, 1020, "runtime"),
            (ErrorKind::Inference, 1021, "inference"),
            (ErrorKind::AllPagesOcrFailed, 1022, "ocr_all_pages_failed"),
            (ErrorKind::Network, 1023, "network"),
        ];

        for (index, (kind, code, error_type)) in table.into_iter().enumerate() {
            assert_eq!(row(kind), index);
            assert_eq!(kind.code(), code, "{kind:?}");
            assert_eq!(kind.error_type(), error_type, "{kind:?}");
            assert_eq!(ErrorKind::from_code(code), Some(kind), "{kind:?}");
        }
        assert_eq!(ErrorKind::from_code(999), None);
        assert_eq!(ErrorKind::from_code(1024), None);
    }

    #[test]
    fn should_classify_every_variant() {
        let cases = [
            (XbergError::Io(std::io::Error::other("t")), ErrorKind::Io),
            (XbergError::parsing("t"), ErrorKind::Parsing),
            (XbergError::ocr("t"), ErrorKind::Ocr),
            (XbergError::validation("t"), ErrorKind::Validation),
            (XbergError::cache("t"), ErrorKind::Cache),
            (XbergError::image_processing("t"), ErrorKind::ImageProcessing),
            (XbergError::serialization("t"), ErrorKind::Serialization),
            (
                XbergError::MissingDependency("t".to_string()),
                ErrorKind::MissingDependency,
            ),
            (plugin_error(), ErrorKind::Plugin),
            (XbergError::LockPoisoned("t".to_string()), ErrorKind::LockPoisoned),
            (
                XbergError::UnsupportedFormat("t/mime".to_string()),
                ErrorKind::UnsupportedFormat,
            ),
            (XbergError::embedding("t"), ErrorKind::Embedding),
            (XbergError::reranking("t"), ErrorKind::Reranking),
            (XbergError::transcription("t"), ErrorKind::Transcription),
            (
                XbergError::Timeout {
                    elapsed_ms: 1,
                    limit_ms: 2,
                },
                ErrorKind::Timeout,
            ),
            (XbergError::Cancelled, ErrorKind::Cancelled),
            (XbergError::security("t"), ErrorKind::Security),
            (XbergError::Other("t".to_string()), ErrorKind::Other),
            (
                XbergError::RegistryBusy {
                    registry: "post-processor",
                },
                ErrorKind::RegistryBusy,
            ),
            (XbergError::runtime("t"), ErrorKind::Runtime),
            (XbergError::inference("layout", "t"), ErrorKind::Inference),
            (XbergError::encrypted("docx", "t"), ErrorKind::Encrypted),
            (
                XbergError::Network {
                    message: "t".to_string(),
                    status: None,
                    source: None,
                },
                ErrorKind::Network,
            ),
        ];

        for (error, kind) in cases {
            assert_eq!(error.kind(), kind, "{error}");
            assert_eq!(error.code(), kind.code(), "{error}");
            assert_eq!(error.error_type(), kind.error_type(), "{error}");
        }
    }

    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    #[test]
    fn should_classify_an_all_page_ocr_failure_as_its_own_kind() {
        let error = XbergError::all_page_ocr_failure("m".into(), "c".into(), XbergError::ocr("t"));

        assert_eq!(error.kind(), ErrorKind::AllPagesOcrFailed);
        assert_eq!(error.code(), 1022);
        assert_eq!(error.error_type(), "ocr_all_pages_failed");
        assert!(!error.is_retryable());
    }

    #[test]
    fn should_retry_only_transient_errors() {
        let timeout = XbergError::Timeout {
            elapsed_ms: 2,
            limit_ms: 1,
        };

        assert!(timeout.is_retryable());
        assert!(
            XbergError::RegistryBusy {
                registry: "post-processor"
            }
            .is_retryable()
        );
        assert!(!XbergError::validation("t").is_retryable());
        assert!(!XbergError::Io(std::io::Error::other("t")).is_retryable());
        assert!(!XbergError::runtime("t").is_retryable());
        assert!(!XbergError::inference("layout", "t").is_retryable());
        assert!(!XbergError::encrypted("docx", "t").is_retryable());
    }

    #[test]
    fn failure_kind_is_read_from_the_source_chain() {
        let marked = |kind| {
            let inner = XbergError::parsing_with_source("t", ClassifiedFailure::new(kind, "t", None));
            XbergError::ocr_with_source("outer", inner)
        };

        for (kind, retryable) in [
            (FailureKind::Transport, true),
            (FailureKind::RateLimited, true),
            (FailureKind::Timeout, true),
            (FailureKind::Rejected, false),
            (FailureKind::Decode, false),
            (FailureKind::ModelLoad, false),
        ] {
            assert_eq!(marked(kind).failure_kind(), Some(kind));
            assert_eq!(marked(kind).is_retryable(), retryable, "{kind:?}");
        }
        let timeout = XbergError::Timeout {
            elapsed_ms: 2,
            limit_ms: 1,
        };
        assert_eq!(timeout.failure_kind(), Some(FailureKind::Timeout));
        let wrapped = XbergError::parsing_with_source("t", timeout);
        assert_eq!(wrapped.failure_kind(), Some(FailureKind::Timeout));
        assert_eq!(XbergError::parsing("t").failure_kind(), None);
    }

    #[cfg(feature = "url-ingestion")]
    fn mapped(error: crawlberg::CrawlError) -> XbergError {
        map_crawl_error(error, std::time::Duration::from_secs(3))
    }

    #[cfg(feature = "url-ingestion")]
    #[test]
    fn map_crawl_error_reports_timeouts_with_the_request_limit() {
        for error in [
            crawlberg::CrawlError::timeout("t"),
            crawlberg::CrawlError::browser_timeout("t"),
        ] {
            assert!(matches!(
                mapped(error),
                XbergError::Timeout {
                    elapsed_ms: 3000,
                    limit_ms: 3000
                }
            ));
        }
    }

    #[cfg(feature = "url-ingestion")]
    #[test]
    fn map_crawl_error_reports_fetch_failures_as_network_errors() {
        let not_found = mapped(crawlberg::CrawlError::not_found("x"));

        assert!(
            matches!(
                &not_found,
                XbergError::Network { status: Some(404), message, .. }
                    if message == "crawlberg URL extraction failed: not_found: x"
            ),
            "{not_found:?}"
        );
        assert_eq!(not_found.code(), 1023);
        assert_eq!(not_found.failure_kind(), Some(FailureKind::Rejected));
        assert!(!not_found.is_retryable());

        let bad_gateway = mapped(crawlberg::CrawlError::bad_gateway("x"));
        assert!(matches!(bad_gateway, XbergError::Network { status: Some(502), .. }));
        assert!(bad_gateway.is_retryable());

        let rate_limited = mapped(crawlberg::CrawlError::rate_limited("x"));
        assert_eq!(rate_limited.failure_kind(), Some(FailureKind::RateLimited));
    }

    #[cfg(feature = "url-ingestion")]
    #[test]
    fn map_crawl_error_separates_dns_failures_from_ssrf_refusals() {
        let unresolved = mapped(crawlberg::CrawlError::from(crawlberg::SsrfError::DnsResolutionFailed(
            "x".into(),
        )));

        assert!(
            matches!(unresolved, XbergError::Network { status: None, .. }),
            "{unresolved:?}"
        );
        assert_eq!(unresolved.failure_kind(), Some(FailureKind::Transport));
        assert!(unresolved.is_retryable());

        let refused = mapped(crawlberg::CrawlError::from(crawlberg::SsrfError::DeniedByPolicy {
            reason: "loopback",
        }));
        assert_eq!(refused.kind(), ErrorKind::Security);
        assert!(!refused.is_retryable());
    }

    #[cfg(feature = "url-ingestion")]
    #[test]
    fn map_crawl_error_keeps_configuration_and_conversion_errors_apart() {
        assert_eq!(
            mapped(crawlberg::CrawlError::invalid_config("x")).kind(),
            ErrorKind::Validation
        );
        assert_eq!(
            mapped(crawlberg::CrawlError::unsupported("x")).kind(),
            ErrorKind::Validation
        );
        assert_eq!(
            mapped(crawlberg::CrawlError::conversion_failed("x")).kind(),
            ErrorKind::Parsing
        );
    }

    #[cfg(feature = "mcp")]
    #[test]
    fn should_categorize_client_input_errors_as_invalid_params_for_mcp() {
        assert_eq!(
            XbergError::validation("t").mcp_error_category(),
            McpErrorCategory::InvalidParams
        );
        assert_eq!(
            XbergError::UnsupportedFormat("t".to_string()).mcp_error_category(),
            McpErrorCategory::InvalidParams
        );
        assert_eq!(
            XbergError::MissingDependency("t".to_string()).mcp_error_category(),
            McpErrorCategory::InvalidParams
        );
        assert_eq!(
            XbergError::security("t").mcp_error_category(),
            McpErrorCategory::InvalidParams
        );
    }

    #[cfg(feature = "mcp")]
    #[test]
    fn should_categorize_parsing_as_parse_error_for_mcp() {
        assert_eq!(
            XbergError::parsing("t").mcp_error_category(),
            McpErrorCategory::DocumentParse
        );
    }

    #[cfg(feature = "mcp")]
    #[test]
    fn should_categorize_cancelled_as_cancelled_for_mcp() {
        assert_eq!(XbergError::Cancelled.mcp_error_category(), McpErrorCategory::Cancelled);
    }

    #[cfg(feature = "mcp")]
    #[test]
    fn should_default_remaining_variants_to_internal_for_mcp() {
        assert_eq!(
            XbergError::Io(std::io::Error::other("t")).mcp_error_category(),
            McpErrorCategory::Internal
        );
        assert_eq!(XbergError::ocr("t").mcp_error_category(), McpErrorCategory::Internal);
        assert_eq!(XbergError::cache("t").mcp_error_category(), McpErrorCategory::Internal);
        assert_eq!(
            XbergError::image_processing("t").mcp_error_category(),
            McpErrorCategory::Internal
        );
        assert_eq!(
            XbergError::serialization("t").mcp_error_category(),
            McpErrorCategory::Internal
        );
        assert_eq!(plugin_error().mcp_error_category(), McpErrorCategory::Internal);
        assert_eq!(
            XbergError::LockPoisoned("t".to_string()).mcp_error_category(),
            McpErrorCategory::Internal
        );
        assert_eq!(
            XbergError::embedding("t").mcp_error_category(),
            McpErrorCategory::Internal
        );
        assert_eq!(
            XbergError::Timeout {
                elapsed_ms: 1,
                limit_ms: 2
            }
            .mcp_error_category(),
            McpErrorCategory::Internal
        );
        assert_eq!(
            XbergError::Other("t".to_string()).mcp_error_category(),
            McpErrorCategory::Internal
        );
        assert_eq!(
            XbergError::transcription("t").mcp_error_category(),
            McpErrorCategory::Internal
        );
        assert_eq!(
            XbergError::reranking("t").mcp_error_category(),
            McpErrorCategory::Internal
        );
    }
}
