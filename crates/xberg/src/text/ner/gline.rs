//! `xberg-gliner` ONNX backend for named-entity recognition.
//!
//! Runs span-mode [GLiNER](https://huggingface.co/gliner-community) models
//! exported to ONNX and published under `xberg-io/gliner-models`. The source
//! model lineage is `gliner-community`; xberg consumes only the checked ONNX
//! runtime artifacts and tokenizer files.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use xberg_gliner::{Gliner, Parameters, RuntimeConfig, SessionHook, TextInput};

use crate::Result;
use crate::core::config::AccelerationConfig;
use crate::inference::options::OnnxAccelerationCacheKey;
use crate::models::engine_cache::{DEFAULT_RESIDENT_ENGINES, EngineCache};
use crate::models::{ModelFamily, ModelManifestEntry};
use crate::types::entity::{Entity, EntityCategory};

use super::backend::NerBackend;
use super::current_cancel;
use super::offsets::{self, checked_offset_to_u32};

/// Hugging Face repository that stores xberg-managed GLiNER ONNX exports.
pub const GLINER_MODELS_REPO: &str = "xberg-io/gliner-models";

/// Immutable Hugging Face revision containing the verified GLiNER artifacts.
pub const GLINER_MODELS_REVISION: &str = "afb0faaa3c8e7d0de7796bd37e625026ff635fe0";

/// SHA-256 manifest pinning every hosted GLiNER model/tokenizer file, checked in as the
/// single source of truth. Trust attaches to the manifest, not the host — a changed or
/// tampered upstream file fails verification instead of feeding wrong weights into
/// inference.
pub(crate) const GLINER_SHA256_MANIFEST: &str = include_str!("gliner-models.sha256");

/// Default xberg GLiNER model alias.
pub const DEFAULT_MODEL_NAME: &str = "balanced";

/// Backwards-compatible constant for code that described the old default as a repository.
pub const DEFAULT_MODEL_REPO: &str = GLINER_MODELS_REPO;

/// Canonical GLiNER model ids xberg knows how to download.
///
/// Used by `xberg cache warm --all-ner-models` to pre-fetch the supported fleet.
pub const KNOWN_MODELS: &[&str] = &["gliner_small-v2.5", "gliner_medium-v2.5", "gliner_large-v2.5"];

/// Default entity labels used when the caller supplies an empty `categories` slice.
const DEFAULT_LABELS: &[&str] = &["person", "organization", "location", "date", "email"];

/// Number of windows submitted to one GLiNER inference call.
///
/// Must stay at or below `xberg_gliner`'s own batch cap (32). Kept well under it
/// so a long document's windows are processed in bounded-memory groups instead
/// of one enormous padded batch.
const WINDOW_BATCH_SIZE: usize = 8;

static BACKEND_CACHE: LazyLock<EngineCache<GlineBackendCacheKey, GlineBackend>> =
    LazyLock::new(|| EngineCache::bounded(DEFAULT_RESIDENT_ENGINES));

#[derive(Debug, Clone, Copy)]
struct GlinerModelDefinition {
    id: &'static str,
    aliases: &'static [&'static str],
    upstream_repo: &'static str,
    model_file: &'static str,
    model_size_bytes: u64,
    tokenizer_file: &'static str,
    tokenizer_size_bytes: u64,
}

// Sizes reported by Hugging Face's expanded recursive tree metadata for
// `xberg-io/gliner-models` at `GLINER_MODELS_REVISION`. ~keep
const GLINER_MODELS: &[GlinerModelDefinition] = &[
    GlinerModelDefinition {
        id: "gliner_small-v2.5",
        aliases: &["fast"],
        upstream_repo: "gliner-community/gliner_small-v2.5",
        model_file: "models/gliner_small-v2.5/span/fp32/model.onnx",
        model_size_bytes: 664_780_382,
        tokenizer_file: "models/gliner_small-v2.5/span/fp32/tokenizer.json",
        tokenizer_size_bytes: 8_649_232,
    },
    GlinerModelDefinition {
        id: "gliner_medium-v2.5",
        aliases: &["balanced", "multilingual"],
        upstream_repo: "gliner-community/gliner_medium-v2.5",
        model_file: "models/gliner_medium-v2.5/span/fp32/model.onnx",
        model_size_bytes: 835_514_666,
        tokenizer_file: "models/gliner_medium-v2.5/span/fp32/tokenizer.json",
        tokenizer_size_bytes: 8_649_232,
    },
    GlinerModelDefinition {
        id: "gliner_large-v2.5",
        aliases: &["quality"],
        upstream_repo: "gliner-community/gliner_large-v2.5",
        model_file: "models/gliner_large-v2.5/span/fp32/model.onnx",
        model_size_bytes: 1_840_548_694,
        tokenizer_file: "models/gliner_large-v2.5/span/fp32/tokenizer.json",
        tokenizer_size_bytes: 8_649_232,
    },
];

#[derive(Debug, Clone)]
struct GlinerModelFiles {
    definition: GlinerModelDefinition,
    model_path: PathBuf,
    tokenizer_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct GlineBackendCacheKey {
    model_id: String,
    cache_root: String,
    thread_budget: usize,
    acceleration: OnnxAccelerationCacheKey,
}

/// Eagerly fetch a GLiNER model (ONNX + tokenizer) into the Hugging Face cache.
///
/// `name` must be a supported xberg GLiNER model alias or catalog id. Runtime
/// artifacts are downloaded from `xberg-io/gliner-models` at an immutable
/// revision. `cache_dir`, when provided, overrides the Hugging Face cache root.
pub fn download_model(name: &str, cache_dir: Option<PathBuf>) -> Result<PathBuf> {
    Ok(ensure_model(name, cache_dir)?.model_path)
}

/// Whether the model and tokenizer of `name`, or of the default model, are cached. Reads no
/// network.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn model_cached(name: Option<&str>, cache_dir: Option<&std::path::Path>) -> Result<bool> {
    let definition = resolve_model(&requested_model_name(name)?)?;
    crate::models::download::hf_files_cached(
        GLINER_MODELS_REPO,
        &[definition.model_file, definition.tokenizer_file],
        Some(GLINER_MODELS_REVISION),
        cache_dir,
    )
    .map_err(|error| gliner_download_error(definition, "cache entry", &error))
}

fn ensure_model(name: &str, cache_dir: Option<PathBuf>) -> Result<GlinerModelFiles> {
    let definition = resolve_model(name)?;
    let checksums = load_gliner_checksums()?;
    let model_sha256 = required_checksum(&checksums, definition.model_file)?;
    let tokenizer_sha256 = required_checksum(&checksums, definition.tokenizer_file)?;
    let model_path = crate::models::download::hf_resolve_file(
        GLINER_MODELS_REPO,
        definition.model_file,
        Some(GLINER_MODELS_REVISION),
        cache_dir.as_deref(),
        Some(model_sha256),
    )
    .map_err(|error| gliner_download_error(definition, "model", &error))?;
    let tokenizer_path = crate::models::download::hf_resolve_file(
        GLINER_MODELS_REPO,
        definition.tokenizer_file,
        Some(GLINER_MODELS_REVISION),
        cache_dir.as_deref(),
        Some(tokenizer_sha256),
    )
    .map_err(|error| gliner_download_error(definition, "tokenizer", &error))?;

    tracing::info!(
        model = definition.id,
        upstream = definition.upstream_repo,
        model_path = %model_path.display(),
        tokenizer_path = %tokenizer_path.display(),
        "xberg-gliner model downloaded"
    );

    Ok(GlinerModelFiles {
        definition,
        model_path,
        tokenizer_path,
    })
}

fn gliner_download_error(
    definition: GlinerModelDefinition,
    artifact: &str,
    error: &dyn std::fmt::Display,
) -> crate::XbergError {
    crate::XbergError::model_load(
        "ner-gliner",
        format!(
            "Failed to resolve GLiNER {artifact} '{}' from {}@{}: {error}",
            definition.id, GLINER_MODELS_REPO, GLINER_MODELS_REVISION
        ),
    )
}

/// Returns the GLiNER files expected by `xberg cache manifest`.
#[cfg_attr(alef, alef(skip))]
pub fn manifest() -> Vec<ModelManifestEntry> {
    let checksums = load_gliner_checksums().expect("vendored GLiNER checksum manifest must be valid");
    let mut entries = Vec::new();

    for definition in GLINER_MODELS {
        let files = [
            (definition.model_file, definition.model_size_bytes),
            (definition.tokenizer_file, definition.tokenizer_size_bytes),
        ];
        for (file, size_bytes) in files {
            entries.push(ModelManifestEntry {
                family: ModelFamily::Gliner,
                repo: GLINER_MODELS_REPO.to_string(),
                revision: GLINER_MODELS_REVISION.to_string(),
                relative_path: file.to_string(),
                sha256: required_checksum(&checksums, file)
                    .expect("declared GLiNER artifact must have a checksum")
                    .to_string(),
                size_bytes,
                source_url: format!(
                    "https://huggingface.co/{GLINER_MODELS_REPO}/resolve/{GLINER_MODELS_REVISION}/{file}"
                ),
            });
        }
    }
    entries
}

fn load_gliner_checksums() -> Result<HashMap<String, String>> {
    parse_checksums(GLINER_SHA256_MANIFEST)
}

fn parse_checksums(content: &str) -> Result<HashMap<String, String>> {
    let entries = crate::models::download::parse_sha256_manifest(content)
        .map_err(|e| crate::XbergError::validation(format!("Invalid GLiNER checksums file: {e}")))?;
    Ok(entries.into_iter().collect())
}

fn required_checksum<'a>(checksums: &'a HashMap<String, String>, path: &str) -> Result<&'a str> {
    checksums.get(path).map(String::as_str).ok_or_else(|| {
        crate::XbergError::validation(format!(
            "GLiNER checksums file does not include required artifact '{path}'"
        ))
    })
}

fn resolve_model(name: &str) -> Result<GlinerModelDefinition> {
    let requested = name.trim();
    if requested.is_empty() {
        return Err(crate::XbergError::validation("GLiNER model name must not be empty"));
    }

    GLINER_MODELS
        .iter()
        .copied()
        .find(|definition| definition.id == requested || definition.aliases.contains(&requested))
        .ok_or_else(|| {
            crate::XbergError::validation(format!(
                "Unknown GLiNER model '{requested}'. Available models: {}",
                available_model_names().join(", ")
            ))
        })
}

fn requested_model_name(model_name: Option<&str>) -> Result<String> {
    let requested = model_name.unwrap_or(DEFAULT_MODEL_NAME).trim();
    if requested.is_empty() {
        return Err(crate::XbergError::validation("GLiNER model name must not be empty"));
    }
    Ok(requested.to_string())
}

fn backend_cache_key(
    model_name: Option<&str>,
    cache_dir: Option<&Path>,
    thread_budget: usize,
    acceleration: Option<&AccelerationConfig>,
) -> Result<GlineBackendCacheKey> {
    let requested = requested_model_name(model_name)?;
    let definition = resolve_model(&requested)?;
    Ok(GlineBackendCacheKey {
        model_id: definition.id.to_string(),
        cache_root: crate::models::download::hf_cache_key(cache_dir),
        thread_budget,
        acceleration: OnnxAccelerationCacheKey::new(acceleration),
    })
}

/// Whether a GLiNER session registers an execution provider: only when `acceleration` or
/// `XBERG_ORT_EP` names one. Under `auto` it stays on ONNX Runtime's default CPU provider, because
/// a platform GPU provider that cannot compile the graph would fail NER with no CPU retry.
fn registers_execution_provider(acceleration: Option<&AccelerationConfig>) -> bool {
    crate::inference::discovery::resolve_execution_provider(acceleration) != crate::ExecutionProviderType::Auto
}

/// Load a GLiNER model whose session uses the execution provider `acceleration` or `XBERG_ORT_EP`
/// names and the process-wide memory options.
fn load_gliner(
    parameters: Parameters,
    tokenizer_path: &Path,
    model_path: &Path,
    thread_budget: usize,
    acceleration: Option<&AccelerationConfig>,
) -> xberg_gliner::Result<Gliner> {
    let acceleration = acceleration.cloned();
    let hook = SessionHook::new(move |builder| {
        crate::inference::discovery::validate_execution_provider_override()
            .map_err(|error| ort::Error::new(error.to_string()))?;
        let builder = if registers_execution_provider(acceleration.as_ref()) {
            crate::inference::discovery::apply_execution_providers(builder, acceleration.as_ref())?
        } else {
            builder
        };
        crate::inference::options::apply_memory_options(builder, &crate::inference::options::ort_session_options())
    });
    let runtime = RuntimeConfig::default()
        .with_intra_threads(thread_budget)
        .with_session_hook(hook);
    Gliner::with_runtime(parameters, runtime, tokenizer_path, model_path)
}

fn available_model_names() -> Vec<&'static str> {
    let mut names = Vec::new();
    for definition in GLINER_MODELS {
        names.push(definition.id);
        names.extend(definition.aliases);
    }
    names.sort_unstable();
    names
}

/// Map an [`EntityCategory`] to the label string GLiNER expects.
fn category_to_label(category: &EntityCategory) -> String {
    match category {
        EntityCategory::Person => "person".to_string(),
        EntityCategory::Organization => "organization".to_string(),
        EntityCategory::Location => "location".to_string(),
        EntityCategory::Date => "date".to_string(),
        EntityCategory::Time => "time".to_string(),
        EntityCategory::Money => "money".to_string(),
        EntityCategory::Percent => "percent".to_string(),
        EntityCategory::Email => "email".to_string(),
        EntityCategory::Phone => "phone".to_string(),
        EntityCategory::Url => "url".to_string(),
        EntityCategory::Custom(label) => label.clone(),
    }
}

/// Reverse-map a GLiNER class string to an [`EntityCategory`].
fn label_to_category(class: &str) -> EntityCategory {
    match class {
        "person" => EntityCategory::Person,
        "organization" => EntityCategory::Organization,
        "location" => EntityCategory::Location,
        "date" => EntityCategory::Date,
        "time" => EntityCategory::Time,
        "money" => EntityCategory::Money,
        "percent" => EntityCategory::Percent,
        "email" => EntityCategory::Email,
        "phone" => EntityCategory::Phone,
        "url" => EntityCategory::Url,
        other => EntityCategory::Custom(other.to_string()),
    }
}

fn default_labels() -> Vec<String> {
    DEFAULT_LABELS.iter().map(|label| (*label).to_string()).collect()
}

fn prepare_labels(categories: &[EntityCategory], custom_labels: &[String]) -> Vec<String> {
    if categories.is_empty() && custom_labels.is_empty() {
        return default_labels();
    }

    let mut seen = HashSet::new();
    let mut labels = Vec::new();
    for label in categories
        .iter()
        .map(category_to_label)
        .chain(custom_labels.iter().cloned())
    {
        let label = label.trim();
        if !label.is_empty() && seen.insert(label.to_string()) {
            labels.push(label.to_string());
        }
    }

    if labels.is_empty() { default_labels() } else { labels }
}

/// `xberg-gliner` ONNX backend wrapper.
///
/// Holds an initialised GLiNER span-mode model. Inference is synchronous and
/// internally serialized around the underlying ONNX Runtime session.
pub struct GlineBackend {
    /// xberg GLiNER model alias or catalog id used to load this model.
    pub repo_id: String,
    /// Local path to the cached ONNX model file.
    pub model_path: PathBuf,
    /// Local path to the cached tokenizer file.
    pub tokenizer_path: PathBuf,
    model: Arc<Gliner>,
    /// Word-token budget of a single inference call, taken from the
    /// `Parameters` this model was built with. Input longer than this is
    /// windowed rather than truncated (xberg-io/xberg#262).
    window_tokens: usize,
}

impl GlineBackend {
    /// Build a backend for `model_name`, or the default model when `None`.
    ///
    /// Downloads the ONNX weights and tokenizer from `xberg-io/gliner-models`
    /// on first use. After this returns, inference is available without
    /// further network I/O.
    pub fn new(model_name: Option<&str>) -> Result<Self> {
        let thread_budget =
            crate::inference::options::intra_thread_count(&crate::inference::options::ort_session_options());
        Self::new_with_options(model_name, None, thread_budget, None)
    }

    fn new_with_options(
        model_name: Option<&str>,
        cache_dir: Option<&Path>,
        thread_budget: usize,
        acceleration: Option<&AccelerationConfig>,
    ) -> Result<Self> {
        let requested = requested_model_name(model_name)?;
        let files = ensure_model(&requested, cache_dir.map(Path::to_path_buf))?;
        crate::inference::discovery::ort_environment().map_err(|error| {
            crate::XbergError::model_load(
                "ner-gliner",
                format!("Failed to initialise ONNX Runtime for GLiNER: {error}"),
            )
        })?;
        let parameters = Parameters::default();
        // `TokenizedInput::from` truncates the word stream at `max_length`, so this
        // is the hard ceiling a single inference call can actually see. ~keep
        let window_tokens = parameters.max_length.unwrap_or(offsets::GLINER_WINDOW_TOKENS);
        let gliner = load_gliner(
            parameters,
            &files.tokenizer_path,
            &files.model_path,
            thread_budget,
            acceleration,
        )
        .map_err(|error| {
            crate::XbergError::model_load(
                "ner-gliner",
                format!("Failed to initialise GLiNER model '{}': {error}", files.definition.id),
            )
        })?;
        Ok(Self {
            repo_id: files.definition.id.to_string(),
            model_path: files.model_path,
            tokenizer_path: files.tokenizer_path,
            model: Arc::new(gliner),
            window_tokens,
        })
    }
}

pub(crate) fn get_or_init_backend_blocking(
    model_name: Option<&str>,
    cache_dir: Option<&Path>,
    acceleration: Option<&AccelerationConfig>,
) -> Result<Arc<GlineBackend>> {
    let thread_budget =
        crate::inference::options::intra_thread_count(&crate::inference::options::ort_session_options());
    let key = backend_cache_key(model_name, cache_dir, thread_budget, acceleration)?;
    let model_id = key.model_id.clone();

    BACKEND_CACHE.get_or_try_init(key, || {
        GlineBackend::new_with_options(Some(&model_id), cache_dir, thread_budget, acceleration)
    })
}

/// Return the process-wide cached GLiNER backend for the requested model. ~keep
///
/// Model download and ONNX initialization run on Tokio's blocking pool. Concurrent
/// callers requesting the same canonical model, cache root, runtime thread budget and
/// execution provider receive clones of the same Arc. `cache_dir` overrides the Hugging
/// Face cache root the model is read from. `acceleration` selects the execution
/// provider; `None` picks one for the platform. Initialization errors are not cached, so a later call
/// can retry after a transient download or filesystem failure. Warm cache hits return
/// immediately without scheduling work on the blocking pool.
///
/// # Errors
///
/// Returns an error when the model name is invalid, its artifacts cannot be loaded,
/// ONNX initialization fails, or the blocking initialization task cannot complete.
#[cfg_attr(alef, alef(skip))]
pub async fn get_or_init_backend(
    model_name: Option<&str>,
    cache_dir: Option<&Path>,
    acceleration: Option<&AccelerationConfig>,
) -> Result<Arc<GlineBackend>> {
    #[cfg(test)]
    if backend_requests::record(cache_dir, acceleration) {
        return Err(crate::XbergError::Other("GLiNER backend request recorded".to_string()));
    }
    let thread_budget =
        crate::inference::options::intra_thread_count(&crate::inference::options::ort_session_options());
    let key = backend_cache_key(model_name, cache_dir, thread_budget, acceleration)?;
    if let Some(backend) = BACKEND_CACHE.get(&key) {
        return Ok(backend);
    }

    let model_name = model_name.map(str::to_owned);
    let cache_dir = cache_dir.map(Path::to_path_buf);
    let acceleration = acceleration.cloned();
    tokio::task::spawn_blocking(move || {
        get_or_init_backend_blocking(model_name.as_deref(), cache_dir.as_deref(), acceleration.as_ref())
    })
    .await
    .map_err(crate::core::runtime::join_error)?
}

/// Records the cache directory and acceleration of each backend requested on an armed thread and fails the request, so a
/// test can drive a caller of [`get_or_init_backend`] without loading a model.
#[cfg(test)]
pub(crate) mod backend_requests {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    use crate::core::config::AccelerationConfig;

    type Request = (Option<PathBuf>, Option<AccelerationConfig>);

    thread_local! {
        static REQUESTS: RefCell<Option<Vec<Request>>> = const { RefCell::new(None) };
    }

    pub(crate) fn arm() {
        REQUESTS.with(|requests| *requests.borrow_mut() = Some(Vec::new()));
    }

    /// Disarm, returning what was requested since [`arm`].
    pub(crate) fn take() -> Vec<Request> {
        REQUESTS.with(|requests| requests.borrow_mut().take().unwrap_or_default())
    }

    pub(super) fn record(cache_dir: Option<&Path>, acceleration: Option<&AccelerationConfig>) -> bool {
        REQUESTS.with(|requests| match requests.borrow_mut().as_mut() {
            Some(requests) => {
                requests.push((cache_dir.map(Path::to_path_buf), acceleration.cloned()));
                true
            }
            None => false,
        })
    }
}

#[async_trait]
impl NerBackend for GlineBackend {
    async fn detect(&self, text: &str, categories: &[EntityCategory]) -> Result<Vec<Entity>> {
        let labels = prepare_labels(categories, &[]);
        self.detect_labels(text, labels).await
    }

    /// Native zero-shot multi-label inference: passes the union of `categories`
    /// and `custom_labels` to a single GLiNER inference call.
    async fn detect_with_custom(
        &self,
        text: &str,
        categories: &[EntityCategory],
        custom_labels: &[String],
    ) -> Result<Vec<Entity>> {
        let labels = prepare_labels(categories, custom_labels);
        self.detect_labels(text, labels).await
    }
}

impl GlineBackend {
    /// Run inference over `text`, windowing it so nothing past the model's word
    /// budget is silently dropped.
    ///
    /// The GLiNER preprocessor truncates its input at `Parameters::max_length`
    /// words. Feeding a long document in one call therefore returned entities
    /// for the head only, and the PII in the tail was never redacted
    /// (xberg-io/xberg#262). Windows overlap so a mention on a boundary is
    /// still seen whole by one of them, and the per-window spans are folded
    /// back into source coordinates by
    /// [`offsets::merge_windowed_entities`].
    async fn detect_labels(&self, text: &str, labels: Vec<String>) -> Result<Vec<Entity>> {
        if text.trim().is_empty() {
            return Ok(Vec::new());
        }

        let windows = offsets::split_into_windows(text, self.window_tokens, offsets::GLINER_WINDOW_OVERLAP_TOKENS);
        if windows.is_empty() {
            return Ok(Vec::new());
        }
        let window_offsets: Vec<usize> = windows.iter().map(|window| window.byte_offset).collect();

        let backend = Arc::clone(&self.model);
        let model_path = self.model_path.clone();
        let tokenizer_path = self.tokenizer_path.clone();

        let window_tokens = self.window_tokens;
        let cancel = current_cancel();
        let per_window = tokio::task::spawn_blocking(move || -> Result<Vec<Vec<Entity>>> {
            let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
            infer_windows(&windows, window_tokens, cancel.as_ref(), &mut |texts| {
                let input = TextInput::from_str(texts, &label_refs).map_err(|error| {
                    crate::XbergError::inference("ner-gliner", format!("Failed to build GLiNER input: {error}"))
                })?;
                backend.inference(input).map(|output| output.spans).map_err(|error| {
                    crate::XbergError::inference_with_source(
                        "ner-gliner",
                        format!(
                            "GLiNER inference failed for model '{}' (tokenizer '{}'): {error}",
                            model_path.display(),
                            tokenizer_path.display()
                        ),
                        error,
                    )
                })
            })
        })
        .await
        .map_err(crate::core::runtime::join_error)??;

        let entities = offsets::merge_windowed_entities(&window_offsets, per_window);
        Ok(super::validation::drop_unanchored_emails(text, entities))
    }
}

/// The spans that the model found, one list for each text of a batch.
type BatchSpans = Vec<Vec<xberg_gliner::Span>>;

/// Run `infer` over `windows` in batches of [`WINDOW_BATCH_SIZE`], asking `cancel` before each
/// call, and decode every window's spans.
///
/// When the model refuses a batch as too long, its windows are read one at a time, each cut into
/// smaller pieces by [`offsets::detect_windowed`] until it fits.
fn infer_windows(
    windows: &[offsets::TextWindow],
    window_tokens: usize,
    cancel: Option<&crate::cancellation::CancellationToken>,
    infer: &mut dyn FnMut(&[&str]) -> Result<BatchSpans>,
) -> Result<Vec<Vec<Entity>>> {
    let mut per_window: Vec<Vec<Entity>> = Vec::with_capacity(windows.len());

    for batch in windows.chunks(WINDOW_BATCH_SIZE) {
        crate::cancellation::check_stopped(cancel)?;
        let texts: Vec<&str> = batch.iter().map(|window| window.text.as_str()).collect();
        let mut batch_spans = match infer(&texts) {
            Ok(spans) => spans,
            Err(error) if is_input_too_long(&error) => {
                for window in batch {
                    let mut infer_piece = |piece: &str| -> Result<Vec<Entity>> {
                        crate::cancellation::check_stopped(cancel)?;
                        spans_to_entities(infer(&[piece])?.into_iter().next().unwrap_or_default())
                    };
                    per_window.push(offsets::detect_windowed(
                        &window.text,
                        window_tokens,
                        &mut infer_piece,
                        is_input_too_long,
                    )?);
                }
                continue;
            }
            Err(error) => return Err(error),
        };

        // One span list per batched window; pad if the engine returns fewer so
        // window offsets stay aligned with their detections. ~keep
        batch_spans.resize_with(batch.len(), Vec::new);
        for spans in batch_spans.into_iter().take(batch.len()) {
            per_window.push(spans_to_entities(spans)?);
        }
    }

    Ok(per_window)
}

fn is_input_too_long(error: &crate::XbergError) -> bool {
    std::error::Error::source(error)
        .and_then(|source| source.downcast_ref::<xberg_gliner::GlinerError>())
        .is_some_and(|source| matches!(source, xberg_gliner::GlinerError::InputTooLong { .. }))
}

/// Convert one window's decoded spans into window-relative entities.
fn spans_to_entities(spans: Vec<xberg_gliner::Span>) -> Result<Vec<Entity>> {
    spans
        .into_iter()
        .map(|span| {
            let (start, end) = span.offsets();
            let start = checked_offset_to_u32(start, "start", span.text(), span.class())?;
            let end = checked_offset_to_u32(end, "end", span.text(), span.class())?;
            Ok(Entity {
                category: label_to_category(span.class()),
                text: span.text().to_string(),
                start,
                end,
                confidence: Some(span.probability()),
            })
        })
        .collect()
}

#[cfg(all(test, feature = "ner-ort"))]
mod tests {
    use super::*;

    fn test_windows(count: usize) -> Vec<offsets::TextWindow> {
        (0..count)
            .map(|index| offsets::TextWindow {
                byte_offset: index,
                text: format!("window {index}"),
            })
            .collect()
    }

    #[test]
    fn a_model_download_failure_is_an_inference_error() {
        let error = gliner_download_error(GLINER_MODELS[0], "model", &"connection refused");

        assert_eq!(error.failure_kind(), Some(crate::error::FailureKind::ModelLoad));
        assert!(matches!(
            error,
            crate::XbergError::Inference {
                component: "ner-gliner",
                ..
            }
        ));
    }

    #[test]
    fn infer_windows_stops_between_batches_once_the_token_is_cancelled() {
        let windows = test_windows(WINDOW_BATCH_SIZE * 3);
        let token = crate::cancellation::CancellationToken::new();
        let mut calls = 0;

        let result = infer_windows(&windows, 512, Some(&token), &mut |_| {
            calls += 1;
            token.cancel();
            Ok(Vec::new())
        });

        assert!(matches!(result, Err(crate::XbergError::Cancelled)));
        assert_eq!(calls, 1, "no batch may start after the token was cancelled");
    }

    #[test]
    fn infer_windows_stops_between_batches_once_the_time_limit_is_reached() {
        let windows = test_windows(WINDOW_BATCH_SIZE * 3);
        let token = crate::cancellation::CancellationToken::new();
        let mut calls = 0;

        let result = infer_windows(&windows, 512, Some(&token), &mut |_| {
            calls += 1;
            token.request_stop();
            Ok(Vec::new())
        });

        assert!(matches!(result, Err(crate::XbergError::Cancelled)));
        assert_eq!(calls, 1);
    }

    #[test]
    fn infer_windows_runs_every_batch_without_a_cancelled_token() {
        let windows = test_windows(WINDOW_BATCH_SIZE * 2 + 1);
        let token = crate::cancellation::CancellationToken::new();
        let mut calls = 0;

        let per_window = infer_windows(&windows, 512, Some(&token), &mut |_| {
            calls += 1;
            Ok(Vec::new())
        })
        .expect("an uncancelled run completes");

        assert_eq!(calls, 3);
        assert_eq!(per_window.len(), windows.len());
    }

    #[test]
    fn infer_windows_cuts_a_window_that_exceeds_the_model_input() {
        let text = format!("{}marker", "x".repeat(300));
        let windows = [offsets::TextWindow {
            byte_offset: 0,
            text: text.clone(),
        }];
        let mut longest_read = 0;

        let per_window = infer_windows(&windows, 512, None, &mut |texts| {
            if texts.iter().any(|piece| piece.len() > 100) {
                return Err(crate::XbergError::inference_with_source(
                    "ner-gliner",
                    "too long",
                    xberg_gliner::GlinerError::InputTooLong {
                        tokens: 101,
                        limit: 100,
                    },
                ));
            }
            longest_read = longest_read.max(texts[0].len());
            Ok(vec![
                texts[0]
                    .match_indices("marker")
                    .map(|(start, found)| {
                        xberg_gliner::Span::new(0, start, start + found.len(), found.into(), "person".into(), 0.9)
                            .expect("valid span")
                    })
                    .collect(),
            ])
        })
        .expect("an oversized window is read in pieces");

        assert!(longest_read > 0 && longest_read <= 100, "{longest_read}");
        let offsets: Vec<(u32, u32)> = per_window[0].iter().map(|entity| (entity.start, entity.end)).collect();
        assert_eq!(offsets, vec![(300, 306)]);
    }

    #[test]
    fn category_to_label_maps_all_canonical_variants() {
        assert_eq!(category_to_label(&EntityCategory::Person), "person");
        assert_eq!(category_to_label(&EntityCategory::Organization), "organization");
        assert_eq!(category_to_label(&EntityCategory::Location), "location");
        assert_eq!(category_to_label(&EntityCategory::Date), "date");
        assert_eq!(category_to_label(&EntityCategory::Time), "time");
        assert_eq!(category_to_label(&EntityCategory::Money), "money");
        assert_eq!(category_to_label(&EntityCategory::Percent), "percent");
        assert_eq!(category_to_label(&EntityCategory::Email), "email");
        assert_eq!(category_to_label(&EntityCategory::Phone), "phone");
        assert_eq!(category_to_label(&EntityCategory::Url), "url");
        assert_eq!(
            category_to_label(&EntityCategory::Custom("vessel".to_string())),
            "vessel"
        );
    }

    #[test]
    fn label_to_category_maps_all_canonical_labels() {
        assert_eq!(label_to_category("person"), EntityCategory::Person);
        assert_eq!(label_to_category("organization"), EntityCategory::Organization);
        assert_eq!(label_to_category("location"), EntityCategory::Location);
        assert_eq!(label_to_category("date"), EntityCategory::Date);
        assert_eq!(label_to_category("time"), EntityCategory::Time);
        assert_eq!(label_to_category("money"), EntityCategory::Money);
        assert_eq!(label_to_category("percent"), EntityCategory::Percent);
        assert_eq!(label_to_category("email"), EntityCategory::Email);
        assert_eq!(label_to_category("phone"), EntityCategory::Phone);
        assert_eq!(label_to_category("url"), EntityCategory::Url);
        assert_eq!(
            label_to_category("unknown_label"),
            EntityCategory::Custom("unknown_label".to_string())
        );
    }

    #[test]
    fn category_to_label_roundtrips() {
        let categories = [
            EntityCategory::Person,
            EntityCategory::Organization,
            EntityCategory::Location,
            EntityCategory::Date,
            EntityCategory::Time,
            EntityCategory::Money,
            EntityCategory::Percent,
            EntityCategory::Email,
            EntityCategory::Phone,
            EntityCategory::Url,
        ];
        for category in &categories {
            let label = category_to_label(category);
            assert_eq!(
                label_to_category(&label),
                *category,
                "roundtrip failed for {category:?}"
            );
        }
    }

    #[test]
    fn prepare_labels_uses_defaults_when_inputs_are_empty() {
        assert_eq!(
            prepare_labels(&[], &[]),
            vec![
                "person".to_string(),
                "organization".to_string(),
                "location".to_string(),
                "date".to_string(),
                "email".to_string(),
            ]
        );
    }

    #[test]
    fn prepare_labels_deduplicates_categories_and_custom_labels() {
        let custom_labels = vec![
            "person".to_string(),
            "treatment".to_string(),
            "organization".to_string(),
            "treatment".to_string(),
        ];
        let labels = prepare_labels(
            &[
                EntityCategory::Person,
                EntityCategory::Organization,
                EntityCategory::Person,
                EntityCategory::Custom("treatment".to_string()),
            ],
            &custom_labels,
        );

        assert_eq!(
            labels,
            vec![
                "person".to_string(),
                "organization".to_string(),
                "treatment".to_string(),
            ]
        );
    }

    #[test]
    fn prepare_labels_ignores_blank_custom_labels() {
        let labels = prepare_labels(
            &[EntityCategory::Custom("   ".to_string())],
            &["".to_string(), "  ".to_string()],
        );

        assert_eq!(labels, default_labels());
    }

    #[test]
    fn manifest_includes_gliner_models() {
        let entries = manifest();
        const EXPECTED_TOTAL_SIZE_BYTES: u64 = 3_366_791_438;

        assert_eq!(entries.len(), 6);
        assert_eq!(
            entries.iter().map(|entry| entry.size_bytes).sum::<u64>(),
            EXPECTED_TOTAL_SIZE_BYTES
        );
        assert!(entries.iter().all(|entry| entry.size_bytes > 0));
        assert!(entries.iter().any(|entry| {
            entry.relative_path == "models/gliner_medium-v2.5/span/fp32/model.onnx"
                && entry.repo == GLINER_MODELS_REPO
                && entry.revision == GLINER_MODELS_REVISION
        }));
        assert!(entries.iter().any(|entry| {
            entry.relative_path == "models/gliner_medium-v2.5/span/fp32/tokenizer.json"
                && entry.repo == GLINER_MODELS_REPO
                && entry.revision == GLINER_MODELS_REVISION
        }));
        assert!(entries.iter().all(|entry| {
            !entry.sha256.is_empty()
                && entry
                    .source_url
                    .contains(&format!("/resolve/{GLINER_MODELS_REVISION}/"))
        }));
    }

    #[test]
    fn manifest_uses_sizes_from_pinned_hugging_face_metadata() {
        let entries = manifest();
        let expected = [
            ("models/gliner_small-v2.5/span/fp32/model.onnx", 664_780_382),
            ("models/gliner_small-v2.5/span/fp32/tokenizer.json", 8_649_232),
            ("models/gliner_medium-v2.5/span/fp32/model.onnx", 835_514_666),
            ("models/gliner_medium-v2.5/span/fp32/tokenizer.json", 8_649_232),
            ("models/gliner_large-v2.5/span/fp32/model.onnx", 1_840_548_694),
            ("models/gliner_large-v2.5/span/fp32/tokenizer.json", 8_649_232),
        ];

        for (suffix, expected_size) in expected {
            let entry = entries
                .iter()
                .find(|entry| entry.relative_path == suffix)
                .unwrap_or_else(|| panic!("missing manifest entry for {suffix}"));
            assert_eq!(entry.size_bytes, expected_size, "incorrect pinned size for {suffix}");
        }
    }

    #[test]
    fn load_gliner_checksums_reads_vendored_manifest_without_network() {
        let checksums = load_gliner_checksums().expect("checksums");
        assert_eq!(
            required_checksum(&checksums, "models/gliner_medium-v2.5/span/fp32/model.onnx").expect("checksum"),
            "014f8d7185ccd3e1d37af3932a7ade31bea20016359924eb25f35efb8572cc06"
        );
    }

    /// Every declared model's ONNX and tokenizer files must be pinned in the vendored
    /// manifest, and the manifest must contain exactly the fleet's six entries — no
    /// stale or missing artifacts.
    #[test]
    fn every_gliner_model_file_is_pinned_in_manifest() {
        let manifest = crate::models::download::parse_sha256_manifest(GLINER_SHA256_MANIFEST).unwrap();
        assert_eq!(manifest.len(), 6, "expected exactly 6 pinned GLiNER artifacts");
        let pinned: std::collections::HashSet<&str> = manifest.iter().map(|(p, _)| p.as_str()).collect();
        for definition in GLINER_MODELS {
            assert!(
                pinned.contains(definition.model_file),
                "GLiNER model {} model_file {} is not pinned in gliner-models.sha256",
                definition.id,
                definition.model_file
            );
            assert!(
                pinned.contains(definition.tokenizer_file),
                "GLiNER model {} tokenizer_file {} is not pinned in gliner-models.sha256",
                definition.id,
                definition.tokenizer_file
            );
        }
    }

    #[test]
    fn backend_cache_key_uses_canonical_model_and_runtime_config() {
        let default_key = backend_cache_key(None, None, 4, None).expect("default key");
        let alias_key = backend_cache_key(Some("balanced"), None, 4, None).expect("alias key");
        let id_key = backend_cache_key(Some("gliner_medium-v2.5"), None, 4, None).expect("id key");
        let different_runtime_key = backend_cache_key(Some("balanced"), None, 2, None).expect("runtime key");

        assert_eq!(default_key, alias_key);
        assert_eq!(alias_key, id_key);
        assert_ne!(alias_key, different_runtime_key);
    }

    #[test]
    fn the_backend_cache_key_separates_cache_roots() {
        let key = |root: &str| backend_cache_key(Some("balanced"), Some(Path::new(root)), 4, None).expect("key");

        assert_eq!(key("/models/a"), key("/models/a"));
        assert_ne!(key("/models/a"), key("/models/b"));
    }

    const CACHE_DIR_TEST_ROOT: &str = "XBERG_GLINER_CACHE_DIR_TEST_ROOT";

    #[test]
    fn the_backend_reads_its_model_from_the_given_cache_dir() {
        let root = tempfile::tempdir().expect("temporary directory");
        let snapshot = root
            .path()
            .join("given/models--xberg-io--gliner-models/snapshots")
            .join(GLINER_MODELS_REVISION)
            .join("models/gliner_medium-v2.5/span/fp32");
        std::fs::create_dir_all(&snapshot).expect("snapshot directory");
        std::fs::write(snapshot.join("model.onnx"), b"not the model").expect("staged file");

        crate::utils::test_support::run_child_test(
            "text::ner::gline::tests::the_backend_reads_its_model_from_the_given_cache_dir_child",
            CACHE_DIR_TEST_ROOT,
            root.path(),
            |command| {
                command
                    .env("HF_HUB_CACHE", root.path().join("default"))
                    .env("XBERG_OFFLINE", "1")
                    .env_remove("XBERG_MODEL_PATH");
            },
        );
    }

    #[test]
    #[ignore = "spawned by the_backend_reads_its_model_from_the_given_cache_dir"]
    fn the_backend_reads_its_model_from_the_given_cache_dir_child() {
        let Some(root) = crate::utils::test_support::child_test_root(CACHE_DIR_TEST_ROOT) else {
            return;
        };

        let result = get_or_init_backend_blocking(Some("balanced"), Some(&root.join("given")), None);

        let Err(error) = result else {
            panic!("a backend loaded from a file that is not the model");
        };
        assert!(error.to_string().contains("failed checksum verification"), "{error}");
    }

    #[test]
    fn backend_cache_key_rejects_empty_model_name_without_downloading() {
        assert!(backend_cache_key(Some("   "), None, 4, None).is_err());
    }

    #[test]
    fn known_models_are_unique_canonical_download_targets() {
        let mut names = std::collections::HashSet::new();
        let mut model_ids = std::collections::HashSet::new();

        for name in KNOWN_MODELS {
            assert!(names.insert(*name), "duplicate known model name: {name}");

            let definition = resolve_model(name).expect("known model resolves");
            assert_eq!(
                definition.id, *name,
                "known model '{name}' should be a canonical model id, not an alias"
            );
            assert!(
                model_ids.insert(definition.id),
                "duplicate canonical GLiNER model in warm list: {}",
                definition.id
            );
        }

        assert_eq!(model_ids.len(), GLINER_MODELS.len());
    }

    #[test]
    fn backend_cache_helper_reuses_arc_without_rebuilding() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let cache = EngineCache::unbounded();
        let key = backend_cache_key(Some("balanced"), None, 4, None).expect("key");
        let build_count = AtomicUsize::new(0);

        let first = cache
            .get_or_try_init(key.clone(), || {
                build_count.fetch_add(1, Ordering::Relaxed);
                Ok::<_, crate::XbergError>(7usize)
            })
            .expect("first build");
        let second = cache
            .get_or_try_init(key, || {
                build_count.fetch_add(1, Ordering::Relaxed);
                Ok::<_, crate::XbergError>(9usize)
            })
            .expect("cache hit");

        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(*second, 7);
        assert_eq!(build_count.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_slow_backend_build_does_not_block_another_model() {
        use std::sync::mpsc;
        use std::time::Duration;

        let cache = Arc::new(EngineCache::<GlineBackendCacheKey, usize>::unbounded());
        let slow_key = backend_cache_key(Some("fast"), None, 4, None).expect("key");
        let fast_key = backend_cache_key(Some("balanced"), None, 4, None).expect("key");
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let slow = {
            let cache = Arc::clone(&cache);
            std::thread::spawn(move || {
                cache
                    .get_or_try_init(slow_key, || {
                        started_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                        Ok::<_, crate::XbergError>(1)
                    })
                    .unwrap()
            })
        };
        started_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("slow build started");

        let (done_tx, done_rx) = mpsc::channel();
        let fast = {
            let cache = Arc::clone(&cache);
            std::thread::spawn(move || {
                let value = cache
                    .get_or_try_init(fast_key, || Ok::<_, crate::XbergError>(2))
                    .unwrap();
                done_tx.send(()).unwrap();
                value
            })
        };
        let finished_while_slow_builds = done_rx.recv_timeout(Duration::from_secs(5)).is_ok();
        release_tx.send(()).unwrap();
        slow.join().unwrap();
        fast.join().unwrap();
        assert!(
            finished_while_slow_builds,
            "a build of another model waited on the slow one"
        );
    }

    #[test]
    fn backend_cache_helper_retries_after_initialization_error() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let cache = EngineCache::unbounded();
        let key = backend_cache_key(Some("balanced"), None, 4, None).expect("key");
        let build_count = AtomicUsize::new(0);

        let first = cache.get_or_try_init(key.clone(), || {
            build_count.fetch_add(1, Ordering::Relaxed);
            Err(crate::XbergError::validation("transient initialization failure"))
        });
        assert!(first.is_err());

        let second = cache
            .get_or_try_init(key, || {
                build_count.fetch_add(1, Ordering::Relaxed);
                Ok::<_, crate::XbergError>(7usize)
            })
            .expect("retry succeeds");

        assert_eq!(*second, 7);
        assert_eq!(build_count.load(Ordering::Relaxed), 2);
    }

    #[test]
    #[serial_test::serial]
    fn only_a_named_provider_is_registered() {
        use crate::ExecutionProviderType::{Auto, CoreMl, Cpu, Cuda, TensorRt};
        if std::env::var_os("XBERG_ORT_EP").is_some() {
            return;
        }
        let with = |provider| AccelerationConfig { provider, device_id: 0 };

        assert!(!registers_execution_provider(None));
        assert!(!registers_execution_provider(Some(&with(Auto))));
        for provider in [Cpu, CoreMl, Cuda, TensorRt] {
            assert!(
                registers_execution_provider(Some(&with(provider.clone()))),
                "{provider:?}"
            );
        }
    }

    #[test]
    fn the_backend_cache_key_separates_accelerations() {
        let with = |provider| AccelerationConfig { provider, device_id: 0 };
        let key = |acceleration: &AccelerationConfig| {
            backend_cache_key(Some("balanced"), None, 4, Some(acceleration)).expect("key")
        };
        let cpu = with(crate::ExecutionProviderType::Cpu);

        assert_eq!(key(&cpu), key(&cpu.clone()));
        assert_ne!(key(&cpu), key(&with(crate::ExecutionProviderType::Cuda)));
    }

    #[cfg(not(feature = "ort-cuda"))]
    #[test]
    fn an_explicit_provider_this_build_lacks_fails_the_model_load() {
        if let Err(error) = crate::inference::discovery::ort_environment() {
            eprintln!("SKIP: ONNX Runtime not available ({error})");
            return;
        }
        let directory = tempfile::tempdir().expect("temporary directory");
        let tokenizer_path = directory.path().join("tokenizer.json");
        std::fs::write(
            &tokenizer_path,
            r#"{"version":"1.0","truncation":null,"padding":null,"added_tokens":[],"normalizer":null,"pre_tokenizer":null,"post_processor":null,"decoder":null,"model":{"type":"WordLevel","vocab":{"[UNK]":0},"unk_token":"[UNK]"}}"#,
        )
        .expect("write tokenizer");
        let cuda = AccelerationConfig {
            provider: crate::ExecutionProviderType::Cuda,
            device_id: 0,
        };

        let result = load_gliner(
            Parameters::default(),
            &tokenizer_path,
            &directory.path().join("missing.onnx"),
            1,
            Some(&cuda),
        );

        let Err(error) = result else {
            panic!("a CUDA request loaded on a build without CUDA");
        };
        assert!(error.to_string().contains("compiled without CUDA"), "{error}");
    }

    #[test]
    fn resolves_supported_model_aliases() {
        assert_eq!(resolve_model("fast").expect("fast").id, "gliner_small-v2.5");
        assert_eq!(resolve_model("balanced").expect("balanced").id, "gliner_medium-v2.5");
        assert_eq!(
            resolve_model("gliner_large-v2.5").expect("id").upstream_repo,
            "gliner-community/gliner_large-v2.5"
        );
        assert!(resolve_model("unknown/gliner-model").is_err());
    }

    #[test]
    fn parses_gliner_checksum_file() {
        let checksums = parse_checksums(
            r#"
            # generated checksums
            AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA  ./models/gliner_small-v2.5/span/fp32/model.onnx
            bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb  models/gliner_small-v2.5/span/fp32/tokenizer.json
            "#,
        )
        .expect("checksums");

        assert_eq!(
            required_checksum(&checksums, "models/gliner_small-v2.5/span/fp32/model.onnx").expect("model"),
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        );
        assert_eq!(
            required_checksum(&checksums, "models/gliner_small-v2.5/span/fp32/tokenizer.json").expect("tokenizer"),
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
        );
        assert!(required_checksum(&checksums, "missing/model.onnx").is_err());
    }

    #[test]
    fn rejects_invalid_gliner_checksum_file() {
        assert!(parse_checksums("not-a-sha256 models/model.onnx").is_err());
        assert!(parse_checksums("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").is_err());
    }

    /// Smoke test — downloads the real model and runs one inference.
    /// Excluded from normal CI; run with:
    ///   cargo test -p xberg --features ner-ort,ner --lib ner::gline -- --ignored
    #[ignore = "downloads the real model and needs network access"]
    #[tokio::test]
    async fn smoke_test_real_inference() {
        let backend = GlineBackend::new(None).expect("GlineBackend::new failed");
        let entities = backend
            .detect("Elon Musk founded SpaceX in Hawthorne, California.", &[])
            .await
            .expect("detect failed");
        assert!(!entities.is_empty(), "expected at least one entity");
        let texts: Vec<&str> = entities.iter().map(|entity| entity.text.as_str()).collect();
        assert!(
            texts.contains(&"Elon Musk") || texts.contains(&"SpaceX"),
            "expected at least one known entity, got: {texts:?}"
        );
    }
}

/// Drop every resident GLiNER backend, so the next use builds its session anew.
pub(crate) fn clear_engine_cache() -> usize {
    #[cfg(test)]
    ENGINE_CACHE_CLEARS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    BACKEND_CACHE.clear()
}

/// Number of times [`clear_engine_cache`] ran in this test binary.
#[cfg(test)]
pub(crate) static ENGINE_CACHE_CLEARS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Bound the resident engines of this module's cache, or lift the bound with `None`.
pub(crate) fn set_resident_limit(max_resident: Option<std::num::NonZeroUsize>) {
    BACKEND_CACHE.set_limit(max_resident);
}

#[cfg(test)]
pub(crate) fn resident_limit() -> std::num::NonZeroUsize {
    BACKEND_CACHE.limit()
}
