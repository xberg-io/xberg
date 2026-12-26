//! Error types for the PDF library.
//!
//! This module defines all error types that can occur during PDF parsing and processing.

#![forbid(unsafe_code)]

/// Result type alias for PDF library operations.
pub type Result<T> = std::result::Result<T, Error>;

/// Error types that can occur during PDF processing.
#[derive(Debug, thiserror::Error)]
#[allow(clippy::enum_variant_names)]
#[non_exhaustive]
pub enum Error {
    /// Invalid PDF header (expected '%PDF-')
    #[error("Invalid PDF header: expected '%PDF-', found '{0}'")]
    InvalidHeader(String),

    /// Unsupported PDF version
    #[error("Unsupported PDF version: {0}")]
    UnsupportedVersion(String),

    /// Parse error at specific byte offset
    #[error("Failed to parse object at byte {offset}: {reason}")]
    ParseError {
        /// Byte offset where error occurred
        offset: usize,
        /// Reason for parse failure
        reason: String,
    },

    /// Parse warning (non-fatal)
    #[error("Parse warning at byte {offset}: {message}")]
    ParseWarning {
        /// Byte offset where warning occurred
        offset: usize,
        /// Warning message
        message: String,
    },

    /// Invalid cross-reference table
    #[error("Invalid cross-reference table")]
    InvalidXref,

    /// Referenced object not found in cross-reference table
    #[error("Object not found: {0} {1} R")]
    ObjectNotFound(u32, u16),

    /// Object has wrong type
    #[error("Invalid object type: expected {expected}, found {found}")]
    InvalidObjectType {
        /// Expected object type
        expected: String,
        /// Actual object type found
        found: String,
    },

    /// Unexpected end of file
    #[error("End of file reached unexpectedly")]
    UnexpectedEof,

    /// IO error
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    /// UTF-8 decoding error
    #[error("UTF-8 decoding error: {0}")]
    Utf8Error(#[from] std::str::Utf8Error),

    /// Unsupported feature
    #[error("Unsupported feature: {0}")]
    Unsupported(String),

    /// Invalid PDF structure (generic)
    #[error("Invalid PDF: {0}")]
    InvalidPdf(String),

    /// The page tree cannot be read: the catalog has no usable `/Pages`, or its root lacks a
    /// usable `/Count`. Displayed like [`Error::InvalidPdf`]; kept apart so a caller can tell a
    /// damaged page tree from a damaged trailer or catalog.
    #[error("Invalid PDF: {0}")]
    InvalidPageTree(String),

    /// Stream decoding error
    #[error("Stream decoding error: {0}")]
    Decode(String),

    /// Encoding error (e.g., image encoding)
    #[error("Encoding error: {0}")]
    Encode(String),

    /// Unsupported stream filter
    #[error("Unsupported filter: {0}")]
    UnsupportedFilter(String),

    /// Font error
    #[error("Font error: {0}")]
    Font(String),

    /// Image error
    #[error("Image error: {0}")]
    Image(String),

    /// Circular reference detected in object graph
    #[error("Circular reference detected: object {0}")]
    CircularReference(crate::object::ObjectRef),

    /// Recursion depth limit exceeded
    #[error("Recursion depth limit exceeded (max: {0})")]
    RecursionLimitExceeded(u32),

    /// Invalid operation (e.g., calling methods on uninitialized document)
    #[error("Invalid operation: {0}")]
    InvalidOperation(String),

    /// Layout analysis error
    #[error("Layout analysis error: {0}")]
    LayoutAnalysis(String),

    /// PDF is encrypted and has not been authenticated with the correct password.
    ///
    /// This error is returned when attempting to extract content from a PDF that
    /// requires a password. Call `authenticate(password)` or open with
    /// `PdfDocument::open_with_password()` before extracting content.
    #[error("PDF is encrypted and requires a password. Call authenticate(password) before extracting content.")]
    EncryptedPdf,

    /// Runtime error during PostScript Type 4 function evaluation
    /// (stack underflow, typecheck, division by zero, overflow, undefined
    /// operations).
    ///
    /// Distinct from [`Error::InvalidPdf`], which means a malformed parse;
    /// `Type4Runtime` means a syntactically valid program failed at execution
    /// time. Callers should typically fall back to a default gray rendering
    /// rather than failing the entire page.
    #[error("Type 4 runtime error: {0}")]
    Type4Runtime(String),

    /// The input asks for more of a resource than the reader allows.
    #[error(
        "{limit} limit exceeded: {value} > {max}{}",
        .filter.map_or_else(String::new, |name| format!(" in {name}"))
    )]
    LimitExceeded {
        /// Name of the limit, such as `decoded_bytes`.
        limit: &'static str,
        /// Amount that was asked for or produced.
        value: u64,
        /// Largest amount allowed.
        max: u64,
        /// Stream filter whose decode crossed the limit, when one did.
        filter: Option<&'static str>,
    },

    /// The document does not carry the requested feature, such as an XFA form.
    #[error("{0}")]
    NotPresent(&'static str),

    /// The caller's [`ResourceLimits::interrupt`](crate::ResourceLimits::interrupt) asked to stop.
    #[error("Operation cancelled")]
    Cancelled,
}

impl Error {
    pub(crate) const fn telemetry_code(&self) -> &'static str {
        match self {
            Self::InvalidHeader(_) => "invalid_header",
            Self::UnsupportedVersion(_) => "unsupported_version",
            Self::ParseError { .. } => "parse_error",
            Self::ParseWarning { .. } => "parse_warning",
            Self::InvalidXref => "invalid_xref",
            Self::ObjectNotFound(_, _) => "object_not_found",
            Self::InvalidObjectType { .. } => "invalid_object_type",
            Self::UnexpectedEof => "unexpected_eof",
            Self::Io(_) => "io_error",
            Self::Utf8Error(_) => "utf8_error",
            Self::Unsupported(_) => "unsupported",
            Self::InvalidPdf(_) => "invalid_pdf",
            Self::InvalidPageTree(_) => "invalid_page_tree",
            Self::Decode(_) => "decode_error",
            Self::Encode(_) => "encode_error",
            Self::UnsupportedFilter(_) => "unsupported_filter",
            Self::Font(_) => "font_error",
            Self::Image(_) => "image_error",
            Self::CircularReference(_) => "circular_reference",
            Self::RecursionLimitExceeded(_) => "recursion_limit_exceeded",
            Self::InvalidOperation(_) => "invalid_operation",
            Self::LayoutAnalysis(_) => "layout_analysis_error",
            Self::EncryptedPdf => "encrypted_pdf",
            Self::Type4Runtime(_) => "type4_runtime_error",
            Self::LimitExceeded { .. } => "limit_exceeded",
            Self::NotPresent(_) => "not_present",
            Self::Cancelled => "cancelled",
        }
    }

    pub(crate) const fn telemetry_offset(&self) -> Option<usize> {
        match self {
            Self::ParseError { offset, .. } | Self::ParseWarning { offset, .. } => Some(*offset),
            _ => None,
        }
    }
}

pub(crate) fn trace_recovery(operation: &'static str, error: &Error) {
    crate::diagnostics::diag_warn!(
        target: crate::LOG_TARGET_ROOT,
        operation,
        error_code = error.telemetry_code(),
        error_offset = ?error.telemetry_offset(),
        "PDF operation degraded"
    );
}

pub(crate) fn trace_failure(operation: &'static str, error: &Error) {
    crate::diagnostics::diag_error!(
        target: crate::LOG_TARGET_ROOT,
        operation,
        error_code = error.telemetry_code(),
        error_offset = ?error.telemetry_offset(),
        "PDF operation failed"
    );
}

pub(crate) fn trace_recovery_count(operation: &'static str, error_code: &'static str, skipped_count: usize) {
    crate::diagnostics::diag_warn!(
        target: crate::LOG_TARGET_ROOT,
        operation,
        error_code,
        skipped_count,
        "PDF recovery skipped malformed input"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_invalid_header_error() {
        let err = Error::InvalidHeader("NotAPDF".to_string());
        let msg = format!("{}", err);
        assert!(msg.contains("Invalid PDF header"));
        assert!(msg.contains("NotAPDF"));
    }

    #[test]
    fn test_unsupported_version_error() {
        let err = Error::UnsupportedVersion("3.0".to_string());
        let msg = format!("{}", err);
        assert!(msg.contains("Unsupported PDF version"));
        assert!(msg.contains("3.0"));
    }

    #[test]
    fn test_parse_error() {
        let err = Error::ParseError {
            offset: 1234,
            reason: "invalid token".to_string(),
        };
        let msg = format!("{}", err);
        assert!(msg.contains("1234"));
        assert!(msg.contains("invalid token"));
    }

    #[test]
    fn test_object_not_found_error() {
        let err = Error::ObjectNotFound(10, 0);
        let msg = format!("{}", err);
        assert!(msg.contains("10 0 R"));
    }

    #[test]
    fn test_invalid_object_type_error() {
        let err = Error::InvalidObjectType {
            expected: "Dictionary".to_string(),
            found: "Array".to_string(),
        };
        let msg = format!("{}", err);
        assert!(msg.contains("Dictionary"));
        assert!(msg.contains("Array"));
    }

    #[test]
    fn test_error_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Error>();
    }

    #[test]
    fn limit_and_absence_errors_carry_their_own_text_and_code() {
        let limit = Error::LimitExceeded {
            limit: "decoded_bytes",
            value: 65,
            max: 64,
            filter: None,
        };
        assert_eq!(limit.to_string(), "decoded_bytes limit exceeded: 65 > 64");
        let filtered = Error::LimitExceeded {
            limit: "decoded_bytes",
            value: 65,
            max: 64,
            filter: Some("LZWDecode"),
        };
        assert_eq!(
            filtered.to_string(),
            "decoded_bytes limit exceeded: 65 > 64 in LZWDecode"
        );
        assert_eq!(limit.telemetry_code(), "limit_exceeded");

        let absent = Error::NotPresent("No AcroForm in document");
        assert_eq!(absent.to_string(), "No AcroForm in document");
        assert_eq!(absent.telemetry_code(), "not_present");

        assert_eq!(Error::Cancelled.to_string(), "Operation cancelled");
        assert_eq!(Error::Cancelled.telemetry_code(), "cancelled");
    }

    #[test]
    fn test_encrypted_pdf_error() {
        let err = Error::EncryptedPdf;
        let msg = format!("{}", err);
        assert!(msg.contains("encrypted"));
        assert!(msg.contains("password"));
    }
}
