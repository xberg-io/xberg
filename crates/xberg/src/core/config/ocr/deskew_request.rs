//! Whether a call asks for the raster to be leveled, and the PDF route's refusal of it.
//!
//! Lives beside `OcrConfig` rather than in `image::deskew` because a PDF build refuses the
//! request for any backend that declares it levels the raster, including in builds that
//! compile no such backend.

#[cfg(feature = "pdf")]
use crate::core::config::ExtractionConfig;
use crate::core::config::OcrConfig;
#[cfg(feature = "pdf")]
use std::borrow::Cow;

/// `OcrConfig::backend_options` key that turns deskewing on for PaddleOCR and Sceptre.
const DESKEW_OPTION: &str = "deskew";

/// Whether this call asks for the raster to be leveled before recognition.
///
/// `backend_options.deskew` is the backend-specific switch and wins whenever it is present,
/// including an explicit `false`. Otherwise `preprocessing.deskew`, the
/// preprocessing option every OCR backend shares through `OcrConfig`, applies to PaddleOCR and
/// Sceptre too, except on a route that fixed the page frame, as PDF extraction does. The
/// returned geometry is in the leveled frame, and the measured accuracy gain is mixed across
/// pages.
#[cfg(any(test, paddle_ocr, all(sceptre_ocr, not(target_arch = "wasm32"))))]
pub(crate) fn requested(config: &OcrConfig) -> bool {
    stage_requested(
        config.backend_options.as_ref(),
        config.preprocessing.as_ref(),
        config.call_context.page_frame_fixed,
    )
}

fn stage_requested(
    backend_options: Option<&serde_json::Value>,
    preprocessing: Option<&crate::types::ImagePreprocessingConfig>,
    page_frame_fixed: bool,
) -> bool {
    explicit_deskew_option(backend_options)
        .or_else(|| {
            preprocessing
                .filter(|_| !page_frame_fixed)
                .map(|preprocessing| preprocessing.deskew)
        })
        .unwrap_or(false)
}

/// The explicit value of `backend_options.deskew`. A built-in backend's options are typed, so a
/// non-boolean is a validation error there and is not read here.
fn explicit_deskew_option(options: Option<&serde_json::Value>) -> Option<bool> {
    options
        .and_then(|options| options.get(DESKEW_OPTION))
        .and_then(serde_json::Value::as_bool)
}

/// The pipeline the extraction route actually runs: the synthesized one when PDF OCR routing
/// builds it, else only an explicit pipeline when no OCR routing feature is compiled.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
fn route_pipeline(config: &OcrConfig) -> Option<crate::core::config::OcrPipelineConfig> {
    config.effective_pipeline()
}

#[cfg(all(feature = "pdf", not(any(feature = "ocr", feature = "ocr-pipeline"))))]
fn route_pipeline(config: &OcrConfig) -> Option<crate::core::config::OcrPipelineConfig> {
    config.pipeline.clone()
}

/// Refuses a PDF extraction that asks a backend that levels the raster to deskew. The PDF route maps
/// boxes back to the page frame, margins and points, and knows only the quarter-turn it
/// applied, not the leveling angle, so the boxes would land off the text.
///
/// A built-in backend is refused only for an explicit `backend_options.deskew: true`: it honors
/// the fixed page frame of [`pinned_to_page_frame`], so an inherited preprocessing setting never
/// levels it. A custom backend cannot see that, so the inherited setting is refused for it too.
#[cfg(feature = "pdf")]
pub(crate) fn reject_for_pdf(plugins: &crate::plugins::set::PluginSet, config: &OcrConfig) -> crate::Result<()> {
    let requests_deskew = |backend: &str,
                           backend_options: Option<&serde_json::Value>,
                           preprocessing: Option<&crate::types::ImagePreprocessingConfig>| {
        crate::plugins::registry::deskews_raster(plugins, backend)
            && stage_requested(
                backend_options,
                preprocessing,
                crate::plugins::registry::canonical_builtin_name(backend).is_some(),
            )
    };
    let refused = if config.pipeline.is_some() {
        route_pipeline(config).is_some_and(|pipeline| {
            pipeline.stages.iter().any(|stage| {
                requests_deskew(
                    &stage.backend,
                    stage.backend_options.as_ref(),
                    stage.preprocessing.as_ref().or(config.preprocessing.as_ref()),
                )
            })
        })
    } else {
        requests_deskew(
            &config.backend,
            config.backend_options.as_ref(),
            config.preprocessing.as_ref(),
        )
    };
    if refused {
        return Err(crate::XbergError::validation(
            "ocr.backend_options.deskew is not supported for PDF input: the boxes would stay in the leveled \
             page frame. Use it on image input, or remove the option for PDFs"
                .to_string(),
        ));
    }
    Ok(())
}

/// `config` for the OCR calls of a PDF extraction, whose boxes are all placed back on the page:
/// the inherited preprocessing `deskew` must not level any of those rasters.
#[cfg(feature = "pdf")]
pub(crate) fn pinned_to_page_frame(config: &ExtractionConfig) -> Cow<'_, ExtractionConfig> {
    if config.ocr.as_ref().is_none_or(|ocr| ocr.call_context.page_frame_fixed) {
        return Cow::Borrowed(config);
    }
    let mut config = config.clone();
    if let Some(ocr) = config.ocr.as_mut() {
        ocr.call_context.page_frame_fixed = true;
    }
    Cow::Owned(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_for_deskew_only_when_the_backend_option_is_true() {
        let config = |options: Option<serde_json::Value>| OcrConfig {
            backend_options: options,
            ..OcrConfig::default()
        };

        assert!(!requested(&config(None)));
        assert!(!requested(&config(Some(serde_json::json!({ "deskew": false })))));
        assert!(!requested(&config(Some(serde_json::json!({ "deskew": "true" })))));
        assert!(requested(&config(Some(serde_json::json!({ "deskew": true })))));
    }

    #[test]
    fn honors_preprocessing_deskew_unless_a_backend_option_overrides_it() {
        let preprocessing = |deskew| {
            Some(crate::types::ImagePreprocessingConfig {
                deskew,
                ..crate::types::ImagePreprocessingConfig::default()
            })
        };
        let config = |options: Option<serde_json::Value>,
                      preprocessing: Option<crate::types::ImagePreprocessingConfig>| OcrConfig {
            backend_options: options,
            preprocessing,
            ..OcrConfig::default()
        };

        assert!(!requested(&config(None, None)));
        assert!(requested(&config(None, preprocessing(true))));
        assert!(!requested(&config(None, preprocessing(false))));
        assert!(!requested(&config(
            Some(serde_json::json!({ "deskew": false })),
            preprocessing(true)
        )));
        assert!(requested(&config(
            Some(serde_json::json!({ "deskew": true })),
            preprocessing(false)
        )));
        assert!(requested(&config(
            Some(serde_json::json!({ "deskew": true })),
            preprocessing(true)
        )));

        let mut pinned = config(None, preprocessing(true));
        pinned.call_context.page_frame_fixed = true;
        assert!(!requested(&pinned));
        pinned.backend_options = Some(serde_json::json!({ "deskew": true }));
        assert!(requested(&pinned));
    }

    #[test]
    fn a_non_boolean_option_fails_validation() {
        for backend in ["paddle-ocr", "sceptre"] {
            let config = OcrConfig {
                backend: backend.to_string(),
                backend_options: Some(serde_json::json!({ "deskew": "true" })),
                ..OcrConfig::default()
            };
            let error = crate::core::config::ocr::options::parse_backend_options::<
                crate::core::config::ocr::options::PaddleOptions,
            >(backend, config.backend_options.as_ref(), config.call_context)
            .expect_err("a non-boolean deskew must be refused");

            assert!(error.to_string().contains("invalid type: string"), "{backend}: {error}");
        }
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn pdf_input_refuses_deskew_for_the_backends_that_would_honor_it() {
        let config = |backend: &str, deskew: bool| OcrConfig {
            backend: backend.to_string(),
            backend_options: Some(serde_json::json!({ "deskew": deskew })),
            ..OcrConfig::default()
        };
        let staged: OcrConfig = serde_json::from_value(serde_json::json!({
            "backend": "tesseract",
            "pipeline": { "stages": [
                { "backend": "tesseract" },
                { "backend": "sceptre", "backend_options": { "deskew": true } }
            ]}
        }))
        .unwrap();

        assert!(reject_for_pdf(crate::plugins::set::default_plugin_set(), &config("paddle-ocr", true)).is_err());
        assert!(reject_for_pdf(crate::plugins::set::default_plugin_set(), &config("sceptre", true)).is_err());
        assert!(reject_for_pdf(crate::plugins::set::default_plugin_set(), &config("paddle-ocr", false)).is_ok());
        assert!(reject_for_pdf(crate::plugins::set::default_plugin_set(), &config("tesseract", true)).is_ok());
        assert!(reject_for_pdf(crate::plugins::set::default_plugin_set(), &staged).is_err());
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn pdf_input_refuses_deskew_for_the_paddleocr_alias() {
        let config = OcrConfig {
            backend: "paddleocr".to_string(),
            backend_options: Some(serde_json::json!({ "deskew": true })),
            ..OcrConfig::default()
        };

        assert!(reject_for_pdf(crate::plugins::set::default_plugin_set(), &config).is_err());
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn pdf_input_accepts_inherited_preprocessing_deskew() {
        for backend in ["paddle-ocr", "sceptre", "paddleocr"] {
            let config = OcrConfig {
                backend: backend.to_string(),
                tesseract_config: Some(crate::types::TesseractConfig::default()),
                preprocessing: Some(crate::types::ImagePreprocessingConfig::default()),
                ..OcrConfig::default()
            };

            assert!(
                reject_for_pdf(crate::plugins::set::default_plugin_set(), &config).is_ok(),
                "{backend}"
            );
            assert!(requested(&config), "{backend}: image input still deskews");

            let extraction = ExtractionConfig {
                ocr: Some(config),
                ..Default::default()
            };
            let pinned = pinned_to_page_frame(&extraction);
            let ocr = pinned.ocr.as_ref().expect("the OCR section is kept");
            assert!(!requested(ocr), "{backend}: a PDF page is not leveled");
        }
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn pdf_input_refuses_a_paddle_ocr_stage_under_a_tesseract_top_level_backend() {
        let config: OcrConfig = serde_json::from_value(serde_json::json!({
            "backend": "tesseract",
            "pipeline": { "stages": [
                { "backend": "paddle-ocr", "priority": 100, "backend_options": { "deskew": true } }
            ]}
        }))
        .unwrap();

        assert!(reject_for_pdf(crate::plugins::set::default_plugin_set(), &config).is_err());
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn pdf_input_ignores_deskew_on_a_stage_that_does_not_read_the_raster() {
        let config: OcrConfig = serde_json::from_value(serde_json::json!({
            "backend": "tesseract",
            "pipeline": { "stages": [
                { "backend": "tesseract", "priority": 100, "backend_options": { "deskew": true } }
            ]}
        }))
        .unwrap();

        assert!(reject_for_pdf(crate::plugins::set::default_plugin_set(), &config).is_ok());
    }
}
