//! Byte-fed Sceptre OCR engine for opt-in browser WebAssembly builds.

use std::sync::Arc;

use sceptre::{Backend, ModelRole, ReadOptions, Reader, VerifiedModelProvider};
use serde::Serialize;

use crate::sceptre_languages::language_group;
use crate::{Result, XbergError};

/// Text recognized in one image.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SceptreOcrOutput {
    /// Recognized text lines, in reading order where determinable.
    pub lines: Vec<SceptreTextLine>,
}

/// One recognized line of text with its location and confidence.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SceptreTextLine {
    /// The quadrilateral bounding the text region.
    pub quad: SceptreQuad,
    /// The recognized text.
    pub text: String,
    /// Recognition confidence in `[0.0, 1.0]`.
    pub confidence: f32,
}

/// The four corners of a text region, which may be rotated.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct SceptreQuad {
    /// The corners, clockwise from the top left.
    pub points: [SceptrePoint; 4],
}

/// A point in pixel coordinates.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct SceptrePoint {
    /// Horizontal coordinate.
    pub x: f32,
    /// Vertical coordinate.
    pub y: f32,
}

/// Reusable, filesystem-free Sceptre reader for a single Gen2 recognizer group.
///
/// Construction verifies and compiles the supplied CRAFT and recognizer models.
/// Browser hosts should create this object inside a Web Worker and reuse it.
#[cfg_attr(alef, alef(skip))]
pub struct SceptreWasmEngine {
    reader: Reader,
}

impl SceptreWasmEngine {
    /// Build and warm a tract reader from checksum-pinned ONNX model bytes.
    pub fn new(
        detector: Arc<[u8]>,
        recognizer: Arc<[u8]>,
        language: &str,
        options: Option<serde_json::Value>,
    ) -> Result<Self> {
        let language = language_group(language)
            .ok_or_else(|| crate::ocr_language::unreadable(language, crate::plugins::registry::SCEPTRE))?;
        let mut config = match options {
            Some(options) => serde_json::from_value::<sceptre::OcrConfig>(options)
                .map_err(|error| ocr_error(format!("Invalid Sceptre WebAssembly configuration: {error}")))?,
            None => sceptre::OcrConfig::default(),
        };
        config.model.backend = Backend::Tract;
        config.model.languages = vec![language];
        config.concurrency.max_threads = Some(1);

        let descriptors = sceptre::model_descriptors(&config).map_err(map_sceptre_error)?;
        let detector_descriptor = descriptors
            .iter()
            .find(|descriptor| descriptor.role == ModelRole::Detector)
            .cloned()
            .ok_or_else(|| ocr_error("Sceptre did not describe its CRAFT detector model"))?;
        let recognizer_descriptor = descriptors
            .into_iter()
            .find(|descriptor| descriptor.role == ModelRole::Recognizer(language))
            .ok_or_else(|| ocr_error("Sceptre did not describe the selected recognizer model"))?;
        let provider =
            VerifiedModelProvider::new([(detector_descriptor, detector), (recognizer_descriptor, recognizer)])
                .map_err(map_sceptre_error)?;
        let reader = Reader::builder()
            .config(config)
            .model_provider(Arc::new(provider))
            .build_warmed()
            .map_err(map_sceptre_error)?;
        Ok(Self { reader })
    }

    /// Recognize an encoded image while reusing the warmed tract models.
    pub fn recognize(&self, image_bytes: &[u8]) -> Result<SceptreOcrOutput> {
        if image_bytes.is_empty() {
            return Err(XbergError::validation("Cannot run Sceptre OCR on empty image data"));
        }
        let image = decode_sceptre_wasm_image(image_bytes)?;
        self.reader
            .recognize(&image, &ReadOptions::default())
            .map(into_output)
            .map_err(map_sceptre_error)
    }
}

fn into_output(result: sceptre::OcrResult) -> SceptreOcrOutput {
    let lines = result
        .lines
        .into_iter()
        .map(|line| SceptreTextLine {
            quad: SceptreQuad {
                points: line.quad.points.map(|point| SceptrePoint { x: point.x, y: point.y }),
            },
            text: line.text,
            confidence: line.confidence,
        })
        .collect();
    SceptreOcrOutput { lines }
}

fn decode_sceptre_wasm_image(image_bytes: &[u8]) -> Result<sceptre::Image> {
    let decoded = crate::extraction::image_decode::decode_standard_rgb8_with_default_security_limits(image_bytes)
        .map_err(|error| XbergError::Ocr {
            message: "Sceptre OCR operation failed".to_string(),
            source: Some(Box::new(error)),
        })?;
    sceptre::Image::from_rgb8(decoded.width(), decoded.height(), decoded.into_raw()).map_err(map_sceptre_error)
}

fn map_sceptre_error(error: sceptre::OcrError) -> XbergError {
    XbergError::Ocr {
        message: "Sceptre OCR operation failed".to_string(),
        source: Some(Box::new(error)),
    }
}

fn ocr_error(message: impl Into<String>) -> XbergError {
    XbergError::Ocr {
        message: message.into(),
        source: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sceptre::Language;

    #[test]
    fn should_reject_oversized_declared_dimensions_before_sceptre_wasm_decode() {
        let oversized = crate::extraction::image_decode::bmp_with_declared_dimensions(6_000, 6_000);

        let error =
            decode_sceptre_wasm_image(&oversized).expect_err("oversized image must fail at the decoded-image budget");

        let source = std::error::Error::source(&error).expect("Sceptre OCR error must preserve the decode source");
        assert!(source.to_string().contains("security_limits.max_content_size"));
    }

    #[test]
    fn should_serialize_output_with_the_same_shape_as_the_engine_result() {
        let point = |x, y| sceptre::Point { x, y };
        let result = sceptre::OcrResult {
            lines: vec![sceptre::TextLine {
                quad: sceptre::Quad {
                    points: [point(1.0, 2.0), point(3.0, 2.0), point(3.0, 4.0), point(1.0, 4.0)],
                },
                text: "Xberg".to_string(),
                confidence: 0.5,
            }],
        };

        let output = serde_json::to_value(into_output(result)).expect("output serializes");

        assert_eq!(
            output,
            serde_json::json!({
                "lines": [{
                    "quad": {"points": [
                        {"x": 1.0, "y": 2.0},
                        {"x": 3.0, "y": 2.0},
                        {"x": 3.0, "y": 4.0},
                        {"x": 1.0, "y": 4.0}
                    ]},
                    "text": "Xberg",
                    "confidence": 0.5
                }]
            })
        );
    }

    #[test]
    fn should_map_all_gen2_model_groups() {
        assert_eq!(language_group("english"), Some(Language::English));
        assert_eq!(language_group("deu"), Some(Language::Latin));
        assert_eq!(language_group("ch_sim"), Some(Language::ChineseSimplified));
        assert_eq!(language_group("jpn_vert"), Some(Language::Japanese));
        assert_eq!(language_group("kor"), Some(Language::Korean));
        assert_eq!(language_group("rus"), Some(Language::Cyrillic));
        assert_eq!(language_group("tel"), Some(Language::Telugu));
        assert_eq!(language_group("kan"), Some(Language::Kannada));
    }

    #[test]
    fn should_report_an_unreadable_language_as_a_validation_error() {
        let error = SceptreWasmEngine::new(Vec::new().into(), Vec::new().into(), "tha", None)
            .err()
            .expect("Thai has no Gen2 model");
        assert_eq!(
            error.to_string(),
            "Validation error: OCR language 'tha' cannot be read by backend 'sceptre'"
        );
    }

    #[test]
    fn should_reject_gen1_model_groups() {
        for group in ["arabic", "bengali", "devanagari", "tamil", "thai", "chinese_tra"] {
            assert!(
                language_group(group).is_none(),
                "{group} must stay outside Gen2 support"
            );
        }
    }
}
