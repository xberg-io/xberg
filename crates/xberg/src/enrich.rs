//! Active post-extraction enrichment pipeline for an [`ExtractedDocument`].
//!
//! # Design
//!
//! Each enrichment stage is independently optional and feature-gated. Passing
//! `None` for a stage's config field skips that stage entirely. Stages run
//! sequentially so that later stages can see prior results without complex
//! dependency tracking.
//!
//! ## Stage order
//!
//! 1. Classification — operates on the per-page `content` (or the whole document when it
//!    has no pages); writes `page_classifications` and appends `llm_usage`
//! 2. Chunk classification — multi-labels each entry of `ExtractedDocument::chunks`
//!    in place; a no-op when the document has no chunks
//! 3. NER — operates on the full document text (`content`); writes `entities` and appends
//!    `llm_usage`
//! 4. Captioning — operates on images extracted into `ExtractedDocument::images`; writes
//!    each image's `caption` / `description` and appends `llm_usage`
//!
//! ## Results live on the document
//!
//! Every stage writes its output onto the corresponding [`ExtractedDocument`]
//! field. [`EnrichedResult`] also provides direct access to stage outputs.
//!
//! ## Transcription is not an enrichment stage
//!
//! Transcription turns audio/video *bytes* into text, which makes it extraction-time
//! work — it is implemented by `TranscriptionExtractor` and driven by
//! `ExtractionConfig::transcription`. By the time a document reaches `enrich` the source
//! bytes are gone, so there is nothing here to transcribe.
//!
//! # Example
//!
//! ```ignore
//! use xberg::{ExtractInput, ExtractionConfig, extract, enrich, EnrichmentConfig};
//!
//! # async fn run() -> xberg::Result<()> {
//! // `?` turns an `EnrichError` into its `XbergError`; match on it to keep the document.
//! let output = extract(ExtractInput::from_uri("document.pdf"), &ExtractionConfig::default()).await?;
//! let extraction = output.results.into_iter().next().expect("one input yields one result");
//! let config = EnrichmentConfig::default();
//! let enriched = enrich(extraction, &config).await?;
//! assert!(enriched.entities.is_none()); // no NER config supplied
//! # Ok(())
//! # }
//! ```

use crate::XbergError;
use crate::types::ExtractedDocument;

#[cfg(feature = "ner")]
use std::sync::Arc;

#[cfg(feature = "classification")]
use crate::ClassificationLabel;

#[cfg(feature = "ner")]
use crate::types::entity::{Entity, EntityCategory};

/// NER enrichment knob: which backend to use and which categories to request.
#[cfg(feature = "ner")]
pub struct NerEnrichmentConfig {
    /// The NER backend implementation. Wrap a concrete backend in `Arc` and
    /// assign it here:
    ///
    /// ```ignore
    /// use std::sync::Arc;
    /// use xberg::{LlmBackend, LlmConfig, enrich::NerEnrichmentConfig};
    ///
    /// let config = NerEnrichmentConfig {
    ///     backend: Arc::new(LlmBackend::new(LlmConfig::default())),
    ///     categories: vec![],
    /// };
    /// ```
    pub backend: Arc<dyn crate::text::ner::NerBackend>,
    /// Entity categories to detect. An empty slice tells the backend to return
    /// every category it recognises.
    pub categories: Vec<EntityCategory>,
}

/// Classification enrichment knob: how to label the document.
#[cfg(feature = "classification")]
pub struct ClassificationEnrichmentConfig {
    /// Label set and LLM settings for the classification stage.
    pub config: crate::core::config::PageClassificationConfig,
}

/// Chunk-classification enrichment knob: how to multi-label individual chunks.
///
/// Operates on `ExtractedDocument::chunks` in place — the caller must have
/// already produced chunks (e.g. via `ExtractionConfig::chunking`) for this
/// stage to have any effect; a document with no chunks is a no-op.
#[cfg(feature = "classification")]
pub struct ChunkClassificationEnrichmentConfig {
    /// Label-definition set and LLM/batching settings for the chunk-classification stage.
    pub config: crate::core::config::ChunkClassificationConfig,
}

/// Captioning enrichment knob: which LLM to use for image captions.
///
/// The enrichment stage calls [`crate::captioning::caption_image`] for every
/// image in `ExtractedDocument::images` that has non-empty `data`. Images with
/// empty byte data (e.g. reference-only images populated via `source_path`) are
/// skipped rather than forwarded to the VLM.
#[cfg(feature = "captioning")]
pub struct CaptioningEnrichmentConfig {
    /// LLM / VLM configuration forwarded verbatim to each `caption_image` call.
    pub config: crate::core::config::LlmConfig,
    /// Optional custom prompt override forwarded to every `caption_image` call.
    /// `None` uses the default `RegionKind::Caption` prompt.
    pub custom_prompt: Option<String>,
    /// Maximum images captioned per document. The first images with bytes are captioned, the rest
    /// get an empty caption, and a `captioning` warning records them. `None` is unlimited.
    pub max_images: Option<usize>,
}

/// Aggregated enrichment configuration.
///
/// Each field is feature-gated and independently optional. Set a field to
/// `Some(...)` to activate the corresponding stage; leave it `None` to skip.
///
/// `EnrichmentConfig::default()` produces a no-op config: all stages skipped,
/// and `enrich` returns an `EnrichedResult` with all enrichment fields `None`.
#[derive(Default)]
pub struct EnrichmentConfig {
    /// NER stage.  `None` skips entity detection.
    #[cfg(feature = "ner")]
    pub ner: Option<NerEnrichmentConfig>,

    /// Document-classification stage.  `None` skips classification.
    #[cfg(feature = "classification")]
    pub classification: Option<ClassificationEnrichmentConfig>,

    /// Chunk-classification stage.  `None` skips per-chunk multi-label classification.
    #[cfg(feature = "classification")]
    pub chunk_classification: Option<ChunkClassificationEnrichmentConfig>,

    /// Image-captioning stage.  `None` skips captioning.
    #[cfg(feature = "captioning")]
    pub captioning: Option<CaptioningEnrichmentConfig>,
}

/// Extraction result with optional enrichment layers applied.
///
/// `extraction` is the enriched [`ExtractedDocument`]: every stage writes its output onto
/// the canonical field that already exists for it, so enrichment survives serialization,
/// the REST/API schema, and the language bindings — all of which see the document and
/// nothing else. The fields below mirror those writes for callers that want the stage
/// output directly; they are `None` when the stage was not configured or the feature was
/// compiled out.
///
/// | Stage | Written onto `extraction` |
/// |---|---|
/// | Classification | `page_classifications`, `llm_usage` |
/// | Chunk classification | `chunks[].classification` (in place) |
/// | NER | `entities`, `llm_usage` |
/// | Captioning | `images[].caption`, `images[].description`, `llm_usage` |
pub struct EnrichedResult {
    /// The extraction result with every configured stage's output applied.
    pub extraction: ExtractedDocument,

    /// Detected named entities (populated by the NER stage).
    ///
    /// Mirrors [`ExtractedDocument::entities`](crate::types::ExtractedDocument::entities).
    #[cfg(feature = "ner")]
    pub entities: Option<Vec<Entity>>,

    /// Document-level classification labels (populated by the classification stage).
    ///
    /// `classify_document` aggregates across all pages; the result here is the
    /// post-aggregation label set (one entry for single-label mode, any subset
    /// of the configured labels for multi-label mode).
    #[cfg(feature = "classification")]
    pub classification: Option<Vec<ClassificationLabel>>,

    /// Per-image captions indexed parallel to `extraction.images`
    /// (populated by the captioning stage).
    ///
    /// `captions[i]` is the caption for `extraction.images.as_deref().unwrap()[i]`.
    /// Images whose `data` bytes were empty produce an empty string rather than a
    /// VLM call.
    #[cfg(feature = "captioning")]
    pub captions: Option<Vec<String>>,
}

/// A failed enrichment stage, together with the document it was working on.
///
/// `extraction` holds what the stages before the failing one wrote onto the document,
/// including their `llm_usage`; see [`enrich`] for what the failing stage leaves behind.
/// Converting into [`XbergError`] keeps `source` and drops the document.
#[derive(thiserror::Error)]
#[error("enrichment failed: {source}")]
#[non_exhaustive]
#[cfg_attr(alef, alef(skip))]
pub struct EnrichError {
    /// Why the stage failed.
    pub source: XbergError,
    /// The document as far as it was enriched.
    pub extraction: Box<ExtractedDocument>,
}

/// Leaves the document out so that logging the error does not log its text.
impl std::fmt::Debug for EnrichError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnrichError")
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

impl From<EnrichError> for XbergError {
    fn from(error: EnrichError) -> Self {
        error.source
    }
}

/// Apply enrichment stages to an extraction result.
///
/// Stages run sequentially: classification → chunk classification → NER → captioning.
/// The first stage that fails ends the run, and the later stages are skipped.
///
/// # Example
///
/// ```ignore
/// use xberg::{ExtractInput, ExtractionConfig, extract, enrich, EnrichmentConfig};
///
/// # async fn run() -> xberg::Result<()> {
/// let output = extract(ExtractInput::from_uri("report.pdf"), &ExtractionConfig::default()).await?;
/// let extraction = output.results.into_iter().next().expect("one input yields one result");
///
/// // Skip all stages — identity pass.
/// let enriched = enrich(extraction, &EnrichmentConfig::default()).await?;
/// assert!(enriched.entities.is_none());
/// assert!(enriched.classification.is_none());
/// assert!(enriched.captions.is_none());
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// Returns [`EnrichError`], which carries the document with everything the earlier stages
/// wrote onto it. Its `source` is the failing stage's error:
///
/// - [`XbergError::Validation`] when the classification config has an empty label set.
/// - Otherwise the error of the model call or NER backend.
///
/// A failing captioning stage keeps `extraction.images`, with the captions and usage of
/// the calls that succeeded before it. A failing classification stage records nothing of
/// its own.
#[cfg_attr(alef, alef(skip))]
pub async fn enrich(
    extraction: ExtractedDocument,
    config: &EnrichmentConfig,
) -> std::result::Result<EnrichedResult, EnrichError> {
    let mut enriched = EnrichedResult {
        extraction,
        #[cfg(feature = "ner")]
        entities: None,
        #[cfg(feature = "classification")]
        classification: None,
        #[cfg(feature = "captioning")]
        captions: None,
    };
    match run_stages(&mut enriched, config).await {
        Ok(()) => Ok(enriched),
        Err(source) => Err(EnrichError {
            source,
            extraction: Box::new(enriched.extraction),
        }),
    }
}

/// Run the configured stages in order, writing each result as soon as its stage ends.
async fn run_stages(enriched: &mut EnrichedResult, config: &EnrichmentConfig) -> crate::Result<()> {
    // read inside `#[cfg(...)]` branches that are all compiled out — silence
    #[cfg(not(any(feature = "classification", feature = "ner", feature = "captioning",)))]
    let _ = (enriched, config);

    #[cfg(feature = "classification")]
    if let Some(ref cfg) = config.classification {
        // `classify_document_onto` also writes `page_classifications` and appends the
        // per-page `LlmUsage`; the plain `classify_document` dropped both (#263).
        enriched.classification =
            Some(crate::classification::llm::classify_document_onto(&mut enriched.extraction, &cfg.config).await?);
    }

    #[cfg(feature = "classification")]
    if let Some(ref cfg) = config.chunk_classification {
        crate::classification::llm::classify_chunks(&mut enriched.extraction, &cfg.config).await?;
    }

    #[cfg(feature = "ner")]
    if let Some(ref cfg) = config.ner {
        let mut usages = Vec::new();
        let detected = cfg
            .backend
            .detect_with_usage(&enriched.extraction.content, &cfg.categories, &[], &mut usages)
            .await;
        if !usages.is_empty() {
            enriched
                .extraction
                .llm_usage
                .get_or_insert_with(Vec::new)
                .extend(usages);
        }
        let detected = detected?;
        // `ExtractedDocument::entities` is the field the API schema, the bindings, and every
        // serializing consumer read. Without this write-back the detected entities existed
        // only in `EnrichedResult` and were invisible downstream (#263). ~keep
        enriched.extraction.entities = Some(detected.clone());
        enriched.entities = Some(detected);
    }

    #[cfg(feature = "captioning")]
    if let Some(ref cfg) = config.captioning {
        enriched.captions = Some(caption_images_onto(&mut enriched.extraction, cfg).await?);
    }

    Ok(())
}

/// Caption every image in `extraction` that carries bytes, writing each caption onto the
/// image and every VLM call's [`crate::types::LlmUsage`] onto the document.
///
/// Returns the captions positionally parallel to `extraction.images`. Images with empty
/// `data` (reference-only images populated via `source_path`) and images beyond
/// `cfg.max_images` are skipped, cost no VLM
/// call, and yield an empty string — matching the documented contract of
/// [`CaptioningEnrichmentConfig`].
///
/// Captions land on `ExtractedImage::caption`, and additionally on
/// `ExtractedImage::description` when that is unset, because renderers emit `description`
/// at the image placeholder and never read `caption` — the same mirroring the built-in
/// captioning post-processor does. Without this the caption existed only in
/// `EnrichedResult::captions` and never reached the serialized document (#263).
///
/// On a VLM failure the images taken out of `extraction` are put back, and the usage for
/// the calls that did succeed is recorded, before the error propagates; otherwise a failure
/// on image *n* would silently strip the document's entire image list.
#[cfg(feature = "captioning")]
async fn caption_images_onto(
    extraction: &mut ExtractedDocument,
    cfg: &CaptioningEnrichmentConfig,
) -> crate::Result<Vec<String>> {
    /// Put the borrowed image list back and record the usage accumulated so far.
    fn commit(
        extraction: &mut ExtractedDocument,
        images: Vec<crate::types::ExtractedImage>,
        usages: Vec<crate::types::LlmUsage>,
    ) {
        extraction.images = Some(images);
        if !usages.is_empty() {
            extraction.llm_usage.get_or_insert_with(Vec::new).extend(usages);
        }
    }

    // Taken out so `extraction.llm_usage` can be written inside the loop without holding a
    // second mutable borrow of `extraction`.
    let Some(mut images) = extraction.images.take() else {
        return Ok(Vec::new());
    };

    let mut captions = Vec::with_capacity(images.len());
    let mut usages: Vec<crate::types::LlmUsage> = Vec::new();

    let eligible = images.iter().filter(|image| !image.data.is_empty()).count();
    let max_images = cfg.max_images.unwrap_or(eligible);
    if eligible > max_images {
        crate::core::diagnostics::push_warning(
            &mut extraction.processing_warnings,
            "captioning",
            format!("captioned {max_images} of {eligible} images (max_images = {max_images})"),
        );
    }
    let mut admitted = 0;

    for index in 0..images.len() {
        let data = images[index].data.clone();
        if data.is_empty() || admitted == max_images {
            captions.push(String::new());
            continue;
        }
        admitted += 1;

        match crate::captioning::caption_image_with_usage(&data, &cfg.config, cfg.custom_prompt.as_deref()).await {
            Ok((caption, usage)) => {
                let caption = caption.trim().to_string();
                if !caption.is_empty() {
                    if images[index].description.is_none() {
                        images[index].description = Some(caption.clone());
                    }
                    images[index].caption = Some(caption.clone());
                }
                if let Some(mut usage) = usage {
                    if usage.source.is_empty() || usage.source == "vlm_ocr" {
                        usage.source = "captioning".to_string();
                    }
                    usages.push(usage);
                }
                captions.push(caption);
            }
            Err(error) => {
                usages.extend(crate::llm::usage::failed_caption_usage(&error));
                commit(extraction, images, usages);
                return Err(error);
            }
        }
    }

    commit(extraction, images, usages);
    Ok(captions)
}

#[cfg(all(test, feature = "captioning", not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::core::config::LlmConfig;
    use crate::types::ExtractedImage;

    fn document(data: &[&'static [u8]]) -> ExtractedDocument {
        let images = data
            .iter()
            .map(|&data| ExtractedImage {
                data: bytes::Bytes::from_static(data),
                ..Default::default()
            })
            .collect();
        ExtractedDocument {
            images: Some(images),
            ..Default::default()
        }
    }

    fn captioning(config: LlmConfig, max_images: Option<usize>) -> EnrichmentConfig {
        EnrichmentConfig {
            captioning: Some(CaptioningEnrichmentConfig {
                config,
                custom_prompt: None,
                max_images,
            }),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn max_images_limits_the_calls_and_says_what_was_skipped() {
        use crate::llm::transport::scoped;
        use crate::llm::transport::test_client::RecordingClient;

        let client = RecordingClient::new("x");
        let config = captioning(
            LlmConfig {
                model: "openai/gpt-4o-mini".to_owned(),
                ..Default::default()
            },
            Some(2),
        );

        let enriched = scoped(client.slot(), enrich(document(&[b"", b"a", b"b", b"c"]), &config))
            .await
            .expect("enrichment succeeds");

        assert_eq!(client.sources().len(), 2);
        assert_eq!(enriched.captions.expect("captions"), ["", "x", "x", ""]);
        let warnings = enriched.extraction.processing_warnings;
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].source, "captioning");
        assert_eq!(warnings[0].message, "captioned 2 of 3 images (max_images = 2)");
    }

    #[tokio::test]
    async fn a_failed_caption_keeps_its_usage() {
        use crate::llm::usage::test_support::{answering_once, billed_reply};

        let (_server, llm) = answering_once(billed_reply(None, "stop")).await;
        let mut extraction = document(&[b"a"]);

        let config = captioning(llm, None);
        let cfg = config.captioning.as_ref().expect("captioning is configured");
        caption_images_onto(&mut extraction, cfg)
            .await
            .expect_err("the reply has no content");

        assert_eq!(extraction.images.expect("images are kept").len(), 1);
        let usage = extraction.llm_usage.expect("the failed request was billed");
        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].source, "captioning");
        assert_eq!(usage[0].total_tokens, Some(14));
    }
}

#[cfg(all(
    test,
    feature = "ner-llm",
    not(target_arch = "wasm32"),
    not(all(target_os = "android", target_arch = "x86_64"))
))]
mod ner_tests {
    use super::*;

    #[tokio::test]
    async fn llm_usage_of_the_ner_stage_is_recorded_on_the_document() {
        use crate::llm::usage::test_support::{answering_once, billed_reply};

        let (_server, llm) = answering_once(billed_reply(Some("{\"entities\":[]}"), "stop")).await;
        let extraction = ExtractedDocument {
            content: "Alice works at Acme".to_string(),
            ..Default::default()
        };
        let config = EnrichmentConfig {
            ner: Some(NerEnrichmentConfig {
                backend: Arc::new(crate::LlmBackend::new(llm)),
                categories: Vec::new(),
            }),
            ..Default::default()
        };

        let enriched = enrich(extraction, &config).await.expect("detection succeeds");

        let usage = enriched.extraction.llm_usage.expect("the request was billed");
        let billed: Vec<(&str, Option<u64>)> = usage
            .iter()
            .map(|usage| (usage.source.as_str(), usage.total_tokens))
            .collect();
        assert_eq!(billed, [("ner", Some(14))]);
    }
}
