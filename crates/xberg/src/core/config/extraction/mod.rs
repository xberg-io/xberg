//! Main extraction configuration and environment variable handling.
//!
//! This module contains the main `ExtractionConfig` struct and related utilities
//! for loading configuration from files and applying environment variable overrides.
//!
//! The module is organized into focused submodules:
//! - `types`: Feature-specific configuration types (image, token reduction, language detection)
//! - `core`: Main ExtractionConfig struct and implementation
//! - `env`: Environment variable override support
//! - `loaders`: Configuration file loading with caching

mod core;
mod env;
mod file_config;
mod loaders;
mod ocr_switches;
mod runtime;
mod types;
mod wire;

#[cfg(test)]
mod ocr_mode_tests;

pub use self::core::ExtractionConfig;
pub use self::file_config::FileExtractionConfig;
pub(crate) use self::file_config::LegacyOcrSwitches;
pub use self::ocr_switches::OcrSwitches;
pub use self::runtime::ExtractionRuntime;
#[cfg(feature = "svg")]
pub use self::types::SvgOptions;
#[cfg(feature = "archives")]
pub(crate) use self::types::canonical_archive_image_ocr_mime;
#[cfg(any(feature = "archives", feature = "api", feature = "mcp"))]
pub(crate) use self::types::normalize_archive_image_ocr_rules;
pub use self::types::{
    ExtractInput, ExtractInputKind, ExtractionErrorItem, ExtractionErrorType, ExtractionResult, ExtractionSummary,
    ImageExtractionConfig, ImageOutputFormat, LanguageDetectionConfig, MimeDetectionPolicy, ReductionLevel,
    SpreadsheetConfig, TextLayerImagePolicy, TokenReductionOptions, UrlExtractionConfig, UrlExtractionMode,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::ocr::OcrConfig;

    #[test]
    fn test_default_config() {
        let config = ExtractionConfig::default();
        assert!(!config.use_cache);
        let parsed: ExtractionConfig = serde_json::from_str("{}").unwrap();
        assert!(!parsed.use_cache);
        assert!(config.enable_quality_processing);
        assert!(config.ocr.is_none());
    }

    #[test]
    fn test_needs_image_processing() {
        let mut config = ExtractionConfig::default();
        assert!(!config.needs_image_processing());

        config.ocr = Some(OcrConfig::default());
        assert!(config.needs_image_processing());
    }
}
