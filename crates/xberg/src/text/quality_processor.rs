//! Quality processing post-processor.
//!
//! This module provides a PostProcessor plugin that performs quality assessment on
//! extraction results.
//!
//! # Performance
//!
//! This processor optimizes metadata handling by:
//! - Checking if important metadata fields exist before allocating
//! - Converting to HashMap only when beneficial metadata is present
//! - Skipping allocation entirely for documents without metadata
//!
//! This avoids unnecessary string cloning for sparse metadata scenarios.

use crate::heuristics::confidence::ConfidenceSignals;
use crate::plugins::{Plugin, PostProcessor, ProcessingStage};
use crate::{ExtractedDocument, ExtractionConfig, Result};
use async_trait::async_trait;
use std::borrow::Cow;

/// Post-processor that calculates a quality score.
///
/// This processor:
/// - Runs in the Early processing stage
/// - Calculates quality score when `config.enable_quality_processing` is true
/// - Stores the text cleanliness/readability score in `ExtractedDocument::quality_score`
///
/// The score describes retained text, not extraction completeness or recall.
/// Callers must inspect `ExtractedDocument::processing_warnings` separately for
/// known omissions and degraded processing.
///
/// When OCR ran and recognized enough words to trust the result, the score is capped at the
/// word-count-weighted mean OCR recognition confidence (issue #1669): the text-shape heuristic
/// in `text::quality::calculate_quality_score` reads only the retained text itself, so a page
/// the OCR engine recognized at 81% confidence can still look shape-clean and score 1.0. That
/// mean is folded through `ConfidenceSignals::ocr_confidence_from_elements` /
/// `ocr_confidence_from_pages` -- the same fns `ExtractionConfidence::ocr_aggregate` uses, so
/// this cap and that field never drift onto different weightings (issue #1694). The evidence
/// floor before the cap trusts the mean is independently calibrated and stricter than
/// `ocr_aggregate`'s own; see [`MIN_OCR_WORDS_FOR_CONFIDENCE_FLOOR`]. That confidence is a fact
/// about the trustworthiness of the SAME retained text `quality_score` already claims to
/// describe, not a completeness signal, so folding it in here does not reopen the
/// completeness/quality boundary `quality_score_does_not_hide_completeness_warning` establishes
/// below.
///
/// # Example
///
/// ```rust,no_run
/// use xberg::plugins::{Plugin, PostProcessor};
/// use xberg::text::QualityProcessor;
///
/// let processor = QualityProcessor;
/// assert_eq!(processor.name(), "quality-processing");
/// ```
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy)]
pub struct QualityProcessor;

impl Plugin for QualityProcessor {
    fn name(&self) -> &str {
        "quality-processing"
    }

    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PostProcessor for QualityProcessor {
    async fn process(&self, result: &mut ExtractedDocument, _config: &ExtractionConfig) -> Result<()> {
        let cap = ocr_confidence_for_cap(result);
        let score = move |content: &str, metadata: Option<&ahash::AHashMap<Cow<'static, str>, serde_json::Value>>| {
            Ok(capped_quality_score(content, metadata, cap))
        };
        let fields = quality_metadata(&result.metadata);
        let quality_score = crate::core::runtime::offload_cpu(
            result.content.len(),
            || {
                let content = result.content.clone();
                let fields = fields.clone();
                move || score(&content, fields.as_ref())
            },
            || score(&result.content, fields.as_ref()),
        )
        .await?;

        result.quality_score = Some(quality_score);

        Ok(())
    }

    fn processing_stage(&self) -> ProcessingStage {
        ProcessingStage::Early
    }

    fn should_process(&self, _result: &ExtractedDocument, config: &ExtractionConfig) -> bool {
        config.enable_quality_processing
    }

    fn priority(&self) -> i32 {
        30
    }
}

/// The fields that earn the metadata bonus of the quality score, from the typed fields of
/// `metadata` or its `additional` map, or `None` when there is none.
///
/// Only the names matter to the score, so no value is copied.
fn quality_metadata(
    metadata: &crate::types::Metadata,
) -> Option<ahash::AHashMap<Cow<'static, str>, serde_json::Value>> {
    let filled = |value: &Option<String>| value.as_deref().is_some_and(|text| !text.trim().is_empty());
    let listed = |values: &Option<Vec<String>>| values.as_ref().is_some_and(|values| !values.is_empty());
    let fields: ahash::AHashMap<Cow<'static, str>, serde_json::Value> = [
        ("title", filled(&metadata.title)),
        ("author", listed(&metadata.authors)),
        ("subject", filled(&metadata.subject)),
        ("description", false),
        ("keywords", listed(&metadata.keywords)),
    ]
    .into_iter()
    .filter(|&(name, typed)| typed || metadata.additional.contains_key(name))
    .map(|(name, _)| (Cow::Borrowed(name), serde_json::Value::Null))
    .collect();
    (!fields.is_empty()).then_some(fields)
}

/// Below this many recognized words across a result's OCR output, the mean confidence is based
/// on too little evidence to trust as a ceiling on the whole document's score (issue #1669).
/// It follows the caution in `PageOcrConfidence::word_count`'s own doc comment: a high score
/// next to a small word count is not representative.
///
/// ~keep: this floor is calibrated for this cap alone and is deliberately independent. It is
/// not derived from `OcrConfig::min_words_for_ocr_output_check`, whose serde default happens
/// to be 20 today, because that field is an operator-tunable knob for an unrelated check on
/// fragmented OCR output. Deriving this floor from it would let a deployer who tunes that
/// check silently move the ceiling on every document's quality score. It is also deliberately
/// higher than the floor `ConfidenceSignals::ocr_aggregate` itself uses (any recognized word):
/// `ocr_aggregate` is a diagnostic value read on its own, while this cap silently lowers a
/// score callers otherwise trust at face value, so it demands more evidence before it acts
/// (issue #1694).
const MIN_OCR_WORDS_FOR_CONFIDENCE_FLOOR: u64 = 20;

/// Word-count-weighted mean OCR recognition confidence to cap `quality_score` with, or `None`
/// when there is not enough evidence to trust one as a ceiling.
///
/// Picks the SAME source `ConfidenceSignals::from_extraction_result` prefers -- `ocr_elements`
/// (the embedded-image OCR route) before `PageContent.ocr_confidence` (the page-level OCR
/// route) -- and folds it through the shared [`ConfidenceSignals::ocr_confidence_from_elements`]
/// / [`ConfidenceSignals::ocr_confidence_from_pages`] fns rather than recomputing the fold here
/// (issue #1694), so this cap and `ExtractionConfidence::ocr_aggregate` can never drift onto
/// different weightings. `None` below [`MIN_OCR_WORDS_FOR_CONFIDENCE_FLOOR`] recognized words,
/// even though `ocr_aggregate` itself would report a real number for the same result: the two
/// floors differ on purpose (see that constant's doc comment).
fn ocr_confidence_for_cap(result: &ExtractedDocument) -> Option<f64> {
    let from_elements = result
        .ocr_elements
        .as_deref()
        .and_then(ConfidenceSignals::ocr_confidence_from_elements);
    confidence_cap(from_elements.or_else(|| {
        result
            .pages
            .as_deref()
            .and_then(ConfidenceSignals::ocr_confidence_from_pages)
    }))
}

/// The cap of a `(mean, total_words)` OCR confidence fold of [`ConfidenceSignals`]: the mean, or
/// `None` below [`MIN_OCR_WORDS_FOR_CONFIDENCE_FLOOR`] recognized words.
pub(crate) fn confidence_cap(ocr_confidence: Option<(f64, u64)>) -> Option<f64> {
    let (mean, total_words) = ocr_confidence?;
    (total_words >= MIN_OCR_WORDS_FOR_CONFIDENCE_FLOOR).then_some(mean)
}

/// The text quality score of `content`, no higher than `cap`. This is the score
/// [`QualityProcessor`] stores in `ExtractedDocument::quality_score`.
pub(crate) fn capped_quality_score(
    content: &str,
    metadata: Option<&ahash::AHashMap<std::borrow::Cow<'static, str>, serde_json::Value>>,
    cap: Option<f64>,
) -> f64 {
    let score = crate::text::quality::calculate_quality_score(content, metadata);
    cap.map_or(score, |cap| score.min(cap))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heuristics::confidence::SchemaCompliance;
    use crate::types::ocr_elements::{OcrConfidence, OcrElement};
    use crate::types::{PageContent, PageOcrConfidence};

    fn ocrd_page(page_number: u32, score: Option<f64>, word_count: u32) -> PageContent {
        PageContent {
            page_number,
            content: String::new(),
            tables: Vec::new(),
            image_indices: Vec::new(),
            image_preprocessing: None,
            hierarchy: None,
            is_blank: None,
            layout_regions: Vec::new(),
            speaker_notes: None,
            section_name: None,
            sheet_name: None,
            ocr_confidence: Some(PageOcrConfidence {
                score,
                word_count,
                backend: "tesseract".to_string(),
            }),
            native_content: None,
            geometry: None,
            viewports: Vec::new(),
        }
    }

    /// Builds an `ocr_elements` entry (the embedded-image OCR route) with an exact recognized
    /// word count, so a fixture can sit deliberately above or below
    /// [`MIN_OCR_WORDS_FOR_CONFIDENCE_FLOOR`].
    fn ocrd_element(recognition: f64, word_count: usize) -> OcrElement {
        OcrElement {
            text: vec!["word"; word_count].join(" "),
            confidence: OcrConfidence {
                detection: None,
                recognition,
            },
            ..Default::default()
        }
    }

    /// xberg#1669: the exact shape of the issue. Retained text reads as clean prose (no
    /// double-spaces, ellipses, or dash artifacts), so the text-shape heuristic alone scores
    /// it 1.0, but the OCR engine that produced it reported 0.81 mean confidence with plenty
    /// of words behind that number. `quality_score` must reflect the confidence it already
    /// has, not just the shape of the text.
    #[tokio::test]
    async fn quality_score_is_capped_by_low_ocr_confidence_on_shape_clean_text() {
        let processor = QualityProcessor;
        let config = ExtractionConfig {
            enable_quality_processing: true,
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content: "The retained paragraph reads as clean, readable prose with complete \
                      sentences and conventional punctuation throughout the page."
                .to_string(),
            mime_type: Cow::Borrowed("application/pdf"),
            pages: Some(vec![ocrd_page(1, Some(0.81), 248)]),
            ..Default::default()
        };

        processor.process(&mut result, &config).await.unwrap();

        assert_eq!(result.quality_score, Some(0.81));
    }

    /// A single-word OCR'd fragment must not tank the score for the rest of a long, clean,
    /// confidently-recognized document: not enough evidence to trust (#1669).
    #[tokio::test]
    async fn quality_score_ignores_a_tiny_low_confidence_fragment() {
        let processor = QualityProcessor;
        let config = ExtractionConfig {
            enable_quality_processing: true,
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content: "The retained paragraph reads as clean, readable prose with complete \
                      sentences and conventional punctuation throughout the page."
                .to_string(),
            mime_type: Cow::Borrowed("application/pdf"),
            pages: Some(vec![ocrd_page(1, Some(0.1), 1)]),
            ..Default::default()
        };

        processor.process(&mut result, &config).await.unwrap();

        assert_eq!(result.quality_score, Some(1.0));
    }

    /// A backend with no calibrated legibility scale reports `score: None`; it must not be
    /// treated as a zero confidence.
    #[tokio::test]
    async fn quality_score_is_unaffected_by_an_uncalibrated_ocr_backend() {
        let processor = QualityProcessor;
        let config = ExtractionConfig {
            enable_quality_processing: true,
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content: "The retained paragraph reads as clean, readable prose with complete \
                      sentences and conventional punctuation throughout the page."
                .to_string(),
            mime_type: Cow::Borrowed("application/pdf"),
            pages: Some(vec![ocrd_page(1, None, 500)]),
            ..Default::default()
        };

        processor.process(&mut result, &config).await.unwrap();

        assert_eq!(result.quality_score, Some(1.0));
    }

    /// #1694 non-blocking review note: `ConfidenceSignals::ocr_aggregate` prefers `ocr_elements`
    /// over `pages`, so a document OCR'd via the embedded-image route (candle VLM backends,
    /// PaddleOCR native elements) populates the aggregate through `ocr_elements` and never
    /// touches `pages`. The cap must follow the same source preference or that route gets an
    /// aggregate but no cap.
    #[tokio::test]
    async fn quality_score_is_capped_on_the_embedded_image_route() {
        let processor = QualityProcessor;
        let config = ExtractionConfig {
            enable_quality_processing: true,
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content: "The retained paragraph reads as clean, readable prose with complete \
                      sentences and conventional punctuation throughout the page."
                .to_string(),
            mime_type: Cow::Borrowed("application/pdf"),
            ocr_elements: Some(vec![ocrd_element(0.4, 25)]),
            pages: None,
            ..Default::default()
        };

        processor.process(&mut result, &config).await.unwrap();

        assert_eq!(result.quality_score, Some(0.4));
    }

    /// xberg#3968: a VLM-OCR'd page reports text but no per-element confidence. Its elements
    /// must not cap a clean document's score at zero.
    #[tokio::test]
    async fn quality_score_is_unaffected_by_elements_without_recognition_confidence() {
        use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
        let processor = QualityProcessor;
        let config = ExtractionConfig {
            enable_quality_processing: true,
            ..Default::default()
        };
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(InternalElement::text(
            ElementKind::OcrText {
                level: crate::types::OcrElementLevel::Block,
            },
            vec!["word"; 40].join(" "),
            0,
        ));
        let mut result = ExtractedDocument {
            content: "The retained paragraph reads as clean, readable prose with complete \
                      sentences and conventional punctuation throughout the page."
                .to_string(),
            mime_type: Cow::Borrowed("application/pdf"),
            ocr_elements: crate::extraction::derive::build_ocr_elements(&doc),
            pages: Some(vec![ocrd_page(1, None, 40)]),
            ..Default::default()
        };

        processor.process(&mut result, &config).await.unwrap();

        assert_eq!(result.quality_score, Some(1.0));
    }

    /// Ten recognized words reported both as words and as the lines holding them stay ten words,
    /// below the evidence floor.
    #[tokio::test]
    async fn words_repeated_by_their_lines_do_not_reach_the_evidence_floor() {
        let processor = QualityProcessor;
        let config = ExtractionConfig {
            enable_quality_processing: true,
            ..Default::default()
        };
        let mut elements = vec![
            OcrElement {
                level: crate::types::OcrElementLevel::Line,
                ..ocrd_element(0.4, 5)
            };
            2
        ];
        elements.extend(vec![
            OcrElement {
                level: crate::types::OcrElementLevel::Word,
                ..ocrd_element(0.4, 1)
            };
            10
        ]);
        let mut result = ExtractedDocument {
            content: "The retained paragraph reads as clean, readable prose with complete \
                      sentences and conventional punctuation throughout the page."
                .to_string(),
            mime_type: Cow::Borrowed("application/pdf"),
            ocr_elements: Some(elements),
            pages: None,
            ..Default::default()
        };

        processor.process(&mut result, &config).await.unwrap();

        assert_eq!(result.quality_score, Some(1.0));
    }

    /// #1694: the aggregate and the quality-score cap deliberately disagree about how many
    /// recognized words are enough evidence. `ocr_aggregate`'s own floor is "more than zero
    /// words", so a 19-word page still reports a real aggregate; the cap's floor is
    /// [`MIN_OCR_WORDS_FOR_CONFIDENCE_FLOOR`] (20), so the same page leaves `quality_score`
    /// uncapped. The identical fixture at 20 words crosses the cap's floor too.
    #[tokio::test]
    async fn aggregate_reports_below_the_floor_while_the_score_stays_uncapped() {
        let processor = QualityProcessor;
        let config = ExtractionConfig {
            enable_quality_processing: true,
            ..Default::default()
        };
        let content = "The retained paragraph reads as clean, readable prose with complete \
                       sentences and conventional punctuation throughout the page."
            .to_string();

        let mut below_floor = ExtractedDocument {
            content: content.clone(),
            mime_type: Cow::Borrowed("application/pdf"),
            pages: Some(vec![ocrd_page(1, Some(0.5), 19)]),
            ..Default::default()
        };
        let signals = ConfidenceSignals::from_extraction_result(&below_floor, SchemaCompliance::AllValid, 1.0);
        let ocr_aggregate = signals.ocr_aggregate.expect("aggregate reports below the cap's floor");
        assert!(
            (ocr_aggregate - 0.5).abs() < 0.001,
            "expected ~0.5, got {ocr_aggregate}"
        );

        processor.process(&mut below_floor, &config).await.unwrap();
        assert_eq!(below_floor.quality_score, Some(1.0));

        let mut at_floor = ExtractedDocument {
            content,
            mime_type: Cow::Borrowed("application/pdf"),
            pages: Some(vec![ocrd_page(1, Some(0.5), 20)]),
            ..Default::default()
        };

        processor.process(&mut at_floor, &config).await.unwrap();

        assert_eq!(at_floor.quality_score, Some(0.5));
    }

    #[test]
    fn ocr_confidence_for_cap_weights_by_word_count() {
        let result = ExtractedDocument {
            pages: Some(vec![ocrd_page(1, Some(0.9), 100), ocrd_page(2, Some(0.5), 300)]),
            ..Default::default()
        };

        let confidence = ocr_confidence_for_cap(&result).expect("must aggregate");

        // (0.9*100 + 0.5*300) / 400 = 0.6 ~keep: documents the arithmetic the assertion checks.
        assert!((confidence - 0.6).abs() < 1e-9, "got {confidence}");
    }

    #[test]
    fn ocr_confidence_for_cap_is_none_without_ocr_output() {
        let result = ExtractedDocument::default();
        assert_eq!(ocr_confidence_for_cap(&result), None);
    }

    #[tokio::test]
    async fn test_quality_processor() {
        let processor = QualityProcessor;
        let config = ExtractionConfig {
            enable_quality_processing: true,
            ..Default::default()
        };

        let mut result = ExtractedDocument {
            content: "This is a well-written paragraph with proper structure. It contains multiple sentences. The quality should be good.".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        };

        processor.process(&mut result, &config).await.unwrap();

        assert!(result.quality_score.is_some());
        let score = result.quality_score.unwrap();
        assert!((0.0..=1.0).contains(&score));
    }

    #[tokio::test]
    async fn quality_score_does_not_hide_completeness_warning() {
        let processor = QualityProcessor;
        let config = ExtractionConfig {
            enable_quality_processing: true,
            ..Default::default()
        };
        let warning = crate::types::ProcessingWarning {
            source: Cow::Borrowed("ocr"),
            message: Cow::Borrowed("Page 4 was rejected and its text was discarded."),
        };
        let mut result = ExtractedDocument {
            content:
                "The retained paragraph is clean, readable prose with complete sentences and conventional punctuation."
                    .to_string(),
            mime_type: Cow::Borrowed("application/pdf"),
            processing_warnings: vec![warning.clone()],
            ..Default::default()
        };

        processor.process(&mut result, &config).await.unwrap();

        assert_eq!(result.quality_score, Some(1.0));
        assert_eq!(result.processing_warnings.len(), 1);
        assert_eq!(result.processing_warnings[0].source, warning.source);
        assert_eq!(result.processing_warnings[0].message, warning.message);
    }

    #[tokio::test]
    async fn test_quality_processor_disabled() {
        let processor = QualityProcessor;
        let config = ExtractionConfig {
            enable_quality_processing: false,
            ..Default::default()
        };

        let mut result = ExtractedDocument {
            content: "Some text".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        };

        processor.process(&mut result, &config).await.unwrap();
    }

    #[tokio::test]
    async fn should_count_the_typed_metadata_fields_in_the_quality_score() {
        let config = ExtractionConfig {
            enable_quality_processing: true,
            ..Default::default()
        };
        let metadata = crate::types::Metadata {
            title: Some("Annual report".to_string()),
            authors: Some(vec!["A. Writer".to_string()]),
            subject: Some("Results".to_string()),
            keywords: Some(vec!["revenue".to_string()]),
            ..Default::default()
        };
        // Artifacts keep the score below 1.0, so the bonus shows.
        let content = "... ".repeat(20);
        let mut names = ahash::AHashMap::new();
        for name in ["title", "author", "subject", "keywords"] {
            names.insert(Cow::Borrowed(name), serde_json::Value::Null);
        }

        assert_eq!(quality_metadata(&metadata), Some(names.clone()));
        assert_eq!(quality_metadata(&crate::types::Metadata::default()), None);

        let mut result = ExtractedDocument {
            content: content.clone(),
            metadata,
            ..Default::default()
        };
        QualityProcessor.process(&mut result, &config).await.unwrap();

        let with_fields = capped_quality_score(&content, Some(&names), None);
        assert_eq!(result.quality_score, Some(with_fields));
        assert!(with_fields > capped_quality_score(&content, None, None));
    }

    #[test]
    fn test_quality_processor_plugin_interface() {
        let processor = QualityProcessor;
        assert_eq!(processor.name(), "quality-processing");
        assert!(!processor.version().is_empty());
        assert!(processor.initialize().is_ok());
        assert!(processor.shutdown().is_ok());
    }

    #[test]
    fn test_quality_processor_stage() {
        let processor = QualityProcessor;
        assert_eq!(processor.processing_stage(), ProcessingStage::Early);
    }

    #[test]
    fn test_quality_processor_should_process() {
        let processor = QualityProcessor;

        let result = ExtractedDocument {
            content: "Sample text".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        };

        let config_with_quality = ExtractionConfig {
            enable_quality_processing: true,
            ..Default::default()
        };
        assert!(processor.should_process(&result, &config_with_quality));

        let config_without_quality = ExtractionConfig {
            enable_quality_processing: false,
            ..Default::default()
        };
        assert!(!processor.should_process(&result, &config_without_quality));
    }

    #[test]
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    fn large_content_gives_the_same_result_on_the_blocking_pool() {
        let sentence = "The quick brown fox jumps over the lazy dog while the cat sleeps quietly. ";
        let content = sentence.repeat(crate::core::runtime::OFFLOAD_MIN_TEXT_BYTES / sentence.len() + 1);
        assert!(content.len() >= crate::core::runtime::OFFLOAD_MIN_TEXT_BYTES);
        let config = ExtractionConfig {
            enable_quality_processing: true,
            ..Default::default()
        };
        let expected = crate::text::quality::calculate_quality_score(&content, None);
        let mut result = ExtractedDocument {
            content,
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        };
        crate::core::runtime::block_on_shared_runtime(QualityProcessor.process(&mut result, &config))
            .unwrap()
            .unwrap();
        assert_eq!(result.quality_score, Some(expected));
    }
}
