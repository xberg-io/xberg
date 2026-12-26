//! PaddleOCR backend using ONNX Runtime.
//!
//! This module provides a PaddleOCR implementation that uses ONNX Runtime
//! for inference, enabling high-quality OCR without Python dependencies.
//!
//! # Features
//!
//! - PP-OCRv5 model support (server detection, per-family recognition)
//! - Excellent CJK (Chinese, Japanese, Korean) recognition
//! - Pure Rust implementation via `paddle-ocr-rs`
//! - Shared ONNX Runtime with embeddings feature
//!
//! # Model Files
//!
//! PaddleOCR requires three model files:
//! - Detection model (`*_det_*.onnx`)
//! - Classification model (`*_cls_*.onnx`)
//! - Recognition model (`*_rec_*.onnx`)
//!
//! Models are auto-downloaded on first use through the standard Hugging Face
//! cache (`HF_HUB_CACHE`, `HUGGINGFACE_HUB_CACHE`, or `$HF_HOME/hub`).
//!
//! # Example
//!
//! ```rust,ignore
//! use xberg::ocr::paddle::PaddleOcrBackend;
//! use xberg::plugins::OcrBackend;
//! use xberg::OcrConfig;
//!
//! let backend = PaddleOcrBackend::new()?;
//! let config = OcrConfig {
//!     language: "ch".to_string(),
//!     ..Default::default()
//! };
//!
//! let result = backend.process_image(&image_bytes, &config).await?;
//! println!("Extracted: {}", result.content);
//! ```

#[cfg(paddle_ocr)]
mod backend;
mod config;
#[cfg(paddle_ocr)]
mod line_columns;
pub(crate) mod model_manager;

/// Cross-engine (ORT vs tract) parity coverage for the classical PaddleOCR models.
///
/// Needs *both* engines linked into one binary, which is exactly the
/// `paddle-ocr-ort` + `paddle-ocr-tract` combination — see the module docs for the
/// full command line.
#[cfg(all(test, feature = "paddle-ocr-ort", feature = "paddle-ocr-tract"))]
mod tract_parity;

#[cfg(paddle_ocr)]
pub use backend::PaddleOcrBackend;
#[cfg(all(paddle_ocr, feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
pub(crate) use backend::RequiredModelSet;
#[cfg(feature = "paddle-ocr-ort")]
pub(crate) use backend::clear_paddle_engine_caches;
pub use config::{PaddleInferenceBackend, PaddleLanguage, PaddleOcrConfig};
pub use model_manager::{ModelPaths, RecModelPaths, ResolvedRecModel, SharedModelPaths};

#[cfg(paddle_ocr)]
pub use crate::models::ModelManifestEntry;
#[cfg(paddle_ocr)]
pub use model_manager::{ModelCacheStats, ModelManager};

/// Supported languages for PaddleOCR.
///
/// PaddleOCR supports 15+ optimized language models covering 80+ languages
/// via 11 script-family recognition models (all PP-OCRv5).
pub const SUPPORTED_LANGUAGES: &[&str] = &[
    "ch",
    "en",
    "french",
    "german",
    "korean",
    "japan",
    "chinese_cht",
    "latin",
    "cyrillic",
    "thai",
    "greek",
    "arabic",
    "devanagari",
    "tamil",
    "telugu",
];

/// Map a PaddleOCR language code to its script family.
///
/// Script families group languages that share a single recognition model.
/// For example, French, German, and Spanish all use the `latin` rec model.
/// Chinese simplified, traditional, and Japanese share the `chinese` rec model.
///
/// # Script Families (11, all PP-OCRv5)
///
/// | Family | Languages |
/// |---|---|
/// | `english` | English |
/// | `chinese` | Chinese (simplified+traditional), Japanese |
/// | `latin` | French, German, Spanish, Italian, 40+ more |
/// | `korean` | Korean |
/// | `eslav` | Russian, Ukrainian, Belarusian |
/// | `thai` | Thai |
/// | `greek` | Greek |
/// | `arabic` | Arabic, Persian, Urdu |
/// | `devanagari` | Hindi, Marathi, Sanskrit, Nepali |
/// | `tamil` | Tamil |
/// | `telugu` | Telugu |
#[cfg(paddle_ocr)]
pub(crate) fn language_to_script_family(paddle_lang: &str) -> &'static str {
    match paddle_lang {
        "en" => "english",
        "ch" | "japan" | "chinese_cht" => "chinese",
        "korean" => "korean",
        "french" | "german" | "latin" => "latin",
        "cyrillic" => "eslav",
        "thai" => "thai",
        "greek" => "greek",
        "arabic" => "arabic",
        "devanagari" => "devanagari",
        "tamil" => "tamil",
        "telugu" => "telugu",
        _ => "english",
    }
}

/// Map Xberg language codes to PaddleOCR language codes.
#[cfg(paddle_ocr)]
pub(crate) fn map_language_code(xberg_code: &str) -> Option<&'static str> {
    crate::ocr_language::lookup(xberg_code).and_then(|language| language.paddle)
}

/// Select the PaddleOCR recognition language for a request and report what the
/// selection cannot cover.
///
/// PaddleOCR loads one recognition model per call. The first requested language
/// selects it, except that an English-first request prefers a later Korean or
/// Japanese model because those models also cover Latin text. A language the
/// selected model does not cover emits a `ProcessingWarning` instead of being
/// silently dropped (#1346).
///
/// # Errors
///
/// Returns a validation error when PaddleOCR has no model for one of the languages.
#[cfg(paddle_ocr)]
pub(crate) fn select_paddle_language(
    languages: &[String],
) -> crate::Result<(&'static str, Vec<crate::types::ProcessingWarning>)> {
    use std::borrow::Cow;

    crate::ocr_language::check_for_backend(crate::plugins::registry::PADDLE_OCR, languages, false)?;
    let mut warnings = Vec::new();
    let paddle_lang = match languages.first().and_then(|language| map_language_code(language)) {
        Some("en") | None => languages
            .iter()
            .filter_map(|language| map_language_code(language))
            // Korean and Japanese recognition models also cover Latin text. ~keep
            .find(|code| matches!(*code, "korean" | "japan"))
            .unwrap_or("en"),
        Some(code) => code,
    };

    let uncovered: Vec<&str> = languages
        .iter()
        .map(String::as_str)
        .filter(|lang| map_language_code(lang).is_none_or(|code| !paddle_model_covers(paddle_lang, code)))
        .collect();

    if !uncovered.is_empty() {
        tracing::warn!(
            selected = %paddle_lang,
            uncovered = %uncovered.join(", "),
            "paddle-ocr: single recognition model per run; requested languages are not covered by the selected model and their text may be dropped"
        );
        warnings.push(crate::types::ProcessingWarning {
            source: Cow::Borrowed("paddle-ocr"),
            message: Cow::Owned(format!(
                "paddle-ocr uses a single recognition model per run; requested languages [{}] are not covered by the selected '{paddle_lang}' model and their text may be dropped",
                uncovered.join(", ")
            )),
        });
    }

    Ok((paddle_lang, warnings))
}

#[cfg(paddle_ocr)]
fn paddle_model_covers(selected: &str, requested: &str) -> bool {
    language_to_script_family(selected) == language_to_script_family(requested)
        || (matches!(selected, "korean" | "japan") && requested == "en")
}

#[cfg(all(test, paddle_ocr))]
mod language_selection_tests {
    use super::select_paddle_language;

    fn langs(codes: &[&str]) -> Vec<String> {
        codes.iter().map(|c| c.to_string()).collect()
    }

    #[test]
    fn test_single_language_no_warnings() {
        let (lang, warnings) = select_paddle_language(&langs(&["rus"])).unwrap();
        assert_eq!(lang, "cyrillic");
        assert!(warnings.is_empty());
    }

    #[test]
    fn test_same_family_languages_no_warnings() {
        let (lang, warnings) = select_paddle_language(&langs(&["fra", "deu", "spa"])).unwrap();
        assert_eq!(lang, "french");
        assert!(warnings.is_empty());
    }

    #[test]
    fn test_cross_family_language_warns() {
        let (lang, warnings) = select_paddle_language(&langs(&["eng", "rus"])).unwrap();
        assert_eq!(lang, "en");
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].message.contains("rus"));
        assert!(warnings[0].message.contains("'en'"));
    }

    #[test]
    fn should_reject_a_primary_language_without_a_model() {
        let error = select_paddle_language(&langs(&["cat"])).unwrap_err().to_string();
        assert_eq!(
            error,
            "Validation error: OCR language 'cat' cannot be read by backend 'paddle-ocr'"
        );
    }

    #[test]
    fn should_reject_a_secondary_language_without_a_model() {
        let error = select_paddle_language(&langs(&["eng", "cat"])).unwrap_err().to_string();
        assert_eq!(
            error,
            "Validation error: OCR language 'cat' cannot be read by backend 'paddle-ocr'"
        );
    }

    #[test]
    fn test_empty_list_defaults_to_english() {
        let (lang, warnings) = select_paddle_language(&[]).unwrap();
        assert_eq!(lang, "en");
        assert!(warnings.is_empty());
    }

    #[test]
    fn should_map_every_paddle_alias_to_its_model() {
        for (code, names) in [
            ("ch", "ch chi_sim zho zh chinese"),
            ("en", "en eng english"),
            ("french", "fr fra french"),
            ("german", "de deu german"),
            ("korean", "ko kor korean"),
            ("japan", "ja jpn jpn_vert japanese japan"),
            ("chinese_cht", "chi_tra zh_tw zh_hant chinese_cht"),
            ("cyrillic", "ru rus russian uk ukr ukrainian be bel belarusian cyrillic"),
            ("thai", "th tha thai"),
            ("greek", "el ell greek"),
            ("arabic", "ar ara arabic fa fas persian ur urd urdu"),
            (
                "devanagari",
                "hi hin hindi mr mar marathi sa san sanskrit ne nep nepali devanagari",
            ),
            ("tamil", "ta tam tamil"),
            ("telugu", "te tel telugu"),
            (
                "latin",
                "latin es spa spanish it ita italian pt por portuguese nl nld dutch pl pol polish sv swe swedish \
                 da dan danish no nor norwegian fi fin finnish cs ces czech sk slk slovak hr hrv croatian hu hun \
                 hungarian ro ron romanian tr tur turkish id ind indonesian ms msa malay vi vie vietnamese",
            ),
        ] {
            for name in names.split_whitespace() {
                assert_eq!(super::map_language_code(name), Some(code), "{name}");
            }
        }
    }

    #[test]
    fn should_map_vertical_japanese_to_japanese_model() {
        let (lang, warnings) = select_paddle_language(&langs(&["jpn_vert"])).unwrap();
        assert_eq!(lang, "japan");
        assert!(warnings.is_empty());
    }

    #[test]
    fn should_prioritize_korean_model_for_mixed_english_and_korean() {
        let (lang, warnings) = select_paddle_language(&langs(&["eng", "kor"])).unwrap();
        assert_eq!(lang, "korean");
        assert!(warnings.is_empty());
    }

    #[test]
    fn should_prioritize_japanese_model_for_mixed_english_and_vertical_japanese() {
        let (lang, warnings) = select_paddle_language(&langs(&["eng", "jpn_vert"])).unwrap();
        assert_eq!(lang, "japan");
        assert!(warnings.is_empty());
    }
}
