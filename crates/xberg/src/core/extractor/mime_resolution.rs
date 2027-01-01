//! MIME type resolution and format availability for the file and bytes routes.

use crate::core::config::{ExtractionConfig, MimeDetectionPolicy};
use crate::security::SecurityLimits;
use crate::{Result, XbergError};
use std::fs::{File, OpenOptions};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// What the MIME type is resolved for.
pub(super) enum MimeSource<'a> {
    /// A file, whose extension and content can both be read.
    Path(&'a Path),
    /// An in-memory payload.
    Bytes(&'a [u8]),
}

/// The MIME type extraction should run under.
///
/// A path is checked to be a regular file first and follows `config.mime_detection_policy`; the
/// forced-OCR checks of `config` are applied after the file is opened, so a missing file is
/// reported as such. Bytes are sniffed only when the hint is generic or absent, and their caller
/// validates the OCR configuration itself.
pub(super) async fn resolve_mime(
    source: MimeSource<'_>,
    hint: Option<&str>,
    config: &ExtractionConfig,
) -> Result<String> {
    match source {
        MimeSource::Path(path) => resolve_path_mime(path, hint, config).await,
        MimeSource::Bytes(content) => resolve_bytes_mime(content, hint.unwrap_or("application/octet-stream"), config),
    }
}

/// Reject a legacy Word or PowerPoint document in a build that cannot extract one.
pub(super) fn reject_legacy_office_without_feature(mime: &str) -> Result<()> {
    #[cfg(not(feature = "office"))]
    match mime {
        crate::core::mime::LEGACY_WORKS_MIME_TYPE => {
            return Err(XbergError::UnsupportedFormat(
                "Microsoft Works extraction requires the `office` feature".to_string(),
            ));
        }
        crate::core::mime::LEGACY_WORD_MIME_TYPE => {
            return Err(XbergError::UnsupportedFormat(
                "Legacy Word extraction requires the `office` feature".to_string(),
            ));
        }
        crate::core::mime::LEGACY_POWERPOINT_MIME_TYPE => {
            return Err(XbergError::UnsupportedFormat(
                "Legacy PowerPoint extraction requires the `office` feature".to_string(),
            ));
        }
        _ => {}
    }

    #[cfg(feature = "office")]
    let _ = mime;

    Ok(())
}

/// A caller-supplied `application/octet-stream` carries no information, so the bytes are sniffed
/// instead; anything else is validated as given.
fn resolve_bytes_mime(content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<String> {
    use crate::core::mime;

    let limits = config.security_limits.clone().unwrap_or_default();
    let validated_mime = if mime::is_generic_mime_type(mime_type) {
        #[cfg(feature = "tree-sitter")]
        {
            if config.tree_sitter.is_some() {
                if let Ok(text) = std::str::from_utf8(content) {
                    let trimmed = text.trim_start();
                    if tree_sitter_language_pack::detect_language_from_content(trimmed).is_some() {
                        mime::SOURCE_CODE_MIME_TYPE.to_string()
                    } else {
                        mime::detect_mime_type_from_bytes_with_limits(content, &limits)?
                    }
                } else {
                    mime::detect_mime_type_from_bytes_with_limits(content, &limits)?
                }
            } else {
                mime::detect_mime_type_from_bytes_with_limits(content, &limits)?
            }
        }
        #[cfg(not(feature = "tree-sitter"))]
        {
            mime::detect_mime_type_from_bytes_with_limits(content, &limits)?
        }
    } else {
        mime::validate_mime_type(mime_type)?
    };

    Ok(validated_mime)
}

fn open_regular_file(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        // ~keep: NONBLOCK prevents a FIFO open from pinning the detection task before handle metadata rejects it.
        options.custom_flags(libc::O_NONBLOCK);
    }

    let file = options.open(path).map_err(XbergError::from)?;
    if !file.metadata().map_err(XbergError::from)?.is_file() {
        return Err(XbergError::validation(
            "Extraction input must be a regular file".to_string(),
        ));
    }
    Ok(file)
}

fn resolve_path_mime_blocking(
    path: &Path,
    mime_type: Option<&str>,
    policy: MimeDetectionPolicy,
    limits: &SecurityLimits,
    ocr_check: Result<()>,
) -> Result<String> {
    let mut file = open_regular_file(path)?;
    ocr_check?;
    let detected = crate::core::mime::detect_or_validate_file(path, &mut file, mime_type, policy, limits);
    let named_mime = detected.as_deref().ok().or(mime_type).unwrap_or_default();
    crate::core::mime::reject_encrypted_ooxml(&mut file, named_mime, limits)?;
    detected
}

async fn resolve_path_mime(path: &Path, mime_type: Option<&str>, config: &ExtractionConfig) -> Result<String> {
    let policy = config.mime_detection_policy;
    let limits = config.security_limits.clone().unwrap_or_default();
    let ocr_check = super::validate_forced_ocr(config);

    #[cfg(async_native)]
    {
        let owned_path = path.to_path_buf();
        let owned_mime_type = mime_type.map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            resolve_path_mime_blocking(&owned_path, owned_mime_type.as_deref(), policy, &limits, ocr_check)
        })
        .await
        .map_err(|error| {
            tracing::error!(%error, "file MIME detection task failed");
            XbergError::Other("File MIME detection task failed".to_string())
        })?
    }

    #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
    {
        resolve_path_mime_blocking(path, mime_type, policy, &limits, ocr_check)
    }
}
