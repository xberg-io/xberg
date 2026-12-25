//! The public error enums take new variants without breaking the match of a caller.
//!
//! Each match lists every variant and a wildcard. On an exhaustive enum the wildcard is
//! unreachable, which the lint below turns into a compile error.

#![deny(unreachable_patterns)]

use xberg::XbergError;
use xberg::service::cache_admin::WarmError;

#[cfg(feature = "ocr")]
#[test]
fn ocr_error_takes_new_variants() {
    use xberg::ocr::OcrError;

    let label = match OcrError::CacheError("unreadable".to_string()) {
        OcrError::TesseractInitializationFailed(_)
        | OcrError::UnsupportedVersion(_)
        | OcrError::InvalidConfiguration(_)
        | OcrError::InvalidLanguageCode(_)
        | OcrError::ImageProcessingFailed(_)
        | OcrError::ProcessingFailed(_)
        | OcrError::IOError(_) => "other",
        OcrError::CacheError(_) => "cache",
        _ => "added later",
    };

    assert_eq!(label, "cache");
}

#[test]
fn warm_error_takes_new_variants() {
    let label = match WarmError::FormulaRecognition(XbergError::validation("unavailable")) {
        WarmError::PaddleOcr(_)
        | WarmError::Layout(_)
        | WarmError::LayoutModel { .. }
        | WarmError::Embedding { .. }
        | WarmError::Ner { .. } => "other",
        WarmError::FormulaRecognition(_) => "formula",
        _ => "added later",
    };

    assert_eq!(label, "formula");
}
