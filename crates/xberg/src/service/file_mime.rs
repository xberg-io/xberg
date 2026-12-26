//! File type detection shared by the MCP server and the CLI.

use std::path::Path;

use crate::core::config::MimeDetectionPolicy;
use crate::extractors::security::SecurityLimits;

/// The MIME type of the file at `path`, judged by its content and refined by its extension, as
/// extraction judges it under the default detection policy. `limits` bounds what reading the content
/// may open.
///
/// # Errors
///
/// An I/O error when the file cannot be read, a validation error for a path that is not a regular
/// file, and the detection error when neither the content nor the extension names a type.
pub fn detect_file_mime_type(path: impl AsRef<Path>, limits: &SecurityLimits) -> crate::Result<String> {
    let path = path.as_ref();
    // Checked before opening: only a regular file has content that can be read to its end. ~keep
    if !std::fs::metadata(path)?.is_file() {
        return Err(crate::XbergError::validation(format!(
            "Not a regular file: {}",
            path.display()
        )));
    }
    let mut file = std::fs::File::open(path)?;
    crate::core::mime::detect_or_validate_file(path, &mut file, None, MimeDetectionPolicy::PreferContent, limits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detect(name: &str, content: &[u8]) -> String {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(name);
        std::fs::write(&path, content).expect("write");
        detect_file_mime_type(&path, &SecurityLimits::default()).expect("a detectable file")
    }

    #[test]
    fn content_outranks_a_disagreeing_extension() {
        assert_eq!(detect("report.txt", b"%PDF-1.7\n"), "application/pdf");
    }

    #[test]
    fn a_file_without_an_extension_is_typed_by_its_content() {
        assert_eq!(detect("report", b"%PDF-1.7\n"), "application/pdf");
    }

    #[test]
    fn a_text_extension_refines_plain_text_content() {
        assert_eq!(detect("notes.md", b"a line of text\n"), "text/markdown");
    }

    #[test]
    fn a_directory_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");

        let error = detect_file_mime_type(dir.path(), &SecurityLimits::default()).expect_err("not a file");

        assert!(matches!(error, crate::XbergError::Validation { .. }), "{error}");
    }
}
