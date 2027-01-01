//! Centralized image OCR processing.
//!
//! Provides a shared function for processing extracted images with OCR,
//! used by DOCX, PPTX, Jupyter, Markdown, and other extractors.
//!
//! # Recursion Prevention
//!
//! The OCR results produced here leave `images` empty to prevent any
//! downstream consumer from triggering further image extraction on
//! OCR output. This breaks the potential cycle:
//! document → extract images → OCR images → (no further image extraction).
//!
//! # Concurrency
//!
//! Image OCR tasks within one extraction operation are processed with a bounded
//! concurrency limit derived from the general thread budget
//! (`core::config::concurrency::resolve_thread_budget`) to prevent resource
//! exhaustion when documents contain many embedded images.
//!
//! This limit is deliberately *not* derived from any VLM-specific request limit
//! (e.g. `OcrConfig::vlm_config::max_concurrency`), even when the configured backend
//! or fallback policy can reach a VLM: this call site mixes CPU-bound raster/OCR work
//! with potential remote requests, and a per-extraction VLM knob would still leave
//! aggregate provider concurrency across concurrent extractions unbounded (see #1465).
//! A real, global provider-side limit is enforced once per shared LLM client instead —
//! see [`crate::llm::client::create_client`].

use crate::types::{ExtractedDocument, ExtractedImage};

#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
pub(crate) mod backgrounds;

#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
pub(crate) mod embedded_rows;

#[cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
pub(crate) mod layer_words;

#[cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
pub(crate) mod pdf_gap;

#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
mod read_union;

/// Two stamps closer than this, in pixels per inch, read a picture the same way.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
const SECOND_READ_MIN_DPI_GAP: f64 = 0.5;

/// Images queued for one OCR read: every occurrence of the same image bytes, the bytes
/// themselves, and the per-image `OcrConfig` clone (output format/acceleration/security limits
/// applied) to hand the backend, and the backend the batch resolved to.
///
/// A PDF paints the same image XObject on every page it appears on, and extraction yields one
/// `ExtractedImage` per occurrence. Reading each occurrence again returns the same text for the
/// same bytes, so identical data shares one read (issue #3260).
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
struct PendingOcrTask {
    indices: Vec<usize>,
    /// The page of the first of these pictures.
    page: Option<u32>,
    data: bytes::Bytes,
    config: crate::core::config::OcrConfig,
    /// The config of a second read at the resolution of the smallest text of the picture, when
    /// that differs from the resolution of `config`. The words it adds are kept in the result.
    second_read: Option<crate::core::config::OcrConfig>,
    backend: ResolvedOcrBackend,
}

/// The word boxes of the pictures that the caller compares with other text. A result reports boxes
/// only when the caller of the extraction asks for them, so they are kept beside it. ~keep
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
#[derive(Default)]
pub(crate) struct WordBoxes {
    /// By `image_index`.
    by_image: std::collections::HashMap<u32, Vec<crate::types::OcrElement>>,
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
impl WordBoxes {
    /// Keep the boxes of the pictures with these indices.
    #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
    pub(crate) fn wanted_of(images: impl Iterator<Item = u32>) -> Self {
        Self {
            by_image: images.map(|image_index| (image_index, Vec::new())).collect(),
        }
    }

    /// The boxes of a picture, or none when its read reported none.
    #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
    pub(crate) fn of(&self, image_index: u32) -> &[crate::types::OcrElement] {
        self.by_image.get(&image_index).map_or(&[], Vec::as_slice)
    }

    /// Have the read of a task report the box of each word when a picture of the task needs them.
    fn request(&self, task: &mut PendingOcrTask, images: &[ExtractedImage]) {
        let is_wanted = |idx: &usize| self.by_image.contains_key(&images[*idx].image_index);
        if task.indices.iter().any(is_wanted) {
            task.config.element_config = Some(word_elements());
        }
    }

    fn keep(&mut self, image: &ExtractedImage, read: &ExtractedDocument) {
        if let Some(boxes) = self.by_image.get_mut(&image.image_index) {
            *boxes = read.ocr_elements.clone();
        }
    }
}

/// The element settings of a read that must report each word with its box.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn word_elements() -> crate::types::OcrElementConfig {
    crate::types::OcrElementConfig {
        include_elements: true,
        min_level: crate::types::OcrElementLevel::Word,
        ..Default::default()
    }
}

/// The OCR backend that one batch of reads resolved to, at one instant of the registry: the backend
/// (or the text of the read's error when the name resolves to none) and, when it is the built-in
/// Tesseract backend, that backend's own handle. The resolution-policy decision and every read of
/// the batch use this one answer, so a registry change during the batch cannot split them. ~keep
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
#[derive(Clone)]
pub(crate) struct ResolvedOcrBackend {
    backend: Result<std::sync::Arc<dyn crate::plugins::OcrBackend>, String>,
    #[cfg(not(target_arch = "wasm32"))]
    builtin_tesseract: Option<std::sync::Arc<crate::ocr::tesseract_backend::TesseractBackend>>,
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
impl ResolvedOcrBackend {
    /// Look up the config's backend once and ask the same registry whether it is the built-in one.
    fn resolve(
        ocr_config: &crate::core::config::OcrConfig,
        registry: &crate::plugins::registry::OcrBackendRegistry,
    ) -> Self {
        let backend = registry
            .get(&ocr_config.backend)
            .map_err(|e| format!("OCR backend '{}' not found: {}", ocr_config.backend, e));
        #[cfg(not(target_arch = "wasm32"))]
        let builtin_tesseract = backend
            .as_ref()
            .ok()
            .and_then(|backend| registry.builtin_tesseract_for(backend));
        Self {
            backend,
            #[cfg(not(target_arch = "wasm32"))]
            builtin_tesseract,
        }
    }

    /// Whether the batch reads with the built-in Tesseract backend.
    fn is_builtin_tesseract(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.builtin_tesseract.is_some()
        }
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    }

    /// The backend, or the error every read of the batch reports when the name resolved to none.
    fn backend(&self) -> crate::Result<std::sync::Arc<dyn crate::plugins::OcrBackend>> {
        self.backend
            .clone()
            .map_err(|message| crate::XbergError::Ocr { message, source: None })
    }
}

/// The image indices that share the read, OCR outcome, and whether the task assembled table rows.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
type OcrTaskResult = (Vec<usize>, crate::Result<ExtractedDocument>, bool);

/// A stable-within-the-process key for image bytes: length plus a fast hash. Callers verify the
/// bytes before sharing a read, so a collision costs an extra read instead of wrong text.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn image_bytes_key(data: &[u8]) -> (usize, u64) {
    use std::hash::Hasher;
    let mut hasher = ahash::AHasher::default();
    hasher.write(data);
    (data.len(), hasher.finish())
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
pub(crate) struct EmbeddedImageBatch {
    pub(crate) images: Vec<ExtractedImage>,
    pub(crate) notebook_images: bool,
}

#[cfg(all(test, feature = "ocr", feature = "tokio-runtime"))]
impl From<Vec<ExtractedImage>> for EmbeddedImageBatch {
    fn from(images: Vec<ExtractedImage>) -> Self {
        Self {
            images,
            notebook_images: false,
        }
    }
}

/// Process extracted images with OCR if configured.
///
/// For each image, spawns an async OCR task using the backend from the registry
/// and stores the result in `image.ocr_result`. If OCR is not configured or
/// fails for an individual image, that image's `ocr_result` remains `None`.
///
/// This function is the single shared implementation used by all
/// document extractors (DOCX, PPTX, Jupyter, Markdown, etc.).
///
/// # Recursion Safety
///
/// The produced `ExtractedDocument` for each image explicitly sets
/// an empty `images`, preventing further image extraction cycles when
/// OCR results are consumed by archive or recursive extraction paths.
///
/// # Concurrency
///
/// Concurrency within the current extraction is bounded by the general thread
/// budget (never a VLM-specific request limit — see the module docs) using a
/// replenished task set, so queued images do not create an unbounded number of
/// futures. Concurrent document extractions each enforce their own limit.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
pub(crate) async fn process_images_with_ocr(
    batch: EmbeddedImageBatch,
    config: &crate::core::config::ExtractionConfig,
    placed_dpis: &std::collections::HashMap<u32, f64>,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
    mut repaired_rows: Option<&mut Vec<usize>>,
    word_boxes: &mut WordBoxes,
) -> crate::Result<Vec<ExtractedImage>> {
    let mut images = batch.images;
    // `runs_ocr_on_embedded_images` rather than `config.ocr.is_some()`: this early return
    // was a third separately-written copy of the pipeline's gate, so `ocr_embedded_images:
    // Some(true)` without an `ocr` block would have been accepted by the caller and then
    // silently discarded here. Same predicate everywhere -- see GH#1662, GH#1752. ~keep
    if images.is_empty() || !config.runs_ocr_on_embedded_images() {
        return Ok(images);
    }

    extract_metafile_text(&mut images, config, warnings)?;

    // Opting in without an `ocr` block is an AUTOMATIC trigger: with nothing registered to
    // run it, spawning a task per image would only produce one failure warning per image. ~keep
    if config.ocr.is_none() && !crate::plugins::registry::automatic_ocr_backend_is_registered(config.plugins()) {
        return Ok(images);
    }

    let default_ocr_config = config.ocr_or_default();
    let ocr_config: &crate::core::config::OcrConfig = &default_ocr_config;
    let max_tasks = config.thread_budget();
    let mut pending = pending_ocr_tasks(&images, placed_dpis, ocr_config, config, batch.notebook_images);
    for task in &mut pending {
        word_boxes.request(task, &images);
    }

    let mut join_set: tokio::task::JoinSet<OcrTaskResult> = tokio::task::JoinSet::new();
    while join_set.len() < max_tasks {
        let Some(task) = pending.pop_front() else {
            break;
        };
        spawn_ocr_task(&mut join_set, task, repaired_rows.is_some());
    }

    while let Some(join_result) = join_set.join_next().await {
        let (indices, ocr_result, assembled) = join_result.map_err(crate::core::runtime::join_error)?;

        if assembled && let Some(repaired) = repaired_rows.as_deref_mut() {
            repaired.extend(indices.iter().copied());
        }
        apply_ocr_result(&mut images, &indices, ocr_result, ocr_config, word_boxes, warnings);

        if let Some(task) = pending.pop_front() {
            spawn_ocr_task(&mut join_set, task, repaired_rows.is_some());
        }
    }

    Ok(images)
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn extract_metafile_text(
    images: &mut [ExtractedImage],
    config: &crate::core::config::ExtractionConfig,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> crate::Result<()> {
    let defaults = crate::security::SecurityLimits::default();
    let limits = config
        .security_limits
        .as_ref()
        .or_else(|| config.ocr.as_ref().and_then(|ocr| ocr.security_limits.as_ref()))
        .unwrap_or(&defaults);
    let mut budget =
        crate::security::SecurityBudget::from_limits(limits).with_cancel(config.runtime.cancel_token.as_ref());
    for image in images {
        let Some(kind) = crate::extraction::metafile::kind(&image.data, &image.format) else {
            continue;
        };
        match crate::extraction::metafile::extract(&image.data, kind, limits, &mut budget) {
            Ok(native) => {
                if native.unsupported_text {
                    crate::core::diagnostics::push_warning(
                        warnings,
                        "metafile_text",
                        "Some metafile text requires a font-specific glyph map or unsupported ANSI code page",
                    );
                }
                // ~keep The existing image-text carrier feeds container anchors; native records are not OCR and have no OCR metadata.
                image.ocr_result = Some(Box::new(ExtractedDocument {
                    content: native.text,
                    ..Default::default()
                }));
            }
            Err(error @ crate::XbergError::Cancelled) => return Err(error),
            Err(error) => {
                image.ocr_result = None;
                crate::core::diagnostics::push_warning(warnings, "metafile_text", error.to_string());
            }
        }
    }
    Ok(())
}

/// Build the pending OCR tasks against the backend registry of the extraction. It takes the read guard for one
/// resolution, drops it, and only then decodes the placed pictures, so a writer never waits on a
/// decode. Every task carries that resolution, and no read looks the backend up again. ~keep
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn pending_ocr_tasks(
    images: &[ExtractedImage],
    placed_dpis: &std::collections::HashMap<u32, f64>,
    ocr_config: &crate::core::config::OcrConfig,
    config: &crate::core::config::ExtractionConfig,
    notebook_images: bool,
) -> std::collections::VecDeque<PendingOcrTask> {
    let backend = resolve_ocr_backend(config.plugins(), ocr_config);
    let mut read_config = std::borrow::Cow::Borrowed(ocr_config);
    if notebook_images
        && backend.is_builtin_tesseract()
        && ocr_config.tesseract_config.as_ref().and_then(|cfg| cfg.psm).is_none()
    {
        // Treat saved notebook pictures as whole images so automatic page blocks do not
        // discard isolated plot labels. ~keep
        let psm = crate::extractors::image::whole_image_tesseract_psm(ocr_config);
        read_config.to_mut().tesseract_config.get_or_insert_default().psm = Some(psm);
    }
    build_pending_ocr_tasks(images, placed_dpis, &read_config, config, &backend)
}

/// Resolve the config's backend in the global registry, under one read guard.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn resolve_ocr_backend(
    plugins: &crate::plugins::set::PluginSet,
    ocr_config: &crate::core::config::OcrConfig,
) -> ResolvedOcrBackend {
    let registry = plugins.ocr();
    let registry = registry.read();
    ResolvedOcrBackend::resolve(ocr_config, &registry)
}

/// Build one pending OCR task per image, applying the caller's output format, acceleration and
/// security limits onto a per-image `OcrConfig` clone.
/// GH#1554: `OcrBackend::process_image` takes no `ExtractionConfig`, so the limits of the read are
/// copied here; `ExtractionConfig::security_limits` is the source of truth. ~keep
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn build_pending_ocr_tasks(
    images: &[ExtractedImage],
    placed_dpis: &std::collections::HashMap<u32, f64>,
    ocr_config: &crate::core::config::OcrConfig,
    config: &crate::core::config::ExtractionConfig,
    backend: &ResolvedOcrBackend,
) -> std::collections::VecDeque<PendingOcrTask> {
    let builtin_tesseract = backend.is_builtin_tesseract();
    let acceleration = ocr_config.acceleration.clone();
    // The read gets the extraction limits when the caller sets them, and the limits of its own OCR
    // config otherwise (GH#1651: a directly-set `OcrConfig::security_limits` is not replaced by
    // `None`). The placed-resolution decision decodes the picture under the same limits. ~keep
    let mut read_config = ocr_config.clone();
    if let Some(limits) = config.security_limits.clone() {
        read_config.security_limits = Some(limits);
    }
    let ocr_config = &read_config;

    let mut pending: std::collections::VecDeque<PendingOcrTask> =
        std::collections::VecDeque::with_capacity(images.len());
    let mut groups: ahash::AHashMap<(usize, u64, Option<u64>), Vec<usize>> = ahash::AHashMap::new();
    for (idx, image) in images.iter().enumerate() {
        if crate::extraction::metafile::kind(&image.data, &image.format).is_some() {
            continue;
        }
        let (length, hash) = image_bytes_key(&image.data);
        let placed_dpi = placed_dpis.get(&image.image_index).copied();
        // One raster painted at two sizes is two pictures with two resolutions: it shares a read
        // only with a picture of the same placed resolution. ~keep
        let key = (length, hash, placed_dpi.map(f64::to_bits));
        let existing = groups.get(&key).and_then(|candidates| {
            candidates
                .iter()
                .copied()
                .find(|&group| pending[group].data == image.data)
        });
        if let Some(group) = existing {
            pending[group].indices.push(idx);
            continue;
        }
        // The PDF states the placed size of a picture on a page: the read takes that resolution
        // whatever the config sets, unless the glyphs imply a lower one, and a resolution the
        // caller states still wins. ~keep
        let (read_dpi, small_dpi) = placed_dpi
            .map(|placed| read_resolution(&image.data, placed, ocr_config, builtin_tesseract))
            .unwrap_or((None, None));
        let read_config = |dpi: Option<f64>| {
            let mut clone = crate::core::config::ocr::with_source_dpi(config.plugins(), ocr_config, dpi).into_owned();
            clone.inherit_output_format(&config.output_format);
            clone.acceleration = acceleration.clone();
            clone
        };
        let mut first_config = read_config(read_dpi);
        let mut second_read = small_dpi
            .map(|dpi| read_config(Some(dpi)))
            .filter(|second| reads_differ(&first_config, second));
        if let Some(second_config) = second_read.as_mut() {
            // The union needs the place of each word of both reads, and the confidence of each word
            // of the second. The caller's own element settings apply to the joined result. ~keep
            backgrounds::ask_for_words(&mut first_config);
            backgrounds::ask_for_words(second_config);
            // Tesseract's automatic page segmentation drops isolated small labels of a diagram from
            // its block layout; a picture with a second small-text read is read as one column, so
            // its labels reach the first read and the second keeps the remaining small text. A
            // configured engine setting keeps its own choice. ~keep
            if builtin_tesseract && ocr_config.tesseract_config.is_none() && ocr_config.preprocessing.is_none() {
                first_config.tesseract_config.get_or_insert_with(Default::default).psm =
                    Some(crate::ocr::types::PSMMode::SingleColumn as i32);
            }
        }
        groups.entry(key).or_default().push(pending.len());
        pending.push_back(PendingOcrTask {
            indices: vec![idx],
            page: image.page_number,
            data: image.data.clone(),
            config: first_config,
            second_read,
            backend: backend.clone(),
        });
    }
    pending
}

/// Whether two configs read a picture at different resolutions. The comparison takes the resolution
/// each config carries: one that the caller states replaces both stamps, and then the reads are equal.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn reads_differ(first: &crate::core::config::OcrConfig, second: &crate::core::config::OcrConfig) -> bool {
    let carried = crate::extraction::image::explicit_source_dpi_from_ocr_config;
    match (carried(first), carried(second)) {
        (Some(first), Some(second)) => (second - first).abs() > SECOND_READ_MIN_DPI_GAP,
        (first, second) => first != second,
    }
}

/// The resolutions the read of a placed picture takes: the lower of its placed resolution and the
/// one its median glyphs imply, and the same for its smallest text population.
///
/// Small text on a picture placed at a low resolution needs the enlargement the glyph estimate
/// gives; a picture without a measurable glyph height implies 72 ppi, and one that cannot be
/// decoded or whose estimate does not fit the workspace keeps its placed resolution. A raster that
/// states its resolution is read at that one. A resolution whose read would normalize the picture to
/// fewer pixels is not stamped; a pass-through read is never normalized, so it is always stamped.
/// The answer is a pair: a picture with one text size gives the same value twice, and small labels
/// beside large words are read at the second resolution too when the two differ. ~keep
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn read_resolution(
    data: &[u8],
    placed_dpi: f64,
    ocr_config: &crate::core::config::OcrConfig,
    builtin_tesseract: bool,
) -> (Option<f64>, Option<f64>) {
    let limits = ocr_config.security_limits.clone().unwrap_or_default();
    let Ok(rgb) = crate::extraction::image::decode_image_to_rgb8_with_security_limits(data, &limits) else {
        return (Some(placed_dpi), Some(placed_dpi));
    };
    let selected = ocr_config.preprocessing.as_ref();
    let retained = data.len().saturating_mul(2).saturating_add(rgb.as_raw().len());
    let available = limits.max_content_size.saturating_sub(retained) as u64;
    let bounded = |target_dpi| {
        crate::image::preprocessing::bounded_picture_stamps_dpi(
            rgb.as_raw(),
            rgb.width() as usize,
            rgb.height() as usize,
            target_dpi,
            available,
        )
        .map_or((placed_dpi, placed_dpi), |(first, small)| {
            (placed_dpi.min(first), placed_dpi.min(small))
        })
    };
    // Only the built-in Tesseract backend applies the density and preprocessing logic below. A
    // backend that a caller registers keeps the placed resolution bounded by the glyphs alone. ~keep
    if !builtin_tesseract {
        let target_dpi = selected.map_or_else(
            || crate::types::ImagePreprocessingConfig::default().target_dpi,
            |p| p.target_dpi,
        );
        let (first, small) = bounded(target_dpi);
        return (Some(first), Some(small));
    }
    if crate::extraction::image::resolve_known_source_dpi(None, data, rgb.width(), rgb.height()).is_some() {
        return (None, None);
    }
    // The read goes to a backend that receives no `ExtractionConfig`, so its resize runs with the
    // default image settings whatever the caller set. The decision here takes the same settings
    // from the same function. ~keep
    let default_preprocessing = crate::types::ImagePreprocessingConfig::default();
    // The read passes the raster through unchanged when this decision is `None`: nothing resizes it. ~keep
    let decided = crate::ocr::processor::ocr_preprocessing_decision(
        rgb.as_raw(),
        rgb.width(),
        rgb.height(),
        selected,
        ocr_config.call_context.known_full_page_scan,
        ocr_config.effective_tessdata_model(),
    );
    let dpi_config = crate::ocr::processor::ocr_dpi_config(decided.as_deref().unwrap_or(&default_preprocessing), None);
    let (first, small) = bounded(dpi_config.target_dpi);
    if decided.is_none() {
        return (Some(first), Some(small));
    }
    let unshrunk = |dpi: f64| {
        let (width, height) =
            crate::image::preprocessing::normalized_image_dimensions(rgb.width(), rgb.height(), &dpi_config, Some(dpi));
        (width >= rgb.width() && height >= rgb.height()).then_some(dpi)
    };
    (unshrunk(first), unshrunk(small))
}

/// One read of a picture with the backend of the task, and whether its content is assembled rows.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
async fn read_picture(
    resolved: &ResolvedOcrBackend,
    backend: &dyn crate::plugins::OcrBackend,
    repair_rows: bool,
    image_data: &[u8],
    ocr_config: &crate::core::config::OcrConfig,
) -> (crate::Result<ExtractedDocument>, bool) {
    #[cfg(not(target_arch = "wasm32"))]
    let row_backend = resolved.builtin_tesseract.as_ref().filter(|_| repair_rows);
    #[cfg(target_arch = "wasm32")]
    let row_backend: Option<()> = {
        let _ = (repair_rows, resolved);
        None
    };
    #[cfg(not(target_arch = "wasm32"))]
    let mut ocr_result = match row_backend {
        Some(tesseract) => {
            tesseract
                .process_embedded_image_for_publication(image_data, ocr_config)
                .await
        }
        None => backend.process_image(image_data, ocr_config).await,
    };
    #[cfg(target_arch = "wasm32")]
    let mut ocr_result = backend.process_image(image_data, ocr_config).await;
    let assembled = if row_backend.is_some()
        && let Ok(result) = &mut ocr_result
        && let Some(rows) = match ocr_config.output_format {
            Some(crate::core::config::OutputFormat::Plain) => embedded_rows::assemble_plain(result),
            Some(crate::core::config::OutputFormat::Html) => embedded_rows::assemble_html(result),
            _ => embedded_rows::assemble(result),
        } {
        result.content = rows;
        true
    } else {
        false
    };
    (ocr_result, assembled)
}

/// Spawn one OCR task onto `join_set`, reading with the backend the task was prepared with.
///
/// A transparent picture with dark and light ink is read on more backgrounds, see [`backgrounds`].
///
/// A task with a second read reads the picture again at the second resolution and adds the words
/// the first read lacks to its text and its elements. The first read stands whole when the second
/// one fails, and the failure keeps the extraction out of the cache: its text is not the complete one.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn spawn_ocr_task(join_set: &mut tokio::task::JoinSet<OcrTaskResult>, task: PendingOcrTask, repair_rows: bool) {
    let PendingOcrTask {
        indices,
        page,
        data: image_data,
        config: mut ocr_config,
        second_read,
        backend: resolved,
    } = task;
    let worker = async move {
        // Contained inside the task, so that a panic still reports the images of this read. ~keep
        let read = async {
            let backend = match resolved.backend() {
                Ok(backend) => backend,
                Err(error) => return (Err(error), false),
            };
            let limits = ocr_config.security_limits.clone().unwrap_or_default();
            let reads = backgrounds::PictureReads::new(&image_data, &limits);
            if reads.has_others() {
                backgrounds::ask_for_words(&mut ocr_config);
            }
            let mut assembled = false;
            let mut ocr_result = reads
                .first(page, |bytes| {
                    let (resolved, backend, ocr_config) = (&resolved, backend.as_ref(), &ocr_config);
                    let assembled = &mut assembled;
                    async move {
                        let result;
                        (result, *assembled) = read_picture(resolved, backend, repair_rows, &bytes, ocr_config).await;
                        result
                    }
                })
                .await;
            if let (Some(second_config), Ok(first)) = (second_read.as_ref(), ocr_result.as_mut()) {
                let first_bytes = reads.first_bytes();
                match read_picture(&resolved, backend.as_ref(), repair_rows, first_bytes, second_config).await {
                    (Ok(second), _) => read_union::join_second_read(first, &second),
                    (Err(crate::XbergError::Cancelled), _) => {
                        crate::core::extractor::cacheability::invalidate_current()
                    }
                    (Err(error), _) => crate::extractors::image::optional_read_failed(
                        &mut first.processing_warnings,
                        "second resolution",
                        &error,
                    ),
                }
            }
            reads
                .add_others(&mut ocr_result, |bytes| {
                    let (resolved, backend, ocr_config) = (&resolved, backend.as_ref(), &ocr_config);
                    async move { read_picture(resolved, backend, repair_rows, &bytes, ocr_config).await.0 }
                })
                .await;
            (ocr_result, assembled)
        };
        let (ocr_result, assembled) = crate::core::runtime::contain_panic("image OCR", read)
            .await
            .unwrap_or_else(|error| (Err(error), false));
        (indices, ocr_result, assembled)
    };
    #[cfg(not(target_arch = "wasm32"))]
    let worker = crate::core::extractor::cacheability::inherit(worker);
    join_set.spawn(worker);
}

/// Apply one completed OCR task's result onto `images[idx]`, recording a warning on failure.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn apply_ocr_result(
    images: &mut [ExtractedImage],
    indices: &[usize],
    ocr_result: crate::Result<ExtractedDocument>,
    ocr_config: &crate::core::config::OcrConfig,
    word_boxes: &mut WordBoxes,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) {
    match ocr_result {
        Ok(extraction_result) => {
            for &idx in indices {
                // Keep the backend's result whole. Rebuilding it field-by-field silently
                // dropped everything the backend populated besides content/mime_type/
                // ocr_elements — tables, metadata (OCR language, PSM, confidence),
                // formulas, llm_usage (VLM cost accounting), detected_languages and
                // processing_warnings. The PDF inline-image path already stores the
                // backend result unmodified; mirror it here. ~keep
                let mut ocr_document = extraction_result.clone();
                crate::extraction::derive::backfill_public_tables(&mut ocr_document);
                // Recursion guard: OCR output must never carry nested images, or an
                // archive/recursive consumer would extract images out of OCR output. ~keep
                ocr_document.images.clear();
                word_boxes.keep(&images[idx], &ocr_document);
                ocr_config.apply_public_element_policy(&mut ocr_document);
                images[idx].ocr_result = Some(Box::new(ocr_document));
            }
        }
        Err(e) => {
            for &idx in indices {
                let image_index = images[idx].image_index;
                let page = images[idx]
                    .page_number
                    .map(|page| format!(" (page {page})"))
                    .unwrap_or_default();
                warnings.push(crate::types::ProcessingWarning {
                    source: std::borrow::Cow::Borrowed("image_ocr"),
                    message: std::borrow::Cow::Owned(format!("Image {image_index}{page} OCR failed: {e}")),
                });
                images[idx].ocr_result = None;
            }
        }
    }
}

/// A capturing OCR backend and a transparent image shared by the tests of every OCR call site.
#[cfg(all(test, feature = "ocr", feature = "tokio-runtime"))]
pub(crate) mod test_support {
    use std::sync::Mutex;

    use async_trait::async_trait;

    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;

    pub(crate) const PIXELS_BACKEND_NAME: &str = "decoded-pixels-ocr-test-backend";

    /// Answers with the RGB samples of the image it is handed and keeps every set it was handed.
    #[derive(Default)]
    pub(crate) struct PixelsBackend {
        pub(crate) seen: Mutex<Vec<Vec<u8>>>,
    }

    impl Plugin for PixelsBackend {
        fn name(&self) -> &str {
            PIXELS_BACKEND_NAME
        }

        fn version(&self) -> String {
            "1.0.0".to_string()
        }

        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }

        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[async_trait]
    impl OcrBackend for PixelsBackend {
        async fn process_image(&self, image_bytes: &[u8], _config: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let pixels = image::load_from_memory(image_bytes)
                .expect("decode OCR input")
                .into_rgb8()
                .into_raw();
            self.seen.lock().expect("seen lock").push(pixels.clone());
            Ok(ExtractedDocument {
                content: format!("{pixels:?}"),
                ..Default::default()
            })
        }

        fn supports_language(&self, _lang: &str) -> bool {
            true
        }

        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
    }

    /// What [`PixelsBackend`] reads from [`shaped_png`] once the alpha is composited onto white
    /// for the black ink: a black pixel and a white one.
    pub(crate) const SHAPED_PIXELS_FLATTENED: &str = "[0, 0, 0, 255, 255, 255]";

    /// A flat black layer shaped only by its alpha: one opaque pixel and one transparent one.
    pub(crate) fn shaped_png() -> Vec<u8> {
        let shaped = image::GrayAlphaImage::from_fn(2, 1, |x, _| image::LumaA([0, if x == 0 { 255 } else { 0 }]));
        let mut png = Vec::new();
        shaped
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("encode PNG");
        png
    }
}

#[cfg(all(test, feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
#[path = "image_ocr/background_tests.rs"]
pub(crate) mod background_tests;

#[cfg(all(test, feature = "ocr", feature = "tokio-runtime"))]
mod tests {
    use std::borrow::Cow;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use async_trait::async_trait;
    use bytes::Bytes;
    use tokio::sync::Notify;

    use super::*;
    use crate::core::config::{LlmConfig, OcrConfig, VlmFallbackPolicy};
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};

    const BACKEND_NAME: &str = "thread-budget-concurrency-test-backend";

    /// An EMF picture holding one Unicode text record.
    fn text_emf(text: &str) -> Vec<u8> {
        fn record(kind: u32, payload: &[u8]) -> Vec<u8> {
            let mut bytes = kind.to_le_bytes().to_vec();
            bytes.extend_from_slice(&((payload.len() + 8) as u32).to_le_bytes());
            bytes.extend_from_slice(payload);
            bytes
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut payload = vec![0u8; 68];
        payload[36..40].copy_from_slice(&(wide.len() as u32).to_le_bytes());
        payload[40..44].copy_from_slice(&76u32.to_le_bytes());
        payload.extend(wide.iter().flat_map(|value| value.to_le_bytes()));
        payload.resize(payload.len().next_multiple_of(4), 0);

        let mut data = vec![0u8; 88];
        data[0..4].copy_from_slice(&1u32.to_le_bytes());
        data[4..8].copy_from_slice(&88u32.to_le_bytes());
        data[40..44].copy_from_slice(b" EMF");
        data[44..48].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        data[52..56].copy_from_slice(&3u32.to_le_bytes());
        data[56..58].copy_from_slice(&16u16.to_le_bytes());
        data.extend(record(84, &payload));
        data.extend(record(14, &[0u8; 12]));
        let size = data.len() as u32;
        data[48..52].copy_from_slice(&size.to_le_bytes());
        data
    }

    #[test]
    fn a_cancelled_token_stops_metafile_text_extraction() {
        let mut images = vec![ExtractedImage {
            data: Bytes::from(text_emf("Stock")),
            format: Cow::Borrowed("emf"),
            ..Default::default()
        }];
        let mut config = crate::core::config::ExtractionConfig::default();
        extract_metafile_text(&mut images, &config, &mut Vec::new()).expect("metafile text");
        assert_eq!(
            images[0].ocr_result.as_ref().map(|read| read.content.as_str()),
            Some("Stock")
        );

        let token = crate::cancellation::CancellationToken::default();
        token.cancel();
        config.runtime.cancel_token = Some(token);
        let result = extract_metafile_text(&mut images, &config, &mut Vec::new());

        assert!(matches!(result, Err(crate::XbergError::Cancelled)), "{result:?}");
    }

    #[tokio::test]
    async fn a_cancelled_token_fails_the_pipeline_during_metafile_text_extraction() {
        let mut document = crate::types::internal::InternalDocument::new("docx");
        document.images.push(ExtractedImage {
            data: Bytes::from(text_emf("Stock")),
            format: Cow::Borrowed("emf"),
            ..Default::default()
        });
        let token = crate::cancellation::CancellationToken::default();
        token.cancel();
        let mut config = crate::core::config::ExtractionConfig {
            ocr_embedded_images: Some(true),
            ..Default::default()
        };
        config.runtime.cancel_token = Some(token);

        let result = crate::core::pipeline::run_pipeline(document, &config).await;

        assert!(matches!(result, Err(crate::XbergError::Cancelled)), "{result:?}");
    }

    const POLICY_BACKEND_NAME: &str = "embedded-image-element-policy-test-backend";

    /// A picture on `paper` with a row of six large black squares (33 px) and a row of `small_count`
    /// small ones (`small` px): two text sizes.
    fn text_sizes_png((width, height): (u32, u32), paper: u8, small: u32, small_count: u32) -> Vec<u8> {
        let mut raster = image::GrayImage::from_pixel(width, height, image::Luma([paper]));
        for (row_top, size, count) in [(40u32, 33u32, 6u32), (300, small, small_count)] {
            for glyph in 0..count {
                let left = 20 + glyph * size * 4;
                for y in row_top..row_top + size {
                    for x in left..left + size {
                        raster.put_pixel(x, y, image::Luma([0]));
                    }
                }
            }
        }
        let mut png = Vec::new();
        raster
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("encode PNG");
        png
    }

    #[test]
    fn the_built_in_backend_gets_the_resolution_of_each_text_size_when_neither_read_shrinks() {
        let (first, small) = read_resolution(
            &text_sizes_png((900, 600), 255, 8, 12),
            300.0,
            &OcrConfig::default(),
            true,
        );
        let (first, small) = (
            first.expect("the first read is stamped"),
            small.expect("the second read is stamped"),
        );
        assert!(
            (first - 275.0).abs() < 1.0,
            "the first read keeps about 275 ppi, got {first}"
        );
        assert!(
            (small - 72.0).abs() < 1.0,
            "the second read takes 72 ppi from the labels, got {small}"
        );
    }

    /// 850 x 1100 pixels is a letter page at 100 ppi: the raster states its own resolution, so
    /// neither read is stamped.
    #[test]
    fn a_raster_that_states_its_resolution_gets_no_second_resolution() {
        let page = text_sizes_png((850, 1100), 255, 8, 12);
        assert_eq!(read_resolution(&page, 300.0, &OcrConfig::default(), true), (None, None));
    }

    /// On a dark paper the built-in backend reads the raster as it is, and both text sizes still
    /// give their resolution.
    #[test]
    fn a_picture_read_without_preprocessing_gets_the_resolution_of_each_text_size() {
        let picture = text_sizes_png((900, 600), 90, 8, 12);
        let rgb = image::load_from_memory(&picture).expect("decode PNG").into_rgb8();
        let decided = crate::ocr::processor::ocr_preprocessing_decision(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            None,
            false,
            OcrConfig::default().effective_tessdata_model(),
        );
        assert!(decided.is_none(), "the fixture must take the pass-through read");
        let (first, small) = read_resolution(&picture, 300.0, &OcrConfig::default(), true);
        let (first, small) = (first.expect("first stamp"), small.expect("second stamp"));
        assert!(
            (first - 275.0).abs() < 1.0 && (small - 72.0).abs() < 1.0,
            "got {first} and {small}"
        );
    }

    /// A config without a resolution leaves the engine its own choice, which is not the stated one.
    #[test]
    fn two_configs_read_differently_when_the_resolutions_they_carry_differ() {
        let base = OcrConfig::default();
        let at = |dpi: Option<f64>| {
            crate::core::config::ocr::with_source_dpi(crate::plugins::set::default_plugin_set(), &base, dpi)
                .into_owned()
        };
        for (first, second, differ) in [
            (Some(275.0), Some(72.0), true),
            (Some(72.4), Some(72.0), false),
            (None, Some(72.0), true),
            (None, None, false),
        ] {
            assert_eq!(reads_differ(&at(first), &at(second)), differ, "{first:?} {second:?}");
        }
    }

    const PANICKING_BACKEND_NAME: &str = "panicking-image-ocr-test-backend";

    struct PanickingBackend;

    impl Plugin for PanickingBackend {
        fn name(&self) -> &str {
            PANICKING_BACKEND_NAME
        }

        fn version(&self) -> String {
            "1.0.0".to_string()
        }

        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }

        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[async_trait]
    impl OcrBackend for PanickingBackend {
        async fn process_image(&self, image_bytes: &[u8], _config: &OcrConfig) -> crate::Result<ExtractedDocument> {
            if image_bytes == b"second" {
                panic!("boom");
            }
            Ok(ExtractedDocument {
                content: String::from_utf8_lossy(image_bytes).into_owned(),
                ..Default::default()
            })
        }

        fn supports_language(&self, _lang: &str) -> bool {
            true
        }

        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
    }

    /// A panic in one read fails only its own picture, and the warning names that picture by its
    /// `image_index` and page, not by its place in the list.
    #[tokio::test]
    async fn a_panicking_read_keeps_the_other_results_and_names_its_image() {
        let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(PanickingBackend)]);
        let config = crate::core::config::ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: PANICKING_BACKEND_NAME.to_string(),
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());

        for (page_number, warning) in [
            (None, "Image 7 OCR failed: internal error in image OCR: boom"),
            (
                Some(3),
                "Image 7 (page 3) OCR failed: internal error in image OCR: boom",
            ),
        ] {
            let images = [(4, "first"), (7, "second"), (9, "third")]
                .into_iter()
                .map(|(image_index, data)| ExtractedImage {
                    data: Bytes::from_static(data.as_bytes()),
                    image_index,
                    page_number,
                    ..Default::default()
                })
                .collect::<Vec<_>>();
            let mut warnings = Vec::new();

            let images = process_images_with_ocr(
                images.into(),
                &config,
                &Default::default(),
                &mut warnings,
                None,
                &mut WordBoxes::default(),
            )
            .await
            .expect("a panicking read fails its picture, not the extraction");

            let read: Vec<Option<&str>> = images
                .iter()
                .map(|image| image.ocr_result.as_deref().map(|result| result.content.as_str()))
                .collect();
            assert_eq!(read, [Some("first"), None, Some("third")]);
            let messages: Vec<&str> = warnings.iter().map(|warning| warning.message.as_ref()).collect();
            assert_eq!(messages, [warning]);
        }
    }

    /// An OCR backend that counts every call that starts, then parks forever on a
    /// [`Notify`] the test never fires.
    ///
    /// `process_images_with_ocr` spawns exactly `min(max_tasks, images.len())` tasks in a
    /// synchronous loop before its first `.await` point (the `while join_set.len() <
    /// max_tasks` loop), and only spawns a replacement task once an existing one
    /// completes. Since every call here blocks forever, no replacement is ever spawned, so
    /// the final call count is a deterministic fact about `max_tasks` — not a race won by
    /// however many tasks happen to be "in flight" at some observed instant.
    struct GatedBackend {
        calls: Arc<AtomicUsize>,
        gate: Arc<Notify>,
    }

    const SECURITY_LIMITS_CAPTURE_BACKEND_NAME: &str = "security-limits-capture-test-backend";

    /// Captures the `security_limits` on the `OcrConfig` it receives, so the test can assert
    /// on what actually reached the backend rather than trusting the caller's intent.
    struct SecurityLimitsCaptureBackend {
        observed_max_content_size: Arc<std::sync::Mutex<Option<Option<usize>>>>,
    }

    impl Plugin for SecurityLimitsCaptureBackend {
        fn name(&self) -> &str {
            SECURITY_LIMITS_CAPTURE_BACKEND_NAME
        }

        fn version(&self) -> String {
            "1.0.0".to_string()
        }

        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }

        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[async_trait]
    impl OcrBackend for SecurityLimitsCaptureBackend {
        async fn process_image(&self, _image_bytes: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let observed = config.security_limits.as_ref().map(|limits| limits.max_content_size);
            *self.observed_max_content_size.lock().unwrap() = Some(observed);
            Ok(ExtractedDocument::default())
        }

        fn supports_language(&self, _lang: &str) -> bool {
            true
        }

        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
    }

    /// GH#1554 regression: `ExtractionConfig::security_limits` must reach the `OcrConfig`
    /// handed to `OcrBackend::process_image` for embedded-image OCR (DOCX/PPTX/etc.), the
    /// same way `OcrConfig::acceleration` already does. Before this fix, `OcrConfig` had no
    /// `security_limits` field at all, so a caller's configured, possibly higher, limit could
    /// never reach a backend through this path — every backend silently decoded under
    /// `SecurityLimits::default()` regardless of what the caller configured.
    #[tokio::test]
    async fn extraction_config_security_limits_reach_embedded_image_ocr_config() {
        let observed_max_content_size = Arc::new(std::sync::Mutex::new(None));
        let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(SecurityLimitsCaptureBackend {
            observed_max_content_size: Arc::clone(&observed_max_content_size),
        })]);
        let configured_limit = 200 * 1024 * 1024;
        let config = crate::core::config::ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: SECURITY_LIMITS_CAPTURE_BACKEND_NAME.to_string(),
                ..Default::default()
            }),
            security_limits: Some(crate::security::SecurityLimits {
                max_content_size: configured_limit,
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());
        let images = vec![ExtractedImage {
            data: Bytes::from_static(b"image"),
            ..Default::default()
        }];
        let mut warnings = Vec::new();

        process_images_with_ocr(
            images.into(),
            &config,
            &Default::default(),
            &mut warnings,
            None,
            &mut WordBoxes::default(),
        )
        .await
        .expect("embedded-image OCR must succeed");

        assert!(warnings.is_empty());
        let observed = observed_max_content_size.lock().unwrap();
        assert_eq!(
            *observed,
            Some(Some(configured_limit)),
            "OcrConfig::security_limits must carry the caller's ExtractionConfig::security_limits"
        );
    }

    struct PolicyIgnoringBackend;

    impl Plugin for PolicyIgnoringBackend {
        fn name(&self) -> &str {
            POLICY_BACKEND_NAME
        }

        fn version(&self) -> String {
            "1.0.0".to_string()
        }

        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }

        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[async_trait]
    impl OcrBackend for PolicyIgnoringBackend {
        async fn process_image(&self, _image_bytes: &[u8], _config: &OcrConfig) -> crate::Result<ExtractedDocument> {
            Ok(ExtractedDocument {
                content: "embedded OCR".to_string(),
                ocr_elements: vec![crate::types::OcrElement {
                    text: "backend element".to_string(),
                    page_number: 1,
                    ..Default::default()
                }],
                ..Default::default()
            })
        }

        fn supports_language(&self, _lang: &str) -> bool {
            true
        }

        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
    }

    impl Plugin for GatedBackend {
        fn name(&self) -> &str {
            BACKEND_NAME
        }

        fn version(&self) -> String {
            "1.0.0".to_string()
        }

        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }

        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[async_trait]
    impl OcrBackend for GatedBackend {
        async fn process_image(&self, _image_bytes: &[u8], _config: &OcrConfig) -> crate::Result<ExtractedDocument> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            // Never notified: this call parks here for the rest of the test.
            self.gate.notified().await;
            Ok(ExtractedDocument {
                content: "unreachable".to_string(),
                mime_type: Cow::Borrowed("text/plain"),
                ..Default::default()
            })
        }

        fn supports_language(&self, _lang: &str) -> bool {
            true
        }

        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
    }

    /// Regression test for GH#1465.
    ///
    /// Before the fix, image OCR concurrency was `resolve_ocr_concurrency`, which prefers
    /// `OcrConfig::vlm_config::max_concurrency` over the general thread budget whenever
    /// `vlm_fallback` is not `Disabled` — even though this call site mixes CPU-bound OCR
    /// work with, at most, occasional remote VLM requests (see the module docs). A small
    /// general thread budget (2) paired with a much larger VLM limit (6) must now bound
    /// concurrency at 2, not 6: the general thread budget governs this CPU-bound batch
    /// size unconditionally.
    #[tokio::test]
    async fn general_thread_budget_bounds_image_ocr_batch_not_vlm_max_concurrency() {
        let calls = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(Notify::new());
        let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(GatedBackend {
            calls: Arc::clone(&calls),
            gate: Arc::clone(&gate),
        })]);

        let config = crate::core::config::ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: BACKEND_NAME.to_string(),
                vlm_fallback: VlmFallbackPolicy::Always,
                vlm_config: Some(LlmConfig {
                    model: "test/model".to_string(),
                    max_concurrency: Some(6),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            runtime: crate::core::config::ExtractionRuntime {
                max_threads: Some(2),
                ..Default::default()
            },
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());
        // Distinct bytes per image: identical bytes share one read (issue #3260), so a
        // repeated placeholder would count one task instead of the spawned batch size.
        let images = (0..6u8)
            .map(|index| ExtractedImage {
                data: Bytes::from(vec![index]),
                ..Default::default()
            })
            .collect::<Vec<_>>();
        let mut warnings = Vec::new();

        // None of the 6 spawned tasks can ever complete (the gate is never notified), so
        // this always times out. The timeout only gives the runtime a chance to run every
        // task that was actually spawned before the test inspects `calls`; dropping the
        // timed-out future aborts them via `JoinSet`'s `Drop` impl.
        let _ = tokio::time::timeout(
            Duration::from_millis(200),
            process_images_with_ocr(
                images.into(),
                &config,
                &Default::default(),
                &mut warnings,
                None,
                &mut WordBoxes::default(),
            ),
        )
        .await;

        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "expected the general thread budget (2), not the larger VLM max_concurrency (6), \
             to bound the number of image OCR tasks started concurrently"
        );
    }

    const SHARED_BYTES_BACKEND_NAME: &str = "shared-image-bytes-ocr-test-backend";

    struct SharedBytesBackend {
        calls: Arc<AtomicUsize>,
    }

    impl Plugin for SharedBytesBackend {
        fn name(&self) -> &str {
            SHARED_BYTES_BACKEND_NAME
        }

        fn version(&self) -> String {
            "1.0.0".to_string()
        }

        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }

        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[async_trait]
    impl OcrBackend for SharedBytesBackend {
        async fn process_image(&self, image_bytes: &[u8], _config: &OcrConfig) -> crate::Result<ExtractedDocument> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ExtractedDocument {
                content: String::from_utf8_lossy(image_bytes).into_owned(),
                ..Default::default()
            })
        }

        fn supports_language(&self, _lang: &str) -> bool {
            true
        }

        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
    }

    /// A soft-masked PDF image can be a flat black color layer whose shape is only in its alpha.
    /// A backend drops alpha, so it must be handed the shape on a contrasting background.
    #[tokio::test]
    async fn transparent_image_reaches_ocr_composited_onto_a_background() {
        let plugins =
            crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(test_support::PixelsBackend::default())]);
        let png = test_support::shaped_png();
        let config = crate::core::config::ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: test_support::PIXELS_BACKEND_NAME.to_string(),
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());
        let images = vec![ExtractedImage {
            data: Bytes::from(png.clone()),
            format: Cow::Borrowed("png"),
            ..Default::default()
        }];

        let images = process_images_with_ocr(
            images.into(),
            &config,
            &Default::default(),
            &mut Vec::new(),
            None,
            &mut WordBoxes::default(),
        )
        .await
        .expect("embedded-image OCR must succeed");

        let read = images[0].ocr_result.as_ref().expect("OCR result");
        assert_eq!(read.content, test_support::SHAPED_PIXELS_FLATTENED);
        assert_eq!(images[0].data, png, "the returned image keeps its alpha");
    }

    /// Issue #4868: dark labels on a transparent canvas whose hidden pixels are stored as black
    /// must reach OCR composited onto white, so black ink is not read on a black background.
    #[tokio::test]
    async fn transparent_picture_with_dark_content_reaches_ocr_on_white() {
        let plugins =
            crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(test_support::PixelsBackend::default())]);
        let mut picture = image::RgbaImage::from_pixel(3, 1, image::Rgba([0, 0, 0, 0]));
        picture.put_pixel(0, 0, image::Rgba([10, 20, 30, 255]));
        picture.put_pixel(1, 0, image::Rgba([40, 50, 60, 128]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(picture)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("encode PNG");
        let config = crate::core::config::ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: test_support::PIXELS_BACKEND_NAME.to_string(),
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());
        let images = vec![ExtractedImage {
            data: Bytes::from(png.clone()),
            format: Cow::Borrowed("png"),
            ..Default::default()
        }];

        let images = process_images_with_ocr(
            images.into(),
            &config,
            &Default::default(),
            &mut Vec::new(),
            None,
            &mut WordBoxes::default(),
        )
        .await
        .expect("embedded-image OCR must succeed");

        let read = images[0].ocr_result.as_ref().expect("OCR result");
        assert_eq!(read.content, "[10, 20, 30, 147, 152, 157, 255, 255, 255]");
        assert_eq!(images[0].data, png, "the returned image is unchanged");
    }

    /// Issue #3260: a PDF paints one image XObject on every page, and extraction yields one
    /// `ExtractedImage` per occurrence. Identical bytes must share one backend read, and every
    /// occurrence must still carry the result.
    #[tokio::test]
    async fn identical_image_bytes_share_one_ocr_read() {
        let calls = Arc::new(AtomicUsize::new(0));
        let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(SharedBytesBackend {
            calls: Arc::clone(&calls),
        })]);

        let config = crate::core::config::ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: SHARED_BYTES_BACKEND_NAME.to_string(),
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());
        // The two byte strings have the same length, so only their content can keep them apart.
        let images = [
            b"first image".as_slice(),
            b"first image",
            b"second imag",
            b"first image",
        ]
        .into_iter()
        .map(|data| ExtractedImage {
            data: Bytes::copy_from_slice(data),
            ..Default::default()
        })
        .collect::<Vec<_>>();
        let mut warnings = Vec::new();

        let images = process_images_with_ocr(
            images.into(),
            &config,
            &Default::default(),
            &mut warnings,
            None,
            &mut WordBoxes::default(),
        )
        .await
        .expect("embedded-image OCR must succeed");

        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "identical image bytes must be read once, distinct bytes once each"
        );
        let contents: Vec<&str> = images
            .iter()
            .map(|image| {
                image
                    .ocr_result
                    .as_ref()
                    .expect("every occurrence keeps the shared read")
                    .content
                    .as_str()
            })
            .collect();
        assert_eq!(contents, ["first image", "first image", "second imag", "first image"]);
        assert!(warnings.is_empty());
    }

    #[tokio::test]
    async fn custom_backend_cannot_bypass_embedded_image_element_policy() {
        let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(PolicyIgnoringBackend)]);
        let config = crate::core::config::ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: POLICY_BACKEND_NAME.to_string(),
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());
        let images = vec![ExtractedImage {
            data: Bytes::from_static(b"image"),
            ..Default::default()
        }];
        let mut warnings = Vec::new();

        let images = process_images_with_ocr(
            images.into(),
            &config,
            &Default::default(),
            &mut warnings,
            None,
            &mut WordBoxes::default(),
        )
        .await
        .expect("embedded-image OCR must succeed");
        let nested = images[0].ocr_result.as_ref().expect("OCR result must be preserved");

        assert_eq!(nested.content, "embedded OCR");
        assert!(nested.ocr_elements.is_empty());
        assert!(warnings.is_empty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    mod cache_publication {
        use super::*;
        use crate::core::extractor::cacheability;

        const BACKEND: &str = "embedded-image-cache-publication-test-backend";
        const RETRIED_IMAGE: &[u8] = b"image with a script retry";

        struct RetryBackend;

        impl Plugin for RetryBackend {
            fn name(&self) -> &str {
                BACKEND
            }

            fn version(&self) -> String {
                "1.0.0".to_string()
            }

            fn initialize(&self) -> crate::Result<()> {
                Ok(())
            }

            fn shutdown(&self) -> crate::Result<()> {
                Ok(())
            }
        }

        #[async_trait]
        impl OcrBackend for RetryBackend {
            async fn process_image(&self, image_bytes: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
                let retried = image_bytes == RETRIED_IMAGE;
                let result = tokio::task::spawn_blocking(cacheability::blocking(move || {
                    if retried {
                        cacheability::block_outer_result_publication();
                    }
                    ExtractedDocument {
                        content: "embedded OCR".into(),
                        ..Default::default()
                    }
                }))
                .await
                .expect("OCR worker completes");
                Ok(result)
            }

            fn supports_language(&self, _: &str) -> bool {
                true
            }

            fn backend_type(&self) -> OcrBackendType {
                OcrBackendType::Custom
            }
        }

        #[tokio::test]
        async fn embedded_image_retry_blocks_outer_cache_publication() {
            let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(RetryBackend)]);
            let config = crate::core::config::ExtractionConfig {
                ocr: Some(OcrConfig {
                    backend: BACKEND.into(),
                    ..Default::default()
                }),
                ..Default::default()
            }
            .with_plugin_set(plugins.clone());
            for (data, publish) in [(RETRIED_IMAGE, false), (b"image without retry".as_slice(), true)] {
                cacheability::scope(async {
                    assert!(cacheability::can_publish_outer_result());
                    let images = vec![ExtractedImage {
                        data: Bytes::from_static(data),
                        ..Default::default()
                    }];
                    let mut warnings = Vec::new();
                    let images = process_images_with_ocr(
                        images.into(),
                        &config,
                        &Default::default(),
                        &mut warnings,
                        None,
                        &mut WordBoxes::default(),
                    )
                    .await
                    .expect("embedded OCR succeeds");
                    assert!(warnings.is_empty());
                    assert_eq!(images[0].ocr_result.as_ref().unwrap().content, "embedded OCR");
                    assert!(cacheability::is_cacheable());
                    assert_eq!(cacheability::can_publish_outer_result(), publish);
                })
                .await;
            }
        }
    }

    /// A VLM page parsed into structure keeps its tables in the OCR document; the public result
    /// stored on the embedded image must list them too (#3474).
    #[cfg(feature = "liter-llm")]
    #[test]
    fn an_embedded_image_lists_the_tables_of_a_parsed_vlm_page() {
        let result = crate::llm::vlm_ocr::build_vlm_result(
            "| H |\n|---|\n| v |".into(),
            None,
            &[],
            vec!["eng".into()],
            true,
            None,
        )
        .unwrap();
        assert!(result.tables.is_empty());
        let mut images = [crate::types::ExtractedImage::default()];
        let mut warnings = Vec::new();
        apply_ocr_result(
            &mut images,
            &[0],
            Ok(result),
            &OcrConfig::default(),
            &mut WordBoxes::default(),
            &mut warnings,
        );
        let tables = &images[0].ocr_result.as_ref().expect("ocr result").tables;
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].cells, [["H"], ["v"]]);
        assert_eq!(tables[0].page_number, 1);
    }

    /// The embedded-image route keeps a caller-set `ocr.output_format` for the VLM backend, as
    /// the PDF page routes do, and otherwise hands the backend the extraction's format (#3503).
    #[test]
    fn embedded_image_tasks_keep_a_caller_set_output_format_for_the_vlm_backend() {
        use crate::core::config::OutputFormat;
        let images = [ExtractedImage {
            data: Bytes::from_static(b"image"),
            ..Default::default()
        }];
        let config = crate::core::config::ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        let task_format = |backend: &str, output_format: Option<OutputFormat>| {
            let ocr = OcrConfig {
                backend: backend.into(),
                output_format,
                ..Default::default()
            };
            tasks_in(builtin_registry(), &images, &Default::default(), &ocr, &config)[0]
                .config
                .output_format
                .clone()
        };
        assert_eq!(task_format("vlm", Some(OutputFormat::Plain)), Some(OutputFormat::Plain));
        assert_eq!(task_format("VLM", Some(OutputFormat::Plain)), Some(OutputFormat::Plain));
        assert_eq!(task_format("vlm", None), Some(OutputFormat::Markdown));
        assert_eq!(
            task_format("tesseract", Some(OutputFormat::Plain)),
            Some(OutputFormat::Markdown)
        );
    }

    /// Three copies of one raster, with the `image_index` the placed resolutions are keyed by.
    fn copies_of_one_raster() -> Vec<ExtractedImage> {
        (0..3)
            .map(|image_index| ExtractedImage {
                data: Bytes::from_static(b"one raster"),
                image_index,
                ..Default::default()
            })
            .collect()
    }

    /// A registry of the built-in backends that only these tests read and none writes, so no test
    /// that changes the global registry can change what these tasks resolve to.
    fn builtin_registry() -> &'static crate::plugins::registry::OcrBackendRegistry {
        static REGISTRY: std::sync::LazyLock<crate::plugins::registry::OcrBackendRegistry> =
            std::sync::LazyLock::new(crate::plugins::registry::OcrBackendRegistry::new);
        &REGISTRY
    }

    /// The pending tasks, with the backend resolved in `registry` instead of the global one.
    fn tasks_in(
        registry: &crate::plugins::registry::OcrBackendRegistry,
        images: &[ExtractedImage],
        placed: &std::collections::HashMap<u32, f64>,
        ocr: &OcrConfig,
        config: &crate::core::config::ExtractionConfig,
    ) -> std::collections::VecDeque<PendingOcrTask> {
        build_pending_ocr_tasks(images, placed, ocr, config, &ResolvedOcrBackend::resolve(ocr, registry))
    }

    /// The indices each task reads and the `source_dpi` its config carries, in task order.
    fn task_dpis(images: &[ExtractedImage], placed: &[(u32, f64)], ocr: &OcrConfig) -> Vec<(Vec<usize>, Option<f64>)> {
        task_dpis_under(images, placed, ocr, &crate::core::config::ExtractionConfig::default())
    }

    fn task_dpis_under(
        images: &[ExtractedImage],
        placed: &[(u32, f64)],
        ocr: &OcrConfig,
        config: &crate::core::config::ExtractionConfig,
    ) -> Vec<(Vec<usize>, Option<f64>)> {
        task_dpis_in(builtin_registry(), images, placed, ocr, config)
    }

    fn task_dpi(task: &PendingOcrTask) -> (Vec<usize>, Option<f64>) {
        let dpi = crate::extraction::image::explicit_source_dpi_from_ocr_config(&task.config);
        (task.indices.clone(), dpi)
    }

    fn task_dpis_in(
        registry: &crate::plugins::registry::OcrBackendRegistry,
        images: &[ExtractedImage],
        placed: &[(u32, f64)],
        ocr: &OcrConfig,
        config: &crate::core::config::ExtractionConfig,
    ) -> Vec<(Vec<usize>, Option<f64>)> {
        let placed: std::collections::HashMap<u32, f64> = placed.iter().copied().collect();
        tasks_in(registry, images, &placed, ocr, config)
            .iter()
            .map(task_dpi)
            .collect()
    }

    /// One raster painted at two sizes is two pictures with two resolutions, so it is two reads.
    #[test]
    fn one_raster_placed_at_two_resolutions_makes_two_tasks() {
        let tasks = task_dpis(
            &copies_of_one_raster(),
            &[(0, 144.0), (1, 216.0)],
            &OcrConfig::default(),
        );
        assert_eq!(tasks, [(vec![0], Some(144.0)), (vec![1], Some(216.0)), (vec![2], None)]);
    }

    /// Two pictures with the same raster and the same placed resolution share one read.
    #[test]
    fn one_raster_placed_at_one_resolution_makes_one_task() {
        let tasks = task_dpis(
            &copies_of_one_raster(),
            &[(0, 144.0), (1, 144.0), (2, 144.0)],
            &OcrConfig::default(),
        );
        assert_eq!(tasks, [(vec![0, 1, 2], Some(144.0))]);
    }

    /// A picture with no placement keeps today's read: the config gets no `source_dpi`.
    #[test]
    fn a_picture_without_a_placement_gets_no_source_dpi() {
        let tasks = task_dpis(&copies_of_one_raster(), &[], &OcrConfig::default());
        assert_eq!(tasks, [(vec![0, 1, 2], None)]);
    }

    /// The placement fills a resolution the config does not state, and never replaces one it does.
    #[test]
    fn a_resolution_the_caller_states_wins_over_the_placement() {
        let stated = OcrConfig {
            backend_options: Some(serde_json::json!({ "source_dpi": 96.0, "use_cache": false })),
            ..Default::default()
        };
        let images = &copies_of_one_raster()[..1];
        assert_eq!(task_dpis(images, &[(0, 144.0)], &stated), [(vec![0], Some(96.0))]);
        let other = OcrConfig {
            backend_options: Some(serde_json::json!({ "use_cache": false })),
            ..Default::default()
        };
        let tasks = tasks_in(
            builtin_registry(),
            images,
            &[(0, 144.0)].into_iter().collect(),
            &other,
            &crate::core::config::ExtractionConfig::default(),
        );
        assert_eq!(tasks[0].config.call_context.source_dpi, Some(144.0));
        assert_eq!(
            tasks[0].config.backend_options,
            Some(serde_json::json!({ "use_cache": false }))
        );
    }

    /// A blank PNG raster, which implies the 72 ppi of a raster whose glyphs cannot be measured.
    fn blank_png(width: u32, height: u32) -> Bytes {
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(width, height, image::Rgb([255, 255, 255])))
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("encode PNG");
        Bytes::from(bytes)
    }

    fn placed_raster(width: u32, height: u32) -> [ExtractedImage; 1] {
        [ExtractedImage {
            data: blank_png(width, height),
            image_index: 0,
            ..Default::default()
        }]
    }

    /// A read that would normalize a picture to fewer pixels than it has takes no stamped resolution:
    /// the picture reads as a raster of unknown resolution does, which keeps the words of a large
    /// figure that the stamped read refuses or shrinks away.
    #[test]
    fn a_placed_picture_whose_read_would_shrink_it_gets_no_source_dpi() {
        let tasks = task_dpis(&placed_raster(5000, 2000), &[(0, 2000.0)], &OcrConfig::default());
        assert_eq!(tasks, [(vec![0], None)]);
    }

    /// The control: the same placement on a picture the read enlarges keeps its stamped resolution.
    #[test]
    fn a_placed_picture_whose_read_enlarges_it_keeps_its_source_dpi() {
        let tasks = task_dpis(&placed_raster(1000, 400), &[(0, 2000.0)], &OcrConfig::default());
        assert_eq!(tasks, [(vec![0], Some(72.0))]);
    }

    /// A raster whose pixel size is a standard page at a scan resolution states its own resolution,
    /// as a density tag does: the placement fills in only where the raster states none.
    #[test]
    fn a_placed_picture_whose_raster_states_a_resolution_gets_no_source_dpi() {
        let tasks = task_dpis(&placed_raster(3300, 2550), &[(0, 133.0)], &OcrConfig::default());
        assert_eq!(tasks, [(vec![0], None)]);
    }

    /// The control: a raster that states no resolution keeps the stamp.
    #[test]
    fn a_placed_picture_whose_raster_states_no_resolution_keeps_its_source_dpi() {
        let tasks = task_dpis(&placed_raster(1200, 900), &[(0, 133.0)], &OcrConfig::default());
        assert_eq!(tasks, [(vec![0], Some(72.0))]);
    }

    /// A PNG raster of one dark grey, which is not page-like and states no resolution.
    fn dark_png(width: u32, height: u32) -> Bytes {
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(width, height, image::Rgb([20, 20, 20])))
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("encode PNG");
        Bytes::from(bytes)
    }

    /// The read passes a dark raster that is not page-like through unchanged, so it never resizes it:
    /// a stamp cannot shrink it, and the picture keeps its stamp however large it is.
    #[test]
    fn a_large_dark_picture_that_the_read_passes_through_keeps_its_source_dpi() {
        let images = [ExtractedImage {
            data: dark_png(5000, 2000),
            image_index: 0,
            ..Default::default()
        }];
        let tasks = task_dpis(&images, &[(0, 2000.0)], &OcrConfig::default());
        assert_eq!(tasks, [(vec![0], Some(72.0))]);
    }

    /// The control: the same size on white paper is a page the read normalizes and shrinks, so it
    /// gets no stamp.
    #[test]
    fn a_large_page_like_picture_that_the_read_shrinks_gets_no_source_dpi() {
        let tasks = task_dpis(&placed_raster(5000, 2000), &[(0, 2000.0)], &OcrConfig::default());
        assert_eq!(tasks, [(vec![0], None)]);
    }

    /// The check asks the read's own preprocessing decision with the page's full-page-scan hint. A
    /// dark raster that the read passes through when the hint is false is a page it normalizes and
    /// shrinks when the hint is true, so the hint alone decides whether this picture gets a stamp.
    #[test]
    fn the_full_page_scan_hint_decides_whether_a_large_dark_picture_gets_a_source_dpi() {
        let images = [ExtractedImage {
            data: dark_png(5000, 2000),
            image_index: 0,
            ..Default::default()
        }];
        let with_hint = |hint: bool| OcrConfig {
            call_context: crate::core::config::OcrCallContext {
                known_full_page_scan: hint,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            task_dpis(&images, &[(0, 2000.0)], &with_hint(false)),
            [(vec![0], Some(72.0))]
        );
        assert_eq!(task_dpis(&images, &[(0, 2000.0)], &with_hint(true)), [(vec![0], None)]);
    }

    const PLACED_DPI_BACKEND_NAME: &str = "placed-dpi-custom-test-backend";

    struct PlacedDpiBackend(&'static str);

    impl Plugin for PlacedDpiBackend {
        fn name(&self) -> &str {
            self.0
        }

        fn version(&self) -> String {
            "1.0.0".to_string()
        }

        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }

        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[async_trait]
    impl OcrBackend for PlacedDpiBackend {
        async fn process_image(&self, _image_bytes: &[u8], _config: &OcrConfig) -> crate::Result<ExtractedDocument> {
            Ok(ExtractedDocument::default())
        }

        fn supports_language(&self, _lang: &str) -> bool {
            true
        }

        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn notebook_pictures_use_whole_image_psm_only_for_the_builtin_default() {
        let ocr = OcrConfig::default();
        let plugins =
            crate::plugins::set::PluginSet::with_only_ocr_backend(Arc::new(PlacedDpiBackend(PLACED_DPI_BACKEND_NAME)));
        plugins.ocr().write().register_defaults();
        let config = crate::core::config::ExtractionConfig::default().with_plugin_set(plugins.clone());
        let images = [ExtractedImage {
            data: Bytes::from(test_support::shaped_png()),
            format: Cow::Borrowed("png"),
            ..Default::default()
        }];
        let psm = |ocr: &OcrConfig, notebook_images| {
            let tasks = pending_ocr_tasks(&images, &Default::default(), ocr, &config, notebook_images);
            assert_eq!(tasks.len(), 1);
            tasks[0].config.tesseract_config.as_ref().and_then(|cfg| cfg.psm)
        };
        assert_eq!(psm(&ocr, false), None);
        assert_eq!(psm(&ocr, true), Some(11));
        assert!(ocr.tesseract_config.is_none());

        let explicit = OcrConfig {
            tesseract_config: Some(crate::types::TesseractConfig {
                psm: Some(3),
                ..Default::default()
            }),
            ..ocr.clone()
        };
        assert_eq!(psm(&explicit, true), Some(3));
        let vertical = OcrConfig {
            language: vec!["jpn_vert".into()],
            ..ocr.clone()
        };
        assert_eq!(psm(&vertical, true), Some(5));

        plugins
            .ocr()
            .write()
            .replace(Arc::new(PlacedDpiBackend("tesseract")))
            .expect("replace Tesseract with a custom backend");
        assert_eq!(psm(&ocr, true), None);
    }

    /// A backend that a caller registers does not run the built-in Tesseract preprocessing or density
    /// logic, so the new stamp suppression never removes its placed resolution: both rasters below
    /// lose the stamp on the built-in backend, and keep the glyph-bounded stamp on the custom one.
    #[test]
    fn a_custom_backend_keeps_its_source_dpi_where_the_builtin_backend_drops_it() {
        let mut registry = crate::plugins::registry::OcrBackendRegistry::new();
        registry
            .register(Arc::new(PlacedDpiBackend(PLACED_DPI_BACKEND_NAME)))
            .expect("register custom OCR backend");
        let on = |backend: &str| OcrConfig {
            backend: backend.to_string(),
            ..Default::default()
        };
        let run = |images: &[ExtractedImage], placed: &[(u32, f64)], backend: &str| {
            task_dpis_in(
                &registry,
                images,
                placed,
                &on(backend),
                &crate::core::config::ExtractionConfig::default(),
            )
        };
        let shrunk = placed_raster(5000, 2000);
        let states_density = placed_raster(3300, 2550);
        assert_eq!(run(&shrunk, &[(0, 2000.0)], "tesseract"), [(vec![0], None)]);
        assert_eq!(run(&states_density, &[(0, 133.0)], "tesseract"), [(vec![0], None)]);
        assert_eq!(
            run(&shrunk, &[(0, 2000.0)], PLACED_DPI_BACKEND_NAME),
            [(vec![0], Some(72.0))]
        );
        assert_eq!(
            run(&states_density, &[(0, 133.0)], PLACED_DPI_BACKEND_NAME),
            [(vec![0], Some(72.0))]
        );
    }

    /// The suppression is for the built-in Tesseract backend alone, which the registry's identity check
    /// tells apart from a backend that a caller registers under the same name `tesseract`. The raster
    /// loses its stamp on the built-in backend and keeps it on the replacement.
    #[test]
    fn a_backend_registered_under_the_name_tesseract_keeps_its_source_dpi() {
        let mut registry = crate::plugins::registry::OcrBackendRegistry::new();
        let on_tesseract = OcrConfig {
            backend: "tesseract".to_string(),
            ..Default::default()
        };
        let shrunk = placed_raster(5000, 2000);
        let run = |registry: &crate::plugins::registry::OcrBackendRegistry| {
            task_dpis_in(
                registry,
                &shrunk,
                &[(0, 2000.0)],
                &on_tesseract,
                &crate::core::config::ExtractionConfig::default(),
            )
        };
        assert_eq!(run(&registry), [(vec![0], None)]);
        registry
            .replace(Arc::new(PlacedDpiBackend("tesseract")))
            .expect("register a replacement under the built-in name");
        assert_eq!(run(&registry), [(vec![0], Some(72.0))]);
    }

    /// The decision answers for the default `tesseract` config and for a backend name that a caller
    /// registers. The name is resolved in an owned registry and in a plugin set that only this test
    /// sees.
    #[cfg(pdf_ocr)]
    #[test]
    fn the_builtin_scope_follows_the_backend_name_in_an_owned_registry_and_in_a_plugin_set() {
        const CUSTOM: &str = "builtin-scope-custom-test-backend";
        let on = |backend: &str| OcrConfig {
            backend: backend.to_string(),
            ..Default::default()
        };
        let mut owned = crate::plugins::registry::OcrBackendRegistry::new();
        owned
            .register(Arc::new(PlacedDpiBackend(CUSTOM)))
            .expect("register a custom backend in the owned registry");
        let builtin = |ocr: &OcrConfig| ResolvedOcrBackend::resolve(ocr, &owned).is_builtin_tesseract();
        assert!(builtin(&OcrConfig::default()));
        assert!(builtin(&on("tesseract")));
        assert!(!builtin(&on(CUSTOM)));

        let shrunk = placed_raster(5000, 2000);
        let placed = std::collections::HashMap::from([(0, 2000.0)]);
        // The custom name and the built-in backends live in a set only this test sees.
        let plugins = crate::plugins::set::PluginSet::with_only_ocr_backend(Arc::new(PlacedDpiBackend(CUSTOM)));
        plugins.ocr().write().register_defaults();
        let config = crate::core::config::ExtractionConfig::default().with_plugin_set(plugins);
        let entry_dpis = |ocr: &OcrConfig| {
            pending_ocr_tasks(&shrunk, &placed, ocr, &config, false)
                .iter()
                .map(task_dpi)
                .collect::<Vec<_>>()
        };
        assert_eq!(entry_dpis(&OcrConfig::default()), [(vec![0], None)]);
        assert_eq!(entry_dpis(&on(CUSTOM)), [(vec![0], Some(72.0))]);
    }

    #[cfg(pdf_ocr)]
    const RECORDED_DPI_BACKEND_NAME: &str = "recorded-placed-dpi-test-backend";

    #[cfg(pdf_ocr)]
    struct RecordedDpiBackend(Arc<std::sync::Mutex<Option<Option<f64>>>>);

    #[cfg(pdf_ocr)]
    impl Plugin for RecordedDpiBackend {
        fn name(&self) -> &str {
            RECORDED_DPI_BACKEND_NAME
        }

        fn version(&self) -> String {
            "1.0.0".to_string()
        }

        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }

        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[cfg(pdf_ocr)]
    #[async_trait]
    impl OcrBackend for RecordedDpiBackend {
        async fn process_image(&self, _image_bytes: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let dpi = config
                .backend_options
                .as_ref()
                .and_then(|options| options.get("source_dpi"))
                .and_then(serde_json::Value::as_f64);
            *self.0.lock().unwrap() = Some(dpi);
            Ok(ExtractedDocument::default())
        }

        fn supports_language(&self, _lang: &str) -> bool {
            true
        }

        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
    }

    /// The public entry hands the placed resolution of each picture to the read: a registered custom
    /// backend receives the glyph-bounded stamp that the built-in backend would drop for this raster.
    #[cfg(pdf_ocr)]
    #[tokio::test]
    async fn the_entry_hands_a_custom_backend_the_placed_resolution_of_its_picture() {
        let seen = Arc::new(std::sync::Mutex::new(None));
        let backend = Arc::new(RecordedDpiBackend(Arc::clone(&seen)));
        let config = crate::core::config::ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: RECORDED_DPI_BACKEND_NAME.to_string(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let [image] = placed_raster(5000, 2000);
        let placed = std::collections::HashMap::from([(image.image_index, 2000.0)]);
        let mut warnings = Vec::new();

        // The backend lives in a set only this test sees, so no other test can clear it before the
        // read dispatches.
        let config = config.with_plugin_set(crate::plugins::set::PluginSet::with_only_ocr_backend(backend));
        process_images_with_ocr(
            vec![image].into(),
            &config,
            &placed,
            &mut warnings,
            None,
            &mut WordBoxes::default(),
        )
        .await
        .expect("embedded-image OCR must succeed");

        assert!(warnings.is_empty());
        assert_eq!(*seen.lock().unwrap(), Some(Some(72.0)));
    }

    /// The decision decodes the picture under the limits the read gets: the extraction limits when
    /// the caller sets them, the OCR config's own limits otherwise. A limit too small for the raster
    /// stops the decode, the picture keeps its placed resolution, and a large one lets the decision
    /// run and drop the stamp.
    #[test]
    fn the_stamp_decision_decodes_under_the_limits_of_the_read() {
        let limits = |max_content_size| crate::security::SecurityLimits {
            max_content_size,
            ..Default::default()
        };
        let ocr_with = |limits| OcrConfig {
            security_limits: limits,
            ..Default::default()
        };
        let extraction_with = |limits| crate::core::config::ExtractionConfig {
            security_limits: limits,
            ..Default::default()
        };
        let raster = placed_raster(5000, 2000);
        let placed = [(0, 2000.0)];
        let (small, large) = (limits(1_000_000), limits(500_000_000));
        let run = |ocr: &OcrConfig, config: &crate::core::config::ExtractionConfig| {
            task_dpis_under(&raster, &placed, ocr, config)
        };
        let none = extraction_with(None);
        // control: no limit anywhere, the default limits admit the raster and the stamp drops
        assert_eq!(run(&ocr_with(None), &none), [(vec![0], None)]);
        // the OCR config's limits apply when the extraction sets none
        assert_eq!(run(&ocr_with(Some(small.clone())), &none), [(vec![0], Some(2000.0))]);
        // the extraction limits apply when the caller sets them, and win over the OCR config's
        assert_eq!(
            run(&ocr_with(None), &extraction_with(Some(small.clone()))),
            [(vec![0], Some(2000.0))]
        );
        assert_eq!(
            run(&ocr_with(Some(large)), &extraction_with(Some(small.clone()))),
            [(vec![0], Some(2000.0))]
        );
        assert_eq!(
            run(&ocr_with(Some(small)), &extraction_with(Some(limits(500_000_000)))),
            [(vec![0], None)]
        );
    }

    /// An OCR config whose Tesseract preprocessing asks for `target_dpi`.
    fn ocr_with_target_dpi(target_dpi: i32) -> OcrConfig {
        OcrConfig {
            tesseract_config: Some(crate::types::TesseractConfig::default()),
            preprocessing: Some(crate::types::ImagePreprocessingConfig {
                target_dpi,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    /// The read runs in a backend that gets no extraction config, so it resizes with the default
    /// image settings. A cap the caller sets for the extraction does not shrink the read, and the
    /// decision to stamp must not see it: this raster is enlarged by the real read.
    #[test]
    fn a_placed_picture_keeps_its_source_dpi_whatever_image_cap_the_caller_sets() {
        let config = crate::core::config::ExtractionConfig {
            images: Some(crate::core::config::ImageExtractionConfig {
                max_image_dimension: Some(512),
                ..Default::default()
            }),
            ..Default::default()
        };
        let tasks = task_dpis_under(
            &placed_raster(1000, 400),
            &[(0, 2000.0)],
            &OcrConfig::default(),
            &config,
        );
        assert_eq!(tasks, [(vec![0], Some(72.0))]);
    }

    /// A raster read exactly at the target resolution is neither shrunk nor enlarged: it keeps the stamp.
    #[test]
    fn a_placed_picture_read_exactly_at_the_target_dpi_keeps_its_source_dpi() {
        let tasks = task_dpis(&placed_raster(1000, 400), &[(0, 2000.0)], &ocr_with_target_dpi(72));
        assert_eq!(tasks, [(vec![0], Some(72.0))]);
    }

    /// A raster one pixel high shrinks along its width only, when the read clamps it to the largest
    /// dimension: one shrunk axis is enough to drop the stamp.
    #[test]
    fn a_placed_picture_shrunk_along_one_axis_only_gets_no_source_dpi() {
        let ocr = OcrConfig::default();
        assert_eq!(
            task_dpis(&placed_raster(4097, 1), &[(0, 2000.0)], &ocr),
            [(vec![0], None)]
        );
        assert_eq!(
            task_dpis(&placed_raster(1, 4097), &[(0, 2000.0)], &ocr),
            [(vec![0], None)]
        );
    }

    /// A PNG raster of sparse 12 by 30 pixel black glyphs, whose glyph height the read measures.
    fn glyph_png(width: u32, height: u32) -> Bytes {
        let mut raster = image::RgbImage::from_pixel(width, height, image::Rgb([255, 255, 255]));
        for top in (10..height - 30).step_by(70) {
            for left in (10..width - 12).step_by(52) {
                for (x, y) in (0..12).flat_map(|dx| (0..30).map(move |dy| (left + dx, top + dy))) {
                    raster.put_pixel(x, y, image::Rgb([0, 0, 0]));
                }
            }
        }
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgb8(raster)
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("encode PNG");
        Bytes::from(bytes)
    }

    /// The glyphs of a raster set the resolution the read assumes for it, which depends on the
    /// target resolution of the Tesseract preprocessing: the same raster reads at a lower resolution
    /// under a lower target.
    #[test]
    fn a_placed_picture_takes_the_glyph_resolution_of_the_target_dpi_of_its_read() {
        let images = [ExtractedImage {
            data: glyph_png(1200, 900),
            image_index: 0,
            ..Default::default()
        }];
        let read_dpi = |target_dpi: i32| {
            let tasks = task_dpis(&images, &[(0, 600.0)], &ocr_with_target_dpi(target_dpi));
            tasks[0].1.expect("a stamped resolution")
        };
        assert!(
            (read_dpi(150) - 125.0).abs() < 1.0,
            "target 150 read at {}",
            read_dpi(150)
        );
        assert!(
            (read_dpi(300) - 250.0).abs() < 1.0,
            "target 300 read at {}",
            read_dpi(300)
        );
    }

    /// A backend that records the resolution of every read it serves, under the name it is
    /// registered by, so a test can tell apart two backends that share one name.
    #[cfg(pdf_ocr)]
    struct NamedRecordingBackend {
        name: &'static str,
        reads: Reads,
    }

    #[cfg(pdf_ocr)]
    impl Plugin for NamedRecordingBackend {
        fn name(&self) -> &str {
            self.name
        }

        fn version(&self) -> String {
            "1.0.0".to_string()
        }

        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }

        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[cfg(pdf_ocr)]
    #[async_trait]
    impl OcrBackend for NamedRecordingBackend {
        async fn process_image(&self, _image_bytes: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let dpi = crate::extraction::image::explicit_source_dpi_from_ocr_config(config);
            self.reads.lock().unwrap().push(dpi);
            Ok(ExtractedDocument::default())
        }

        fn supports_language(&self, _lang: &str) -> bool {
            true
        }

        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
    }

    #[cfg(pdf_ocr)]
    type Reads = Arc<std::sync::Mutex<Vec<Option<f64>>>>;

    #[cfg(pdf_ocr)]
    fn recording_backend(name: &'static str) -> (Arc<NamedRecordingBackend>, Reads) {
        let reads: Reads = Arc::default();
        let backend = Arc::new(NamedRecordingBackend {
            name,
            reads: Arc::clone(&reads),
        });
        (backend, reads)
    }

    /// Dispatch prepared tasks the way the entry does, and wait for every read to end.
    #[cfg(pdf_ocr)]
    async fn dispatch_prepared(tasks: std::collections::VecDeque<PendingOcrTask>) {
        let mut join_set: tokio::task::JoinSet<OcrTaskResult> = tokio::task::JoinSet::new();
        for task in tasks {
            spawn_ocr_task(&mut join_set, task, false);
        }
        while let Some(joined) = join_set.join_next().await {
            let (_indices, _read, _assembled) = joined.expect("OCR task must not panic");
        }
    }

    /// Answers each read by the resolution it is stamped with: the words of the large text at a
    /// high resolution, the words of the small labels at a low one. It records every stamp it
    /// served, and like a real engine it reports only the elements its config selects.
    #[cfg(pdf_ocr)]
    struct ByResolutionBackend {
        high: ExtractedDocument,
        /// `None` makes the low-resolution read fail.
        low: Option<ExtractedDocument>,
        reads: Reads,
    }

    #[cfg(pdf_ocr)]
    impl Plugin for ByResolutionBackend {
        fn name(&self) -> &str {
            "by-resolution-test-backend"
        }

        fn version(&self) -> String {
            "1.0.0".to_string()
        }

        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }

        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[cfg(pdf_ocr)]
    #[async_trait]
    impl OcrBackend for ByResolutionBackend {
        async fn process_image(&self, _image_bytes: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let dpi = config
                .backend_options
                .as_ref()
                .and_then(|options| options.get("source_dpi"))
                .and_then(serde_json::Value::as_f64);
            self.reads.lock().unwrap().push(dpi);
            let read = if dpi.is_some_and(|dpi| dpi < 100.0) {
                self.low.as_ref()
            } else {
                Some(&self.high)
            };
            let mut document = read.cloned().ok_or_else(|| crate::XbergError::Ocr {
                message: "the low-resolution read fails".to_string(),
                source: None,
            })?;
            config.apply_public_element_policy(&mut document);
            Ok(document)
        }

        fn supports_language(&self, _lang: &str) -> bool {
            true
        }

        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
    }

    /// A word the engine read with confidence `recognition` in the box `[left, top, width, height]`.
    #[cfg(pdf_ocr)]
    fn word(text: &str, recognition: f64, [left, top, width, height]: [u32; 4]) -> crate::types::OcrElement {
        crate::types::OcrElement {
            text: text.to_string(),
            level: crate::types::OcrElementLevel::Word,
            geometry: crate::types::OcrBoundingGeometry::Rectangle {
                left,
                top,
                width,
                height,
            },
            confidence: crate::types::OcrConfidence {
                detection: None,
                recognition,
            },
            ..Default::default()
        }
    }

    /// A read with the text `content` and the elements `words`, whose boxes are in a raster of `frame` pixels.
    #[cfg(pdf_ocr)]
    fn read_of(content: &str, words: Vec<crate::types::OcrElement>, frame: (u32, u32)) -> ExtractedDocument {
        use crate::ocr_metadata_keys::{
            OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY,
        };
        let mut document = ExtractedDocument {
            content: content.to_string(),
            ocr_elements: words,
            ..Default::default()
        };
        for (key, size) in [
            (OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY, frame.0),
            (OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, frame.1),
        ] {
            document.metadata.additional.insert(Cow::Borrowed(key), size.into());
        }
        document
    }

    /// The read of the large words, in a raster of 900 x 600 pixels.
    #[cfg(pdf_ocr)]
    fn large_words_read() -> ExtractedDocument {
        let words = vec![
            word("SCHEMATIC", 0.9, [20, 40, 200, 30]),
            word("START", 0.9, [20, 100, 90, 30]),
            word("STOP", 0.9, [120, 100, 80, 30]),
        ];
        read_of("SCHEMATIC\nSTART STOP", words, (900, 600))
    }

    /// The read of the small labels, in a raster four times as large. The strokes of a diagram come
    /// back as letters the engine is unsure of.
    #[cfg(pdf_ocr)]
    fn small_labels_read() -> ExtractedDocument {
        let words = vec![
            word("START", 0.9, [80, 400, 360, 120]),
            word("STOP", 0.9, [480, 400, 320, 120]),
            word("PROTECTION", 0.8, [80, 1200, 400, 40]),
            word("ACTIVE", 0.8, [500, 1200, 240, 40]),
            word("GLYPH", 0.1, [80, 2000, 40, 40]),
            word("NOISE", 0.2, [160, 2000, 40, 40]),
        ];
        read_of("START STOP\nPROTECTION ACTIVE\nGLYPH NOISE", words, (3600, 2400))
    }

    /// What the reads of one placed picture gave: the published result, the stamps the backend
    /// served in ascending order, and whether the extraction that holds the read may be cached.
    #[cfg(pdf_ocr)]
    struct PlacedRead {
        document: crate::Result<ExtractedDocument>,
        stamps: Vec<Option<f64>>,
        cacheable: bool,
    }

    /// Read `picture`, placed at `placed_dpi`, with a backend that answers `high` and `low`.
    #[cfg(pdf_ocr)]
    async fn read_placed(
        picture: Vec<u8>,
        placed_dpi: f64,
        ocr: OcrConfig,
        high: ExtractedDocument,
        low: Option<ExtractedDocument>,
    ) -> PlacedRead {
        let reads: Reads = Arc::default();
        let backend = Arc::new(ByResolutionBackend {
            high,
            low,
            reads: Arc::clone(&reads),
        });
        let ocr = OcrConfig {
            backend: "by-resolution-test-backend".to_string(),
            ..ocr
        };
        let images = [ExtractedImage {
            data: Bytes::from(picture),
            image_index: 0,
            ..Default::default()
        }];
        let placed = std::collections::HashMap::from([(0, placed_dpi)]);
        let config = crate::core::config::ExtractionConfig::default()
            .with_plugin_set(crate::plugins::set::PluginSet::with_only_ocr_backend(backend));
        let (document, cacheable) = crate::core::extractor::cacheability::scope(async {
            let tasks = pending_ocr_tasks(&images, &placed, &ocr, &config, false);
            let mut join_set: tokio::task::JoinSet<OcrTaskResult> = tokio::task::JoinSet::new();
            for task in tasks {
                spawn_ocr_task(&mut join_set, task, false);
            }
            let (_indices, mut read, _assembled) = join_set.join_next().await.unwrap().expect("task must not panic");
            if let Ok(document) = &mut read {
                ocr.apply_public_element_policy(document);
            }
            (read, crate::core::extractor::cacheability::is_cacheable())
        })
        .await;
        let mut stamps = reads.lock().unwrap().clone();
        stamps.sort_by(|a, b| a.partial_cmp(b).unwrap());
        PlacedRead {
            document,
            stamps,
            cacheable,
        }
    }

    /// The text of the picture placed at 300 ppi, the stamps, and whether the read may be cached.
    #[cfg(pdf_ocr)]
    async fn read_placed_picture(
        small: u32,
        small_count: u32,
        fail_low: bool,
    ) -> (crate::Result<String>, Vec<Option<f64>>, bool) {
        let picture = text_sizes_png((900, 600), 255, small, small_count);
        let low = (!fail_low).then(small_labels_read);
        let read = read_placed(picture, 300.0, OcrConfig::default(), large_words_read(), low).await;
        (
            read.document.map(|document| document.content),
            read.stamps,
            read.cacheable,
        )
    }

    /// The published result of a picture with two text sizes whose reads answer `high` and `low`.
    #[cfg(pdf_ocr)]
    async fn joined_reads(
        elements: Option<crate::types::OcrElementConfig>,
        high: ExtractedDocument,
        low: ExtractedDocument,
    ) -> ExtractedDocument {
        let ocr = OcrConfig {
            element_config: elements,
            ..Default::default()
        };
        let picture = text_sizes_png((900, 600), 255, 8, 12);
        let read = read_placed(picture, 300.0, ocr, high, Some(low)).await;
        assert_eq!(read.stamps.len(), 2, "two reads, got {:?}", read.stamps);
        read.document.expect("both reads succeed")
    }

    #[cfg(pdf_ocr)]
    fn elements_from(min_level: crate::types::OcrElementLevel) -> Option<crate::types::OcrElementConfig> {
        Some(crate::types::OcrElementConfig {
            include_elements: true,
            min_level,
            ..Default::default()
        })
    }

    /// The text of an element, and its left, top, width and height.
    #[cfg(pdf_ocr)]
    type TextBox<'a> = (&'a str, (u32, u32, u32, u32));

    /// The text and box of every element of `level`.
    #[cfg(pdf_ocr)]
    fn boxes_of(document: &ExtractedDocument, level: crate::types::OcrElementLevel) -> Vec<TextBox<'_>> {
        document
            .ocr_elements
            .iter()
            .filter(|element| element.level == level)
            .map(|element| (element.text.as_str(), element.geometry.to_aabb()))
            .collect()
    }

    /// A picture with large words and small labels is read at both resolutions, and the words of
    /// the labels the first read lacks are added in place. The words the engine read with low
    /// confidence in the second read stay out.
    #[cfg(pdf_ocr)]
    #[tokio::test]
    async fn a_picture_with_two_text_sizes_keeps_the_words_of_both_reads() {
        let (content, stamps, cacheable) = read_placed_picture(8, 12, false).await;
        assert_eq!(stamps.len(), 2, "two reads, got {stamps:?}");
        assert!(cacheable, "two complete reads leave the extraction cacheable");
        assert_eq!(content.unwrap(), "SCHEMATIC\nSTART STOP\nPROTECTION ACTIVE");
    }

    /// The control: a picture with one text size is read once, and its text is the backend's.
    #[cfg(pdf_ocr)]
    #[tokio::test]
    async fn a_picture_with_one_text_size_keeps_the_text_of_its_one_read() {
        let (content, stamps, _cacheable) = read_placed_picture(33, 0, false).await;
        assert_eq!(stamps.len(), 1, "one read, got {stamps:?}");
        assert_eq!(content.unwrap(), "SCHEMATIC\nSTART STOP");
    }

    /// A second read that fails leaves the first read whole and keeps the extraction out of the cache.
    #[cfg(pdf_ocr)]
    #[tokio::test]
    async fn a_failed_second_read_leaves_the_first_read_whole() {
        let (content, stamps, cacheable) = read_placed_picture(8, 12, true).await;
        assert_eq!(stamps.len(), 2, "the second read ran, got {stamps:?}");
        assert!(!cacheable, "a text that lacks the second read is not the complete one");
        assert_eq!(content.unwrap(), "SCHEMATIC\nSTART STOP");
    }

    #[cfg(pdf_ocr)]
    #[tokio::test]
    async fn optional_retry_failure_of_the_second_resolution_read_is_reported() {
        let picture = text_sizes_png((900, 600), 255, 8, 12);
        let read = read_placed(picture, 300.0, OcrConfig::default(), large_words_read(), None).await;

        let warnings = read.document.expect("the first read stands").processing_warnings;
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].source, "ocr");
        assert_eq!(
            warnings[0].message,
            "Optional OCR retry (second resolution) failed (ocr); kept the first read."
        );
    }

    /// A resolution the caller states goes to every read, so a second read would repeat the first.
    #[cfg(pdf_ocr)]
    #[tokio::test]
    async fn a_picture_is_read_once_when_the_caller_states_a_resolution() {
        // The last value is no object, so no resolution can be added to it.
        for (options, stamp) in [
            (serde_json::json!({"source_dpi": 150.0}), Some(150.0)),
            (serde_json::json!(["not", "options"]), None),
        ] {
            let ocr = OcrConfig {
                backend_options: Some(options.clone()),
                ..Default::default()
            };
            let picture = text_sizes_png((900, 600), 255, 8, 12);
            let read = read_placed(picture, 300.0, ocr, large_words_read(), Some(small_labels_read())).await;
            assert_eq!(read.stamps, [stamp], "one read with {options}");
            assert_eq!(read.document.unwrap().content, "SCHEMATIC\nSTART STOP");
        }
    }

    /// Two resolutions less than 50 ppi apart still make two reads.
    #[cfg(pdf_ocr)]
    #[tokio::test]
    async fn a_picture_placed_near_the_resolution_of_its_labels_is_read_twice() {
        let picture = text_sizes_png((900, 600), 255, 8, 12);
        let (high, low) = (large_words_read(), Some(small_labels_read()));
        let read = read_placed(picture, 100.0, OcrConfig::default(), high, low).await;
        assert_eq!(read.stamps, [Some(72.0), Some(100.0)]);
    }

    /// The words the second read adds to the text are also elements, with their boxes in the
    /// raster of the first read. A word that stays out of the text stays out of the elements.
    #[cfg(pdf_ocr)]
    #[tokio::test]
    async fn the_words_of_the_second_read_reach_the_text_and_the_elements() {
        use crate::types::OcrElementLevel::{Line, Word};
        let read = joined_reads(elements_from(Word), large_words_read(), small_labels_read()).await;
        assert_eq!(read.content, "SCHEMATIC\nSTART STOP\nPROTECTION ACTIVE");
        assert_eq!(
            boxes_of(&read, Word),
            [
                ("SCHEMATIC", (20, 40, 200, 30)),
                ("START", (20, 100, 90, 30)),
                ("STOP", (120, 100, 80, 30)),
                ("PROTECTION", (20, 300, 100, 10)),
                ("ACTIVE", (125, 300, 60, 10)),
            ]
        );
        assert_eq!(boxes_of(&read, Line), [("PROTECTION ACTIVE", (20, 300, 165, 10))]);
    }

    /// Lines are the default element level: the added words reach a caller who asks for lines only.
    #[cfg(pdf_ocr)]
    #[tokio::test]
    async fn the_words_of_the_second_read_reach_a_caller_who_asks_for_lines() {
        use crate::types::OcrElementLevel::{Line, Word};
        let read = joined_reads(elements_from(Line), large_words_read(), small_labels_read()).await;
        assert!(boxes_of(&read, Word).is_empty());
        assert_eq!(boxes_of(&read, Line), [("PROTECTION ACTIVE", (20, 300, 165, 10))]);
    }

    /// The second read asks for elements for its own use: a caller who asks for none gets none.
    #[cfg(pdf_ocr)]
    #[tokio::test]
    async fn the_second_read_adds_no_elements_for_a_caller_who_asks_for_none() {
        let read = joined_reads(None, large_words_read(), small_labels_read()).await;
        assert_eq!(read.content, "SCHEMATIC\nSTART STOP\nPROTECTION ACTIVE");
        assert!(read.ocr_elements.is_empty());
    }

    /// The bytes of the first read stay as they are, and an added line ends like its lines do.
    #[cfg(pdf_ocr)]
    #[tokio::test]
    async fn the_second_read_keeps_the_line_ends_of_the_first() {
        for (first, joined) in [
            ("SCHEMATIC\nSTART STOP\n", "SCHEMATIC\nSTART STOP\nPROTECTION ACTIVE\n"),
            (
                "SCHEMATIC\r\nSTART STOP\r\n\r\nEND\r\n",
                "SCHEMATIC\r\nSTART STOP\r\nPROTECTION ACTIVE\r\n\r\nEND\r\n",
            ),
        ] {
            let high = ExtractedDocument {
                content: first.to_string(),
                ..large_words_read()
            };
            assert_eq!(joined_reads(None, high, small_labels_read()).await.content, joined);
        }
    }

    /// The engine is sure of the first `VALVE` and `START` and unsure of the last word. That word joins,
    /// also over `SCHEMATIC`, unless the first read holds the same word at its place.
    #[cfg(pdf_ocr)]
    #[tokio::test]
    async fn an_unsure_repeat_of_a_label_joins_unless_the_first_read_holds_the_label_there() {
        use crate::types::OcrElementLevel::Word;
        for (repeat, top, joined, tops) in [
            ("VALVE", 1200, "VALVE\nSCHEMATIC\nSTART STOP\nVALVE", vec![10, 300]),
            ("VALVE", 160, "VALVE\nSCHEMATIC\nSTART STOP\nVALVE", vec![10, 40]),
            ("START", 440, "VALVE\nSCHEMATIC\nSTART STOP", vec![10]),
        ] {
            let words = vec![
                word("VALVE", 0.9, [80, 40, 200, 40]),
                word("START", 0.9, [80, 400, 360, 120]),
                word("STOP", 0.9, [480, 400, 320, 120]),
                word(repeat, 0.1, [80, top, 200, 40]),
            ];
            let low = read_of(&format!("VALVE\nSTART STOP\n{repeat}"), words, (3600, 2400));
            let read = joined_reads(elements_from(Word), large_words_read(), low).await;
            assert_eq!(read.content, joined);
            let valves: Vec<_> = boxes_of(&read, Word)
                .into_iter()
                .filter(|(text, _)| *text == "VALVE")
                .collect();
            let expected: Vec<_> = tops.into_iter().map(|top| ("VALVE", (20, top, 50, 10))).collect();
            assert_eq!(valves, expected);
        }
    }

    /// The picture shows `START` twice. The first read holds one of them, and the second read is
    /// unsure of that one and sure of the other: the other joins, whatever elements the caller wants.
    #[cfg(pdf_ocr)]
    #[tokio::test]
    async fn a_label_joins_when_the_engine_is_unsure_only_of_the_one_the_first_read_holds() {
        for elements in [None, elements_from(crate::types::OcrElementLevel::Line)] {
            let words = vec![
                word("START", 0.1, [80, 400, 360, 120]),
                word("STOP", 0.9, [480, 400, 320, 120]),
                word("START", 0.9, [80, 1200, 200, 40]),
            ];
            let low = read_of("START STOP\nSTART", words, (3600, 2400));
            let read = joined_reads(elements, large_words_read(), low).await;
            assert_eq!(read.content, "SCHEMATIC\nSTART STOP\nSTART");
        }
    }

    /// The read runs on the backend the tasks were prepared with: a backend that replaces the
    /// registry entry of the same name after preparation serves no read of those tasks.
    #[cfg(pdf_ocr)]
    #[tokio::test]
    async fn a_backend_registered_after_the_tasks_are_prepared_serves_none_of_their_reads() {
        const NAME: &str = "replaced-after-preparation-test-backend";
        let (prepared, prepared_reads) = recording_backend(NAME);
        let (replacement, replacement_reads) = recording_backend(NAME);
        let ocr = OcrConfig {
            backend: NAME.to_string(),
            ..Default::default()
        };
        let placed = std::collections::HashMap::from([(0, 2000.0)]);
        let images = placed_raster(5000, 2000);
        let plugins = crate::plugins::set::PluginSet::with_only_ocr_backend(prepared);
        let config = crate::core::config::ExtractionConfig::default().with_plugin_set(plugins.clone());
        let tasks = pending_ocr_tasks(&images, &placed, &ocr, &config, false);
        plugins
            .ocr()
            .write()
            .replace(replacement)
            .expect("replace the registry entry after preparation");
        dispatch_prepared(tasks).await;
        assert_eq!(
            *replacement_reads.lock().unwrap(),
            Vec::<Option<f64>>::new(),
            "a backend registered after preparation served a prepared read"
        );
        assert_eq!(*prepared_reads.lock().unwrap(), [Some(72.0)]);
    }

    /// A custom backend that replaces the built-in Tesseract entry after the tasks were prepared
    /// for the built-in backend never reads under the built-in backend's resolution policy.
    #[cfg(pdf_ocr)]
    #[tokio::test]
    async fn a_custom_backend_registered_over_the_builtin_after_preparation_reads_nothing() {
        let (placeholder, _) = recording_backend("acceptance-placeholder-test-backend");
        let (replacement, replacement_reads) = recording_backend("tesseract");
        let placed = std::collections::HashMap::from([(0, 2000.0)]);
        let images = placed_raster(5000, 2000);
        let plugins = crate::plugins::set::PluginSet::with_only_ocr_backend(placeholder);
        plugins.ocr().write().register_defaults();
        let config = crate::core::config::ExtractionConfig::default().with_plugin_set(plugins.clone());
        let tasks = pending_ocr_tasks(&images, &placed, &OcrConfig::default(), &config, false);
        // control: the tasks were prepared for the built-in backend, which drops this stamp
        assert_eq!(tasks.iter().map(task_dpi).collect::<Vec<_>>(), [(vec![0], None)]);
        plugins
            .ocr()
            .write()
            .replace(replacement)
            .expect("replace the built-in entry after preparation");
        dispatch_prepared(tasks).await;
        assert_eq!(
            *replacement_reads.lock().unwrap(),
            Vec::<Option<f64>>::new(),
            "a custom backend read under the built-in backend's resolution policy"
        );
    }

    /// The PDF gap read runs on the backend its stock-backend check resolved: a custom backend that
    /// replaces the built-in Tesseract entry between that check and the read serves no read, and the
    /// built-in backend reads the picture.
    #[cfg(all(feature = "pdf", feature = "ocr-pipeline", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn a_custom_backend_registered_over_the_builtin_after_the_gap_check_serves_no_gap_read() {
        let (placeholder, _) = recording_backend("gap-placeholder-test-backend");
        let (replacement, replacement_reads) = recording_backend("tesseract");
        let config = crate::core::config::ExtractionConfig {
            ocr: Some(OcrConfig::default()),
            ..Default::default()
        };
        let [image] = placed_raster(400, 200);
        let placement = pdf_gap::Placement::new(&image, 1, (400, 200), 72.0, &Default::default())
            .expect("a placement the recovery read enlarges");
        let mut warnings = Vec::new();
        let plugins = crate::plugins::set::PluginSet::with_only_ocr_backend(placeholder);
        plugins.ocr().write().register_defaults();
        let config = config.with_plugin_set(plugins.clone());
        let backend = pdf_gap::stock_backend(&config).expect("the built-in backend passes the stock check");
        plugins
            .ocr()
            .write()
            .replace(replacement)
            .expect("replace the built-in entry after the stock check");
        let (image, _addition) = pdf_gap::process(
            image,
            placement,
            backend,
            &config,
            "",
            &mut WordBoxes::default(),
            &mut warnings,
        )
        .await
        .expect("the gap read runs on the backend the stock check resolved");
        assert_eq!(
            *replacement_reads.lock().unwrap(),
            Vec::<Option<f64>>::new(),
            "a backend registered after the stock check served a gap read"
        );
        assert!(warnings.is_empty(), "the gap read warned: {warnings:?}");
        assert!(image.ocr_result.is_some(), "the built-in backend served no gap read");
    }

    /// A backend name that resolves to no backend fails each picture's read with one warning that
    /// names the backend, as before the backend was resolved once for the whole batch.
    #[cfg(pdf_ocr)]
    #[tokio::test]
    async fn an_unregistered_backend_name_fails_each_picture_with_one_warning() {
        const MISSING: &str = "unregistered-name-test-backend";
        let (placeholder, placeholder_reads) = recording_backend("unregistered-placeholder-test-backend");
        let config = crate::core::config::ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: MISSING.to_string(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let images = ["first picture", "second picture"]
            .into_iter()
            .enumerate()
            .map(|(image_index, data)| ExtractedImage {
                data: Bytes::from_static(data.as_bytes()),
                image_index: image_index as u32,
                ..Default::default()
            })
            .collect::<Vec<_>>();
        let mut warnings = Vec::new();
        let config = config.with_plugin_set(crate::plugins::set::PluginSet::with_only_ocr_backend(placeholder));
        let images = process_images_with_ocr(
            images.into(),
            &config,
            &Default::default(),
            &mut warnings,
            None,
            &mut WordBoxes::default(),
        )
        .await
        .expect("a missing backend fails the reads, not the extraction");

        assert!(images.iter().all(|image| image.ocr_result.is_none()));
        assert!(placeholder_reads.lock().unwrap().is_empty());
        // The reads finish in any order, so the warnings are compared in image order.
        let mut messages: Vec<&str> = warnings.iter().map(|warning| warning.message.as_ref()).collect();
        messages.sort_unstable();
        assert_eq!(messages.len(), 2, "{messages:?}");
        for (index, message) in messages.iter().enumerate() {
            assert!(
                message.starts_with(&format!("Image {index} OCR failed: "))
                    && message.contains(&format!("OCR backend '{MISSING}' not found: ")),
                "{message}"
            );
        }
    }
}
