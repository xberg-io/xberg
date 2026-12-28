//! Post-processing pipeline orchestration.
//!
//! This module orchestrates the post-processing pipeline, executing validators,
//! quality processing, chunking, and custom hooks in the correct order.

mod cache;
mod execution;
pub(crate) mod features;
mod format;
mod initialization;
mod page_markers;

#[cfg(all(test, feature = "quality"))]
mod normalization_tests;

#[cfg(all(test, feature = "quality"))]
mod nfc_offset_tests;

#[cfg(test)]
mod tests;

#[cfg(all(test, feature = "chunking", feature = "tokio-runtime"))]
mod chunk_once_tests;

pub use cache::clear_processor_cache;
pub use format::apply_output_format;
pub(crate) use initialization::ProcessorLifecycle;
#[cfg(any(
    feature = "classification",
    feature = "summarization",
    feature = "translation",
    feature = "captioning",
    feature = "qr-codes",
    feature = "ner",
    feature = "redaction",
    feature = "quality",
    feature = "keywords-yake",
    feature = "keywords-rake"
))]
pub(crate) use initialization::automatic_registration_allowed;
pub(crate) use initialization::{
    with_builtin_registration_recovery, with_post_processor_enabled, with_post_processor_suppressed,
};

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::plugins::extractor::BuiltinExtractor;
use crate::types::ExtractedDocument;
use crate::types::internal::InternalDocument;

use execution::{execute_processor_stages, execute_validators};
use features::{execute_language_detection, execute_token_reduction};
use initialization::{builtin_registration_error, initialize_processor_cache_for_async_pipeline};

/// Whether `len` bytes of text repay the thread hop to the blocking pool.
fn worth_a_thread_hop(len: usize) -> bool {
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    {
        len >= crate::core::runtime::OFFLOAD_MIN_TEXT_BYTES
    }
    #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
    {
        let _ = len;
        false
    }
}

/// Whether chunking `result` is CPU work for the blocking pool: the text is large or a model runs.
fn chunking_is_heavy(result: &ExtractedDocument, config: &ExtractionConfig) -> bool {
    config.chunking.as_ref().is_some_and(|chunking| {
        worth_a_thread_hop(result.content.len())
            || chunking.embedding.is_some()
            || chunking.sparse_embedding.is_some()
            || chunking.late_interaction.is_some()
    })
}

#[cfg(all(feature = "embeddings", not(target_arch = "wasm32")))]
type LocalInferencePermit = tokio::sync::OwnedSemaphorePermit;
#[cfg(any(not(feature = "embeddings"), target_arch = "wasm32"))]
type LocalInferencePermit = std::convert::Infallible;

/// How often a wait for an inference permit looks at the cancel token and the time limit.
#[cfg(all(feature = "embeddings", not(target_arch = "wasm32")))]
const PERMIT_POLL: std::time::Duration = std::time::Duration::from_millis(20);

/// The permit a chunking stage holds while it runs a local embedding model.
///
/// `None` as well once the time limit is reached: every model stage asks the token before each batch,
/// and the limit never un-passes, so a stage that starts then runs no inference.
async fn chunking_permit(config: &ExtractionConfig) -> Result<Option<LocalInferencePermit>> {
    #[cfg(all(feature = "embeddings", not(target_arch = "wasm32")))]
    if let Some(embedding) = config
        .chunking
        .as_ref()
        .and_then(|chunking| chunking.embedding.as_ref())
    {
        let acquire = crate::embeddings::acquire_local_inference_permit(&embedding.model);
        let Some(token) = config.runtime.cancel_token.as_ref() else {
            return acquire.await;
        };
        let mut acquire = std::pin::pin!(acquire);
        loop {
            crate::cancellation::check_cancelled(Some(token))?;
            if token.time_limit_reached() {
                return Ok(None);
            }
            // A free permit is taken without arming a timer, which the caller's runtime may not have.
            let first = std::future::poll_fn(|context| std::task::Poll::Ready(acquire.as_mut().poll(context))).await;
            if let std::task::Poll::Ready(permit) = first {
                return permit;
            }
            if let Ok(permit) = tokio::time::timeout(PERMIT_POLL, acquire.as_mut()).await {
                return permit;
            }
        }
    }
    #[cfg(any(not(feature = "embeddings"), target_arch = "wasm32"))]
    let _ = config;
    Ok(None)
}

/// Run one chunking stage through [`run_stage`], holding the permit its local model needs.
///
/// The wait for the permit counts as a running page loop too, so a time limit that fires during it
/// keeps the document.
async fn run_chunking_stage<T, F>(
    result: &mut ExtractedDocument,
    config: &ExtractionConfig,
    name: &'static str,
    stage: F,
) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(&mut ExtractedDocument, &ExtractionConfig) -> Result<T> + Send + 'static,
{
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let _stoppable = config
        .runtime
        .cancel_token
        .as_ref()
        .map(crate::cancellation::CancellationToken::enter_page_loop);
    let permit = chunking_permit(config).await?;
    let offload = chunking_is_heavy(result, config);
    run_stage(result, config, name, offload, move |result, config| {
        let _permit = permit;
        stage(result, config)
    })
    .await
}

/// The stages this thread sent to the blocking pool, each with whether a time limit would then have
/// waited for the document.
#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) mod offload_log {
    use crate::core::config::ExtractionConfig;
    use std::cell::RefCell;

    thread_local! {
        static STAGES: RefCell<Vec<(&'static str, bool)>> = const { RefCell::new(Vec::new()) };
    }

    pub(crate) fn note(stage: &'static str, config: &ExtractionConfig) {
        let stoppable = config
            .runtime
            .cancel_token
            .as_ref()
            .is_some_and(crate::cancellation::CancellationToken::page_loop_running);
        STAGES.with_borrow_mut(|stages| stages.push((stage, stoppable)));
    }

    #[cfg(any(feature = "chunking", feature = "summarization"))]
    pub(crate) fn take() -> Vec<(&'static str, bool)> {
        STAGES.take()
    }
}

/// Run one synchronous pipeline stage: on the blocking pool when `offload` holds and the caller is on
/// the shared runtime, else inline.
///
/// The stage keeps the caller's cacheability context and document slot. While it is off the async
/// worker the time limit can fire, so it counts as a running page loop: the limit then asks the
/// stages to stop and waits for the document instead of discarding it.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
async fn run_stage<T, F>(
    result: &mut ExtractedDocument,
    config: &ExtractionConfig,
    name: &'static str,
    offload: bool,
    stage: F,
) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(&mut ExtractedDocument, &ExtractionConfig) -> Result<T> + Send + 'static,
{
    let Some(runtime) = offload.then(crate::core::runtime::current_global_runtime).flatten() else {
        return stage(result, config);
    };
    let token = config.runtime.cancel_token.as_ref();
    let _stoppable = token.map(crate::cancellation::CancellationToken::enter_page_loop);
    #[cfg(test)]
    offload_log::note(name, config);
    tracing::trace!(stage = name, "running a pipeline stage on the blocking pool");
    let mut document = std::mem::take(result);
    let owned = config.clone();
    let work = crate::core::extractor::cacheability::inherit(async move {
        let outcome = stage(&mut document, &owned);
        (document, outcome)
    });
    let work = crate::core::extractor::inherit_slot(work);
    let handle = runtime.clone();
    let (document, outcome) =
        crate::core::runtime::run_blocking(&runtime, token, move |_| Ok(handle.block_on(work))).await?;
    *result = document;
    outcome
}

#[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
async fn run_stage<T, F>(
    result: &mut ExtractedDocument,
    config: &ExtractionConfig,
    _name: &'static str,
    _offload: bool,
    stage: F,
) -> Result<T>
where
    F: FnOnce(&mut ExtractedDocument, &ExtractionConfig) -> Result<T>,
{
    stage(result, config)
}

const CAPTIONING_PROCESSOR_NAME: &str = "captioning";
const BUILTIN_REGISTRATION_SOURCE: &str = "builtin_registration";

pub(crate) async fn prepare_extraction_cache_lifecycle(config: &ExtractionConfig) -> Result<()> {
    let postprocessing_enabled = config
        .postprocessor
        .as_ref()
        .is_none_or(|processor_config| processor_config.enabled);
    if postprocessing_enabled {
        // ~keep Stabilize cold-start built-in registration before taking cache lifecycle snapshots.
        drop(initialize_processor_cache_for_async_pipeline(config.plugins()).await?);
    }
    Ok(())
}
// `pub(crate)` so `pdf::native::images` can reference this SAME constant when deciding, before
// any per-image decode, whether a full-page image will end up excluded here anyway (GH#1732) --
// the two checks must use one number, never two independently-maintained literals. ~keep
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
pub(crate) const FULL_PAGE_IMAGE_AREA_RATIO: f64 = 0.85;
/// The format of a PDF image whose decode was skipped: its `data` is empty. ~keep
#[cfg(any(feature = "pdf", all(feature = "ocr", feature = "tokio-runtime")))]
pub(crate) const SKIPPED_IMAGE_FORMAT: &str = "skipped";

/// The render refusal a page's OCR failure names when the rasterizer's working budget refused the
/// page, from `xberg-native-pdf`'s image budget error. A page that failed on it already retried its
/// embedded images at the proven source resolution. ~keep
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
const IMAGE_BUDGET_REFUSAL: &str = "image working budget";

type PostProcessorHandle = std::sync::Arc<dyn crate::plugins::PostProcessor>;

/// Where [`run_pipeline_impl`] reads its post-processor registry, cache and registration gate
/// from. Production code always uses `Configured`, the config's plugin set; `Isolated` exists only so a test that mutates a
/// registry and asserts on the outcome of that mutation can give itself a private
/// `initialization::ProcessorRegistryState` instead of racing every other extraction in the
/// binary against the process-wide statics (#1749). ~keep
enum ProcessorSource {
    Configured,
    #[cfg(test)]
    Isolated(std::sync::Arc<initialization::ProcessorRegistryState>),
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn image_ocr_positions(doc: &InternalDocument) -> Vec<usize> {
    if image_file_text_is_already_extracted(doc) {
        return Vec::new();
    }
    doc.images
        .iter()
        .enumerate()
        .filter_map(|(position, image)| (!should_skip_pdf_image_ocr(doc, image)).then_some(position))
        .collect()
}

/// The positions among `positions` whose OCR read reaches the result.
///
/// A read reaches it through an element that shows the picture (an image element or an OCR
/// text anchor, which the fold and the renderers read), through an inline `![alt](url)`
/// placeholder that the replace and append passes pair with the pictures no element shows,
/// or through the images themselves when the result keeps them. A PDF picture with none of
/// those leaves with `drop_ocr_only_images`, its read unread: an image-only scan spent half
/// its extraction reading the stencil masks its page OCR had already read. Other formats
/// keep every position, because the same pass also reports their metafile text warnings. ~keep
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn image_ocr_positions_with_a_reader(
    doc: &InternalDocument,
    config: &ExtractionConfig,
    positions: Vec<usize>,
) -> Vec<usize> {
    let positions = positions
        .into_iter()
        .filter(|&position| !page_ocr_retry_recovered_nothing(doc, &doc.images[position]))
        .collect();
    if doc.source_format != "pdf" || image_ocr_reads_reach_the_result(config) || has_inline_image_placeholder(doc) {
        return positions;
    }
    let unshown = images_without_an_element(doc);
    positions
        .into_iter()
        .filter(|position| unshown.binary_search(position).is_err())
        .collect()
}

/// Whether the result carries the embedded images, their elements or a redaction pass that
/// reads their OCR documents, so every read counts whether or not an element shows it.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn image_ocr_reads_reach_the_result(config: &ExtractionConfig) -> bool {
    should_retain_images_after_ocr(config)
        || config.result_format == crate::types::ResultFormat::ElementBased
        || config.include_document_structure
        || config.redaction.is_some()
        || external_redaction_is_scoped()
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime", feature = "redaction"))]
fn external_redaction_is_scoped() -> bool {
    crate::text::redaction::external::external_redaction_is_scoped()
}

/// Without `redaction` no external redaction request can scope an extraction.
#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(feature = "redaction")))]
fn external_redaction_is_scoped() -> bool {
    false
}

/// Whether any paragraph or table cell is an inline `![alt](url)` placeholder, which the
/// replace and append passes pair with the unshown pictures in order.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn has_inline_image_placeholder(doc: &InternalDocument) -> bool {
    doc.elements.iter().any(|element| {
        matches!(element.kind, crate::types::internal::ElementKind::Paragraph)
            && is_markdown_image_reference(&element.text)
    }) || doc.tables.iter().any(|table| {
        table
            .cells
            .iter()
            .flatten()
            .any(|cell| is_markdown_image_reference(cell))
    })
}

/// Whether the OCR read of an image file already gave the document text or a table.
///
/// The picture of an image file is the document, not a picture inside it: the image extractor
/// read it with OCR, and that read is the text and the tables of the document. Image OCR would
/// read the same picture again with other settings and show its words a second time. A file
/// whose read gave no text and no table stays eligible, so image OCR can still find its
/// words. The text of an image element describes the picture and is not a read of it, so it
/// does not count. ~keep
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn image_file_text_is_already_extracted(doc: &InternalDocument) -> bool {
    use crate::types::internal::ElementKind;

    if doc.source_format != "image" {
        return false;
    }
    let has_text = doc
        .elements
        .iter()
        .any(|element| !matches!(element.kind, ElementKind::Image { .. }) && !element.text.trim().is_empty());
    let has_table = doc
        .tables
        .iter()
        .any(|table| table.cells.iter().flatten().any(|cell| !cell.trim().is_empty()));
    has_text || has_table
}

/// Whether the page's OCR failed because the render budget refused the page and it has no text of
/// its own. Its embedded images are the same bytes the refused page's retry read at the proven source
/// resolution, and reading them here at an unproven scale would present a rejected read as page text.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn page_ocr_retry_recovered_nothing(doc: &InternalDocument, image: &crate::types::ExtractedImage) -> bool {
    let Some(page_number) = image.page_number else {
        return false;
    };
    !page_has_extracted_text(doc, Some(page_number))
        && doc.ocr_page_failures.iter().any(|failure| {
            !failure.recovered && failure.page == page_number && failure.error.contains(IMAGE_BUDGET_REFUSAL)
        })
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn should_skip_pdf_image_ocr(doc: &InternalDocument, image: &crate::types::ExtractedImage) -> bool {
    if image.image_kind == Some(crate::types::ImageKind::PageRaster) {
        return true;
    }
    // Its decode was skipped, so it holds no bytes that OCR can read, whatever the page now holds. ~keep
    if image.format == SKIPPED_IMAGE_FORMAT {
        return true;
    }
    // A page-sized PDF XObject repeats content already supplied by native text or
    // page OCR. Keep empty pages eligible so image OCR can still recover their text.
    if doc.source_format != "pdf" || !page_has_extracted_text(doc, image.page_number) {
        return false;
    }

    let Some(bounding_box) = image.bounding_box.as_ref() else {
        return false;
    };
    let Some(page_number) = image.page_number else {
        return false;
    };
    let Some(dimensions) = doc
        .metadata
        .pages
        .as_ref()
        .and_then(|structure| structure.pages.iter().find(|page| page.number == page_number))
        .and_then(|page| page.dimensions)
    else {
        return false;
    };
    let page_width = dimensions.width;
    let page_height = dimensions.height;
    if page_width <= 0.0 || page_height <= 0.0 {
        return false;
    }

    let image_area = (bounding_box.x1 - bounding_box.x0).abs() * (bounding_box.y1 - bounding_box.y0).abs();
    image_area / (page_width * page_height) >= FULL_PAGE_IMAGE_AREA_RATIO
}

/// Whether `ExtractedDocument.images` must survive past embedded-image OCR (GH#1703).
///
/// `needs_image_data`/`runs_ocr_on_embedded_images` (GH#1662) are the READ gate: they make a
/// container read an embedded image's bytes so OCR has something to decode. This is the WRITE
/// gate, asked once rendering (which folds `ExtractedImage.ocr_result.content` into `content`
/// for every `ElementKind::Image`, `doc.rs`'s render_plain/render_markdown/etc.) has already
/// consumed those bytes: it widens `wants_own_bytes_in_result` (extract_images/captioning/
/// qr_codes) with the other ways the same bytes end up wanted in the output rather than
/// merely read for OCR input — `pdf_options.ocr_inline_images` (the OCR'd images ARE the
/// requested result, see `test_ocr_inline_images_enters_decompression_path`),
/// `pdf_options.extract_images` (the caller asked for the PDF's images, GH#4348) and
/// `images.include_page_rasters` (per-page OCR renders live in this same `Vec`). Without this,
/// every OCR'd container returned every embedded image's raw bytes regardless of `images`,
/// because the GH#1662 read gate has no matching write-side gate of its own. ~keep
fn should_retain_images_after_ocr(config: &ExtractionConfig) -> bool {
    if config.wants_own_bytes_in_result() {
        return true;
    }
    #[cfg(feature = "pdf")]
    if config
        .pdf_options
        .as_ref()
        .is_some_and(|options| options.ocr_inline_images || options.extract_images)
    {
        return true;
    }
    config.images.as_ref().is_some_and(|images| images.include_page_rasters)
}

/// Whether the images leave the result once OCR has read them.
fn drops_images_after_ocr(config: &ExtractionConfig) -> bool {
    config.runs_ocr_on_embedded_images() && !should_retain_images_after_ocr(config)
}

/// Group the tiles of one figure among the images the caller asked to have extracted. It runs
/// on the final image list, so a `cluster_id` never names a picture that left the result.
fn cluster_extracted_image_tiles(result: &mut ExtractedDocument, config: &ExtractionConfig) {
    let requested = config.images.as_ref().is_some_and(|images| images.extract_images);
    #[cfg(feature = "pdf")]
    let requested = requested
        || config
            .pdf_options
            .as_ref()
            .is_some_and(|options| options.extract_images);
    if requested {
        crate::extraction::image_kind::cluster_tiles(&mut result.images);
    }
}

/// Drop `result.images` once OCR has consumed the bytes and rendering has folded any
/// per-image OCR text into `content` (GH#1703), keeping `PageContent::image_indices`
/// consistent with the now-empty `images` collection they index into. Returns how many
/// images were dropped so `DocumentCounts::images` (documented as always populated, even
/// when the collection itself is not returned) can still report them.
///
/// Must run AFTER `derive_extraction_result`, not before: that call is what renders
/// `content` from `doc.elements` + `doc.images` in the first place (`render_plain`,
/// `render_markdown`, …), reading `ExtractedImage.ocr_result` off each `ElementKind::Image`
/// element as it goes. Clearing the bytes any earlier would silently drop that OCR text
/// along with the raw image data instead of just the bytes GH#1703 is about. Chunk-level
/// `image_indices` need no matching cleanup: `execute_chunking` only populates them from
/// `result.images`, so emptying `images` here already keeps chunks
/// consistent by construction. ~keep
fn drop_ocr_only_images(result: &mut ExtractedDocument) -> usize {
    let dropped = std::mem::take(&mut result.images).len();
    for page in &mut result.pages {
        page.image_indices.clear();
    }
    dropped
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn page_has_extracted_text(doc: &InternalDocument, page_number: Option<u32>) -> bool {
    let Some(page_number) = page_number else {
        return false;
    };
    doc.elements
        .iter()
        .any(|element| element.page == Some(page_number) && !element.text.trim().is_empty())
        || doc.prebuilt_pages.as_ref().is_some_and(|pages| {
            pages
                .iter()
                .any(|page| page.page_number == page_number && !page.content.trim().is_empty())
        })
}

fn processors_without_captioning(
    processors: &std::sync::Arc<Vec<PostProcessorHandle>>,
) -> std::sync::Arc<Vec<PostProcessorHandle>> {
    std::sync::Arc::new(
        processors
            .iter()
            .filter(|processor| processor.name() != CAPTIONING_PROCESSOR_NAME)
            .cloned()
            .collect(),
    )
}

/// Values produced by the captioning prepass that have no `InternalDocument`
/// destination and therefore cannot be merged back onto `doc`.
///
/// The prepass runs the captioning post-processor against a full
/// `ExtractedDocument` derived from `doc`, but the pipeline then re-derives the
/// final result from `doc`. Fields the derivation does not read back are carried
/// here and re-applied to the derived result instead of being discarded.
#[derive(Debug, Default)]
struct CaptioningCarryOver {
    /// Content authored by the prepass processor, when it rewrote `content`.
    content: Option<String>,
    /// Named entities produced by the prepass processor.
    entities: Vec<crate::types::Entity>,
}

impl CaptioningCarryOver {
    fn apply(self, result: &mut ExtractedDocument) {
        if let Some(content) = self.content {
            result.content = content;
        }
        if !self.entities.is_empty() {
            result.entities = self.entities;
        }
    }
}

/// Whether the prepass changed any image description, including by adding or
/// removing images. A change invalidates the extractor's pre-rendered content.
fn image_descriptions_changed(before: &[crate::types::ExtractedImage], after: &[crate::types::ExtractedImage]) -> bool {
    before.len() != after.len()
        || before
            .iter()
            .zip(after)
            .any(|(retained, captioned)| retained.description != captioned.description)
}

/// Push a `ProcessingWarning` onto `doc` when the latest built-in post-processor
/// registration pass (#271) reported a failure. `registration_error` is
/// `initialization::builtin_registration_error()`; `None` means every enabled
/// built-in processor registered successfully (or registration has not run yet).
///
/// Without this, a processor that failed to register (e.g. `summarization`) simply
/// never appears in the processor cache, so a caller who configured it saw a clean
/// `Ok` with no output for that stage and no indication why — the same class of gap
/// the captioning-only "processor missing" warning below closes for captioning.
fn push_builtin_registration_warning(doc: &mut InternalDocument, registration_error: Option<String>) {
    let Some(error) = registration_error else {
        return;
    };
    doc.processing_warnings.push(crate::types::ProcessingWarning {
        source: std::borrow::Cow::Borrowed(BUILTIN_REGISTRATION_SOURCE),
        message: std::borrow::Cow::Owned(format!(
            "built-in post-processor registration was incomplete ({error}); a configured \
             processor may silently produce no output for its stage"
        )),
    });
}

async fn run_captioning_prepass(
    doc: &mut InternalDocument,
    config: &ExtractionConfig,
    include_structure: bool,
    pp_config: &Option<&crate::core::config::PostProcessorConfig>,
    middle_processors: &std::sync::Arc<Vec<PostProcessorHandle>>,
) -> Result<CaptioningCarryOver> {
    if config.captioning.is_none() {
        return Ok(CaptioningCarryOver::default());
    }

    let captioning_processors = std::sync::Arc::new(
        middle_processors
            .iter()
            .filter(|processor| processor.name() == CAPTIONING_PROCESSOR_NAME)
            .cloned()
            .collect::<Vec<_>>(),
    );
    if captioning_processors.is_empty() {
        // Captioning was requested but no captioning processor is registered — the
        // feature is compiled out (e.g. the Docker `--features all` gap in #1382) or
        // otherwise unavailable. Surface it instead of silently no-opping.
        doc.processing_warnings.push(crate::types::ProcessingWarning {
            source: std::borrow::Cow::Borrowed("captioning"),
            message: std::borrow::Cow::Borrowed("captioning feature not enabled — rebuild with --features captioning"),
        });
        return Ok(CaptioningCarryOver::default());
    }

    crate::extraction::derive::resolve_relationships(doc);
    let mut caption_result = crate::extraction::derive::derive_extraction_result_in(
        config.plugins(),
        doc.clone(),
        include_structure,
        config.output_format.clone(),
    );

    let content_before = caption_result.content.clone();

    execute_processor_stages(
        &mut caption_result,
        config,
        pp_config,
        &[(crate::plugins::ProcessingStage::Middle, captioning_processors)],
        None,
    )
    .await?;

    // Merge the prepass result back. Everything the processor produced that the
    // derivation re-reads goes onto `doc`; the rest is carried to the derived
    // result. Previously only description/caption, warnings and usage survived.
    let description_changed = image_descriptions_changed(&doc.images, &caption_result.images);
    // Replace the image vec wholesale instead of zipping it against `doc.images`:
    // a processor that adds or removes an image made `zip` truncate to the shorter
    // side, dropping added images and mis-pairing the rest.
    doc.images = std::mem::take(&mut caption_result.images);
    if description_changed {
        doc.supplied_content = None;
    }
    doc.metadata = std::mem::take(&mut caption_result.metadata);
    doc.uris = std::mem::take(&mut caption_result.uris);
    doc.processing_warnings = std::mem::take(&mut caption_result.processing_warnings);
    doc.llm_usage = Some(std::mem::take(&mut caption_result.llm_usage)).filter(|usage| !usage.is_empty());

    Ok(CaptioningCarryOver {
        content: (caption_result.content != content_before).then(|| std::mem::take(&mut caption_result.content)),
        entities: std::mem::take(&mut caption_result.entities),
    })
}

/// Run the post-processing pipeline on an `InternalDocument`.
///
/// Derives `ExtractedDocument` from `InternalDocument` via the derivation pipeline,
/// then executes post-processing in the following order:
/// 1. Post-Processors - Execute by stage (Early immediately; Middle/Late after a
///    provisional chunking pass, so chunk-aware post-processors see `result.chunks`)
/// 2. Language detection
/// 3. Quality Processing - Token reduction, NFC normalization, output-format application
/// 4. Validators - Run validation hooks on the processed result (can fail fast)
/// 5. Chunking (final) - Text splitting if enabled
/// 6. Encoded output - A binary format such as DOCX packages the finished rendering,
///    leaving base64 in `content`; its chunks describe the Markdown it was built from
///
/// Chunking runs **twice** when a Middle/Late post-processor will run: once right
/// after Early post-processors (so a chunk-aware post-processor sees non-empty
/// `result.chunks`, per the tested contract in
/// `test_middle_postprocessors_run_after_explicit_chunking`), and again as the
/// **last** step, after every step that rewrites `content` (token reduction, NFC
/// normalization, output-format swapping). Chunk `byte_start`/`byte_end` (and
/// page-derived `first_page`/`last_page`) are byte offsets into whatever `content`
/// looked like at chunking time, and are the join key consumers use for highlighting
/// and rehydration — running chunking only once, early, left those offsets silently
/// indexing stale content once later steps mutated it (#213). The first pass's
/// offsets are provisional; a Middle/Late post-processor must not treat them as
/// final. Without an active Middle/Late post-processor the first pass is skipped.
///
/// The first pass leaves out the chunk vector stages (dense, sparse, late-interaction),
/// except dense embeddings for the semantic chunker, whose boundaries come from them.
/// The final pass chunks again and, when the chunks match the first pass's, keeps the
/// ones the post-processors edited (classifications, translated text); otherwise it
/// carries classifications over by byte range. The vector stages then run once, on the
/// chunks the result keeps (#3878).
///
/// # Arguments
///
/// * `doc` - The internal document produced by the extractor
/// * `config` - Extraction configuration
///
/// # Returns
///
/// The processed extraction result.
///
/// # Errors
///
/// - Validator errors bubble up immediately
/// - Post-processor errors are recorded in `processing_warnings`, unless the processor
///   declares [`crate::plugins::FailurePolicy::Fatal`]
#[cfg_attr(alef, alef(skip))]
pub async fn run_pipeline(doc: InternalDocument, config: &ExtractionConfig) -> Result<ExtractedDocument> {
    run_pipeline_from_extractor(
        doc,
        config,
        None,
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        Default::default(),
    )
    .await
}

#[cfg_attr(feature = "otel", tracing::instrument(
    name = "run_pipeline",
    skip_all,
    fields(
        { crate::telemetry::conventions::OPERATION } = crate::telemetry::conventions::operations::PIPELINE,
        content.element_count = doc.elements.len(),
    )
))]
pub(crate) async fn run_pipeline_from_extractor(
    doc: InternalDocument,
    config: &ExtractionConfig,
    builtin_extractor: Option<BuiltinExtractor>,
    #[cfg(all(
        feature = "pdf",
        feature = "ocr",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    placement: crate::extraction::image_ocr::pdf_gap::Published,
) -> Result<ExtractedDocument> {
    // ~keep Boxed in a frame of its own: `instrument` copies this body's future through the poll frame.
    crate::core::runtime::pin_boxed(|| {
        run_pipeline_impl(
            doc,
            config,
            ProcessorSource::Configured,
            builtin_extractor,
            #[cfg(all(
                feature = "pdf",
                feature = "ocr",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            ))]
            placement,
        )
    })
    .await
}

/// Isolated-registry counterpart of [`run_pipeline`] for the #1749 tests described on
/// [`ProcessorSource`]: identical behavior, except the post-processing stage reads `state`
/// instead of the process-wide registry, cache and registration gate.
#[cfg(test)]
async fn run_pipeline_with_isolated_registry(
    doc: InternalDocument,
    config: &ExtractionConfig,
    state: std::sync::Arc<initialization::ProcessorRegistryState>,
) -> Result<ExtractedDocument> {
    run_pipeline_impl(
        doc,
        config,
        ProcessorSource::Isolated(state),
        None,
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        Default::default(),
    )
    .await
}

/// `config` without the chunk vector stages, and the names of the ones dropped, when the time
/// limit cut an extraction short and `config` asks for any of them.
fn config_without_chunk_vectors_after_time_limit(
    config: &ExtractionConfig,
) -> Option<(ExtractionConfig, Vec<&'static str>)> {
    let cut_short = config
        .runtime
        .cancel_token
        .as_ref()
        .is_some_and(crate::cancellation::CancellationToken::cut_short_by_time_limit);
    let chunking = config.chunking.as_ref()?;
    let mut dropped = Vec::new();
    if chunking.embedding.is_some() {
        dropped.push("chunk embeddings");
    }
    if chunking.sparse_embedding.is_some() {
        dropped.push("sparse chunk embeddings");
    }
    if chunking.late_interaction.is_some() {
        dropped.push("late-interaction chunk vectors");
    }
    if !cut_short || dropped.is_empty() {
        return None;
    }
    let mut trimmed = config.clone();
    if let Some(chunking) = trimmed.chunking.as_mut() {
        chunking.embedding = None;
        chunking.sparse_embedding = None;
        chunking.late_interaction = None;
    }
    Some((trimmed, dropped))
}

/// Error for a configured redaction that no post-processor will apply; failing closed keeps
/// unredacted text from being returned as if it had been redacted.
#[cfg(feature = "redaction")]
fn redaction_will_not_run_error() -> crate::XbergError {
    crate::XbergError::validation(
        "redaction is configured but the redaction post-processor will not run \
         (post-processing disabled, `redaction` excluded by the postprocessor config, or the \
         processor is unregistered); leave `redaction` unset to turn redaction off",
    )
}

/// Gives the timer around the extraction a turn once the time limit has passed.
///
/// The phases of the pipeline are long blocking calls, and the timer is polled by the same task, so
/// without this it fires only after the last phase. Two yields are needed: the first lets the
/// runtime advance its clock, and the second lets the timer be polled before the next phase. ~keep
async fn let_timer_fire(config: &ExtractionConfig) {
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    if config
        .runtime
        .cancel_token
        .as_ref()
        .is_some_and(crate::cancellation::CancellationToken::deadline_elapsed)
    {
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
    }
    #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
    let _ = config;
}

async fn run_pipeline_impl(
    mut doc: InternalDocument,
    config: &ExtractionConfig,
    processor_source: ProcessorSource,
    builtin_extractor: Option<BuiltinExtractor>,
    #[cfg(all(
        feature = "pdf",
        feature = "ocr",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    placement: crate::extraction::image_ocr::pdf_gap::Published,
) -> Result<ExtractedDocument> {
    #[cfg(not(feature = "redaction"))]
    if config.redaction.is_some() {
        return Err(crate::core::config::redaction::redaction_feature_missing_error());
    }
    // Before any step here renders or copies the document. ~keep
    crate::extraction::derive::take_out_table_lines(&mut doc);
    let source_page_count = if builtin_extractor == Some(BuiltinExtractor::Pdf)
        && config
            .runtime
            .cancel_token
            .as_ref()
            .is_some_and(|token| token.pdf_page_limit.is_some())
        && doc
            .processing_warnings
            .iter()
            .any(|warning| warning.source == "pdf_page_limit")
    {
        doc.take_source_page_count()
    } else {
        None
    };
    // Embedding a long cut-short document runs for minutes and would carry the pages already read
    // past the grace period into a hard Timeout; the chunks stay, without vectors. ~keep
    let without_vectors;
    let config = if let Some((trimmed, dropped)) = config_without_chunk_vectors_after_time_limit(config) {
        crate::core::diagnostics::push_warning(
            &mut doc.processing_warnings,
            "pdf_time_limit",
            format!(
                "Skipped after extraction_timeout_secs was reached: {}; chunk boundaries may differ.",
                dropped.join(", ")
            ),
        );
        without_vectors = trimmed;
        &without_vectors
    } else {
        config
    };
    (doc.ocr_text_only, doc.append_ocr_text) = image_ocr_text_rendering(config);
    doc.escape_markdown = config.escape_markdown;
    doc.include_watermarks = config
        .content_filter
        .as_ref()
        .is_some_and(|filter| filter.include_watermarks);
    let unlisted_annotations = take_unlisted_annotations(&mut doc, config);
    doc.table_anchors = config.table_anchors;
    doc.page_marker_format = config
        .pages
        .as_ref()
        .filter(|p| p.insert_page_markers)
        .map(|p| p.marker_format.clone());

    // Calls `runs_ocr_on_embedded_images` rather than re-deriving it: `needs_image_data`
    // (the READ gate a container consults before it reads an embedded image's bytes at all)
    // is defined in terms of this same method, and the two being separately-written copies
    // is exactly how GH#1662 happened. Do not inline the condition back. ~keep
    #[cfg(all(
        feature = "pdf",
        feature = "ocr",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    let mut image_gap_text = None;
    #[cfg(all(
        feature = "pdf",
        feature = "ocr",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    let mut structured_gap = None;
    #[cfg(all(
        feature = "pdf",
        feature = "ocr",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    let mut word_boxes = crate::extraction::image_ocr::WordBoxes::wanted_of(placement.layer_words.keys().copied());
    #[cfg(all(
        feature = "ocr",
        feature = "tokio-runtime",
        not(all(feature = "pdf", not(target_arch = "wasm32")))
    ))]
    let mut word_boxes = crate::extraction::image_ocr::WordBoxes::default();
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    if config.runs_ocr_on_embedded_images() && !doc.images.is_empty() {
        let image_positions = image_ocr_positions(&doc);
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let image_positions = if let Some(placement) = placement.placement {
            if config.output_format == crate::core::config::OutputFormat::Plain
                && image_positions == [0]
                && let Some(native) = crate::extraction::image_ocr::pdf_gap::native_anchor_text(&doc, &placement)
                && let Some(backend) = crate::extraction::image_ocr::pdf_gap::stock_backend(config)
            {
                let page = placement.page();
                let (image, addition) = Box::pin(crate::extraction::image_ocr::pdf_gap::process(
                    doc.images[0].clone(),
                    placement,
                    backend,
                    config,
                    &native,
                    &mut word_boxes,
                    &mut doc.processing_warnings,
                ))
                .await?;
                doc.images[0] = image;
                image_gap_text = addition.map(|text| (page, text));
                Vec::new()
            } else {
                if config.output_format != crate::core::config::OutputFormat::Plain
                    && image_positions == [0]
                    && let Some(native) = crate::extraction::image_ocr::pdf_gap::native_anchor_text(&doc, &placement)
                    && let Some(backend) = crate::extraction::image_ocr::pdf_gap::stock_backend(config)
                {
                    structured_gap = Some((placement, native, backend));
                }
                image_positions
            }
        } else {
            image_positions
        };
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let structured_gap_config = structured_gap.as_ref().map(|_| {
            let mut config = config.clone();
            if let Some(ocr) = config.ocr.as_mut() {
                ocr.element_config = Some(crate::types::OcrElementConfig {
                    include_elements: true,
                    min_level: crate::types::OcrElementLevel::Word,
                    ..Default::default()
                });
            }
            config
        });
        let image_positions = image_ocr_positions_with_a_reader(&doc, config, image_positions);
        // Clone only selected images so skipped entries keep their positions and a
        // batch-level OCR failure cannot discard the original extracted images.
        if !image_positions.is_empty() {
            let images_to_process = image_positions
                .iter()
                .map(|&position| doc.images[position].clone())
                .collect();
            let mut repaired_rows = Vec::new();
            let repair_rows = cfg!(not(target_arch = "wasm32"))
                && doc.source_format == "pdf"
                && matches!(
                    config.output_format,
                    crate::core::config::OutputFormat::Markdown
                        | crate::core::config::OutputFormat::Plain
                        | crate::core::config::OutputFormat::Html
                );
            let image_config = {
                #[cfg(all(
                    feature = "pdf",
                    feature = "ocr",
                    feature = "tokio-runtime",
                    not(target_arch = "wasm32")
                ))]
                {
                    structured_gap_config.as_ref().unwrap_or(config)
                }
                #[cfg(not(all(
                    feature = "pdf",
                    feature = "ocr",
                    feature = "tokio-runtime",
                    not(target_arch = "wasm32")
                )))]
                {
                    config
                }
            };
            // ~keep These word boxes are placed on the PDF page, so no picture may be leveled.
            #[cfg(feature = "pdf")]
            let pinned_image_config = if doc.source_format == "pdf" {
                crate::core::config::ocr::deskew_request::pinned_to_page_frame(image_config)
            } else {
                std::borrow::Cow::Borrowed(image_config)
            };
            #[cfg(feature = "pdf")]
            let image_config: &ExtractionConfig = &pinned_image_config;
            match crate::extraction::image_ocr::process_images_with_ocr(
                images_to_process,
                image_config,
                #[cfg(all(
                    feature = "pdf",
                    feature = "ocr",
                    feature = "tokio-runtime",
                    not(target_arch = "wasm32")
                ))]
                &placement.dpis,
                #[cfg(not(all(
                    feature = "pdf",
                    feature = "ocr",
                    feature = "tokio-runtime",
                    not(target_arch = "wasm32")
                )))]
                &std::collections::HashMap::new(),
                &mut doc.processing_warnings,
                repair_rows.then_some(&mut repaired_rows),
                &mut word_boxes,
            )
            .await
            {
                Ok(processed) => {
                    if config.output_format != crate::core::config::OutputFormat::Plain {
                        mark_embedded_image_rows(&mut doc, &image_positions, &repaired_rows);
                    }
                    let had_read: Vec<bool> = image_positions
                        .iter()
                        .map(|&position| doc.images[position].ocr_result.is_some())
                        .collect();
                    let mut embedded_ocr_positions = Vec::new();
                    for ((had_read, position), image) in had_read.into_iter().zip(image_positions).zip(processed) {
                        if !had_read
                            && crate::extraction::metafile::kind(&image.data, &image.format).is_none()
                            && image
                                .ocr_result
                                .as_deref()
                                .is_some_and(|result| !result.content.trim().is_empty())
                        {
                            embedded_ocr_positions.push(position);
                        }
                        doc.images[position] = image;
                    }
                    if doc.source_format != "pdf"
                        && !embedded_ocr_positions.is_empty()
                        && embedded_image_ocr_is_rendered(&doc, &embedded_ocr_positions)
                    {
                        mark_embedded_image_ocr(&mut doc);
                    }
                }
                Err(e @ crate::XbergError::Cancelled) => return Err(e),
                Err(e) => {
                    crate::core::extractor::cacheability::block_publication_after_stage_failure(&e);
                    doc.processing_warnings.push(crate::types::ProcessingWarning {
                        source: std::borrow::Cow::Borrowed("image_ocr"),
                        message: std::borrow::Cow::Owned(format!("Image OCR failed: {e}")),
                    });
                }
            }
        }
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        if let Some((placement, native, backend)) = structured_gap
            && let Some(primary) = doc.images.first().and_then(|image| image.ocr_result.as_deref())
        {
            let addition = Box::pin(crate::extraction::image_ocr::pdf_gap::recover_addition(
                primary,
                &placement,
                &backend,
                config,
                &native,
                &mut doc.processing_warnings,
            ))
            .await?;
            image_gap_text = addition.map(|text| (placement.page(), text));
        }
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        if structured_gap_config.is_some()
            && let Some(result) = doc.images.first_mut().and_then(|image| image.ocr_result.as_deref_mut())
        {
            config.ocr_or_default().apply_public_element_policy(result);
        }
    }

    // The page prints its text layer, so every renderer below gets only the text that a picture adds
    // to the layer. The whole reads go back on the pictures after the derivation. This runs after the
    // recovery of a faint line, which compares the whole read. ~keep
    #[cfg(all(
        feature = "pdf",
        feature = "ocr",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    let whole_reads = crate::extraction::image_ocr::layer_words::show_only_new_text(
        &mut doc,
        &placement.layer_words,
        &word_boxes,
        image_gap_text.as_mut().map(|(_, text)| text),
    );

    // Before the fold: the fold turns an OCR text anchor into a paragraph, and after it the
    // picture of the anchor would read as a picture that nothing shows. ~keep
    let inline_images = images_without_an_element(&doc);
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    fold_embedded_image_ocr_text_with_gap(
        &mut doc,
        page_picture_text(&config.output_format, config.plugins()),
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        image_gap_text.as_ref().map(|(page, text)| (*page, text.as_str())),
    );

    // After the fold: a marker follows each page break, and the fold removes the page break
    // of a page that held only a picture with no text. ~keep
    page_markers::mark_verbatim_source_blocks(&mut doc, config.allow_raw_html);
    if let Some(format) = doc.page_marker_format.clone() {
        page_markers::inject_page_marker_elements(&mut doc, &format);
    }

    replace_embedded_image_markdown_with_ocr(&mut doc, &inline_images);
    append_embedded_image_ocr_text(&mut doc, &inline_images);

    let pp_config = config.postprocessor.as_ref();
    let postprocessing_enabled = pp_config.is_none_or(|processor_config| processor_config.enabled);
    let processor_stages = if postprocessing_enabled {
        let processor_stages = match &processor_source {
            ProcessorSource::Configured => {
                let snapshot = initialize_processor_cache_for_async_pipeline(config.plugins()).await?;
                push_builtin_registration_warning(&mut doc, builtin_registration_error(config.plugins()));
                snapshot
            }
            #[cfg(test)]
            ProcessorSource::Isolated(state) => initialization::processor_snapshot_from_state(state).await?,
        };
        Some(processor_stages)
    } else {
        None
    };

    // Runs before any processor: execution turns a non-plugin error from a processor into a
    // warning, which would let the original text through.
    #[cfg(feature = "redaction")]
    if config.redaction.is_some() {
        let redaction_runs = execution::should_processor_run(&pp_config, "redaction")
            && processor_stages.as_ref().is_some_and(|snapshot| {
                [&snapshot.early, &snapshot.middle, &snapshot.late]
                    .into_iter()
                    .flat_map(|stage| stage.iter())
                    .any(|processor| crate::plugins::Plugin::name(processor.as_ref()) == "redaction")
            });
        if !redaction_runs {
            return Err(redaction_will_not_run_error());
        }
    }

    let include_structure = config.include_document_structure;
    let mut captioning_carry_over = CaptioningCarryOver::default();
    if let Some(snapshot) = &processor_stages {
        captioning_carry_over =
            run_captioning_prepass(&mut doc, config, include_structure, &pp_config, &snapshot.middle).await?;
    }

    // Before every renderer: a rendering names each image file by the format it finds. ~keep
    #[cfg(feature = "image-encode")]
    if let Some(ref image_cfg) = config.images
        && !drops_images_after_ocr(config)
    {
        apply_output_format_pass_with_security_limits(
            &mut doc.images,
            &mut doc.processing_warnings,
            image_cfg,
            config.security_limits.as_ref(),
        );
    }

    // Computed once, up front, from `doc` (independent of the later derivation and
    // content-mutating steps) and carried to the relocated `execute_chunking` call
    // near the end of this function — see the ordering note on `run_pipeline` (#213).
    #[cfg(feature = "chunking")]
    let chunker_heading_source: Option<String> = {
        let reads_headings = |chunker_type| {
            matches!(
                chunker_type,
                crate::core::config::ChunkerType::Markdown | crate::core::config::ChunkerType::Semantic
            )
        };
        let needs_markdown = config
            .chunking
            .as_ref()
            .is_some_and(|c| reads_headings(c.chunker_type) || reads_headings(c.resolve_preset().chunker_type))
            && config.output_format == crate::core::config::OutputFormat::Plain;
        if needs_markdown {
            // Headings are looked up in this text, and front matter repeats the title. ~keep
            let front_matter = std::mem::replace(&mut doc.render_settings.front_matter, false);
            let source = crate::rendering::render_markdown(&doc);
            doc.render_settings.front_matter = front_matter;
            Some(source)
        } else {
            None
        }
    };
    #[cfg(not(feature = "chunking"))]
    let chunker_heading_source: Option<String> = None;

    #[cfg(feature = "redaction")]
    let capture_redaction = processor_stages
        .as_ref()
        .is_some_and(|snapshot| snapshot.builtin_redaction().is_some())
        && (config.redaction.is_some() || crate::text::redaction::external::external_redaction_is_scoped());

    #[cfg(feature = "html")]
    let styled_html_prerender: Option<(String, Option<String>)> = match config.html_output.as_ref() {
        Some(html_cfg)
            if config.output_format == crate::core::config::OutputFormat::Html
                && !config.output_format.uses_replaced_renderer(config.plugins()) =>
        {
            // A rejected stylesheet is an error, not a reason to render without it.
            let renderer = crate::rendering::StyledHtmlRenderer::new(html_cfg.clone())?;
            #[cfg(feature = "redaction")]
            let plain = capture_redaction.then(|| crate::rendering::render_plain(&doc));
            #[cfg(not(feature = "redaction"))]
            let plain: Option<String> = None;
            let (html, verified) = renderer.render_checked(&doc, plain.as_deref());
            Some((html, plain.filter(|_| verified)))
        }
        _ => None,
    };

    let doc_for_elements = if config.result_format == crate::types::ResultFormat::ElementBased {
        Some(doc.clone())
    } else {
        None
    };
    let_timer_fire(config).await;
    let kept_in_rendering = spans_kept_in_rendering(&doc);

    #[cfg(feature = "redaction")]
    let mut result = crate::extraction::derive::surfaces::derive_with_configured_surfaces(
        doc,
        include_structure,
        config,
        capture_redaction,
    );
    #[cfg(not(feature = "redaction"))]
    let mut result = crate::extraction::derive::derive_extraction_result_in(
        config.plugins(),
        doc,
        include_structure,
        config.output_format.clone(),
    );
    #[cfg(all(
        feature = "pdf",
        feature = "ocr",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    whole_reads.put_back(Some(&mut result.images));
    if let Some(annotations) = unlisted_annotations {
        result.annotations = annotations;
    }
    result.internal_document = doc_for_elements;
    let captioner_rewrote_content = captioning_carry_over.content.is_some();
    captioning_carry_over.apply(&mut result);

    // GH#1662 reads embedded-image bytes so OCR has something to decode; rendering above
    // (inside `derive_extraction_result`) has already folded any resulting OCR text into
    // `content`. GH#1703: drop the bytes themselves now unless the caller actually wanted
    // them (see `should_retain_images_after_ocr`). Gated on `runs_ocr_on_embedded_images`:
    // GH#1703 is about bytes GH#1662's OCR read gate pulled in, not about images a
    // container populates for reasons that have nothing to do with OCR (markdown inline
    // data-URI images, Jupyter output/attachment images, ODT/DOCX/PPTX embedded pictures
    // read for their own sake). Dropping unconditionally here regressed all of those --
    // `images` came back `None` even though no OCR ever ran. ~keep
    let images_dropped_after_ocr = if drops_images_after_ocr(config) {
        drop_ocr_only_images(&mut result)
    } else {
        0
    };

    // #286: record the text the preserved element tree stands for, so the divergence check
    // below can tell whether post-processing has since made the tree a stale second copy of
    // the document text. See `discard_diverged_internal_document`.
    let internal_document_source_content = result
        .internal_document
        .is_some()
        .then(|| TextFingerprint::of(&result.content));

    #[cfg(feature = "html")]
    if let Some((html, _verified_plain)) = styled_html_prerender {
        #[cfg(feature = "redaction")]
        result.set_styled_html(html, _verified_plain.as_deref());
        #[cfg(not(feature = "redaction"))]
        {
            result.formatted_content = Some(html);
        }
    }

    // The rendering comes from the element tree, which never held the captioner's text, so it
    // would replace that text in `apply_output_format`. ~keep
    if captioner_rewrote_content && result.formatted_content.take().is_some() {
        crate::core::diagnostics::push_warning(
            &mut result.processing_warnings,
            OUTPUT_FORMAT_WARNING_SOURCE,
            "The captioning processor rewrote the document text, which the rendered output format does \
             not hold, so the rewritten plain text is returned",
        );
    }

    let_timer_fire(config).await;

    // #331: same idea for the rendered output format, which `apply_output_format` swaps into
    // `content` at the very end. See `discard_diverged_formatted_content`.
    let formatted_content_source = result
        .formatted_content
        .as_ref()
        .map(|formatted| FormattedSource::of(&result.content, formatted));

    if let Some(snapshot) = &processor_stages {
        execute_processor_stages(
            &mut result,
            config,
            &pp_config,
            &[(
                crate::plugins::ProcessingStage::Early,
                std::sync::Arc::clone(&snapshot.early),
            )],
            snapshot.builtin_redaction(),
        )
        .await?;
    }

    let offload = config.language_detection.is_some() && worth_a_thread_hop(result.content.len());
    run_stage(
        &mut result,
        config,
        "language detection",
        offload,
        execute_language_detection,
    )
    .await?;

    // Chunk here too (in addition to the corrective re-chunk near the end, after all
    // content-mutating steps — see the doc comment above and #213) so that Middle/Late
    // post-processors can see `result.chunks` populated, per the documented pipeline
    // contract ("1. Post-Processors ... 3. Chunking" is honored for processor
    // visibility) and the tested chunk-aware-post-processor contract
    // (`test_middle_postprocessors_run_after_explicit_chunking`). This first pass's
    // chunks (and their byte offsets) are provisional: the final chunking call below
    // recomputes them once `content` stops changing, so a middle/late processor must not
    // treat these offsets as final. Skipped when no such processor will run. ~keep
    let chunk_readers_active = processor_stages
        .as_ref()
        .is_some_and(|snapshot| chunk_readers_active(snapshot, &result, config, &pp_config));
    let provisional_chunks = if chunk_readers_active {
        let heading_source = chunker_heading_source.clone();
        run_chunking_stage(&mut result, config, "provisional chunking", move |result, config| {
            features::execute_provisional_chunking(result, config, heading_source.as_deref(), true)
        })
        .await?
    } else {
        None
    };

    if let Some(snapshot) = &processor_stages {
        let middle_processors = if config.captioning.is_some() {
            processors_without_captioning(&snapshot.middle)
        } else {
            std::sync::Arc::clone(&snapshot.middle)
        };
        execute_processor_stages(
            &mut result,
            config,
            &pp_config,
            &[
                (crate::plugins::ProcessingStage::Middle, middle_processors),
                (
                    crate::plugins::ProcessingStage::Late,
                    std::sync::Arc::clone(&snapshot.late),
                ),
            ],
            snapshot.builtin_redaction(),
        )
        .await?;
    }
    drop(processor_stages);

    cluster_extracted_image_tiles(&mut result, config);

    // Ahead of token reduction, which handles both surfaces itself and leaves a rendering made
    // only of structural lines unchanged: checked afterwards, that rendering would look stale. ~keep
    let content_is_rendering = discard_diverged_formatted_content(&mut result, formatted_content_source.as_ref());
    let offload = config.token_reduction.is_some() && worth_a_thread_hop(result.content.len());
    run_stage(
        &mut result,
        config,
        "token reduction",
        offload,
        move |result, config| execute_token_reduction(result, config, content_is_rendering),
    )
    .await?;
    let validator_registry = match &processor_source {
        ProcessorSource::Configured => None,
        #[cfg(test)]
        ProcessorSource::Isolated(state) => Some(state.validator_registry()),
    };
    let_timer_fire(config).await;
    execute_validators(&result, config, validator_registry).await?;

    // NFC normalization moved ahead of the element transform so the divergence check below
    // sees the final plain-text `content`, and so the fallback element build reads the same
    // normalized text that `content` carries (#286).
    normalize_nfc(&mut result, &kept_in_rendering);
    discard_diverged_internal_document(&mut result, internal_document_source_content.as_ref());
    let_timer_fire(config).await;
    normalize_rendering_nfc(&mut result, &kept_in_rendering);
    apply_element_transform(&mut result, config);

    // ~keep Run LLM-based structured extraction BEFORE output formatting
    // ~keep so extraction sees plain text, not markdown/HTML
    #[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
    if let Some(ref structured_config) = config.structured_extraction {
        if config
            .runtime
            .cancel_token
            .as_ref()
            .is_some_and(crate::cancellation::CancellationToken::time_limit_reached)
        {
            features::report_stage_cut(&mut result.processing_warnings, config, "structured extraction");
        } else {
            match crate::llm::structured::extract_structured(&result.content, structured_config).await {
                Ok((output, usage)) => {
                    result.structured_output = Some(output);
                    crate::llm::usage::push_llm_usage(&mut result, usage);
                }
                Err(e) => {
                    let usage = crate::llm::usage::usage_from_error(&e);
                    crate::llm::usage::push_llm_usage(&mut result, usage);
                    crate::core::extractor::cacheability::block_publication_after_stage_failure(&e);
                    tracing::warn!("Structured extraction failed: {e}");
                    result.processing_warnings.push(crate::types::ProcessingWarning {
                        source: std::borrow::Cow::Borrowed("structured_extraction"),
                        message: std::borrow::Cow::Owned(format!("Structured extraction failed: {e}")),
                    });
                }
            }
        }
    }

    #[cfg(not(feature = "classification"))]
    for (source, requested) in [
        ("page-classification", config.page_classification.is_some()),
        ("chunk-classification", config.chunk_classification.is_some()),
        ("image-classification", config.image_classification.is_some()),
    ] {
        if requested {
            result.processing_warnings.push(crate::types::ProcessingWarning {
                source: std::borrow::Cow::Borrowed(source),
                message: std::borrow::Cow::Borrowed("Classification requires the 'classification' feature"),
            });
        }
    }

    #[cfg(not(feature = "liter-llm"))]
    if config.structured_extraction.is_some() {
        result.processing_warnings.push(crate::types::ProcessingWarning {
            source: std::borrow::Cow::Borrowed("structured_extraction"),
            message: std::borrow::Cow::Borrowed("Structured extraction requires the 'liter-llm' feature"),
        });
    }

    #[cfg(all(feature = "liter-llm", target_arch = "wasm32"))]
    if config.structured_extraction.is_some() {
        result.processing_warnings.push(crate::types::ProcessingWarning {
            source: std::borrow::Cow::Borrowed("structured_extraction"),
            message: std::borrow::Cow::Borrowed("Structured extraction is not available on wasm builds"),
        });
    }

    #[cfg(feature = "redaction")]
    let mut result = {
        let (result, output_format) = result.into_output(config.output_format.clone());
        // `into_output` asks for `Plain` when the rendering is gone, which hides the downgrade
        // from `apply_output_format`. ~keep
        let rendering_lost = output_format != config.output_format;
        let mut result = format::apply_output_format_in(config.plugins(), result, output_format);
        result.output_format_downgraded |= rendering_lost;
        result
    };
    #[cfg(not(feature = "redaction"))]
    let mut result = format::apply_output_format_in(config.plugins(), result, config.output_format.clone());

    // Chunking runs last, after every step above that rewrites `content` — see the
    // ordering note on this function's doc comment (#213).
    // The rendering holds the text as it was before redaction, and a term a redaction masked in
    // the content may be written differently there (escaped, or split by markup), so no
    // redaction of the rendering can be trusted to find it. Once anything was masked, chunking
    // reads headings from the redacted content, which for plain text holds none.
    let redaction_masked = redaction_masked_text(&result);
    let heading_source = chunker_heading_source.filter(|_| !redaction_masked);
    run_chunking_stage(&mut result, config, "chunking", move |result, config| {
        features::execute_final_chunking(
            result,
            config,
            heading_source.as_deref(),
            provisional_chunks,
            redaction_masked,
        )
    })
    .await?;

    populate_document_counts(&mut result, images_dropped_after_ocr, source_page_count);

    #[cfg(feature = "heuristics")]
    {
        use crate::heuristics::confidence::{ConfidenceSignals, ConfidenceWeights, score_confidence};
        let text_coverage = measure_text_coverage(&result);
        let schema_compliance = structured_extraction_compliance(config, &result);
        let signals = ConfidenceSignals::from_extraction_result(&result, schema_compliance, text_coverage);
        result.extraction_confidence = Some(score_confidence(signals, ConfidenceWeights::default()));
    }

    format::finish_output_format(config.plugins(), &mut result, &config.output_format)?;
    drop_unrequested_pages(&mut result, config);

    Ok(result)
}

/// Whether the redaction post-processor masked anything in `result`.
fn redaction_masked_text(result: &ExtractedDocument) -> bool {
    result
        .redaction_report
        .as_ref()
        .is_some_and(|report| report.total_redacted > 0)
}

/// Pages are always derived because confidence, counts, chunk page ranges and element output read
/// them; they are returned only when the normalized config asks for them (#3868). Runs after every
/// consumer in the pipeline.
fn drop_unrequested_pages(result: &mut ExtractedDocument, config: &ExtractionConfig) {
    let requested = config
        .normalized()
        .pages
        .as_ref()
        .is_some_and(|pages| pages.extract_pages);
    if !requested {
        result.pages.clear();
    }
}

/// Whether a Middle or Late post-processor will run, and so may read `result.chunks`.
fn chunk_readers_active(
    snapshot: &initialization::ProcessorSnapshot,
    result: &ExtractedDocument,
    config: &ExtractionConfig,
    pp_config: &Option<&crate::core::config::PostProcessorConfig>,
) -> bool {
    snapshot.middle.iter().chain(snapshot.late.iter()).any(|processor| {
        execution::should_processor_run(pp_config, processor.name()) && processor.should_process(result, config)
    })
}

/// Populate [`ExtractedDocument::counts`] with cheap structural counts.
///
/// The page count is read from the parse-time page inventory
/// (`metadata.pages.total_count`) so it is available even when per-page content
/// extraction is disabled; it falls back to the materialized `pages` length, then to
/// a format-specific page count that was captured independent of any page tracking
/// (GH#1888: a scanned PDF extracted with OCR disabled and no `PageConfig` builds
/// neither `metadata.pages` nor `pages` -- there is no text to assign page boundaries
/// to -- even though `metadata.format`'s PDF page count was already read from the
/// page tree up front), and finally `0` for inputs that are not page-addressable
/// (plain text, etc.). Table and image counts are the lengths of the
/// already-populated collections.
fn populate_document_counts(
    result: &mut ExtractedDocument,
    images_dropped_after_ocr: usize,
    source_page_count: Option<u32>,
) {
    // ~keep `counts.pages` is documented as the SOURCE document's page count, so the format's own
    // count is a floor and not merely a last resort. Page tracking counts the pages that produced
    // content, which is fewer than the document has whenever a page yields none: with OCR off, a
    // fully scanned PDF tracks nothing and used to report 0, and a PDF with one native page beside
    // one scanned page reports 1 of its 2 (GH#1888). Taking the larger of the two can only correct
    // such a shortfall -- a format count is read from the page tree, independently of any tracking.
    let tracked = result
        .metadata
        .pages
        .as_ref()
        .map(|p| p.total_count as usize)
        .filter(|&n| n > 0)
        .or_else(|| Some(result.pages.len()).filter(|&n| n > 0));
    let pages = match (tracked, format_metadata_page_count(&result.metadata)) {
        (Some(tracked), Some(declared)) => tracked.max(declared),
        (Some(tracked), None) => tracked,
        (None, declared) => declared.unwrap_or(0),
    };
    result.counts = crate::types::DocumentCounts {
        pages: source_page_count.map_or(pages, |total| total as usize),
        tables: result.tables.len(),
        images: if result.images.is_empty() {
            images_dropped_after_ocr
        } else {
            result.images.len()
        },
    };
}

/// Page count carried by format-specific metadata, independent of per-page tracking.
///
/// Only PDF reports one this way today: `PdfMetadata::page_count` is read from the
/// document's page tree during metadata extraction regardless of whether page
/// boundaries were tracked (GH#1888).
fn format_metadata_page_count(metadata: &crate::types::Metadata) -> Option<usize> {
    match metadata.format.as_ref()? {
        crate::types::FormatMetadata::Pdf(pdf) => pdf.page_count.map(|n| n as usize),
        _ => None,
    }
}

/// Determine the [`SchemaCompliance`](crate::heuristics::confidence::SchemaCompliance) signal
/// to feed into confidence scoring for a completed pipeline run (GH#1624).
///
/// Reuses the existing three variants instead of adding a fourth: `AllValid` covers both "no
/// schema was requested" (nothing to violate) and "the requested schema produced output";
/// `AllInvalid` covers every case where structured extraction was requested but the pipeline
/// still has no `structured_output` -- an LLM failure, the `liter-llm` feature being absent, or
/// wasm's unsupported-stage warning all leave that field `None`. Before this fix the pipeline
/// passed `AllValid` unconditionally, so a failed or skipped structured extraction scored as
/// if it had fully validated. ~keep
#[cfg(feature = "heuristics")]
fn structured_extraction_compliance(
    config: &ExtractionConfig,
    result: &ExtractedDocument,
) -> crate::heuristics::confidence::SchemaCompliance {
    use crate::heuristics::confidence::SchemaCompliance;
    if config.structured_extraction.is_some() && result.structured_output.is_none() {
        SchemaCompliance::AllInvalid
    } else {
        SchemaCompliance::AllValid
    }
}

/// Measure the fraction of pages with usable (non-blank) text, for
/// [`crate::heuristics::confidence::ConfidenceSignals::text_coverage`] (#214).
///
/// For page-addressable documents (`result.pages` populated — PDFs, and any format
/// with a per-page breakdown), this is the fraction of pages whose trimmed content is
/// non-empty: a document with 3 of 10 pages OCR-blank or unreadable measures `0.7`,
/// not a hardcoded `1.0` that hides the gap. For formats without a page breakdown
/// (plain text, Markdown, HTML, …), coverage collapses to a binary full/empty signal:
/// `1.0` when `result.content` has any non-whitespace text, `0.0` when it does not —
/// a document that produced no text at all should not score as if it were fully
/// covered. Pages the source has but `result.pages` omits (it only lists pages that
/// carry content when derived from elements) count as unusable, so the score does not
/// depend on whether per-page output was requested.
#[cfg(feature = "heuristics")]
fn measure_text_coverage(result: &ExtractedDocument) -> f32 {
    match result.pages.as_slice() {
        pages if !pages.is_empty() => {
            let usable = pages.iter().filter(|page| !page.content.trim().is_empty()).count();
            // ~keep the fallback page list is built from page-tagged elements, so a page with no text has no
            // entry; the source page count restores it to the denominator regardless of page output (#2170).
            let population = pages.len().max(result.counts.pages);
            usable as f32 / population as f32
        }
        _ => {
            if result.content.trim().is_empty() {
                0.0
            } else {
                1.0
            }
        }
    }
}

/// Re-encode all images in `result` to the format requested by `config.output_format`.
///
/// Runs after OCR has completed and before post-processors so that downstream
/// consumers (captioning, QR) always see coherent `data` + `format` pairs.
/// Images whose source format cannot be decoded (e.g. EMF, WMF) are left untouched;
/// a `ProcessingWarning` is pushed for each failure.
///
/// When the `svg` feature is active and `config.output_format` is `Native`, a
/// sanitization pass is still applied to SVG images if `config.svg.sanitize` is set.
#[cfg(all(feature = "image-encode", test))]
fn apply_output_format_pass(
    result: &mut ExtractedDocument,
    config: &crate::core::config::extraction::ImageExtractionConfig,
) {
    let images = &mut result.images;
    apply_output_format_pass_with_security_limits(images, &mut result.processing_warnings, config, None);
}

#[cfg(feature = "image-encode")]
fn apply_output_format_pass_with_security_limits(
    images: &mut [crate::types::ExtractedImage],
    warnings: &mut Vec<crate::types::ProcessingWarning>,
    config: &crate::core::config::extraction::ImageExtractionConfig,
    security_limits: Option<&crate::extractors::security::SecurityLimits>,
) {
    use crate::core::config::extraction::ImageOutputFormat;
    use crate::core::image_encode::re_encode;

    #[cfg(not(feature = "svg"))]
    if matches!(config.output_format, ImageOutputFormat::Native) {
        return;
    }
    #[cfg(feature = "svg")]
    if matches!(config.output_format, ImageOutputFormat::Native) && !config.svg.sanitize {
        return;
    }

    let target = config.output_format;
    let default_security_limits = crate::extractors::security::SecurityLimits::default();
    let security_limits = security_limits.unwrap_or(&default_security_limits);
    for image in images {
        match re_encode(
            image,
            target,
            security_limits,
            #[cfg(feature = "svg")]
            &config.svg,
        ) {
            Ok(_) => {}
            Err(warning) => {
                warnings.push(crate::types::ProcessingWarning {
                    source: std::borrow::Cow::Borrowed("image_encoder"),
                    message: std::borrow::Cow::Owned(warning.to_string()),
                });
            }
        }
    }
}

/// Hash of `text` that does not depend on how it is split into bytes: UTF-8 text and the
/// `char` stream of its NFC form compare through the same function.
fn chars_hash(chars: impl Iterator<Item = char>) -> u64 {
    use std::hash::Hasher;
    let mut hasher = std::hash::DefaultHasher::new();
    let mut count = 0usize;
    for character in chars {
        hasher.write_u32(character as u32);
        count += 1;
    }
    hasher.write_usize(count);
    hasher.finish()
}

fn text_hash(text: &str) -> u64 {
    chars_hash(text.chars())
}

/// A 64-bit fingerprint of the text a divergence check compares against, kept in place of a
/// full copy of the document for the length of post-processing.
struct TextFingerprint {
    hash: u64,
    /// Fingerprint of the text's NFC form, to tell terminal normalization from a rewrite.
    #[cfg(feature = "quality")]
    nfc_hash: u64,
}

impl TextFingerprint {
    fn of(text: &str) -> Self {
        Self {
            hash: text_hash(text),
            #[cfg(feature = "quality")]
            nfc_hash: {
                use unicode_normalization::UnicodeNormalization;
                chars_hash(text.nfc())
            },
        }
    }

    fn is_content(&self, text: &str) -> bool {
        self.hash == text_hash(text)
    }

    #[cfg(feature = "quality")]
    fn is_nfc_of_content(&self, text: &str) -> bool {
        self.nfc_hash == text_hash(text)
    }
}

/// `content` and the hash of the rendering produced beside it (#331).
struct FormattedSource {
    content: TextFingerprint,
    formatted_hash: u64,
}

impl FormattedSource {
    fn of(content: &str, formatted: &str) -> Self {
        Self {
            content: TextFingerprint::of(content),
            formatted_hash: text_hash(formatted),
        }
    }
}

/// Drop the preserved extractor `InternalDocument` once post-processing has rewritten
/// `content`, so nothing downstream can hand out pre-post-processing text (#286).
///
/// `source_content` fingerprints `result.content` as it stood when the tree was stored, or `None`
/// when no tree was stored at all.
///
/// The tree is a verbatim clone of the extractor's element list, taken before the
/// post-processor stages run. No stage writes back into it: redaction, summarisation,
/// translation and token reduction all rewrite `result.content` and leave the tree holding
/// the original text. Two consumers then read that stale tree:
///
/// - `plugins::renderer`'s blanket `impl<T: InternalRenderer> Renderer for T`, so the
///   public `Renderer::render_result` renders text that never went through
///   post-processing and disagrees with `ExtractedDocument::content`;
/// - `extraction::transform::transform_extraction_result_to_elements`, which prefers the
///   tree over `content`/`pages`, so the public `elements` — including the copy the
///   renderer registry hands to foreign renderers — carries the same stale text.
///
/// Dropping the tree makes both fall back to the post-processed `content`/`pages`: the
/// blanket impl returns `content` verbatim, per its documented `Renderer` default. The
/// tree is kept whenever `content` is untouched, which is the overwhelmingly common case
/// and preserves the extractor reading order the field exists to carry.
fn discard_diverged_internal_document(result: &mut ExtractedDocument, source_content: Option<&TextFingerprint>) {
    let Some(source_content) = source_content else {
        return;
    };
    if source_content.is_content(&result.content) {
        return;
    }
    #[cfg(feature = "quality")]
    {
        // Terminal NFC changes how `content` encodes the text, not what the tree stands for:
        // dropping the tree there rebuilt the elements from pages and lost their structure (#3924). ~keep
        if source_content.is_nfc_of_content(&result.content) {
            return;
        }
    }
    result.internal_document = None;
}

/// `ProcessingWarning::source` for the output-format downgrade below.
const OUTPUT_FORMAT_WARNING_SOURCE: &str = "output_format";

/// Drop `formatted_content` when post-processing has rewritten `content` since it was
/// rendered.
///
/// `formatted_content` is produced by `derive_extraction_result` from the extractor's
/// element tree, before any post-processor runs, and [`apply_output_format`] then
/// overwrites `content` with it at the very end of the pipeline. So a processor that
/// rewrote `content` — redaction, summarisation, translation — had its work silently
/// thrown away for every output format that renders one (Markdown, Djot, HTML, JSON,
/// Custom); with redaction configured, the returned document was the *unredacted*
/// rendering (#331).
///
/// A processor that maintains both surfaces is honoured, not punished: the built-in
/// redaction processor rewrites `formatted_content` alongside `content`
/// (`text/redaction/engine.rs`), and its rendering is correct, so it is kept. Only a
/// rendering that did *not* move while `content` did is stale, and only that one is
/// dropped — correctness over presentation, with the caller told the requested format was
/// downgraded rather than being handed text no processor ever saw.
///
/// Returns whether a step moved the rendering into `content`, which then holds no plain text.
fn discard_diverged_formatted_content(result: &mut ExtractedDocument, source: Option<&FormattedSource>) -> bool {
    let Some(source) = source else {
        return false;
    };

    // A step that took the rendering away leaves plain text in `content`, unless it moved the
    // rendering there. `apply_output_format` reports `plain` only when this warning says so. ~keep
    if result.formatted_content.is_none() {
        let reported = result
            .processing_warnings
            .iter()
            .any(|warning| warning.source == OUTPUT_FORMAT_WARNING_SOURCE);
        if reported {
            return false;
        }
        if text_hash(&result.content) == source.formatted_hash {
            // A custom format counts as produced only while a rendering is present. Copied, not
            // moved: the steps before `apply_output_format` still read `content`. ~keep
            result.formatted_content = Some(result.content.clone());
            return true;
        } else {
            crate::core::diagnostics::push_warning(
                &mut result.processing_warnings,
                OUTPUT_FORMAT_WARNING_SOURCE,
                "Post-processing removed the rendering in the requested output format, so plain text \
                 is returned instead",
            );
        }
        return false;
    }

    // `content` never moved — the rendering still stands for it.
    if source.content.is_content(&result.content) {
        return false;
    }
    #[cfg(feature = "quality")]
    {
        // Terminal NFC changes the plain-text representation without making its rendering stale.
        // Compare only plain text: markup can contain byte-sensitive identifiers. ~keep
        if source.content.is_nfc_of_content(&result.content) {
            return false;
        }
    }
    // Both moved: a processor rewrote the rendering alongside the text, so it is current.
    if result.formatted_content.as_deref().map(text_hash) != Some(source.formatted_hash) {
        return false;
    }

    result.formatted_content = None;
    crate::core::diagnostics::push_warning(
        &mut result.processing_warnings,
        OUTPUT_FORMAT_WARNING_SOURCE,
        "Post-processing rewrote the document text after the requested output format had \
         already been rendered, so the rendering was discarded and the post-processed plain \
         text is returned instead. Rendering it in the requested format would have undone \
         the post-processors' changes",
    );
    false
}

/// Transform to element-based output if requested by the config.
fn apply_element_transform(result: &mut ExtractedDocument, config: &ExtractionConfig) {
    if config.result_format == crate::types::ResultFormat::ElementBased {
        result.elements = crate::extraction::transform::transform_extraction_result_to_elements(result);
    }
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn mark_embedded_image_rows(doc: &mut InternalDocument, positions: &[usize], repaired: &[usize]) {
    if repaired.is_empty() {
        return;
    }
    let repaired: ahash::AHashSet<_> = repaired.iter().map(|&index| positions[index] as u32).collect();
    for element in &mut doc.elements {
        let image_index = match element.kind {
            crate::types::internal::ElementKind::Image { image_index } => Some(image_index),
            _ => element.image_ocr_text_anchor_index(),
        };
        if !image_index.is_some_and(|index| repaired.contains(&index)) {
            continue;
        }
        element.attributes.get_or_insert_with(Default::default).insert(
            crate::types::internal::MARKDOWN_ROW_LINES_ATTRIBUTE.to_string(),
            String::new(),
        );
    }
}

/// Which pictures put their OCR text into the prebuilt page content of an extractor, so that page
/// content has the words exactly when `content` of the same output format has them (#4231).
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum PagePictureText {
    /// Every picture: the plain rendering writes them, and so does a renderer of markup.
    Every,
    /// An OCR text anchor only: a renderer that keeps paragraphs but not the text of a picture
    /// with an image element.
    AnchoredOnly,
    /// None: the renderer's output does not keep the text of a paragraph (`dot`, a registered
    /// renderer that declares so).
    None,
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn page_picture_text(
    output_format: &crate::core::config::OutputFormat,
    plugins: &crate::plugins::set::PluginSet,
) -> PagePictureText {
    use crate::core::config::OutputFormat;

    match output_format {
        format if matches!(format, OutputFormat::Custom(_)) || format.uses_replaced_renderer(plugins) => {
            crate::plugins::ensure_renderers_initialized(plugins);
            let registry = plugins.renderers();
            let name = format.renderer_name().unwrap_or_default();
            // A name with no renderer gets the plain rendering, which the default describes.
            let keeps = registry.read().capabilities(name).unwrap_or_default();
            if keeps.page_content || (keeps.paragraph_text && keeps.picture_text) {
                PagePictureText::Every
            } else if keeps.paragraph_text {
                PagePictureText::AnchoredOnly
            } else {
                PagePictureText::None
            }
        }
        _ => PagePictureText::Every,
    }
}

/// Put the OCR text of each embedded picture where every later step reads it.
///
/// An OCR text anchor (`InternalElement::image_ocr_text_anchor`) becomes a paragraph that
/// holds the text, at the same position. With no text it is removed, together with a page
/// break that only it gave a reason for. The text of a picture with an anchor or an image
/// element is also added to the prebuilt content of its page: an extractor writes those
/// pages before the pictures are sent to OCR. Runs before any renderer, so `content`, the
/// page content and the chunks all come from the same elements (GH#2068). ~keep
#[cfg(all(test, feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
fn fold_embedded_image_ocr_text(doc: &mut InternalDocument) {
    fold_embedded_image_ocr_text_with_gap(
        doc,
        PagePictureText::Every,
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        None,
    );
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn fold_embedded_image_ocr_text_with_gap(
    doc: &mut InternalDocument,
    page_picture_text: PagePictureText,
    #[cfg(all(
        feature = "pdf",
        feature = "ocr",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    image_gap_text: Option<(u32, &str)>,
) {
    use crate::types::internal::{ElementKind, InternalElement, RelationshipTarget};

    // A paragraph with a page tag in a document whose other elements have none would be the
    // only member of its page, and a formatted page is rendered from its members alone. ~keep
    let pages_are_tagged = doc
        .elements
        .iter()
        .any(|element| element.page.is_some() && element.image_ocr_text_anchor_index().is_none());

    let mut keep = vec![true; doc.elements.len()];
    let mut withheld: Vec<(u32, String)> = Vec::new();
    for (index, kept) in keep.iter_mut().enumerate() {
        let element = &doc.elements[index];
        let anchored_image = element.image_ocr_text_anchor_index();
        let image_index = match (anchored_image, element.kind) {
            (Some(image_index), _) | (None, ElementKind::Image { image_index }) => image_index,
            _ => continue,
        };
        let (page_number, depth) = (element.page, element.depth);
        let text = doc
            .images
            .get(image_index as usize)
            .and_then(|image| image.ocr_result.as_ref())
            .map(|result| result.content.as_str())
            .filter(|content| !content.is_empty() && element.should_render_image_ocr());
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let text = match (anchored_image, page_number, text, image_gap_text) {
            // The read can be empty here: the page may print all its words from the text layer, and
            // the recovered line is then the only text left of the picture. ~keep
            (Some(0), Some(page), _, Some((gap_page, addition)))
                if page == gap_page && element.should_render_image_ocr() =>
            {
                Some(addition)
            }
            _ => text,
        };

        if let (Some(text), Some(page_number)) = (text, page_number) {
            let written = match page_picture_text {
                PagePictureText::Every => true,
                PagePictureText::AnchoredOnly => anchored_image.is_some(),
                PagePictureText::None => false,
            };
            if written {
                crate::extraction::derive::append_page_picture_text(
                    &mut doc.prebuilt_pages,
                    &mut doc.ocr_text_pages,
                    page_number,
                    text,
                );
            } else {
                withheld.push((page_number, text.to_string()));
            }
        }

        if anchored_image.is_none() {
            continue;
        }
        let Some(text) = text else {
            *kept = false;
            continue;
        };
        let mut paragraph = InternalElement::text(ElementKind::Paragraph, text, depth);
        paragraph.page = page_number.filter(|_| pages_are_tagged);
        if element
            .attributes
            .as_ref()
            .is_some_and(|attributes| attributes.contains_key(crate::types::internal::MARKDOWN_ROW_LINES_ATTRIBUTE))
        {
            paragraph.attributes.get_or_insert_with(Default::default).insert(
                crate::types::internal::MARKDOWN_ROW_LINES_ATTRIBUTE.to_string(),
                String::new(),
            );
        }
        doc.elements[index] = paragraph.with_index(index as u32);
    }

    // A run of elements between two page breaks that is empty only because its anchors were
    // removed takes one of the two breaks with it: without the picture, the extractor would
    // not have counted that page as content. ~keep
    let run_ends: Vec<usize> = doc
        .elements
        .iter()
        .enumerate()
        .filter(|(_, element)| element.kind == ElementKind::PageBreak)
        .map(|(index, _)| index)
        .chain(std::iter::once(doc.elements.len()))
        .collect();
    let mut run_start = 0;
    for boundary in run_ends {
        if run_start < boundary && keep[run_start..boundary].iter().all(|kept| !kept) {
            if run_start > 0 {
                keep[run_start - 1] = false;
            } else if boundary < doc.elements.len() {
                keep[boundary] = false;
            }
        }
        run_start = boundary + 1;
    }

    // Only a format whose output keeps no picture words withholds text, and its derivation
    // reads this when a failed render falls back to plain. ~keep
    if !withheld.is_empty() {
        doc.withheld_picture_text = Some(serde_json::json!(withheld));
    }

    if keep.iter().all(|kept| *kept) {
        return;
    }
    // `Relationship` holds raw positions in `elements`, so a removal moves every later one. ~keep
    let mut next_index = 0u32;
    let old_to_new: Vec<Option<u32>> = keep
        .iter()
        .map(|kept| {
            kept.then(|| {
                next_index += 1;
                next_index - 1
            })
        })
        .collect();
    let mut kept = keep.iter().copied();
    doc.elements.retain(|_| kept.next().unwrap_or(true));
    doc.relationships.retain_mut(|relationship| {
        let Some(source) = old_to_new.get(relationship.source as usize).copied().flatten() else {
            return false;
        };
        relationship.source = source;
        if let RelationshipTarget::Index(target) = &mut relationship.target {
            let Some(remapped) = old_to_new.get(*target as usize).copied().flatten() else {
                return false;
            };
            *target = remapped;
        }
        true
    });
}

/// With `PdfConfig::annotations_in_content` off, move the annotations out of `doc` so that no
/// rendering of it lists them. The caller puts them back on the derived result.
fn take_unlisted_annotations(
    doc: &mut InternalDocument,
    config: &ExtractionConfig,
) -> Option<Vec<crate::types::annotations::PdfAnnotation>> {
    #[cfg(feature = "pdf")]
    let unlisted = config
        .pdf_options
        .as_ref()
        .is_some_and(|options| !options.annotations_in_content);
    #[cfg(not(feature = "pdf"))]
    let unlisted = {
        let _ = config;
        false
    };
    if unlisted { doc.annotations.take() } else { None }
}

/// How the OCR text of a picture is rendered: `(ocr_text_only, append_ocr_text)`.
///
/// A missing `images` block reads as the default block, the same way the gate that sends
/// the pictures to OCR reads it. ~keep
fn image_ocr_text_rendering(config: &ExtractionConfig) -> (bool, bool) {
    let images = config.images.clone().unwrap_or_default();
    (images.ocr_text_only, images.append_ocr_text)
}

/// Whether any of `positions` has OCR text that the document's current elements actually render.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn embedded_image_ocr_is_rendered(doc: &InternalDocument, positions: &[usize]) -> bool {
    use crate::types::internal::ElementKind;
    let has_ocr = |index: usize| {
        positions.contains(&index)
            && doc.images.get(index).is_some_and(|image| {
                image
                    .ocr_result
                    .as_deref()
                    .is_some_and(|result| !result.content.trim().is_empty())
            })
    };
    let element_shows = doc.elements.iter().any(|element| match element.kind {
        ElementKind::Image { image_index } => element.should_render_image_ocr() && has_ocr(image_index as usize),
        _ => element
            .image_ocr_text_anchor_index()
            .is_some_and(|index| has_ocr(index as usize)),
    });
    if element_shows {
        return true;
    }
    if !doc.ocr_text_only && !doc.append_ocr_text {
        return false;
    }
    let inline = images_without_an_element(doc);
    let placeholder_paragraphs = doc
        .elements
        .iter()
        .filter(|element| matches!(element.kind, ElementKind::Paragraph) && is_markdown_image_reference(&element.text))
        .count();
    let placeholder_cells = doc
        .tables
        .iter()
        .flat_map(|table| &table.cells)
        .flatten()
        .filter(|cell| is_markdown_image_reference(cell))
        .count();
    inline.iter().any(|&position| has_ocr(position)) && placeholder_paragraphs + placeholder_cells > 0
}

/// Record on the document that embedded pictures supplied OCR text.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn mark_embedded_image_ocr(doc: &mut InternalDocument) {
    use crate::types::ExtractionMethod;
    doc.metadata.ocr_used = true;
    let current = doc
        .metadata
        .additional
        .get(crate::types::metadata_keys::EXTRACTION_METHOD)
        .and_then(serde_json::Value::as_str);
    if current.is_some_and(|method| method != ExtractionMethod::Native.as_str()) {
        return;
    }
    let has_native_text = !doc.tables.is_empty()
        || doc.elements.iter().any(|element| {
            let text = element.text.trim();
            !text.is_empty()
                && !matches!(
                    element.kind,
                    crate::types::internal::ElementKind::Image { .. }
                        | crate::types::internal::ElementKind::Slide { .. }
                )
                && element.image_ocr_text_anchor_index().is_none()
                && !is_markdown_image_reference(text)
        });
    let method = if has_native_text {
        ExtractionMethod::Mixed
    } else {
        ExtractionMethod::Ocr
    };
    doc.metadata.additional.insert(
        std::borrow::Cow::Borrowed(crate::types::metadata_keys::EXTRACTION_METHOD),
        serde_json::Value::String(method.as_str().to_string()),
    );
}

/// Positions in `doc.images` of the pictures that no image element and no OCR text anchor
/// shows.
///
/// An inline `![alt](url)` placeholder pairs with these, in order. A picture with an image
/// element gets its OCR text from the renderer and a picture with an anchor gets it from the
/// fold, and pairing it here too would add the text a second time. ~keep
fn images_without_an_element(doc: &InternalDocument) -> Vec<usize> {
    let mut has_element = vec![false; doc.images.len()];
    for element in &doc.elements {
        #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
        let anchored_image = element.image_ocr_text_anchor_index();
        #[cfg(not(all(feature = "ocr", feature = "tokio-runtime")))]
        let anchored_image: Option<u32> = None;
        let image_index = match element.kind {
            crate::types::internal::ElementKind::Image { image_index } => Some(image_index),
            _ => anchored_image,
        };
        if let Some(image_index) = image_index
            && let Some(flag) = has_element.get_mut(image_index as usize)
        {
            *flag = true;
        }
    }
    (0..doc.images.len())
        .filter(|&position| !has_element[position])
        .collect()
}

/// Replace inline markdown image references with OCR text for formats (e.g. PPTX)
/// that bake placeholders into paragraph text rather than using `ElementKind::Image`.
///
/// `inline_images` is the result of [`images_without_an_element`] for the document as the
/// extractor made it.
fn replace_embedded_image_markdown_with_ocr(doc: &mut InternalDocument, inline_images: &[usize]) {
    if !doc.ocr_text_only || inline_images.is_empty() {
        return;
    }

    let mut image_idx = 0usize;

    for elem in &mut doc.elements {
        if !matches!(elem.kind, crate::types::internal::ElementKind::Paragraph) {
            continue;
        }
        if !is_markdown_image_reference(&elem.text) {
            continue;
        }
        if let Some(img) = inline_images
            .get(image_idx)
            .and_then(|&position| doc.images.get(position))
            && let Some(ocr) = &img.ocr_result
            && !ocr.content.is_empty()
        {
            elem.text = ocr.content.clone();
            image_idx += 1;
            continue;
        }
        image_idx += 1;
    }

    for table in &mut doc.tables {
        for row in &mut table.cells {
            for cell in row {
                if !is_markdown_image_reference(cell) {
                    continue;
                }
                if let Some(img) = inline_images
                    .get(image_idx)
                    .and_then(|&position| doc.images.get(position))
                    && let Some(ocr) = &img.ocr_result
                    && !ocr.content.is_empty()
                {
                    *cell = ocr.content.clone();
                    image_idx += 1;
                    continue;
                }
                image_idx += 1;
            }
        }
    }
}

/// Append OCR text after inline markdown image references for formats (e.g. PPTX)
/// that bake placeholders into paragraph text. Only runs when `append_ocr_text` is
/// `true` and `ocr_text_only` is `false`.
///
/// `inline_images` is the result of [`images_without_an_element`] for the document as the
/// extractor made it.
fn append_embedded_image_ocr_text(doc: &mut InternalDocument, inline_images: &[usize]) {
    if doc.ocr_text_only || !doc.append_ocr_text || inline_images.is_empty() {
        return;
    }

    let mut image_idx = 0usize;
    let mut new_elements = Vec::with_capacity(doc.elements.len() * 2);

    for elem in &doc.elements {
        new_elements.push(elem.clone());

        if matches!(elem.kind, crate::types::internal::ElementKind::Paragraph)
            && is_markdown_image_reference(&elem.text)
        {
            if let Some(img) = inline_images
                .get(image_idx)
                .and_then(|&position| doc.images.get(position))
                && let Some(ocr) = &img.ocr_result
                && !ocr.content.is_empty()
            {
                let mut ocr_elem = crate::types::internal::InternalElement::text(
                    crate::types::internal::ElementKind::Paragraph,
                    ocr.content.clone(),
                    elem.depth,
                );
                ocr_elem.page = elem.page;
                new_elements.push(ocr_elem);
            }
            image_idx += 1;
        }
    }

    doc.elements = new_elements;

    for table in &mut doc.tables {
        for row in &mut table.cells {
            for cell in row {
                if !is_markdown_image_reference(cell) {
                    continue;
                }
                if let Some(img) = inline_images
                    .get(image_idx)
                    .and_then(|&position| doc.images.get(position))
                    && let Some(ocr) = &img.ocr_result
                    && !ocr.content.is_empty()
                {
                    *cell = format!("{}\n\n{}", cell.trim(), ocr.content);
                }
                image_idx += 1;
            }
        }
    }
}

/// Returns `true` if `text` is exactly a markdown image reference (`![alt](url)`).
fn is_markdown_image_reference(text: &str) -> bool {
    let t = text.trim();
    if !t.starts_with("![") {
        return false;
    }
    let Some(bracket_end) = t.find("](") else {
        return false;
    };
    if bracket_end < 2 {
        return false;
    }
    let after = &t[bracket_end + 2..];
    after.ends_with(')')
}

/// Apply NFC unicode normalization to all text content.
///
/// Ensures consistent representation of composed characters (e.g., é vs e+combining accent)
/// across all extraction backends (PDF, OCR, DOCX, HTML, etc.).
///
/// Page ranges in `metadata.pages.boundaries` and entity spans index the plain `content`, so
/// they follow it through the normalization. A rendering swapped in later re-locates
/// the page ranges itself. Its page texts are normalized as `normalize_rendering_nfc` will
/// normalize it, so that they can still be found in it.
fn normalize_nfc(result: &mut ExtractedDocument, kept_in_rendering: &[String]) {
    #[cfg(feature = "quality")]
    {
        use unicode_normalization::UnicodeNormalization;
        // Text that is already NFC is left in place: collecting it again would hold a
        // second copy of the whole content at peak memory and change nothing. ~keep
        if !unicode_normalization::is_nfc(&result.content) {
            let unnormalized = std::mem::take(&mut result.content);
            result.content = unnormalized.nfc().collect();
            if result.content != unnormalized {
                remap_entity_spans_after_nfc(result, &unnormalized);
                if result.formatted_content.is_none() {
                    remap_page_boundaries_after_nfc(result, &unnormalized);
                }
            }
        }
        let kept_in_pages = if result.formatted_content.is_some() {
            kept_in_rendering
        } else {
            &[]
        };
        if !result.pages.is_empty() {
            let kept = kept_matcher(kept_in_pages);
            for page in result.pages.iter_mut() {
                if !unicode_normalization::is_nfc(&page.content) {
                    page.content = nfc_around(&page.content, kept.as_ref());
                }
                if let Some(native_content) = page.native_content.as_mut()
                    && !unicode_normalization::is_nfc(native_content)
                {
                    *native_content = native_content.nfc().collect();
                }
            }
        }
        // A table already in NFC stays shared with the page copy; only a changed one is unshared. ~keep
        for table in &mut result.tables {
            if !table_is_nfc(table) {
                nfc_table(std::sync::Arc::make_mut(table));
            }
        }
        for page in &mut result.pages {
            for table in &mut page.tables {
                if !table_is_nfc(table) {
                    nfc_table(std::sync::Arc::make_mut(table));
                }
            }
        }
        // The kept element tree is what element-based output and element IDs are built
        // from, so it carries the same normalized text as `content` (#3924). ~keep
        if let Some(document) = result.internal_document.as_mut() {
            for element in &mut document.elements {
                use crate::types::internal::ElementKind;
                // Metadata entries are the document's own keys and values, so a `title`
                // entry is not a reader-facing attribute. ~keep
                if matches!(element.kind, ElementKind::MetadataBlock) {
                    continue;
                }
                if !matches!(
                    element.kind,
                    ElementKind::Code | ElementKind::RawBlock | ElementKind::Formula
                ) {
                    nfc_annotated_text(&mut element.text, &mut element.annotations);
                }
                nfc_text_attributes(
                    element
                        .attributes
                        .iter_mut()
                        .flat_map(|attributes| attributes.iter_mut()),
                );
            }
            for table in &mut document.tables {
                nfc_table(table);
            }
        }
        if let Some(structure) = result.document.as_mut() {
            for node in &mut structure.nodes {
                nfc_node(node);
            }
        }
        let internal_images = result
            .internal_document
            .iter_mut()
            .flat_map(|document| document.images.iter_mut());
        for image in result.images.iter_mut().chain(internal_images) {
            image
                .description
                .iter_mut()
                .chain(image.caption.iter_mut())
                .for_each(nfc_in_place);
        }
    }
    let _ = (result, kept_in_rendering);
}

/// The byte sequences of a rendering of `doc` that NFC must not rewrite: the link and image
/// targets the document holds, which are identifiers, and a markup delimiter followed by
/// U+0338, which composes with it into one character and would break the markup.
fn spans_kept_in_rendering(doc: &InternalDocument) -> Vec<String> {
    #[cfg(feature = "quality")]
    {
        use crate::types::AnnotationKind;
        let annotations = doc.elements.iter().flat_map(|element| &element.annotations).chain(
            doc.tables
                .iter()
                .flat_map(|table| &table.cell_annotations)
                .map(|record| &record.annotation),
        );
        let links = annotations.filter_map(|annotation| match &annotation.kind {
            AnnotationKind::Link { url, .. } => Some(url),
            _ => None,
        });
        let sources = doc
            .elements
            .iter()
            .filter_map(|element| element.attributes.as_ref())
            .flat_map(|attributes| ["src", "href"].into_iter().filter_map(move |key| attributes.get(key)));
        let mut kept: Vec<String> = doc
            .uris
            .iter()
            .map(|uri| &uri.url)
            .chain(links)
            .chain(sources)
            .filter(|target| !unicode_normalization::is_nfc(target))
            .cloned()
            .collect();
        kept.extend(["<\u{338}", "=\u{338}", ">\u{338}"].map(String::from));
        // A target linked many times is searched for once. ~keep
        kept.sort_unstable();
        kept.dedup();
        kept
    }
    #[cfg(not(feature = "quality"))]
    {
        let _ = doc;
        Vec::new()
    }
}

/// NFC the rendering that replaces `content` at the end of the pipeline, leaving every
/// occurrence of a `kept` span as it is.
///
/// Runs after `discard_diverged_formatted_content`, which tells a rendering that a
/// post-processor rewrote from a stale one by its bytes.
fn normalize_rendering_nfc(result: &mut ExtractedDocument, kept: &[String]) {
    #[cfg(feature = "quality")]
    if let Some(formatted) = result.formatted_content.as_mut()
        && !unicode_normalization::is_nfc(formatted)
    {
        *formatted = nfc_around(formatted, kept_matcher(kept).as_ref());
    }
    #[cfg(not(feature = "quality"))]
    let _ = (result, kept);
}

/// One automaton over every kept span, so that the text is read once however many there are.
#[cfg(feature = "quality")]
fn kept_matcher(kept: &[String]) -> Option<aho_corasick::AhoCorasick> {
    aho_corasick::AhoCorasick::new(kept.iter().filter(|span| !span.is_empty())).ok()
}

#[cfg(feature = "quality")]
fn nfc_around(text: &str, kept: Option<&aho_corasick::AhoCorasick>) -> String {
    use unicode_normalization::UnicodeNormalization;
    // Matches come in the order of their ends, so one that reaches back over earlier spans
    // absorbs them. ~keep
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for found in kept.into_iter().flat_map(|kept| kept.find_overlapping_iter(text)) {
        let (mut start, end) = (found.start(), found.end());
        while let Some(&(earlier, earlier_end)) = spans.last()
            && earlier_end > start
        {
            start = start.min(earlier);
            spans.pop();
        }
        spans.push((start, end));
    }
    let mut normalized = String::with_capacity(text.len());
    let mut done = 0;
    for (start, end) in spans {
        normalized.extend(text[done..start].nfc());
        normalized.push_str(&text[start..end]);
        done = end;
    }
    normalized.extend(text[done..].nfc());
    normalized
}

/// Replace `text` with its NFC form unless it already is NFC.
#[cfg(feature = "quality")]
fn nfc_in_place(text: &mut String) {
    use unicode_normalization::UnicodeNormalization;
    if !unicode_normalization::is_nfc(text) {
        *text = text.nfc().collect();
    }
}

/// Attributes whose values are text for a reader; every other attribute (`src`, `href`,
/// ids, styles, formats) is an identifier and keeps its exact bytes.
#[cfg(feature = "quality")]
const READABLE_ATTRIBUTES: [&str; 6] = ["alt", "title", "description", "label", "caption", "speaker"];

#[cfg(feature = "quality")]
fn nfc_text_attributes<'a, K: AsRef<str> + 'a>(attributes: impl Iterator<Item = (&'a K, &'a mut String)>) {
    for (key, value) in attributes {
        if READABLE_ATTRIBUTES.contains(&key.as_ref()) {
            nfc_in_place(value);
        }
    }
}

#[cfg(feature = "quality")]
fn table_is_nfc(table: &crate::types::Table) -> bool {
    table
        .cells
        .iter()
        .flatten()
        .chain(table.columns.iter().flatten())
        .all(|cell| unicode_normalization::is_nfc(cell))
        // `nfc_table` also composes link titles, so a table whose text is NFC can still change.
        && table.cell_annotations.iter().all(|record| {
            !matches!(
                &record.annotation.kind,
                crate::types::AnnotationKind::Link { title: Some(title), .. } if !unicode_normalization::is_nfc(title)
            )
        })
}

/// Compose a table's text: cells and the header `columns` that `has_header_row` compares with
/// the first row. `cell_styles` names styles and is left as is.
#[cfg(feature = "quality")]
fn nfc_table(table: &mut crate::types::Table) {
    let crate::types::Table {
        cells,
        cell_annotations,
        ..
    } = table;
    for in_cell in cell_annotations.chunk_by_mut(|left, right| (left.row, left.col) == (right.row, right.col)) {
        let Some(cell) = in_cell
            .first()
            .and_then(|record| cells.get_mut(record.row as usize)?.get_mut(record.col as usize))
        else {
            continue;
        };
        let mut annotations: Vec<_> = in_cell.iter().map(|record| record.annotation.clone()).collect();
        nfc_annotated_text(cell, &mut annotations);
        for (record, annotation) in in_cell.iter_mut().zip(annotations) {
            record.annotation = annotation;
        }
    }
    for cell in table
        .cells
        .iter_mut()
        .flatten()
        .chain(table.columns.iter_mut().flatten())
    {
        nfc_in_place(cell);
    }
}

/// Compose a document structure node's reader-facing text with its annotations. Code, raw
/// blocks, formulas, metadata entries, keys, kinds and `src` keep their exact bytes.
#[cfg(feature = "quality")]
fn nfc_node(node: &mut crate::types::document_structure::DocumentNode) {
    use crate::types::document_structure::NodeContent;
    match &mut node.content {
        NodeContent::Title { text }
        | NodeContent::Heading { text, .. }
        | NodeContent::Paragraph { text }
        | NodeContent::ListItem { text }
        | NodeContent::Footnote { text }
        | NodeContent::Comment { text }
        | NodeContent::Citation { text, .. } => nfc_annotated_text(text, &mut node.annotations),
        NodeContent::Table { grid } => {
            for cell in &mut grid.cells {
                nfc_in_place(&mut cell.content);
            }
        }
        NodeContent::Image { description, .. } => description.iter_mut().for_each(nfc_in_place),
        NodeContent::Group {
            label, heading_text, ..
        } => label.iter_mut().chain(heading_text.iter_mut()).for_each(nfc_in_place),
        NodeContent::Slide { title, .. } | NodeContent::Admonition { title, .. } => {
            title.iter_mut().for_each(nfc_in_place);
        }
        NodeContent::DefinitionItem { term, definition } => {
            // A description with no term keeps its own element's annotations, which index the
            // definition (`extraction::derive`); otherwise they index the term. ~keep
            let (annotated, plain) = if term.is_empty() {
                (definition, term)
            } else {
                (term, definition)
            };
            nfc_annotated_text(annotated, &mut node.annotations);
            nfc_in_place(plain);
        }
        NodeContent::List { .. }
        | NodeContent::Code { .. }
        | NodeContent::Quote
        | NodeContent::Formula { .. }
        | NodeContent::PageBreak
        | NodeContent::DefinitionList
        | NodeContent::RawBlock { .. }
        | NodeContent::MetadataBlock { .. } => {}
    }
    nfc_text_attributes(node.attributes.iter_mut().flat_map(|attributes| attributes.iter_mut()));
}

/// NFC `text` and move its annotations' byte ranges with it, as `remap_entity_spans_after_nfc`
/// moves entity spans: a range off a character boundary stays as it was, and a range that cuts a
/// letter from its combining accent first grows to hold both.
#[cfg(feature = "quality")]
fn nfc_annotated_text(text: &mut String, annotations: &mut [crate::types::TextAnnotation]) {
    use unicode_normalization::UnicodeNormalization;
    for annotation in annotations.iter_mut() {
        if let crate::types::AnnotationKind::Link { title: Some(title), .. } = &mut annotation.kind {
            nfc_in_place(title);
        }
    }
    if unicode_normalization::is_nfc(text) {
        return;
    }
    let unnormalized = std::mem::take(text);
    let on_boundary = |offset: u32| unnormalized.is_char_boundary(offset as usize);
    let mut movable: Vec<_> = annotations
        .iter_mut()
        .filter(|annotation| on_boundary(annotation.start) && on_boundary(annotation.end))
        .collect();
    let segments = NfcSegments::new(&unnormalized);
    let grown: Vec<(usize, usize)> = movable
        .iter()
        .map(|annotation| {
            (
                segments.stable_offset(annotation.start as usize, false),
                segments.stable_offset(annotation.end as usize, true),
            )
        })
        .collect();
    if let Some(moved) = nfc_offsets(&unnormalized, grown.iter().flat_map(|&(start, end)| [start, end])) {
        for (annotation, (start, end)) in movable.iter_mut().zip(grown) {
            annotation.start = moved[&start] as u32;
            annotation.end = moved[&end] as u32;
        }
    }
    *text = unnormalized.nfc().collect();
}

/// Move each page range from `unnormalized` (the content before NFC) to the same text in
/// `result.content`: a boundary lands after the NFC of the text that precedes it.
///
/// A range that cannot be moved onto a character boundary of the new content is omitted with a
/// `page_boundaries` warning, as in derivation, rather than published wrong.
#[cfg(feature = "quality")]
fn remap_page_boundaries_after_nfc(result: &mut ExtractedDocument, unnormalized: &str) {
    let Some(structure) = result.metadata.pages.as_mut() else {
        return;
    };
    let boundaries = &mut structure.boundaries;
    if boundaries.is_empty() {
        return;
    }
    let moved = nfc_offsets(unnormalized, boundaries.iter().flat_map(|b| [b.byte_start, b.byte_end]));
    if let Some(moved) = &moved {
        for boundary in boundaries.iter_mut() {
            boundary.byte_start = moved[&boundary.byte_start];
            boundary.byte_end = moved[&boundary.byte_end];
        }
    }
    if moved.is_none()
        || crate::extraction::derive::drop_unusable_page_boundaries(&mut result.metadata, &result.content)
    {
        if let Some(structure) = result.metadata.pages.as_mut() {
            structure.boundaries.clear();
        }
        crate::core::diagnostics::push_warning(
            &mut result.processing_warnings,
            "page_boundaries",
            "Page byte ranges could not be mapped onto the Unicode-normalized content, so they were omitted",
        );
    }
}

/// Move each entity span from `unnormalized` to the same text in `result.content`. A span with an
/// end that is not on a character boundary of `unnormalized` indexes no text, so that span stays as
/// it was and the others still move. A span that cuts a letter from its combining accent first grows
/// to hold both, so the entity keeps its text and no offset lands inside a composed letter.
#[cfg(feature = "quality")]
fn remap_entity_spans_after_nfc(result: &mut ExtractedDocument, unnormalized: &str) {
    if result.entities.is_empty() {
        return;
    }
    let entities = &mut result.entities;
    let on_boundary = |offset: u32| unnormalized.is_char_boundary(offset as usize);
    let mut movable: Vec<_> = entities
        .iter_mut()
        .filter(|e| on_boundary(e.start) && on_boundary(e.end))
        .collect();
    let segments = NfcSegments::new(unnormalized);
    let grown: Vec<(usize, usize)> = movable
        .iter()
        .map(|e| {
            (
                segments.stable_offset(e.start as usize, false),
                segments.stable_offset(e.end as usize, true),
            )
        })
        .collect();
    let Some(moved) = nfc_offsets(unnormalized, grown.iter().flat_map(|&(start, end)| [start, end])) else {
        return;
    };
    for (entity, (start, end)) in movable.iter_mut().zip(grown) {
        entity.start = moved[&start] as u32;
        entity.end = moved[&end] as u32;
    }
}

/// Longer than most stretches NFC rewrites as one. UAX #15 allows 30 non-starters in a row in
/// stream-safe text, but stream-safe text can still hold a longer stretch, such as a run of Hangul
/// vowel or final jamo or of Indic vowel signs that may join what precedes them.
#[cfg(feature = "quality")]
const MAX_COMPOSABLE_RUN_CHARS: usize = 64;

/// The stretches of a text that NFC may rewrite as one: each starts at a character NFC never joins
/// to the text before it (or at the text start), ends at the next such character (or the text
/// end), and holds a character in between that NFC may join. Offsets outside them are stable.
#[cfg(feature = "quality")]
struct NfcSegments<'a> {
    text: &'a str,
    segments: Vec<std::ops::Range<usize>>,
}

#[cfg(feature = "quality")]
impl<'a> NfcSegments<'a> {
    /// ICU's boundary before a character: its full canonical decomposition starts with a starter,
    /// and neither it nor that starter may combine with the character before it (NFC quick check
    /// `Maybe`). A singleton such as U+212B or a CJK compatibility ideograph is a boundary.
    fn boundary_before(c: char) -> bool {
        use unicode_normalization::char::{canonical_combining_class, decompose_canonical};
        use unicode_normalization::{IsNormalized, is_nfc_quick};
        let combines_backward = |c: char| is_nfc_quick(std::iter::once(c)) == IsNormalized::Maybe;
        let mut first = None;
        decompose_canonical(c, |d| {
            first.get_or_insert(d);
        });
        let first = first.unwrap_or(c);
        canonical_combining_class(first) == 0 && !combines_backward(c) && !combines_backward(first)
    }

    fn new(text: &'a str) -> Self {
        let mut segments = Vec::new();
        let (mut start, mut composable) = (0, false);
        for (at, c) in text.char_indices() {
            if Self::boundary_before(c) {
                if composable {
                    segments.push(start..at);
                }
                (start, composable) = (at, false);
            } else {
                composable = true;
            }
        }
        if composable {
            segments.push(start..text.len());
        }
        Self { text, segments }
    }

    /// The nearest offset to `offset` (after it when `forward`, else before it) that no NFC
    /// composition reaches across: its next character is not a combining mark, and the NFC of the
    /// segment on each side of it, put together, is the NFC of the whole segment, so a mark that
    /// joins the result of an earlier composition counts as joining.
    ///
    /// In a segment longer than `MAX_COMPOSABLE_RUN_CHARS`, such as a long run of marks or of Hangul
    /// vowel jamo, the offset moves to the segment's edge, so each offset costs a bounded amount.
    fn stable_offset(&self, mut offset: usize, forward: bool) -> usize {
        use unicode_normalization::UnicodeNormalization;
        use unicode_normalization::char::canonical_combining_class;
        let index = self.segments.partition_point(|segment| segment.end <= offset);
        let Some(segment) = self.segments.get(index).filter(|segment| segment.start < offset) else {
            return offset;
        };
        let (start, end) = (segment.start, segment.end);
        let window = &self.text[start..end];
        if window.chars().nth(MAX_COMPOSABLE_RUN_CHARS).is_some() {
            return if forward { end } else { start };
        }
        let joins_previous = |offset: usize| {
            if offset == start || offset == end {
                return false;
            }
            let next = self.text[offset..].chars().next().unwrap_or_default();
            canonical_combining_class(next) != 0
                || !self.text[start..offset]
                    .nfc()
                    .chain(self.text[offset..end].nfc())
                    .eq(window.nfc())
        };
        while joins_previous(offset) {
            offset = if forward {
                offset + self.text[offset..].chars().next().map_or(0, char::len_utf8)
            } else {
                offset - self.text[..offset].chars().next_back().map_or(0, char::len_utf8)
            };
        }
        offset
    }
}

/// Where each byte offset of `unnormalized` lands in its NFC form: after the NFC of the text
/// that precedes it. `None` when an offset is not on a character boundary of `unnormalized`.
#[cfg(feature = "quality")]
fn nfc_offsets(
    unnormalized: &str,
    offsets: impl IntoIterator<Item = usize>,
) -> Option<std::collections::HashMap<usize, usize>> {
    use unicode_normalization::UnicodeNormalization;
    let mut offsets: Vec<usize> = offsets.into_iter().collect();
    offsets.sort_unstable();
    offsets.dedup();
    let mut moved = std::collections::HashMap::with_capacity(offsets.len());
    let (mut from, mut normalized_len) = (0, 0);
    for offset in offsets {
        normalized_len += unnormalized.get(from..offset)?.nfc().map(char::len_utf8).sum::<usize>();
        from = offset;
        moved.insert(offset, normalized_len);
    }
    Some(moved)
}

/// Regression tests for #214: `measure_text_coverage` replaces the hardcoded
/// `DEFAULT_TEXT_COVERAGE = 1.0` passed into `ConfidenceSignals::from_extraction_result`.
#[cfg(all(test, feature = "heuristics"))]
mod issue_214_text_coverage_tests {
    use super::*;
    use crate::types::PageContent;

    fn page(page_number: u32, content: &str) -> PageContent {
        PageContent {
            page_number,
            content: content.to_string(),
            tables: Vec::new(),
            image_indices: Vec::new(),
            image_preprocessing: None,
            hierarchy: None,
            is_blank: None,
            layout_regions: Vec::new(),
            speaker_notes: None,
            section_name: None,
            sheet_name: None,
            ocr_confidence: None,
            native_content: None,
            geometry: None,
            viewports: Vec::new(),
        }
    }

    #[test]
    fn counts_source_pages_missing_from_the_page_list_as_unusable() {
        let result = ExtractedDocument {
            pages: vec![page(1, "Real text here"), page(3, "More real text")],
            counts: crate::types::DocumentCounts {
                pages: 3,
                tables: 0,
                images: 0,
            },
            ..Default::default()
        };
        assert!((measure_text_coverage(&result) - (2.0 / 3.0)).abs() < f32::EPSILON);
    }

    #[test]
    fn measures_fraction_of_non_blank_pages() {
        let result = ExtractedDocument {
            pages: vec![page(1, "Real text here"), page(2, "   "), page(3, "More real text")],
            ..Default::default()
        };
        assert!(
            (measure_text_coverage(&result) - (2.0 / 3.0)).abs() < f32::EPSILON,
            "expected 2/3 non-blank pages, got {}",
            measure_text_coverage(&result)
        );
    }

    #[test]
    fn measures_full_coverage_when_all_pages_have_text() {
        let result = ExtractedDocument {
            pages: vec![page(1, "Text one"), page(2, "Text two")],
            ..Default::default()
        };
        assert_eq!(measure_text_coverage(&result), 1.0);
    }

    #[test]
    fn measures_zero_coverage_when_all_pages_are_blank() {
        let result = ExtractedDocument {
            pages: vec![page(1, ""), page(2, "   \n\t")],
            ..Default::default()
        };
        assert_eq!(measure_text_coverage(&result), 0.0);
    }

    #[test]
    fn falls_back_to_binary_signal_when_pages_are_absent() {
        let with_text = ExtractedDocument {
            pages: Vec::new(),
            content: "Some extracted text".to_string(),
            ..Default::default()
        };
        assert_eq!(measure_text_coverage(&with_text), 1.0);

        let empty = ExtractedDocument {
            pages: Vec::new(),
            content: String::new(),
            ..Default::default()
        };
        assert_eq!(measure_text_coverage(&empty), 0.0);
    }

    #[test]
    fn falls_back_to_binary_signal_when_pages_is_empty_vec() {
        let result = ExtractedDocument {
            pages: vec![],
            content: "Some text".to_string(),
            ..Default::default()
        };
        assert_eq!(measure_text_coverage(&result), 1.0);
    }
}

/// Regression test for #219: `images.ocr_text_only` / `images.append_ocr_text` must apply to
/// embedded-image OCR text in builds without an async runtime too.
#[cfg(test)]
mod issue_219_pipeline_ocr_text_options_tests {
    use super::*;
    use crate::core::config::extraction::ImageExtractionConfig;
    use crate::types::ExtractedImage;
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
    use std::borrow::Cow;

    fn image_with_ocr_text(ocr_text: &str) -> ExtractedImage {
        ExtractedImage {
            data: bytes::Bytes::new(),
            format: Cow::Borrowed("png"),
            ocr_result: Some(Box::new(ExtractedDocument {
                content: ocr_text.to_string(),
                ..Default::default()
            })),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn ocr_text_only_replaces_embedded_image_markdown_through_the_pipeline() {
        let mut doc = InternalDocument::new("pptx");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "![img](embedded)", 0));
        doc.images = vec![image_with_ocr_text("Recognized OCR text")];

        let config = ExtractionConfig {
            images: Some(ImageExtractionConfig {
                ocr_text_only: true,
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = run_pipeline(doc, &config).await.unwrap();

        assert!(
            result.content.contains("Recognized OCR text"),
            "the pipeline must replace embedded image markdown with OCR text when \
             ocr_text_only=true, got: {:?}",
            result.content
        );
        assert!(
            !result.content.contains("![img]"),
            "the pipeline must not leave the markdown image placeholder when ocr_text_only=true, got: {:?}",
            result.content
        );
    }

    #[cfg(feature = "redaction")]
    #[tokio::test]
    async fn configured_redaction_fails_closed_without_post_processing() {
        let mut doc = InternalDocument::new("pptx");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "secret@example.com", 0));
        let config = ExtractionConfig {
            redaction: Some(Default::default()),
            postprocessor: Some(crate::core::config::PostProcessorConfig {
                enabled: false,
                ..Default::default()
            }),
            ..Default::default()
        };

        let err = run_pipeline(doc, &config).await.unwrap_err();

        assert!(matches!(err, crate::XbergError::Validation { .. }), "got: {err:?}");
    }

    #[tokio::test]
    async fn append_ocr_text_appends_after_embedded_image_markdown_through_the_pipeline() {
        let mut doc = InternalDocument::new("pptx");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "![img](embedded)", 0));
        doc.images = vec![image_with_ocr_text("Appended OCR text")];

        let config = ExtractionConfig {
            images: Some(ImageExtractionConfig {
                append_ocr_text: true,
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = run_pipeline(doc, &config).await.unwrap();

        assert!(
            result.content.contains("![img]"),
            "append_ocr_text must keep the original markdown placeholder, got: {:?}",
            result.content
        );
        assert!(
            result.content.contains("Appended OCR text"),
            "the pipeline must append the OCR text when append_ocr_text=true, got: {:?}",
            result.content
        );
    }

    #[tokio::test]
    async fn default_config_appends_after_embedded_image_markdown_through_the_pipeline() {
        let mut doc = InternalDocument::new("pptx");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "![img](embedded)", 0));
        doc.images = vec![image_with_ocr_text("Recognized OCR text")];

        let result = run_pipeline(doc, &ExtractionConfig::default()).await.unwrap();

        assert!(
            result.content.contains("![img]"),
            "the default config must keep the markdown placeholder, got: {:?}",
            result.content
        );
        assert_eq!(
            result.content.matches("Recognized OCR text").count(),
            1,
            "the default config must append the OCR text one time, got: {:?}",
            result.content
        );
    }

    #[tokio::test]
    async fn append_ocr_text_off_does_not_touch_embedded_image_markdown_through_the_pipeline() {
        let mut doc = InternalDocument::new("pptx");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "![img](embedded)", 0));
        doc.images = vec![image_with_ocr_text("Should not appear")];

        let config = ExtractionConfig {
            images: Some(ImageExtractionConfig {
                append_ocr_text: false,
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = run_pipeline(doc, &config).await.unwrap();

        assert!(
            result.content.contains("![img]"),
            "append_ocr_text=false must leave the markdown placeholder untouched, got: {:?}",
            result.content
        );
        assert!(
            !result.content.contains("Should not appear"),
            "append_ocr_text=false must not inject OCR text, got: {:?}",
            result.content
        );
    }
}

#[cfg(all(test, feature = "pdf"))]
mod issue_4350_pipeline_annotation_tests {
    use super::*;
    use crate::core::config::PdfConfig;
    use crate::types::annotations::{PdfAnnotation, PdfAnnotationType};
    use crate::types::internal::{ElementKind, InternalElement};

    #[tokio::test]
    async fn annotations_in_content_false_keeps_them_out_of_content_through_the_pipeline() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "Body text.", 0));
        doc.annotations = Some(vec![PdfAnnotation {
            annotation_type: PdfAnnotationType::Text,
            content: Some("Margin note".to_string()),
            author: None,
            page_number: 1,
            bounding_box: None,
            modified: None,
            color: None,
            subject: None,
            quad_points: None,
            marked_text: None,
            vertices: None,
            ink_list: None,
            measure: None,
        }]);
        let config = ExtractionConfig {
            pdf_options: Some(PdfConfig {
                annotations_in_content: false,
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = run_pipeline(doc, &config).await.unwrap();

        assert!(!result.content.contains("Margin note"), "content: {:?}", result.content);
        let annotations = result.annotations;
        assert_eq!(annotations[0].content.as_deref(), Some("Margin note"));
    }
}

/// Regression test for #213: chunking must run after every pipeline step that rewrites
/// `content`, so `Chunk::metadata::byte_start`/`byte_end` always index the *returned*
/// `content` — not a pre-mutation snapshot of it.
#[cfg(all(test, feature = "chunking", feature = "quality", feature = "tokio-runtime"))]
mod issue_213_chunk_offset_ordering_tests {
    use super::*;
    use crate::core::config::{ChunkerType, ChunkingConfig, OutputFormat};
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

    /// "Cafe" + combining acute accent (U+0301) — 3 bytes for "e\u{0301}", decomposed.
    /// `normalize_nfc` composes this into "é" (2 bytes), shortening `content`. Before
    /// the fix, chunk offsets were computed against the pre-normalization (longer)
    /// text but returned alongside the post-normalization (shorter) `content`.
    const DECOMPOSED: &str = "Cafe\u{0301} is served here with extra words to keep the chunk large enough to matter.";

    #[tokio::test]
    async fn chunk_offsets_index_the_final_normalized_content() {
        let mut doc = InternalDocument::new("plain");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, DECOMPOSED, 0));

        let config = ExtractionConfig {
            output_format: OutputFormat::Plain,
            chunking: Some(ChunkingConfig {
                max_size: 2000,
                overlap: 0,
                trim: true,
                chunker_type: ChunkerType::Text,
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = run_pipeline(doc, &config).await.unwrap();

        assert!(
            !result.content.contains('\u{0301}'),
            "expected NFC normalization to compose the combining accent away, got: {:?}",
            result.content
        );
        assert!(
            result.content.contains('é'),
            "expected composed 'é' in: {:?}",
            result.content
        );
        assert!(
            result.content.len() < DECOMPOSED.len(),
            "normalization must have shortened the content by at least one byte"
        );

        let chunks = result.chunks;
        assert_eq!(chunks.len(), 1);
        for chunk in &chunks {
            let slice = &result.content[chunk.metadata.byte_start..chunk.metadata.byte_end];
            assert_eq!(
                slice, chunk.content,
                "chunk byte_start/byte_end must index the FINAL (post-normalization) content, \
                 not a pre-mutation snapshot"
            );
        }
    }
}

#[cfg(all(test, not(feature = "redaction")))]
mod redaction_feature_tests {
    use super::*;
    use crate::types::internal::InternalDocument;

    const MESSAGE: &str = "`redaction` requires a build with the `redaction` feature";

    fn config() -> ExtractionConfig {
        ExtractionConfig {
            redaction: Some(Default::default()),
            ..Default::default()
        }
    }

    fn assert_feature_error(result: Result<impl std::fmt::Debug>) {
        match result {
            Err(crate::XbergError::Validation { message, .. }) => assert_eq!(message, MESSAGE),
            other => panic!("expected a validation error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn redaction_feature_missing_fails_the_pipeline() {
        assert_feature_error(run_pipeline(InternalDocument::new("plain"), &config()).await);
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn redaction_feature_missing_fails_extraction() {
        let input = crate::ExtractInput::from_bytes(b"text".to_vec(), "text/plain", None);

        assert_feature_error(crate::extract(input, &config()).await);
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn redaction_feature_missing_fails_a_per_input_override() {
        let input = crate::ExtractInput {
            config: Some(crate::FileExtractionConfig {
                redaction: Some(Default::default()),
                ..Default::default()
            }),
            ..crate::ExtractInput::from_bytes(b"text".to_vec(), "text/plain", None)
        };

        assert_feature_error(crate::extract(input, &ExtractionConfig::default()).await);
    }
}

/// Regression tests for #271: `builtin_registration_error()` used to be dead code —
/// nothing surfaced it, so a user whose e.g. `summarization` processor failed to
/// register got a clean `Ok` with no output and no explanation. These test the pure
/// warning-construction helper directly so the test does not mutate process-global registry state.
#[cfg(test)]
mod issue_271_builtin_registration_warning_tests {
    use super::*;

    const CHILD_ROOT: &str = "XBERG_PIPELINE_BUILTIN_WARNING_CHILD";

    fn run_global_state_child(child: &str) {
        let module = module_path!().split_once("::").expect("crate module prefix").1;
        let qualified = format!("{module}::{child}");
        crate::utils::test_support::run_child_test(&qualified, CHILD_ROOT, child, |_| {});
    }

    #[test]
    fn pushes_a_warning_naming_the_registration_error() {
        let mut doc = InternalDocument::new("plain");

        push_builtin_registration_warning(&mut doc, Some("summarization: boom".to_string()));

        assert_eq!(doc.processing_warnings.len(), 1);
        assert_eq!(doc.processing_warnings[0].source, "builtin_registration");
        assert_eq!(
            doc.processing_warnings[0].message,
            "built-in post-processor registration was incomplete (summarization: boom); a configured \
             processor may silently produce no output for its stage"
        );
    }

    #[test]
    fn pushes_nothing_when_registration_succeeded() {
        let mut doc = InternalDocument::new("plain");

        push_builtin_registration_warning(&mut doc, None);

        assert!(doc.processing_warnings.is_empty());
    }

    /// Exercises the actual call site in `run_pipeline` (not just the pure helper
    /// above), by forcing `initialization::builtin_registration_error()` to report
    /// a failure via the test-only setter and checking the warning that comes back
    /// out of a real `run_pipeline` call. This is the test that catches a regression
    /// where `push_builtin_registration_warning` exists but nothing calls it — the
    /// exact shape of the bug #271 originally described.
    ///
    /// Runs in a child process because the default set's recorded registration error is process-global.
    #[test]
    fn run_pipeline_surfaces_a_forced_builtin_registration_failure() {
        run_global_state_child("run_pipeline_surfaces_a_forced_builtin_registration_failure_child");
    }

    #[tokio::test]
    #[ignore = "run in an isolated subprocess by run_pipeline_surfaces_a_forced_builtin_registration_failure"]
    async fn run_pipeline_surfaces_a_forced_builtin_registration_failure_child() {
        use crate::core::pipeline::initialization::test_support::set_registration_error;
        use crate::types::internal::InternalDocument;

        if crate::utils::test_support::child_test_root(CHILD_ROOT).is_none() {
            return;
        }
        set_registration_error(Some("summarization: boom".to_string()));

        let mut doc = InternalDocument::new("plain");
        doc.mime_type = "text/plain".to_string();
        let config = ExtractionConfig::default();

        let result = run_pipeline(doc, &config).await;

        set_registration_error(None);

        let processed = result.expect("run_pipeline must still succeed despite the registration failure");
        assert_eq!(processed.processing_warnings.len(), 1);
        assert_eq!(processed.processing_warnings[0].source, "builtin_registration");
        assert_eq!(
            processed.processing_warnings[0].message,
            "built-in post-processor registration was incomplete (summarization: boom); a configured \
             processor may silently produce no output for its stage"
        );
    }
}

#[cfg(test)]
mod time_limit_vector_tests {
    use super::*;
    use crate::cancellation::CancellationToken;
    use crate::core::config::{ChunkingConfig, EmbeddingConfig};

    fn config_with(token: &CancellationToken, embedding: bool) -> ExtractionConfig {
        ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime::with_token(token.clone()),
            chunking: Some(ChunkingConfig {
                embedding: embedding.then(EmbeddingConfig::default),
                max_size: 321,
                ..ChunkingConfig::default()
            }),
            ..ExtractionConfig::default()
        }
    }

    #[test]
    fn a_cut_short_extraction_keeps_its_chunks_but_not_their_vectors() {
        let token = CancellationToken::new();
        token.request_stop();
        token.note_unread_page(2);

        let (trimmed, dropped) = config_without_chunk_vectors_after_time_limit(&config_with(&token, true))
            .expect("a cut-short extraction with embeddings must drop them");
        assert_eq!(dropped, ["chunk embeddings"]);

        let chunking = trimmed.chunking.expect("chunking stays");
        assert!(chunking.embedding.is_none());
        assert_eq!(chunking.max_size, 321, "the chunk shape is unchanged");
    }

    #[test]
    fn an_extraction_that_was_not_cut_short_keeps_its_embeddings() {
        let token = CancellationToken::new();
        assert!(config_without_chunk_vectors_after_time_limit(&config_with(&token, true)).is_none());

        token.request_stop();
        assert!(
            config_without_chunk_vectors_after_time_limit(&config_with(&token, true)).is_none(),
            "a stop that left no page unread cut nothing short"
        );
    }

    #[test]
    fn a_cut_short_extraction_without_vectors_needs_no_new_config() {
        let token = CancellationToken::new();
        token.request_stop();
        token.note_unread_page(2);
        assert!(config_without_chunk_vectors_after_time_limit(&config_with(&token, false)).is_none());
    }

    /// Dropping the embedding changes how a semantic chunker places its boundaries (it falls back to
    /// structural boundaries under the `max_size` ceiling); chunks must still come out.
    #[cfg(feature = "chunking")]
    #[test]
    fn a_semantic_chunker_still_produces_chunks_without_vectors_after_a_time_limit_stop() {
        let token = CancellationToken::new();
        token.request_stop();
        token.note_unread_page(2);
        let mut config = config_with(&token, true);
        if let Some(chunking) = config.chunking.as_mut() {
            chunking.chunker_type = crate::chunking::ChunkerType::Semantic;
            chunking.max_size = 120;
            chunking.overlap = 0;
        }
        let (trimmed, _) = config_without_chunk_vectors_after_time_limit(&config).expect("embeddings are dropped");

        let mut result = ExtractedDocument {
            content: "First topic paragraph about cats and their habits.\n\nSecond paragraph about dogs and how they \
                      behave around people.\n\nThird paragraph about the weather over the mountains in winter."
                .to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        };
        features::execute_chunking(&mut result, &trimmed, None).expect("chunking must succeed");

        let chunks = result.chunks;
        assert!(chunks.len() > 1, "the text exceeds max_size, so it splits: {chunks:?}");
        assert!(chunks.iter().all(|chunk| chunk.embedding.is_none()));
        assert!(chunks.iter().all(|chunk| chunk.content.chars().count() <= 120));
    }

    /// A stop requested while an earlier stage ran must end the chunk embeddings before the model
    /// is touched: the preset does not exist, so a stage that ran would report an `embedding` error.
    #[cfg(all(feature = "chunking", feature = "embeddings"))]
    #[test]
    fn a_stop_during_post_processing_drops_the_chunk_vectors_and_keeps_the_chunks() {
        let token = CancellationToken::new();
        token.request_stop();
        let mut config = config_with(&token, true);
        if let Some(embedding) = config
            .chunking
            .as_mut()
            .and_then(|chunking| chunking.embedding.as_mut())
        {
            embedding.model = crate::core::config::EmbeddingModelType::Preset {
                name: "no-such-embedding-preset".to_string(),
            };
        }
        let mut result = ExtractedDocument {
            content: "A paragraph that is chunked.".to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        };

        features::execute_chunking(&mut result, &config, None).expect("chunking must succeed");

        let chunks = result.chunks.as_slice();
        assert!(!chunks.is_empty());
        assert!(chunks.iter().all(|chunk| chunk.embedding.is_none()));
        assert!(
            result
                .processing_warnings
                .iter()
                .all(|warning| warning.source != "embedding"),
            "the model must not be reached after the stop: {:?}",
            result.processing_warnings
        );
        let warning = result
            .processing_warnings
            .iter()
            .find(|warning| warning.source == "time_limit")
            .expect("the dropped stage must be reported");
        assert!(warning.message.contains("chunk embeddings"), "{}", warning.message);
        assert!(token.result_is_partial());
    }

    #[cfg(all(feature = "chunking", feature = "embeddings"))]
    #[test]
    fn without_a_stop_the_chunk_embedding_stage_runs() {
        let token = CancellationToken::new();
        let mut config = config_with(&token, true);
        if let Some(embedding) = config
            .chunking
            .as_mut()
            .and_then(|chunking| chunking.embedding.as_mut())
        {
            embedding.model = crate::core::config::EmbeddingModelType::Preset {
                name: "no-such-embedding-preset".to_string(),
            };
        }
        let mut result = ExtractedDocument {
            content: "A paragraph that is chunked.".to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        };

        features::execute_chunking(&mut result, &config, None).expect("chunking must succeed");

        assert!(
            result
                .processing_warnings
                .iter()
                .any(|warning| warning.source == "embedding")
        );
        assert!(!token.result_is_partial());
    }

    #[cfg(all(feature = "chunking", feature = "sparse-embeddings"))]
    fn sparse_vector_config(token: &CancellationToken) -> ExtractionConfig {
        let mut config = config_with(token, false);
        if let Some(chunking) = config.chunking.as_mut() {
            chunking.sparse_embedding = Some(crate::core::config::SparseEmbeddingConfig {
                model: crate::core::config::SparseEmbeddingModelType::Preset {
                    name: "no-such-sparse-preset".to_string(),
                },
                ..Default::default()
            });
        }
        config
    }

    #[cfg(all(feature = "chunking", feature = "late-interaction"))]
    fn late_interaction_vector_config(token: &CancellationToken) -> ExtractionConfig {
        let mut config = config_with(token, false);
        if let Some(chunking) = config.chunking.as_mut() {
            chunking.late_interaction = Some(crate::core::config::LateInteractionConfig {
                model: crate::core::config::LateInteractionModelType::Preset {
                    name: "no-such-late-interaction-preset".to_string(),
                },
                ..Default::default()
            });
        }
        config
    }

    #[cfg(all(
        feature = "chunking",
        any(feature = "sparse-embeddings", feature = "late-interaction")
    ))]
    fn chunked_result(config: &ExtractionConfig) -> ExtractedDocument {
        let mut result = ExtractedDocument {
            content: "A paragraph that is chunked.".to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        };
        features::execute_chunking(&mut result, config, None).expect("chunking must succeed");
        assert!(!result.chunks.as_slice().is_empty());
        result
    }

    #[cfg(all(
        feature = "chunking",
        any(feature = "sparse-embeddings", feature = "late-interaction")
    ))]
    fn assert_stage_cut_by_the_limit(result: &ExtractedDocument, token: &CancellationToken, stage: &str) {
        let warning = result
            .processing_warnings
            .iter()
            .find(|warning| warning.source == "time_limit")
            .expect("the dropped stage must be reported");
        assert!(warning.message.contains(stage), "{}", warning.message);
        assert!(
            result
                .processing_warnings
                .iter()
                .all(|warning| warning.source != "sparse_embedding" && warning.source != "late_interaction"),
            "the model must not be reached after the stop: {:?}",
            result.processing_warnings
        );
        assert!(token.result_is_partial());
    }

    #[cfg(all(feature = "chunking", feature = "sparse-embeddings"))]
    #[test]
    fn a_stop_during_post_processing_drops_the_sparse_vectors_and_keeps_the_chunks() {
        let token = CancellationToken::new();
        token.request_stop();

        let result = chunked_result(&sparse_vector_config(&token));

        assert!(
            result
                .chunks
                .as_slice()
                .iter()
                .all(|chunk| chunk.sparse_embedding.is_none())
        );
        assert_stage_cut_by_the_limit(&result, &token, "sparse chunk embeddings");
    }

    #[cfg(all(feature = "chunking", feature = "sparse-embeddings"))]
    #[test]
    fn without_a_stop_the_sparse_vector_stage_runs() {
        let token = CancellationToken::new();

        let result = chunked_result(&sparse_vector_config(&token));

        let warning = result
            .processing_warnings
            .iter()
            .find(|warning| warning.source == "sparse_embedding")
            .expect("the stage must reach the model and report the unknown preset");
        assert!(warning.message.contains("no-such-sparse-preset"), "{}", warning.message);
        assert!(!token.result_is_partial());
    }

    #[cfg(all(feature = "chunking", feature = "late-interaction"))]
    #[test]
    fn a_stop_during_post_processing_drops_the_late_interaction_vectors_and_keeps_the_chunks() {
        let token = CancellationToken::new();
        token.request_stop();

        let result = chunked_result(&late_interaction_vector_config(&token));

        assert!(
            result
                .chunks
                .as_slice()
                .iter()
                .all(|chunk| chunk.late_interaction.is_none())
        );
        assert_stage_cut_by_the_limit(&result, &token, "late-interaction chunk vectors");
    }

    #[cfg(all(feature = "chunking", feature = "late-interaction"))]
    #[test]
    fn without_a_stop_the_late_interaction_vector_stage_runs() {
        let token = CancellationToken::new();

        let result = chunked_result(&late_interaction_vector_config(&token));

        let warning = result
            .processing_warnings
            .iter()
            .find(|warning| warning.source == "late_interaction")
            .expect("the stage must reach the model and report the unknown preset");
        assert!(
            warning.message.contains("no-such-late-interaction-preset"),
            "{}",
            warning.message
        );
        assert!(!token.result_is_partial());
    }
}
