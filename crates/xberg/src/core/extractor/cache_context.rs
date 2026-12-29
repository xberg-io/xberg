//! Mutable model dependencies of OSD recognition, script retry, optional PDF recovery and the
//! standalone-image PaddleOCR fallback.

use crate::cancellation::{CancellationToken, check_cancelled};
use crate::core::config::ExtractionConfig;

#[derive(Clone, Default)]
pub(crate) struct CacheDependency {
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    model: Option<ModelSelection>,
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    stage_models: Vec<ModelSelection>,
    /// The script-retry models of the `ocr` section and of each Tesseract pipeline stage.
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    script_retry: Vec<ModelSelection>,
    /// The Tesseract models a request may read when OCR runs. Their resolved directory and the
    /// identity of their files enter the key, so text read with one set of model files is never
    /// served for another.
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    tessdata: Vec<ModelSelection>,
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    uncertifiable: bool,
    /// The OCR configuration of a request the image PaddleOCR fallback may run for; its model
    /// files' identity enters the key, so cold and warm model caches never share an entry.
    #[cfg(all(paddle_ocr, feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
    paddle_image_fallback: Option<crate::core::config::OcrConfig>,
}

impl CacheDependency {
    pub(crate) fn for_config(config: &ExtractionConfig, mime: Option<&str>) -> Self {
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        {
            let dependency = Self {
                model: ModelSelection::for_config(config, mime),
                script_retry: ModelSelection::for_script_retry(config, mime),
                tessdata: ModelSelection::for_tessdata(config, mime),
                #[cfg(all(paddle_ocr, feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
                paddle_image_fallback: crate::extractors::image::paddle_fallback_model_request(config, mime),
                ..Self::default()
            };
            #[cfg(feature = "pdf")]
            let dependency = {
                let mut dependency = dependency;
                dependency.collect_stage_models(config, mime);
                dependency
            };
            // ~keep The models of the stages past the bound are not in the key, and the runtime
            // runs stages by priority, not by position.
            let mut dependency = dependency;
            if !dependency.tessdata.is_empty()
                && config
                    .ocr
                    .as_ref()
                    .and_then(|ocr| ocr.pipeline.as_ref())
                    .is_some_and(|pipeline| {
                        pipeline
                            .stages
                            .iter()
                            .filter(|stage| {
                                crate::plugins::registry::backend_is(
                                    &stage.backend,
                                    crate::plugins::registry::TESSERACT,
                                )
                            })
                            .count()
                            > MAX_MODEL_SELECTIONS
                    })
            {
                dependency.uncertifiable = true;
            }
            dependency
        }
        #[cfg(not(all(feature = "ocr", not(target_arch = "wasm32"))))]
        {
            let _ = (config, mime);
            Self::default()
        }
    }
}

pub(crate) fn apply_context(key: Option<String>, context: &Option<String>) -> Option<String> {
    let key = key?;
    let context = context.as_deref()?;
    if context.is_empty() {
        return Some(key);
    }
    let mut hash = blake3::Hasher::new();
    hash.update(b"runtime-cache-context-v1");
    hash.update(&(key.len() as u64).to_le_bytes());
    hash.update(key.as_bytes());
    hash.update(context.as_bytes());
    Some(hash.finalize().to_hex().to_string())
}

/// Whether `dependencies` still have the fingerprint taken before extraction, which decides whether
/// the result may be cached. A failed check answers no: the extraction has already succeeded.
pub(crate) async fn context_unchanged(
    dependencies: &[CacheDependency],
    cancel: Option<&CancellationToken>,
    context: &Option<String>,
) -> bool {
    match fingerprint(dependencies, cancel).await {
        Ok(current) => current == *context,
        Err(error) => {
            tracing::warn!(%error, "not caching the result: the dependency check failed");
            false
        }
    }
}

pub(crate) async fn fingerprint(
    dependencies: &[CacheDependency],
    cancel: Option<&CancellationToken>,
) -> crate::Result<Option<String>> {
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    {
        fingerprint_with_reader(dependencies, cancel, fingerprint_models).await
    }
    #[cfg(not(all(feature = "ocr", not(target_arch = "wasm32"))))]
    {
        check_cancelled(cancel)?;
        let _ = dependencies;
        Ok(Some(String::new()))
    }
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
async fn fingerprint_with_reader(
    dependencies: &[CacheDependency],
    cancel: Option<&CancellationToken>,
    read_models: impl FnOnce(&[CacheDependency], Option<&CancellationToken>) -> crate::Result<String> + Send + 'static,
) -> crate::Result<Option<String>> {
    check_cancelled(cancel)?;
    if dependencies.iter().any(|dependency| dependency.uncertifiable) {
        super::cacheability::invalidate_current();
        return Ok(None);
    }
    let has_orientation_models = dependencies
        .iter()
        .any(|dependency| dependency.model.is_some() || !dependency.stage_models.is_empty());
    let has_script_retry = dependencies
        .iter()
        .any(|dependency| !dependency.script_retry.is_empty());
    let has_paddle_fallback = paddle_fallback_requested(dependencies);
    let has_tessdata = dependencies.iter().any(|dependency| !dependency.tessdata.is_empty());
    // ~keep Once the pack digests and the vertical model's revision are memoized, the tessdata and
    // script-retry contexts are stat calls and skip the blocking-pool hop. A request with an
    // orientation or Paddle model keeps the blocking pool (the orientation model is memoized too,
    // but its fingerprint is not tried inline), and elsewhere every pack is read, since no memo is
    // kept there.
    if cfg!(any(unix, windows))
        && (has_tessdata || has_script_retry)
        && !(has_orientation_models || has_paddle_fallback)
        && let Some(result) = inline_context(dependencies, cancel)
    {
        return match result {
            Ok(identified) => Ok(identified.into_context()),
            Err(crate::XbergError::Cancelled) => Err(crate::XbergError::Cancelled),
            Err(error) => {
                static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                super::cacheability::invalidate_current();
                if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    tracing::warn!(%error, "Cannot identify the Tesseract model files; bypassing result cache");
                }
                Ok(None)
            }
        };
    }
    if has_orientation_models || has_script_retry || has_paddle_fallback || has_tessdata {
        let dependencies = dependencies.to_vec();
        let worker_cancel = cancel.cloned();
        let result = tokio::task::spawn_blocking(super::cacheability::blocking(move || {
            check_cancelled(worker_cancel.as_ref())?;
            // Retry models can appear or change during extraction; check again before an outer write. ~keep
            let Some(retry_context) = script_retry_cache_context(&dependencies, worker_cancel.as_ref())?.into_context()
            else {
                return Ok(None);
            };
            let mut context = if has_orientation_models {
                read_models(&dependencies, worker_cancel.as_ref())?
            } else {
                String::new()
            };
            context.push_str(&retry_context);
            context.push_str(&paddle_fallback_context(&dependencies));
            let Some(tessdata) = tessdata_context(&dependencies, worker_cancel.as_ref())? else {
                return Ok(unidentified_model());
            };
            context.push_str(&tessdata);
            Ok(Some(context))
        }))
        .await;
        check_cancelled(cancel)?;
        return match result {
            Ok(Ok(context)) => Ok(context),
            Ok(Err(crate::XbergError::Cancelled)) => Err(crate::XbergError::Cancelled),
            Err(error) if error.is_cancelled() => Err(crate::XbergError::Cancelled),
            result => {
                super::cacheability::invalidate_current();
                tracing::warn!(
                    ?result,
                    "Cannot identify recognition-orientation model context; bypassing result cache"
                );
                Ok(None)
            }
        };
    }
    Ok(Some(String::new()))
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
enum Identified {
    Context(String),
    /// The script retry may read models the outer key cannot follow (a wildcard list, Khmer);
    /// nothing is cached.
    Bypass,
    /// A model file cannot be identified.
    Unidentified,
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
impl Identified {
    /// The context, or nothing when the operation must not be cached.
    fn into_context(self) -> Option<String> {
        match self {
            Self::Context(context) => Some(context),
            Self::Bypass => None,
            Self::Unidentified => unidentified_model(),
        }
    }
}

/// [`retry_and_tessdata_context`] answered from the memos alone, or `None` when it would have had
/// to read a model file, so the caller computes it again where files may be read.
///
/// The directories it resolves are bound ([`bind_primary_directory`]) only when its answer is
/// kept: a discarded attempt's directory is not one the key in use resolved.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn inline_context(
    dependencies: &[CacheDependency],
    cancel: Option<&CancellationToken>,
) -> Option<crate::Result<Identified>> {
    let outer = PENDING_BINDINGS.with(|pending| pending.replace(Some(Vec::new())));
    let result =
        crate::ocr::tessdata_download::without_reading_packs(|| retry_and_tessdata_context(dependencies, cancel));
    let bindings = PENDING_BINDINGS
        .with(|pending| pending.replace(outer))
        .unwrap_or_default();
    if result.is_some() {
        for binding in bindings {
            let languages: Vec<&str> = binding.languages.iter().map(String::as_str).collect();
            let selection = super::cacheability::PrimarySelection {
                model: binding.model,
                directory: binding.selected.as_deref(),
                languages: &languages,
            };
            bind_primary_directory(&selection, &binding.directory);
        }
    }
    result
}

/// A binding held for an inline attempt: the selection's model set, configured directory and
/// languages, and the directory the key resolved them to.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
struct PendingBinding {
    model: crate::core::config::TessdataModel,
    selected: Option<std::path::PathBuf>,
    languages: Vec<String>,
    directory: std::path::PathBuf,
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
type PendingBindings = Option<Vec<PendingBinding>>;

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
std::thread_local! {
    /// The bindings of the inline attempt running on this thread, held until it is kept.
    static PENDING_BINDINGS: std::cell::RefCell<PendingBindings> = const { std::cell::RefCell::new(None) };
}

/// Record that the key resolved `selection` to `directory`, or hold it for the inline attempt
/// running on this thread.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn bind_primary_directory(selection: &super::cacheability::PrimarySelection<'_>, directory: &std::path::Path) {
    let held = PENDING_BINDINGS.with(|pending| {
        pending.borrow_mut().as_mut().map(|bindings| {
            bindings.push(PendingBinding {
                model: selection.model,
                selected: selection.directory.map(std::path::Path::to_path_buf),
                languages: selection
                    .languages
                    .iter()
                    .map(|language| (*language).to_owned())
                    .collect(),
                directory: directory.to_path_buf(),
            });
        })
    });
    if held.is_none() {
        super::cacheability::bind_primary_directory(selection, directory);
    }
}

/// The context of requests with no orientation or PaddleOCR models: the script-retry context,
/// then the tessdata identities, as the blocking path joins them.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn retry_and_tessdata_context(
    dependencies: &[CacheDependency],
    cancel: Option<&CancellationToken>,
) -> crate::Result<Identified> {
    let mut context = match script_retry_cache_context(dependencies, cancel)? {
        Identified::Context(context) => context,
        other => return Ok(other),
    };
    let Some(tessdata) = tessdata_context(dependencies, cancel)? else {
        return Ok(Identified::Unidentified);
    };
    context.push_str(&tessdata);
    Ok(Identified::Context(context))
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn paddle_fallback_requested(dependencies: &[CacheDependency]) -> bool {
    #[cfg(all(paddle_ocr, feature = "pdf"))]
    {
        dependencies
            .iter()
            .any(|dependency| dependency.paddle_image_fallback.is_some())
    }
    #[cfg(not(all(paddle_ocr, feature = "pdf")))]
    {
        let _ = dependencies;
        false
    }
}

/// The PaddleOCR model state of every request the image fallback may run for, or nothing when
/// none may. Stats the model files on the caller's blocking thread; never reads or downloads.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn paddle_fallback_context(dependencies: &[CacheDependency]) -> String {
    #[cfg(all(paddle_ocr, feature = "pdf"))]
    {
        let mut hash = blake3::Hasher::new();
        let mut any = false;
        for ocr in dependencies
            .iter()
            .filter_map(|dependency| dependency.paddle_image_fallback.as_ref())
        {
            any = true;
            hash.update(crate::extractors::image::paddle_fallback_model_state(ocr).as_bytes());
        }
        if any {
            format!(":paddle-image-fallback-v1:{}", hash.finalize().to_hex())
        } else {
            String::new()
        }
    }
    #[cfg(not(all(paddle_ocr, feature = "pdf")))]
    {
        let _ = dependencies;
        String::new()
    }
}

/// The resolved directory and model-file identity of every Tesseract selection the requests may
/// run OCR with, or nothing when none may. `None` when a model file cannot be identified.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn tessdata_context(
    dependencies: &[CacheDependency],
    cancel: Option<&CancellationToken>,
) -> crate::Result<Option<String>> {
    use crate::ocr::processor::validation::TessdataEnv;

    let mut hash = blake3::Hasher::new();
    let mut any = false;
    for (index, dependency) in dependencies.iter().enumerate() {
        for selection in &dependency.tessdata {
            check_cancelled(cancel)?;
            any = true;
            hash.update(&(index as u64).to_le_bytes());
            let env = TessdataEnv::from_process().for_model(selection.tessdata_model);
            if !hash_tessdata_selection(&mut hash, selection, &env) {
                return Ok(None);
            }
        }
    }
    Ok(Some(if any {
        format!(":tessdata-v1:{}", hash.finalize().to_hex())
    } else {
        String::new()
    }))
}

/// Make the operation uncacheable because a model file cannot be identified, and return the
/// context that says so.
///
/// A platform that reports no modification time does so for every file and request, so the
/// warning is given once per process; the results stay uncached every time.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn unidentified_model() -> Option<String> {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    super::cacheability::invalidate_current();
    if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        tracing::warn!(
            "Cannot identify a Tesseract model file (no modification time, or unreadable); results that \
             may read it are not cached"
        );
    }
    None
}

/// Hash the model set of `selection`, the directory that serves it and the identity
/// ([`hash_pack_identities`](crate::ocr::processor::validation::hash_pack_identities)) of each of
/// its model files there. Returns false when a model file cannot be identified, so the key cannot
/// be trusted.
///
/// Stats files: it never creates a directory or downloads, and reads a model only to identify it
/// (a pinned-size pack against its pin, and any other pack by its bytes), on Unix and Windows once
/// per file version, since it runs for requests that may not reach OCR at all. A selection that
/// no directory serves yet (the engine would download its packs) is keyed on its set, languages,
/// candidate directories and the identity of the packs already in them instead; once the packs
/// exist the key changes, so nothing read before is served after.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
#[must_use]
fn hash_tessdata_selection(
    hash: &mut blake3::Hasher,
    selection: &ModelSelection,
    env: &crate::ocr::processor::validation::TessdataEnv,
) -> bool {
    use crate::ocr::processor::validation::{canonical_tessdata_dir, existing_tessdata_dir_for};

    frame(hash, selection.tessdata_model.as_str().as_bytes());
    let languages: Vec<&str> = selection
        .languages
        .iter()
        .flat_map(|entry| entry.split('+'))
        .map(str::trim)
        .collect();
    // ~keep The engine expands the wildcard to every model installed beside English.
    let wildcard = matches!(languages.as_slice(), [all] if *all == "*" || all.eq_ignore_ascii_case("all"));
    let required: Vec<String> = if wildcard {
        vec![crate::core::config::ocr::DEFAULT_OCR_LANGUAGE.to_owned()]
    } else {
        languages.iter().map(|language| (*language).to_owned()).collect()
    };
    // ~keep A name that is a path is rejected when OCR runs; its key must not stat or read the
    // file it names.
    if !wildcard
        && languages
            .iter()
            .any(|language| !language.is_empty() && !crate::core::config::ocr::is_tesseract_language_name(language))
    {
        hash.update(&[2]);
        for language in &languages {
            frame(hash, language.as_bytes());
        }
        return true;
    }
    let override_path = selection.directory.as_deref();
    let Some(directory) = existing_tessdata_dir_for(&required, override_path, env) else {
        return hash_unserved_selection(hash, &required, &languages, wildcard, override_path, env);
    };
    let directory = canonical_tessdata_dir(&directory);
    hash.update(&[1]);
    frame(hash, directory.as_os_str().as_encoded_bytes());
    // ~keep A wildcard is bound under the `*` sentinel, which the engine also reads under.
    let primary = super::cacheability::PrimarySelection {
        model: selection.tessdata_model,
        directory: override_path,
        languages: &languages,
    };
    bind_primary_directory(&primary, &directory);
    if wildcard {
        let installed = installed_packs(&directory);
        super::cacheability::observe_wildcard_languages(&directory, &installed.join("+"));
        hash_observed_packs(
            hash,
            &directory,
            &installed.iter().map(String::as_str).collect::<Vec<_>>(),
        )
    } else {
        hash_observed_packs(hash, &directory, &languages)
    }
}

/// Write `bytes` to `hash` behind their length, so adjacent fields cannot run together.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn frame(hash: &mut blake3::Hasher, bytes: &[u8]) {
    hash.update(&(bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

/// [`hash_tessdata_selection`] of a selection no directory serves yet: its candidate directories
/// and the identity of the packs already in them, then its languages. Returns false when a model
/// file cannot be identified.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
#[must_use]
fn hash_unserved_selection(
    hash: &mut blake3::Hasher,
    required: &[String],
    languages: &[&str],
    wildcard: bool,
    override_path: Option<&std::path::Path>,
    env: &crate::ocr::processor::validation::TessdataEnv,
) -> bool {
    use crate::ocr::processor::validation::{canonical_tessdata_dir, tessdata_search_dirs};

    hash.update(&[0]);
    let mut identified = true;
    for candidate in tessdata_search_dirs(override_path, env) {
        frame(hash, candidate.as_bytes());
        // ~keep A wrong pack in a verified directory that cannot be moved aside serves no key
        // here but is read as given, so its identity has to follow the file.
        let candidate = canonical_tessdata_dir(&candidate);
        let mut names = required.to_vec();
        if wildcard {
            let installed = installed_packs(&candidate);
            // ~keep The engine lists the directory once English appears in it; a list recorded
            // here, empty for a directory that does not exist yet, tells a pack added and removed
            // again from a key that never saw it.
            super::cacheability::observe_wildcard_languages(&canonical_once_created(&candidate), &installed.join("+"));
            names.extend(installed);
            names.sort();
            names.dedup();
        }
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        identified &= hash_observed_packs(hash, &candidate, &names);
    }
    for language in languages {
        frame(hash, language.as_bytes());
    }
    identified
}

/// `directory` as the engine canonicalizes it once it exists: made absolute, its nearest
/// existing ancestor resolved, with the rest of the path appended.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn canonical_once_created(directory: &std::path::Path) -> std::path::PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(directory) {
        return canonical;
    }
    if directory.is_relative()
        && let Ok(absolute) = std::path::absolute(directory)
    {
        return canonical_once_created(&absolute);
    }
    match (directory.parent(), directory.file_name()) {
        (Some(parent), Some(name)) if !parent.as_os_str().is_empty() => canonical_once_created(parent).join(name),
        _ => directory.to_path_buf(),
    }
}

/// The key side of a request that names `directory`, for tests of the engine side.
#[cfg(all(test, feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn key_for_tests(directory: &std::path::Path, languages: &[&str]) -> bool {
    let env = crate::ocr::processor::validation::TessdataEnv::from_process()
        .for_model(crate::core::config::TessdataModel::Fast);
    key_for_tests_in(directory, languages, &env)
}

/// [`key_for_tests`] with the tessdata environment given as an argument.
#[cfg(all(test, feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn key_for_tests_in(
    directory: &std::path::Path,
    languages: &[&str],
    env: &crate::ocr::processor::validation::TessdataEnv,
) -> bool {
    use crate::core::config::TessdataModel;
    let selection = ModelSelection {
        languages: languages.iter().map(|language| (*language).to_owned()).collect(),
        directory: Some(directory.to_path_buf()),
        tessdata_model: TessdataModel::Fast,
        mixed_pdf_khmer: false,
        vertical_japanese_retry: false,
    };
    hash_tessdata_selection(&mut blake3::Hasher::new(), &selection, env)
}

/// The languages of the `.traineddata` files in `directory` that the wildcard expands to, sorted,
/// as the engine lists them.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn installed_packs(directory: &std::path::Path) -> Vec<String> {
    let mut installed: Vec<String> = std::fs::read_dir(directory)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            name.strip_suffix(".traineddata")
                .filter(|language| crate::ocr::processor::validation::is_wildcard_language(language))
                .map(str::to_owned)
        })
        .collect();
    installed.sort();
    installed
}

/// [`hash_pack_identities`](crate::ocr::processor::validation::hash_pack_identities) of
/// `languages` in `directory`, also recorded as the identity this request's key saw, so the
/// engine that later reads them can tell a pack swapped and restored in between.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
#[must_use]
fn hash_observed_packs(hash: &mut blake3::Hasher, directory: &std::path::Path, languages: &[&str]) -> bool {
    let mut packs = blake3::Hasher::new();
    let identified =
        crate::ocr::processor::validation::hash_pack_identities(&mut packs, directory, languages.iter().copied());
    let identity = packs.finalize();
    // ~keep A candidate that does not exist yet has nothing to swap, and recording every
    // candidate of a cold multi-stage request would fill the observation bound.
    if identified && directory.is_dir() {
        super::cacheability::observe_primary_packs(directory, languages, identity);
    }
    hash.update(identity.as_bytes());
    identified
}

/// The vertical Japanese and Han retry models of every request, as the outer key follows them.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn script_retry_cache_context(
    dependencies: &[CacheDependency],
    cancel: Option<&CancellationToken>,
) -> crate::Result<Identified> {
    use crate::ocr::processor::{
        script_retry::{self, HanRetryModels},
        validation::TessdataEnv,
    };

    let mut checked = std::collections::HashSet::new();
    let mut retry = blake3::Hasher::new();
    for model in dependencies.iter().flat_map(|dependency| &dependency.script_retry) {
        check_cancelled(cancel)?;
        if !checked.insert(model) {
            continue;
        }
        let env = TessdataEnv::from_process().for_model(model.tessdata_model);
        let languages = model.languages.join("+");
        let directory = model.directory.as_deref();
        if checked.len() > MAX_MODEL_SELECTIONS
            || script_retry::requires_outer_cache_bypass(&languages)
            || (model.mixed_pdf_khmer && script_retry::requires_khmer_outer_cache_bypass(&languages, directory, &env))
        {
            return Ok(Identified::Bypass);
        }
        let revision = if model.vertical_japanese_retry {
            script_retry::outer_vertical_model_fingerprint(&languages, directory, &env)?
        } else {
            None
        };
        if let Some(revision) = revision {
            retry.update(&[1]);
            retry.update(revision.as_bytes());
        } else {
            retry.update(&[0]);
        }
        match script_retry::outer_han_retry_models(&languages, directory, &env) {
            HanRetryModels::Absent => {
                retry.update(&[0]);
            }
            HanRetryModels::Identified(identity) => {
                retry.update(&[1]);
                retry.update(identity.as_bytes());
            }
            HanRetryModels::Unidentified => return Ok(Identified::Unidentified),
        }
    }
    if checked.is_empty() {
        return Ok(Identified::Context(String::new()));
    }
    Ok(Identified::Context(format!(
        ":script-retry-outer-v3:{}",
        retry.finalize().to_hex()
    )))
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
#[derive(Clone, PartialEq, Eq, Hash)]
struct ModelSelection {
    languages: Vec<String>,
    directory: Option<std::path::PathBuf>,
    tessdata_model: crate::core::config::TessdataModel,
    mixed_pdf_khmer: bool,
    vertical_japanese_retry: bool,
}

/// Whether the extractor for `mime` extracts its children with the request's config, so a page
/// image or PDF inside one is read with the request's Tesseract models even though the input is
/// neither. The MIME types are those the built-in extractors register and their aliases, and each
/// extracts its children only while `max_archive_depth` allows another level. Excel counts only
/// for its OOXML types, the ones that carry embedded objects.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn extracts_children(config: &ExtractionConfig, mime: &str) -> bool {
    #[allow(unused_imports)]
    use crate::plugins::DocumentExtractor;

    // ~keep The extractors register canonical types only, so an alias hint is resolved first.
    let mime = crate::core::mime::canonical_mime_type(mime).unwrap_or(mime);
    let handles = |types: &[&str]| types.iter().any(|supported| supported.eq_ignore_ascii_case(mime));
    // ~keep Every format below extracts its children one level deeper than itself, so none does
    // when no depth is left.
    if config.max_archive_depth == 0 {
        let _ = &handles;
        return false;
    }
    #[cfg(feature = "archives")]
    {
        use crate::extractors::{GzipExtractor, SevenZExtractor, TarExtractor, ZipExtractor};
        if handles(ZipExtractor.supported_mime_types())
            || handles(TarExtractor.supported_mime_types())
            || handles(SevenZExtractor.supported_mime_types())
            || handles(GzipExtractor.supported_mime_types())
        {
            return true;
        }
        #[cfg(feature = "office")]
        {
            if handles(crate::extractors::ShapefileBundleExtractor.supported_mime_types()) {
                return true;
            }
        }
    }
    #[cfg(feature = "hwp")]
    if handles(crate::extractors::HwpExtractor::new().supported_mime_types()) {
        return true;
    }
    #[cfg(feature = "hwpx")]
    if handles(crate::extractors::HwpxExtractor::new().supported_mime_types()) {
        return true;
    }
    #[cfg(feature = "email")]
    {
        use crate::extractors::{EmailExtractor, PstExtractor};
        if handles(EmailExtractor.supported_mime_types()) || handles(PstExtractor.supported_mime_types()) {
            return true;
        }
    }
    #[cfg(feature = "office")]
    {
        use crate::extractors::{doc::DocExtractor, docx::DocxExtractor, ppt::PptExtractor, pptx::PptxExtractor};
        if handles(DocExtractor::new().supported_mime_types())
            || handles(DocxExtractor.supported_mime_types())
            || handles(crate::extractors::EpubExtractor.supported_mime_types())
            || handles(crate::extractors::RtfExtractor::new().supported_mime_types())
            || handles(PptxExtractor.supported_mime_types())
            || handles(PptExtractor.supported_mime_types())
        {
            return true;
        }
    }
    #[cfg(all(feature = "office", any(feature = "excel", feature = "excel-wasm")))]
    return crate::extractors::excel::is_ooxml_zip_mime(mime);
    #[cfg(not(all(feature = "office", any(feature = "excel", feature = "excel-wasm"))))]
    false
}

/// Whether OCR may run for an input of `mime` (already stripped of parameters): an image, a PDF,
/// an input of unknown type, one whose embedded images are read, or a container whose children
/// are, among the built-in extractors. Every model selector asks this, so none keys fewer inputs
/// than another.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn may_run_ocr(config: &ExtractionConfig, mime: Option<&str>) -> bool {
    let Some(mime) = mime.filter(|mime| !mime.is_empty()) else {
        return true;
    };
    if mime.eq_ignore_ascii_case("text/plain") {
        return false;
    }
    mime.split('/')
        .next()
        .is_some_and(|kind| kind.eq_ignore_ascii_case("image"))
        || (cfg!(feature = "pdf") && mime.eq_ignore_ascii_case("application/pdf"))
        || config.runs_ocr_on_embedded_images()
        || extracts_children(config, mime)
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
impl ModelSelection {
    /// The script-retry models of the `ocr` section and of each Tesseract pipeline stage, as the
    /// processor running that read would select them. Past the selection bound the outer cache
    /// is bypassed ([`script_retry_cache_context`]).
    fn for_script_retry(config: &ExtractionConfig, mime: Option<&str>) -> Vec<Self> {
        if !config.use_cache || config.effective_disable_ocr() {
            return Vec::new();
        }
        let mime = mime.map(|mime| mime.split(';').next().unwrap_or_default().trim());
        if mime.is_some_and(|mime| mime.eq_ignore_ascii_case("text/plain")) {
            return Vec::new();
        }
        #[cfg(feature = "layout-detection")]
        let image = mime.is_some_and(|mime| {
            mime.split('/')
                .next()
                .is_some_and(|kind| kind.eq_ignore_ascii_case("image"))
        });
        let pdf = cfg!(feature = "pdf") && mime.is_some_and(|mime| mime.eq_ignore_ascii_case("application/pdf"));
        if !may_run_ocr(config, mime) {
            return Vec::new();
        }
        let default_ocr = config.ocr_or_default();
        let ocr: &crate::core::config::OcrConfig = &default_ocr;

        // Layout region OCR can request text even when the whole-image OCR format is hOCR or TSV. ~keep
        #[cfg(feature = "layout-detection")]
        let region_ocr = (image || mime.is_none_or(str::is_empty)) && config.layout.is_some();
        #[cfg(not(feature = "layout-detection"))]
        let region_ocr = false;
        let children = mime.is_some_and(|mime| extracts_children(config, mime));
        let tessdata_model = ocr.effective_tessdata_model();
        // ~keep An explicit pipeline never requests the mixed-PDF Khmer retry: the forced retry
        // needs the default pipeline and the mixed hint is set only on the single-backend route.
        let pipeline = ocr.pipeline.is_some();
        let selection = |backend: &str,
                         languages: Vec<String>,
                         directory: Option<&std::path::Path>,
                         tesseract: Option<&crate::types::TesseractConfig>| {
            if !crate::plugins::registry::backend_is(backend, crate::plugins::registry::TESSERACT) {
                return None;
            }
            if !region_ocr
                && tesseract.is_some_and(|tesseract| {
                    !crate::ocr::processor::script_retry::supports_retry_format(tesseract.output_format.as_str())
                })
            {
                return None;
            }
            let mixed_pdf_khmer = !pipeline
                && (pdf || children || mime.is_none_or(str::is_empty))
                && cfg!(feature = "pdf")
                && config.ocr.is_some()
                && !config.ocr_mode.forces_all()
                && !config.requests_scanned_pages();
            if !mixed_pdf_khmer && !crate::ocr::processor::script_retry::may_retry_language(&languages.join("+")) {
                return None;
            }
            Some(Self {
                languages,
                directory: directory.map(std::path::Path::to_path_buf),
                tessdata_model,
                mixed_pdf_khmer,
                vertical_japanese_retry: tesseract
                    .and_then(|tesseract| tesseract.psm)
                    .is_none_or(|psm| matches!(psm, 3 | 11)),
            })
        };
        // ~keep With a pipeline the section's own backend reads only embedded images; a build
        // without `pdf` has no pipeline runner and reads with the section.
        let section_reads = !(cfg!(feature = "pdf") && pipeline) || config.runs_ocr_on_embedded_images();
        #[cfg_attr(not(feature = "pdf"), allow(unused_mut))]
        let mut selections: Vec<Self> = section_reads
            .then(|| {
                selection(
                    &ocr.backend,
                    ocr.tesseract_languages(),
                    ocr.tessdata_path.as_deref(),
                    ocr.tesseract_config.as_ref(),
                )
            })
            .flatten()
            .into_iter()
            .collect();
        #[cfg(feature = "pdf")]
        Self::push_stage_retries(&mut selections, ocr, selection);
        selections
    }

    /// The script-retry selection of each Tesseract stage of `ocr`'s pipeline: a stage runs the
    /// same processor, so its first read can load the Han and vertical Japanese retry models of
    /// its own languages.
    #[cfg(feature = "pdf")]
    fn push_stage_retries(
        selections: &mut Vec<Self>,
        ocr: &crate::core::config::OcrConfig,
        selection: impl Fn(
            &str,
            Vec<String>,
            Option<&std::path::Path>,
            Option<&crate::types::TesseractConfig>,
        ) -> Option<Self>,
    ) {
        let Some(pipeline) = &ocr.pipeline else {
            return;
        };
        for stage in &pipeline.stages {
            if selections.len() > MAX_MODEL_SELECTIONS {
                break;
            }
            let inputs = crate::extractors::pdf::ocr::stage_model_inputs::StageModelInputs::new(ocr, stage);
            if let Some(stage) = selection(
                inputs.backend(),
                inputs.languages(),
                inputs.directory(),
                inputs.tesseract(),
            ) && !selections.contains(&stage)
            {
                selections.push(stage);
            }
        }
    }

    /// The Tesseract models the request may read when OCR runs: those of the `ocr` section, or of
    /// the default one OCR runs with when there is none, and of each Tesseract pipeline stage.
    /// Empty when OCR cannot run for the request. Read from the config alone.
    ///
    /// The backend is not asked: other backends still read with Tesseract for orientation and
    /// recovery probes. A selection whose models are never used costs a `stat` per file on Unix
    /// and Windows; elsewhere every pack is read in full per request (no digest memo), as a
    /// container's children make a selection for inputs that may hold no scan at all.
    fn for_tessdata(config: &ExtractionConfig, mime: Option<&str>) -> Vec<Self> {
        if !config.use_cache || config.effective_disable_ocr() {
            return Vec::new();
        }
        let mime = mime.map(|mime| mime.split(';').next().unwrap_or_default().trim());
        if mime.is_some_and(|mime| mime.eq_ignore_ascii_case("text/plain")) {
            return Vec::new();
        }
        if !may_run_ocr(config, mime) {
            return Vec::new();
        }
        let default_ocr = config.ocr_or_default();
        let ocr: &crate::core::config::OcrConfig = &default_ocr;
        let tessdata_model = ocr.effective_tessdata_model();
        let selection = move |languages, directory| Self {
            languages,
            directory,
            tessdata_model,
            mixed_pdf_khmer: false,
            vertical_japanese_retry: false,
        };
        #[cfg_attr(not(feature = "pdf"), allow(unused_mut))]
        let mut selections = vec![selection(ocr.tesseract_languages(), ocr.tessdata_path.clone())];
        #[cfg(feature = "pdf")]
        if let Some(pipeline) = &ocr.pipeline {
            for stage in &pipeline.stages {
                let inputs = crate::extractors::pdf::ocr::stage_model_inputs::StageModelInputs::new(ocr, stage);
                if !crate::plugins::registry::backend_is(inputs.backend(), crate::plugins::registry::TESSERACT) {
                    continue;
                }
                if selections.len() > MAX_MODEL_SELECTIONS {
                    break;
                }
                let stage = selection(inputs.languages(), inputs.directory().map(std::path::Path::to_path_buf));
                if !selections.contains(&stage) {
                    selections.push(stage);
                }
            }
        }
        selections
    }

    fn for_config(config: &ExtractionConfig, mime: Option<&str>) -> Option<Self> {
        if !config.use_cache || config.effective_disable_ocr() {
            return None;
        }
        let mime = mime
            .map(|mime| mime.split(';').next().unwrap_or_default().trim())
            .filter(|mime| !mime.is_empty());
        #[cfg_attr(not(feature = "pdf"), allow(unused_variables))]
        let pdf = mime.is_none_or(|mime| mime.eq_ignore_ascii_case("application/pdf"));
        #[cfg_attr(not(feature = "pdf"), allow(unused_variables))]
        let children = mime.is_some_and(|mime| extracts_children(config, mime));
        let ocr = config.ocr.as_ref()?;
        #[cfg(feature = "pdf")]
        if ocr.pipeline.is_some() {
            return None;
        }
        if !may_run_ocr(config, mime)
            || !ocr.enabled
            || !crate::plugins::registry::backend_is(&ocr.backend, crate::plugins::registry::TESSERACT)
        {
            return None;
        }
        let explicit_osd = matches!(
            ocr.tesseract_config.as_ref().and_then(|tesseract| tesseract.psm),
            Some(0 | 1 | 12)
        );
        #[cfg(feature = "pdf")]
        let retry = (pdf || children) && crate::extractors::pdf::ocr::recognition_retry_eligible(config.plugins(), ocr);
        #[cfg(not(feature = "pdf"))]
        let retry = false;
        if !explicit_osd && !retry {
            return None;
        }
        Some(Self {
            languages: ocr.tesseract_languages(),
            directory: ocr.tessdata_path.clone(),
            tessdata_model: config.effective_tessdata_model(),
            mixed_pdf_khmer: false,
            vertical_japanese_retry: false,
        })
    }
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn fingerprint_models(dependencies: &[CacheDependency], cancel: Option<&CancellationToken>) -> crate::Result<String> {
    let mut revisions = std::collections::HashMap::new();
    fingerprint_models_using(dependencies, cancel, |model| {
        model_fingerprint_with_reader(model, &mut revisions, super::cacheability::osd_identity)
    })
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn fingerprint_models_using(
    dependencies: &[CacheDependency],
    cancel: Option<&CancellationToken>,
    mut read_model: impl FnMut(&ModelSelection) -> crate::Result<blake3::Hash>,
) -> crate::Result<String> {
    let mut hash = blake3::Hasher::new();
    let mut snapshots = std::collections::HashMap::new();
    hash.update(b"recognition-osd-cache-context-v4");
    for (index, dependency) in dependencies.iter().enumerate() {
        check_cancelled(cancel)?;
        for model in dependency.model.iter().chain(&dependency.stage_models) {
            check_cancelled(cancel)?;
            hash.update(&(index as u64).to_le_bytes());
            let fingerprint = if let Some(fingerprint) = snapshots.get(model) {
                *fingerprint
            } else {
                if snapshots.len() >= MAX_MODEL_SELECTIONS {
                    super::cacheability::invalidate_current();
                    return Err(crate::XbergError::validation(
                        "OSD cache dependency observation bound exceeded",
                    ));
                }
                let fingerprint = read_model(model)?;
                snapshots.insert(model.clone(), fingerprint);
                fingerprint
            };
            hash.update(fingerprint.as_bytes());
        }
    }
    Ok(hash.finalize().to_hex().to_string())
}

#[cfg(all(test, feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
fn model_fingerprint(model: &ModelSelection) -> crate::Result<blake3::Hash> {
    model_fingerprint_with_reader(
        model,
        &mut std::collections::HashMap::new(),
        super::cacheability::osd_identity,
    )
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn model_fingerprint_with_reader(
    model: &ModelSelection,
    revisions: &mut std::collections::HashMap<std::path::PathBuf, blake3::Hash>,
    mut read_revision: impl FnMut(&std::path::Path) -> crate::Result<blake3::Hash>,
) -> crate::Result<blake3::Hash> {
    use crate::ocr::processor::validation::{TessdataEnv, existing_tessdata_dir_for};
    let mut hash = blake3::Hasher::new();
    let env = TessdataEnv::from_process().for_model(model.tessdata_model);
    // ~keep The primary packs enter the key by identity, the way the tessdata context hashes them:
    // a pack that is not installed yet is keyed by its candidate directories, so a request is not
    // uncacheable until some OCR downloads it, and a read costs a `stat` per file on Unix and Windows.
    let Some(directory) = existing_tessdata_dir_for(&model.languages, model.directory.as_deref(), &env) else {
        hash.update(b"primary-language-unavailable");
        if !hash_tessdata_selection(&mut hash, model, &env) {
            super::cacheability::invalidate_current();
        }
        return Ok(hash.finalize());
    };
    let directory = std::fs::canonicalize(directory)?;
    let path = directory.as_os_str().as_encoded_bytes();
    hash.update(&(path.len() as u64).to_le_bytes());
    hash.update(path);
    let revision = if let Some(revision) = revisions.get(&directory) {
        *revision
    } else {
        let revision = read_revision(&directory)?;
        revisions.insert(directory.clone(), revision);
        revision
    };
    hash.update(revision.as_bytes());
    if !hash_tessdata_selection(&mut hash, model, &env) {
        super::cacheability::invalidate_current();
    }
    Ok(hash.finalize())
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
const MAX_MODEL_SELECTIONS: usize = 64;

#[cfg(all(feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
impl CacheDependency {
    fn collect_stage_models(&mut self, config: &ExtractionConfig, mime: Option<&str>) {
        if !config.use_cache || config.effective_disable_ocr() {
            return;
        }
        let Some(ocr) = config.ocr.as_ref().filter(|ocr| ocr.enabled) else {
            return;
        };
        let Some(pipeline) = &ocr.pipeline else {
            return;
        };
        let mime = mime.map(|mime| mime.split(';').next().unwrap_or_default().trim());
        if !may_run_ocr(config, mime) {
            return;
        }
        let tesseract_stages = pipeline
            .stages
            .iter()
            .filter(|stage| crate::plugins::registry::backend_is(&stage.backend, crate::plugins::registry::TESSERACT))
            .count();
        if tesseract_stages > MAX_MODEL_SELECTIONS {
            self.uncertifiable = true;
            return;
        }
        for stage in &pipeline.stages {
            let inputs = crate::extractors::pdf::ocr::stage_model_inputs::StageModelInputs::new(ocr, stage);
            if !crate::plugins::registry::backend_is(inputs.backend(), crate::plugins::registry::TESSERACT)
                || !matches!(inputs.tesseract().and_then(|tesseract| tesseract.psm), Some(0 | 1 | 12))
            {
                continue;
            }
            let model = ModelSelection {
                languages: inputs.languages(),
                directory: inputs.directory().map(std::path::Path::to_path_buf),
                tessdata_model: config.effective_tessdata_model(),
                mixed_pdf_khmer: false,
                vertical_japanese_retry: false,
            };
            if !self.stage_models.contains(&model) {
                self.stage_models.push(model);
            }
        }
    }
}

#[cfg(all(test, feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::core::config::OcrConfig;

    fn keyed() -> ExtractionConfig {
        ExtractionConfig {
            use_cache: true,
            ..Default::default()
        }
    }

    fn configuration(directory: &std::path::Path) -> ExtractionConfig {
        ExtractionConfig {
            use_cache: true,
            ocr: Some(OcrConfig {
                tessdata_path: Some(directory.into()),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    async fn orientation_context(config: &ExtractionConfig) -> Option<String> {
        let mut dependency = CacheDependency::for_config(config, Some("application/pdf"));
        dependency.script_retry.clear();
        dependency.tessdata.clear();
        fingerprint(&[dependency], None).await.unwrap()
    }

    #[tokio::test]
    async fn a_failed_dependency_check_counts_as_changed_instead_of_an_error() {
        let context = fingerprint(&[], None).await.unwrap();
        let cancelled = CancellationToken::new();
        cancelled.cancel();

        assert!(context_unchanged(&[], None, &context).await);
        assert!(!context_unchanged(&[], Some(&cancelled), &context).await);
    }

    #[tokio::test]
    async fn model_context_changes_with_presence_equal_length_content_and_primary_root() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("eng.traineddata"), b"language fixture").unwrap();
        let config = configuration(root.path());
        let missing = orientation_context(&config).await;
        std::fs::write(root.path().join("osd.traineddata"), b"model first").unwrap();
        let present = orientation_context(&config).await;
        assert_ne!(missing, present);
        assert_eq!(present, orientation_context(&config).await);
        std::fs::write(root.path().join("osd.traineddata"), b"model other").unwrap();
        let changed = orientation_context(&config).await;
        assert_ne!(present, changed, "equal-length model bytes must affect result identity");
        let other = tempfile::tempdir().unwrap();
        for name in ["eng", "osd"] {
            std::fs::copy(
                root.path().join(format!("{name}.traineddata")),
                other.path().join(format!("{name}.traineddata")),
            )
            .unwrap();
        }
        assert_ne!(changed, orientation_context(&configuration(other.path())).await);
    }

    #[tokio::test]
    async fn explicit_policies_and_non_pdf_inputs_do_not_read_model_artifacts() {
        let root = tempfile::tempdir().unwrap();
        let mut config = configuration(root.path());
        config
            .ocr
            .as_mut()
            .unwrap()
            .tesseract_config
            .get_or_insert_default()
            .psm = Some(11);
        assert_eq!(orientation_context(&config).await.as_deref(), Some(""));
        config.ocr.as_mut().unwrap().tesseract_config = None;
        for explicit in [Some(true), Some(false)] {
            config.ocr.as_mut().unwrap().auto_rotate = explicit;
            assert!(
                CacheDependency::for_config(&config, Some("application/pdf"))
                    .model
                    .is_none(),
                "{explicit:?} never reads OSD"
            );
            assert_eq!(orientation_context(&config).await.as_deref(), Some(""));
        }
        config.ocr.as_mut().unwrap().auto_rotate = None;
        assert!(
            CacheDependency::for_config(&config, Some("application/pdf"))
                .model
                .is_some(),
            "an unset policy depends on the OSD pack"
        );
        config.ocr.as_mut().unwrap().language = vec!["jpn_vert".into()];
        assert!(
            CacheDependency::for_config(&config, Some("application/pdf"))
                .model
                .is_none()
        );
        assert_eq!(orientation_context(&config).await.as_deref(), Some(""));
        config.ocr.as_mut().unwrap().language = vec!["eng".into()];
        config.ocr_embedded_images = Some(false);
        let dependency = CacheDependency::for_config(&config, Some("text/plain"));
        assert!(dependency.model.is_none());
        assert_eq!(fingerprint(&[dependency], None).await.unwrap().as_deref(), Some(""));
        config.ocr_mode = crate::OcrMode::Disabled;
        assert_eq!(orientation_context(&config).await.as_deref(), Some(""));
        config.ocr_mode = crate::OcrMode::Auto;
        config.ocr.as_mut().unwrap().enabled = false;
        assert!(
            CacheDependency::for_config(&config, Some("application/pdf"))
                .model
                .is_none()
        );
        assert_eq!(orientation_context(&config).await.as_deref(), Some(""));
    }

    #[test]
    fn every_request_that_may_run_ocr_selects_its_tesseract_models() {
        let selected = |config: &ExtractionConfig, mime: Option<&str>| {
            CacheDependency::for_config(config, mime)
                .tessdata
                .iter()
                .map(|selection| (selection.languages.join("+"), selection.tessdata_model))
                .collect::<Vec<_>>()
        };
        let fast = crate::core::config::TessdataModel::Fast;
        let best = crate::core::config::TessdataModel::Best;
        let docx = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

        let default = keyed();
        for mime in [
            Some("application/pdf"),
            Some("image/png"),
            Some("IMAGE/JPEG; q=1"),
            None,
        ] {
            assert_eq!(selected(&default, mime), [("eng".to_string(), fast)], "{mime:?}");
        }
        assert_eq!(
            selected(&default, Some(docx)),
            if cfg!(feature = "office") {
                vec![("eng".to_string(), fast)]
            } else {
                vec![]
            },
            "embedded objects are extracted with the same config while max_archive_depth allows"
        );
        let flat = ExtractionConfig {
            use_cache: true,
            max_archive_depth: 0,
            ..Default::default()
        };
        assert!(
            selected(&flat, Some(docx)).is_empty(),
            "no children, no model dependency"
        );
        assert!(
            selected(&default, Some("text/csv")).is_empty(),
            "no OCR, no model dependency"
        );
        assert!(selected(&default, Some("text/plain")).is_empty());

        let top_level = ExtractionConfig {
            use_cache: true,
            tessdata_model: Some(best),
            ..Default::default()
        };
        assert_eq!(
            selected(&top_level, Some("application/pdf")),
            [("eng".to_string(), best)],
            "the inherited set reaches a request with no ocr section"
        );

        let mut with_section = ExtractionConfig {
            use_cache: true,
            ocr: Some(OcrConfig {
                language: vec!["deu".into(), "fra".into()],
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            selected(&with_section, Some("image/png")),
            [("deu+fra".to_string(), fast)]
        );
        with_section.use_cache = false;
        assert!(selected(&with_section, Some("image/png")).is_empty());
        with_section.use_cache = true;
        with_section.ocr_mode = crate::OcrMode::Disabled;
        assert!(selected(&with_section, Some("image/png")).is_empty());
    }

    #[test]
    fn containers_that_ocr_their_children_select_the_tesseract_models() {
        let selected =
            |config: &ExtractionConfig, mime: &str| CacheDependency::for_config(config, Some(mime)).tessdata.len();
        let default = keyed();
        let archives = cfg!(feature = "archives");
        let email = cfg!(feature = "email");
        let office = cfg!(feature = "office");
        let excel = cfg!(all(feature = "office", any(feature = "excel", feature = "excel-wasm")));
        let docx = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
        for (mime, registered) in [
            ("application/zip", archives),
            ("Application/ZIP; charset=binary", archives),
            ("application/x-zip-compressed", archives),
            ("application/x-tar", archives),
            ("application/tar", archives),
            ("application/x-gtar", archives),
            ("application/x-ustar", archives),
            ("application/gzip", archives),
            ("application/x-gzip", archives),
            ("application/x-7z-compressed", archives),
            ("application/vnd.shp+zip", archives && office),
            ("message/rfc822", email),
            ("application/vnd.ms-outlook", email),
            ("application/vnd.ms-outlook-pst", email),
            (docx, office),
            ("application/docx", office),
            (
                "application/vnd.openxmlformats-officedocument.presentationml.presentation",
                office,
            ),
            ("application/vnd.ms-powerpoint", office),
            (
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                excel,
            ),
            ("application/vnd.ms-excel.sheet.macroEnabled.12", excel),
            ("application/vnd.ms-excel.sheet.macroenabled.12", excel),
            ("application/vnd.ms-excel", false),
            ("application/vnd.oasis.opendocument.spreadsheet", false),
        ] {
            assert_eq!(selected(&default, mime), usize::from(registered), "{mime}");
        }
        let flat = ExtractionConfig {
            use_cache: true,
            max_archive_depth: 0,
            ..Default::default()
        };
        assert_eq!(
            selected(&flat, docx),
            0,
            "an Office file with no depth left extracts no children"
        );
        let disabled = ExtractionConfig {
            use_cache: true,
            ocr_mode: crate::OcrMode::Disabled,
            ..Default::default()
        };
        assert_eq!(selected(&disabled, "application/zip"), 0);
    }

    #[test]
    fn a_container_of_scans_keys_the_osd_and_retry_models_like_a_pdf() {
        let osd: ExtractionConfig = serde_json::from_value(serde_json::json!({
            "use_cache": true,
            "ocr_embedded_images": false,
            "ocr": {"backend": "tesseract", "tesseract_config": {"psm": 1}}
        }))
        .unwrap();
        for (mime, registered) in [
            ("application/zip", cfg!(feature = "archives")),
            ("application/x-gzip", cfg!(feature = "archives")),
            ("message/rfc822", cfg!(feature = "email")),
        ] {
            assert_eq!(
                ModelSelection::for_config(&osd, Some(mime)).is_some(),
                registered,
                "{mime}"
            );
        }
        assert!(ModelSelection::for_config(&osd, Some("text/plain")).is_none());

        let retry: ExtractionConfig = serde_json::from_value(serde_json::json!({
            "use_cache": true,
            "ocr_embedded_images": false,
            "ocr": {"backend": "tesseract"}
        }))
        .unwrap();
        assert!(
            ModelSelection::for_config(&retry, Some("application/pdf")).is_some(),
            "a PDF takes the recognition retry on its own"
        );
        assert_eq!(
            ModelSelection::for_config(&retry, Some("application/zip")).is_some(),
            cfg!(feature = "archives"),
            "a container's PDF children take the recognition retry like a PDF"
        );
    }

    #[tokio::test]
    async fn a_missing_primary_pack_keeps_the_request_cacheable_and_the_key_follows_it() {
        use crate::core::extractor::cacheability;

        let models = tempfile::tempdir().unwrap();
        let selection = ModelSelection {
            // ~keep A language no cache or system directory can already hold.
            languages: vec!["zzcold".into()],
            directory: Some(models.path().to_owned()),
            tessdata_model: crate::core::config::TessdataModel::Fast,
            mixed_pdf_khmer: false,
            vertical_japanese_retry: false,
        };
        let fingerprint = || {
            model_fingerprint_with_reader(
                &selection,
                &mut std::collections::HashMap::new(),
                cacheability::osd_identity,
            )
            .unwrap()
        };

        cacheability::scope(async {
            let cold = fingerprint();
            assert!(cacheability::is_cacheable(), "a missing pack does not turn caching off");
            assert_eq!(cold, fingerprint());
            std::fs::write(models.path().join("zzcold.traineddata"), b"english model").unwrap();
            assert_ne!(cold, fingerprint(), "the key changes once the pack exists");
        })
        .await;
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn a_second_fingerprint_of_settled_models_reads_no_pack() {
        use crate::core::extractor::cacheability;
        use crate::ocr::tessdata_download::without_reading_packs;

        let models = tempfile::tempdir().unwrap();
        for name in ["eng", "osd"] {
            std::fs::write(models.path().join(format!("{name}.traineddata")), name).unwrap();
            crate::ocr::processor::validation::wait_until_settled(&models.path().join(format!("{name}.traineddata")));
        }
        let selection = ModelSelection {
            languages: vec!["eng".into()],
            directory: Some(models.path().to_owned()),
            tessdata_model: crate::core::config::TessdataModel::Fast,
            mixed_pdf_khmer: false,
            vertical_japanese_retry: false,
        };
        let fingerprint = || {
            model_fingerprint_with_reader(
                &selection,
                &mut std::collections::HashMap::new(),
                cacheability::osd_identity,
            )
        };

        assert!(
            without_reading_packs(|| cacheability::osd_identity(models.path())).is_none(),
            "a cold memo cannot answer without reading the orientation model"
        );
        assert!(
            without_reading_packs(fingerprint).is_none(),
            "a cold memo cannot answer without reading a pack"
        );
        let first = fingerprint().unwrap();
        // ~keep A run that may only consult the memo fails if it has to read a file.
        let second = without_reading_packs(fingerprint).expect("every digest is memoized after the first read");
        assert_eq!(first, second.unwrap());
    }

    #[test]
    fn a_pipeline_longer_than_the_selection_bound_makes_every_input_uncertifiable() {
        let stages: Vec<_> = (0..=MAX_MODEL_SELECTIONS)
            .map(|_| serde_json::json!({"backend": "tesseract"}))
            .collect();
        let ocr: OcrConfig = serde_json::from_value(serde_json::json!({"pipeline": {"stages": stages}})).unwrap();
        let config = ExtractionConfig {
            use_cache: true,
            ocr: Some(ocr),
            ..Default::default()
        };
        let mut mimes = vec!["application/pdf", "image/png"];
        if cfg!(feature = "archives") {
            mimes.push("application/zip");
        }
        if cfg!(feature = "email") {
            mimes.push("message/rfc822");
        }
        for mime in mimes {
            assert!(CacheDependency::for_config(&config, Some(mime)).uncertifiable, "{mime}");
        }
        assert!(!CacheDependency::for_config(&keyed(), Some("application/pdf")).uncertifiable);
    }

    #[test]
    fn stages_of_other_backends_do_not_count_toward_the_selection_bound() {
        let mut stages: Vec<_> = (0..MAX_MODEL_SELECTIONS)
            .map(|_| serde_json::json!({"backend": "tesseract", "tesseract_config": {"psm": 1}}))
            .collect();
        stages.push(serde_json::json!({"backend": "paddleocr"}));
        let ocr: OcrConfig = serde_json::from_value(serde_json::json!({"pipeline": {"stages": stages}})).unwrap();
        let config = ExtractionConfig {
            use_cache: true,
            ocr: Some(ocr),
            ..Default::default()
        };
        assert_eq!(
            config.ocr.as_ref().unwrap().pipeline.as_ref().unwrap().stages.len(),
            MAX_MODEL_SELECTIONS + 1
        );
        assert!(!CacheDependency::for_config(&config, Some("application/pdf")).uncertifiable);
    }

    #[tokio::test]
    async fn a_wrong_best_pack_swapped_and_restored_between_two_keys_cannot_publish() {
        use crate::core::config::TessdataModel;
        use crate::core::extractor::cacheability;
        use crate::ocr::processor::validation::{TessdataEnv, model_cache_dir};

        let cache = tempfile::tempdir().unwrap();
        let managed = model_cache_dir(cache.path(), TessdataModel::Best);
        std::fs::create_dir_all(&managed).unwrap();
        let pack = managed.join("eng.traineddata");
        std::fs::write(&pack, b"not the pinned best pack").unwrap();
        let selection = ModelSelection {
            languages: vec!["eng".into()],
            directory: None,
            tessdata_model: TessdataModel::Best,
            mixed_pdf_khmer: false,
            vertical_japanese_retry: false,
        };
        let env = TessdataEnv {
            tessdata_prefix: None,
            cache_dir: Some(cache.path().into()),
            system_paths: false,
            model: TessdataModel::Best,
            model_store_roots: Vec::new(),
        };
        let key = || {
            let mut hash = blake3::Hasher::new();
            assert!(hash_tessdata_selection(&mut hash, &selection, &env));
        };

        cacheability::scope(async {
            key();
            assert!(cacheability::can_publish_outer_result());
            std::fs::write(&pack, b"another wrong pack, read meanwhile").unwrap();
            key();
            std::fs::write(&pack, b"not the pinned best pack").unwrap();
            key();
            assert!(!cacheability::can_publish_outer_result());
        })
        .await;
    }

    #[test]
    fn a_wildcard_request_served_by_a_wrong_best_pack_is_keyed_on_every_installed_pack() {
        use crate::core::config::TessdataModel;
        use crate::ocr::processor::validation::{TessdataEnv, model_cache_dir};

        let cache = tempfile::tempdir().unwrap();
        let managed = model_cache_dir(cache.path(), TessdataModel::Best);
        std::fs::create_dir_all(&managed).unwrap();
        std::fs::write(managed.join("eng.traineddata"), b"not the pinned best pack").unwrap();
        let german = managed.join("deu.traineddata");
        std::fs::write(&german, b"first german model").unwrap();
        let selection = ModelSelection {
            languages: vec!["*".into()],
            directory: None,
            tessdata_model: TessdataModel::Best,
            mixed_pdf_khmer: false,
            vertical_japanese_retry: false,
        };
        let env = TessdataEnv {
            tessdata_prefix: None,
            cache_dir: Some(cache.path().into()),
            system_paths: false,
            model: TessdataModel::Best,
            model_store_roots: Vec::new(),
        };
        let key = || {
            let mut hash = blake3::Hasher::new();
            assert!(hash_tessdata_selection(&mut hash, &selection, &env));
            hash.finalize()
        };

        let before = key();
        assert_eq!(before, key());
        // ~keep A different length: two writes in one clock tick can share a modification time.
        std::fs::write(&german, b"a replaced german model").unwrap();
        assert_ne!(before, key(), "the engine reads every installed pack for the wildcard");
    }

    #[test]
    fn a_language_that_is_a_path_is_keyed_by_name_without_touching_the_file_it_names() {
        use crate::ocr::processor::validation::TessdataEnv;

        let models = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let named = models.path().join("x.traineddata");
        std::fs::write(&named, b"a model that must not be read").unwrap();
        let path_language = format!("{}/x", models.path().display());
        let selection = |language: &str| ModelSelection {
            languages: vec![language.into()],
            directory: None,
            tessdata_model: crate::core::config::TessdataModel::Fast,
            mixed_pdf_khmer: false,
            vertical_japanese_retry: false,
        };
        let env = TessdataEnv {
            tessdata_prefix: None,
            cache_dir: Some(cache.path().into()),
            system_paths: false,
            model: crate::core::config::TessdataModel::Fast,
            model_store_roots: Vec::new(),
        };
        let context = || {
            let mut hash = blake3::Hasher::new();
            assert!(hash_tessdata_selection(&mut hash, &selection(&path_language), &env));
            hash.finalize()
        };
        let before = context();
        // ~keep A different length, so a stat of the named file would change the key.
        std::fs::write(&named, b"replaced with other bytes entirely").unwrap();
        assert_eq!(before, context(), "the file the name points at is not part of the key");
    }

    #[tokio::test]
    async fn a_primary_pack_swapped_and_restored_between_key_and_ocr_cannot_publish() {
        use crate::core::extractor::cacheability;
        use crate::ocr::processor::validation::TessdataEnv;

        let models = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let english = models.path().join("eng.traineddata");
        std::fs::write(&english, b"model A").unwrap();
        let selection = ModelSelection {
            languages: vec!["eng".into()],
            directory: Some(models.path().to_owned()),
            tessdata_model: crate::core::config::TessdataModel::Fast,
            mixed_pdf_khmer: false,
            vertical_japanese_retry: false,
        };
        let env = TessdataEnv {
            tessdata_prefix: None,
            cache_dir: Some(cache.path().into()),
            system_paths: false,
            model: crate::core::config::TessdataModel::Fast,
            model_store_roots: Vec::new(),
        };

        cacheability::scope(async {
            let mut key = blake3::Hasher::new();
            assert!(hash_tessdata_selection(&mut key, &selection, &env));
            assert!(cacheability::can_publish_outer_result());

            // ~keep Different lengths: two writes in one clock tick can share a modification time.
            std::fs::write(&english, b"model B, read by OCR").unwrap();
            let mut engine = blake3::Hasher::new();
            assert!(hash_tessdata_selection(&mut engine, &selection, &env));
            std::fs::write(&english, b"model A").unwrap();

            let mut restored = blake3::Hasher::new();
            assert!(hash_tessdata_selection(&mut restored, &selection, &env));
            assert!(
                !cacheability::can_publish_outer_result(),
                "text read from model B must not be published under the key of model A"
            );
        })
        .await;

        cacheability::scope(async {
            let mut key = blake3::Hasher::new();
            assert!(hash_tessdata_selection(&mut key, &selection, &env));
            let mut again = blake3::Hasher::new();
            assert!(hash_tessdata_selection(&mut again, &selection, &env));
            assert!(
                cacheability::can_publish_outer_result(),
                "an unchanged pack still publishes"
            );
        })
        .await;
    }

    #[test]
    fn tessdata_context_follows_the_model_files_without_creating_or_reading_anything() {
        use crate::ocr::processor::validation::TessdataEnv;

        let models = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let english = models.path().join("eng.traineddata");
        std::fs::write(&english, b"first model").unwrap();
        let selection = |tessdata_model| ModelSelection {
            languages: vec!["eng".into()],
            directory: None,
            tessdata_model,
            mixed_pdf_khmer: false,
            vertical_japanese_retry: false,
        };
        let env = |prefix: Option<String>, tessdata_model| TessdataEnv {
            tessdata_prefix: prefix,
            cache_dir: Some(cache.path().into()),
            system_paths: false,
            model: tessdata_model,
            model_store_roots: Vec::new(),
        };
        let context = |prefix: Option<String>, tessdata_model| {
            let mut hash = blake3::Hasher::new();
            assert!(hash_tessdata_selection(
                &mut hash,
                &selection(tessdata_model),
                &env(prefix, tessdata_model)
            ));
            hash.finalize()
        };
        let fast = crate::core::config::TessdataModel::Fast;
        let best = crate::core::config::TessdataModel::Best;
        let prefix = || Some(models.path().to_str().unwrap().to_owned());

        let through_prefix = context(prefix(), best);
        assert_eq!(through_prefix, context(prefix(), best));
        assert_eq!(
            through_prefix,
            context(
                prefix().map(|path| format!("{path}{}", std::path::MAIN_SEPARATOR)),
                best
            ),
            "one directory, one context"
        );
        assert_ne!(
            through_prefix,
            context(prefix(), fast),
            "the requested set is part of the context"
        );

        let unset = context(None, best);
        assert_ne!(
            through_prefix, unset,
            "text read through TESSDATA_PREFIX must not be served once the prefix is unset"
        );
        assert_eq!(unset, context(None, best));
        assert_ne!(unset, context(None, fast));
        assert_eq!(
            cache.path().read_dir().unwrap().count(),
            0,
            "computing a key must not create cache directories or download"
        );

        // ~keep A different length: two writes within one clock tick can share a modification time.
        std::fs::write(&english, b"a replaced model").unwrap();
        assert_ne!(through_prefix, context(prefix(), best), "a pack replaced in place");
    }

    #[test]
    fn a_wrong_best_pack_served_as_given_is_part_of_the_tessdata_context() {
        use crate::core::config::TessdataModel;
        use crate::ocr::processor::validation::{TessdataEnv, model_cache_dir};

        let cache = tempfile::tempdir().unwrap();
        let managed = model_cache_dir(cache.path(), TessdataModel::Best);
        std::fs::create_dir_all(&managed).unwrap();
        let pack = managed.join("eng.traineddata");
        std::fs::write(&pack, b"not the pinned best pack").unwrap();
        let selection = ModelSelection {
            languages: vec!["eng".into()],
            directory: None,
            tessdata_model: TessdataModel::Best,
            mixed_pdf_khmer: false,
            vertical_japanese_retry: false,
        };
        let env = TessdataEnv {
            tessdata_prefix: None,
            cache_dir: Some(cache.path().into()),
            system_paths: false,
            model: TessdataModel::Best,
            model_store_roots: Vec::new(),
        };
        assert!(
            crate::ocr::processor::validation::existing_tessdata_dir_for(&["eng".to_owned()], None, &env).is_none(),
            "a wrong pack serves no verified directory"
        );
        let context = || {
            let mut hash = blake3::Hasher::new();
            assert!(hash_tessdata_selection(&mut hash, &selection, &env));
            hash.finalize()
        };

        let first = context();
        assert_eq!(first, context());
        // ~keep A different length: two writes within one clock tick can share a modification time.
        std::fs::write(&pack, b"another pack that is not the pinned one").unwrap();
        assert_ne!(
            first,
            context(),
            "text read from the pack used as given must not be served once it changes"
        );
    }

    #[test]
    fn a_relative_directory_that_does_not_exist_resolves_to_the_path_the_engine_will_see() {
        let relative = std::path::Path::new("absent-tessdata-for-a-test/models");
        assert_eq!(
            canonical_once_created(relative),
            std::fs::canonicalize(std::env::current_dir().unwrap())
                .unwrap()
                .join(relative)
        );
    }

    #[test]
    fn wildcard_tessdata_context_follows_every_installed_model() {
        use crate::ocr::processor::validation::TessdataEnv;

        let models = tempfile::tempdir().unwrap();
        std::fs::write(models.path().join("eng.traineddata"), b"english").unwrap();
        let selection = ModelSelection {
            languages: vec!["all".into()],
            directory: Some(models.path().into()),
            tessdata_model: Default::default(),
            mixed_pdf_khmer: false,
            vertical_japanese_retry: false,
        };
        let context = || {
            let mut hash = blake3::Hasher::new();
            assert!(hash_tessdata_selection(
                &mut hash,
                &selection,
                &TessdataEnv::from_lookup(|_| None)
            ));
            hash.finalize()
        };

        let english_only = context();
        std::fs::write(models.path().join("deu.traineddata"), b"german").unwrap();
        assert_ne!(
            english_only,
            context(),
            "an added model changes what the wildcard reads"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unreadable_model_state_bypasses_caching_instead_of_becoming_stable_missing_osd() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("eng.traineddata"), b"language fixture").unwrap();
        let config = configuration(root.path());
        assert!(orientation_context(&config).await.is_some());
        std::os::unix::fs::symlink("osd.traineddata", root.path().join("osd.traineddata")).unwrap();
        assert!(orientation_context(&config).await.is_none());
    }

    #[tokio::test]
    async fn cancellation_precedes_model_lookup_and_invalidates_cache_work() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let config = configuration(std::path::Path::new("/no-models-may-be-read"));
        assert!(matches!(
            fingerprint(&[CacheDependency::for_config(&config, None)], Some(&cancel)).await,
            Err(crate::XbergError::Cancelled)
        ));
    }

    #[test]
    fn context_application_preserves_independent_keys_and_bypasses_unidentified_models() {
        assert_eq!(
            apply_context(Some("original".into()), &Some(String::new())).as_deref(),
            Some("original")
        );
        assert!(apply_context(Some("original".into()), &None).is_none());
        assert!(apply_context(None, &Some("model".into())).is_none());
        assert_ne!(
            apply_context(Some("original".into()), &Some("first".into())),
            apply_context(Some("original".into()), &Some("other".into()))
        );
    }
    #[test]
    fn snapshot_local_dedup_hashes_each_distinct_model_once_and_respects_input_order() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        for (directory, bytes) in [(first.path(), b"first"), (second.path(), b"other")] {
            std::fs::write(directory.join("eng.traineddata"), b"language fixture").unwrap();
            std::fs::write(directory.join("osd.traineddata"), bytes).unwrap();
        }
        let dependency = |path| CacheDependency::for_config(&configuration(path), Some("application/pdf"));
        let first = dependency(first.path());
        let second = dependency(second.path());
        let mut reads = 0;
        fingerprint_models_using(&vec![first.clone(); 10], None, |model| {
            reads += 1;
            model_fingerprint(model)
        })
        .unwrap();
        assert_eq!(
            reads, 1,
            "ten identical dependencies require one actual streamed file hash"
        );
        reads = 0;
        let ordered = fingerprint_models_using(&[first.clone(), second.clone()], None, |model| {
            reads += 1;
            model_fingerprint(model)
        })
        .unwrap();
        assert_eq!(reads, 2, "different primary roots require separate hashes");
        assert_ne!(ordered, fingerprint_models(&[second, first.clone()], None).unwrap());
        let before = fingerprint_models(std::slice::from_ref(&first), None).unwrap();
        std::fs::write(
            first
                .model
                .as_ref()
                .unwrap()
                .directory
                .as_ref()
                .unwrap()
                .join("osd.traineddata"),
            b"other",
        )
        .unwrap();
        assert_ne!(
            before,
            fingerprint_models(&[first], None).unwrap(),
            "a new snapshot must re-read changed model bytes"
        );
    }
    // ~keep Elsewhere no pack digest is memoized, so a pack that exists is always read on the pool.
    #[cfg(any(unix, windows))]
    #[test]
    fn tessdata_identities_alone_do_not_wait_for_the_blocking_pool() {
        use std::future::Future;
        use std::sync::mpsc;

        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("eng.traineddata"), b"model fixture").unwrap();
        crate::ocr::processor::validation::wait_until_settled(&root.path().join("eng.traineddata"));
        let dependencies = [CacheDependency {
            tessdata: vec![ModelSelection {
                languages: vec!["eng".into()],
                directory: Some(root.path().into()),
                tessdata_model: crate::core::config::TessdataModel::Fast,
                mixed_pdf_khmer: false,
                vertical_japanese_retry: false,
            }],
            ..Default::default()
        }];
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        // ~keep The pack's digest is read once, on the pool; later requests are answered from the memo.
        runtime.block_on(fingerprint(&dependencies, None)).unwrap();
        let (started_tx, started_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::sync_channel(1);
        let blocker = runtime.spawn_blocking(move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        started_rx.recv().unwrap();

        let context = runtime.block_on(async {
            let mut pending = Box::pin(fingerprint(&dependencies, None));
            let first_poll =
                std::future::poll_fn(|context| std::task::Poll::Ready(pending.as_mut().poll(context))).await;
            release_tx.send(()).unwrap();
            blocker.await.unwrap();
            first_poll
        });
        let std::task::Poll::Ready(context) = context else {
            panic!("the tessdata context must not queue behind the occupied blocking worker");
        };
        assert!(context.unwrap().unwrap().starts_with(":tessdata-v1:"));
    }

    // ~keep Elsewhere no pack digest is memoized, so a pack that exists is always read on the pool.
    #[cfg(any(unix, windows))]
    #[test]
    fn an_ordinary_request_does_not_wait_for_the_blocking_pool_once_its_models_were_read() {
        use crate::ocr::tessdata_download::without_reading_packs;
        use std::future::Future;
        use std::sync::mpsc;

        let models = tempfile::tempdir().unwrap();
        std::fs::write(models.path().join("eng.traineddata"), b"english model fixture").unwrap();
        std::fs::write(models.path().join("jpn_vert.traineddata"), b"vertical model fixture").unwrap();
        for model in ["eng", "jpn_vert"] {
            crate::ocr::processor::validation::wait_until_settled(&models.path().join(format!("{model}.traineddata")));
        }
        let mut dependency = CacheDependency::for_config(&keyed(), Some("application/pdf"));
        assert!(
            dependency.model.is_none()
                && dependency
                    .script_retry
                    .first()
                    .is_some_and(|retry| retry.vertical_japanese_retry)
                && !dependency.tessdata.is_empty(),
            "the default request may retry its script, vertical Japanese included, and read the default models"
        );
        // ~keep The host's tessdata may hold no pack at all, which would leave the memo unused.
        for retry in &mut dependency.script_retry {
            retry.directory = Some(models.path().into());
        }
        for selection in &mut dependency.tessdata {
            selection.directory = Some(models.path().into());
        }
        let dependencies = [dependency];
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        let read = runtime.block_on(fingerprint(&dependencies, None)).unwrap();
        // ~keep The retry context searches the host's tessdata directories from the process env: a
        // host with `osd` and a Han model there bypasses the cache and fails here, not vacuously.
        assert!(
            read.as_deref()
                .is_some_and(|context| context.starts_with(":script-retry-outer-v3:")),
            "the request is cacheable: {read:?}"
        );
        assert!(
            tessdata_context(&dependencies, None)
                .unwrap()
                .is_some_and(|context| context.starts_with(":tessdata-v1:")),
            "the pinned directory serves the pack"
        );
        assert!(
            matches!(
                without_reading_packs(|| retry_and_tessdata_context(&dependencies, None)),
                Some(Ok(Identified::Context(_)))
            ),
            "the pack and the vertical model read before are answered from the memos"
        );
        let (started_tx, started_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::sync_channel(1);
        let blocker = runtime.spawn_blocking(move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        started_rx.recv().unwrap();

        let context = runtime.block_on(async {
            let mut pending = Box::pin(fingerprint(&dependencies, None));
            let first_poll =
                std::future::poll_fn(|context| std::task::Poll::Ready(pending.as_mut().poll(context))).await;
            release_tx.send(()).unwrap();
            blocker.await.unwrap();
            first_poll
        });
        let std::task::Poll::Ready(context) = context else {
            panic!("a request whose models were read before must not queue behind the occupied blocking worker");
        };
        assert_eq!(
            context.unwrap(),
            read,
            "the inline context is the one the blocking pool computes"
        );
    }

    // ~keep Elsewhere no memo is kept and nothing is tried inline.
    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn a_directory_bound_by_a_discarded_inline_attempt_does_not_let_its_text_publish() {
        use crate::core::extractor::cacheability;

        let discarded = tempfile::tempdir().unwrap();
        let kept = tempfile::tempdir().unwrap();
        for root in [&discarded, &kept] {
            std::fs::write(root.path().join("eng.traineddata"), b"an english model").unwrap();
        }
        let dependency = |root: &tempfile::TempDir| CacheDependency {
            tessdata: vec![ModelSelection {
                languages: vec!["eng".into()],
                directory: Some(root.path().into()),
                tessdata_model: crate::core::config::TessdataModel::Fast,
                mixed_pdf_khmer: false,
                vertical_japanese_retry: false,
            }],
            ..Default::default()
        };

        cacheability::scope(async {
            // ~keep A pack never read before misses the memo, so the attempt is discarded.
            assert!(inline_context(&[dependency(&discarded)], None).is_none());
            assert!(key_for_tests(kept.path(), &["eng"]));
            crate::ocr::processor::model_context_for_tests(discarded.path(), "eng");
            assert!(
                !cacheability::can_publish_outer_result(),
                "the key in use never resolved the directory the engine read"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn han_retry_models_key_a_default_pdf_request_instead_of_bypassing_it() {
        let models = tempfile::tempdir().unwrap();
        let pack = |name: &str| models.path().join(format!("{name}.traineddata"));
        for name in ["eng", "osd", "chi_sim"] {
            std::fs::write(pack(name), format!("{name} fixture")).unwrap();
        }
        let mut dependency = CacheDependency::for_config(&keyed(), Some("application/pdf"));
        assert!(
            dependency.model.is_none() && !dependency.script_retry.is_empty(),
            "a default PDF request may retry its script and reads no orientation model"
        );
        // ~keep The override is searched first, so the host's tessdata cannot serve the retry set.
        for retry in &mut dependency.script_retry {
            retry.directory = Some(models.path().into());
        }
        for selection in &mut dependency.tessdata {
            selection.directory = Some(models.path().into());
        }
        let dependencies = [dependency];
        let context = || fingerprint(&dependencies, None);

        let present = context()
            .await
            .unwrap()
            .expect("a complete Han retry set is keyed, not bypassed");
        assert!(present.contains(":script-retry-outer-v3:"), "{present}");
        assert_eq!(context().await.unwrap().as_deref(), Some(present.as_str()));
        // ~keep A different length: two writes within one clock tick can share a modification time.
        std::fs::write(pack("chi_sim"), b"chi_sim fixture, replaced").unwrap();
        let han_changed = context().await.unwrap().expect("a changed Han pack is keyed");
        assert_ne!(han_changed, present);
        std::fs::remove_file(pack("osd")).unwrap();
        let without_osd = context().await.unwrap().expect("a missing OSD pack is keyed");
        assert_ne!(without_osd, han_changed);
        assert_ne!(without_osd, present);
    }

    #[test]
    fn cancellation_while_queued_prevents_the_model_job_and_all_stream_reads() {
        use std::future::Future;
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
            mpsc,
        };
        let root = tempfile::tempdir().unwrap();
        for name in ["eng", "osd"] {
            std::fs::write(root.path().join(format!("{name}.traineddata")), b"model fixture").unwrap();
        }
        let dependencies = [CacheDependency::for_config(
            &configuration(root.path()),
            Some("application/pdf"),
        )];
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        let (started_tx, started_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::sync_channel(1);
        let blocker = runtime.spawn_blocking(move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        started_rx.recv().unwrap();
        let cancel = CancellationToken::new();
        let jobs = Arc::new(AtomicUsize::new(0));
        let reads = Arc::new(AtomicUsize::new(0));
        let (worker_jobs, worker_reads) = (Arc::clone(&jobs), Arc::clone(&reads));
        let result = runtime.block_on(async {
            let mut queued = Box::pin(fingerprint_with_reader(
                &dependencies,
                Some(&cancel),
                move |models, token| {
                    worker_jobs.fetch_add(1, Ordering::SeqCst);
                    fingerprint_models_using(models, token, |model| {
                        worker_reads.fetch_add(1, Ordering::SeqCst);
                        model_fingerprint(model)
                    })
                },
            ));
            std::future::poll_fn(|context| {
                assert!(
                    queued.as_mut().poll(context).is_pending(),
                    "the model job must queue behind the occupied worker"
                );
                std::task::Poll::Ready(())
            })
            .await;
            cancel.cancel();
            release_tx.send(()).unwrap();
            blocker.await.unwrap();
            queued.await
        });
        assert!(matches!(result, Err(crate::XbergError::Cancelled)));
        assert_eq!(
            jobs.load(Ordering::SeqCst),
            0,
            "queued cancellation must precede all model-job I/O"
        );
        assert_eq!(
            reads.load(Ordering::SeqCst),
            0,
            "a cancelled queued job must never read the model"
        );
    }

    #[test]
    fn cancellation_after_one_distinct_model_prevents_reading_the_next_model() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        for directory in [first.path(), second.path()] {
            for name in ["eng", "osd"] {
                std::fs::write(directory.join(format!("{name}.traineddata")), b"model fixture").unwrap();
            }
        }
        let dependencies = [first.path(), second.path()]
            .map(|directory| CacheDependency::for_config(&configuration(directory), Some("application/pdf")));
        let cancel = CancellationToken::new();
        let mut reads = 0;
        let result = fingerprint_models_using(&dependencies, Some(&cancel), |model| {
            reads += 1;
            let result = model_fingerprint(model);
            cancel.cancel();
            result
        });
        assert!(matches!(result, Err(crate::XbergError::Cancelled)));
        assert_eq!(reads, 1, "cancellation must prevent the second distinct model read");
    }
}

#[cfg(all(test, feature = "ocr", not(target_arch = "wasm32")))]
mod explicit_mode_tests {
    use super::*;
    use crate::core::config::OcrConfig;

    fn config(psm: Option<i32>) -> ExtractionConfig {
        ExtractionConfig {
            use_cache: true,
            ocr: Some(OcrConfig {
                tesseract_config: Some(crate::types::TesseractConfig {
                    psm,
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[cfg(feature = "office")]
    #[test]
    fn doc_packages_key_ocr_models_until_archive_depth_is_exhausted() {
        let mut config = config(None);
        config.ocr_embedded_images = Some(false);
        assert_eq!(CacheDependency::for_config(&config, Some("application/msword")).tessdata.len(), 1);
        config.max_archive_depth = 0;
        assert!(CacheDependency::for_config(&config, Some("application/msword")).tessdata.is_empty());
    }

    #[tokio::test]
    async fn outer_cache_rejects_legacy_retry_entry_after_model_removal() {
        let root = tempfile::tempdir().unwrap();
        let language = "xberg_retry_cache_fixture";
        let mut config = config(Some(3));
        let ocr = config.ocr.as_mut().unwrap();
        ocr.language = vec![language.into()];
        ocr.tessdata_path = Some(root.path().into());
        let dependency = CacheDependency::for_config(&config, Some("image/png"));
        let context = || fingerprint(std::slice::from_ref(&dependency), None);
        assert!(config.runs_ocr_on_embedded_images());
        let plain = CacheDependency::for_config(&config, Some("Text/Plain; charset=utf-8"));

        std::fs::write(root.path().join(format!("{language}.traineddata")), b"primary").unwrap();
        std::fs::write(root.path().join("osd.traineddata"), b"orientation").unwrap();
        let missing = context().await.unwrap();
        let legacy_key = "warm";
        let cache = crate::cache::GenericCache::new(
            "extraction".into(),
            Some(root.path().to_str().unwrap().into()),
            30.0,
            500.0,
            1000.0,
        )
        .unwrap();
        let legacy_result = "汉字 from the old retry".as_bytes().to_vec();
        cache.set_default(legacy_key, legacy_result.clone(), None).unwrap();

        let han = root.path().join("chi_sim.traineddata");
        let missing_key = apply_context(Some(legacy_key.into()), &missing).expect("no retry set is keyed");
        let mut keys = Vec::new();
        for bytes in [b"han-v1".as_slice(), b"han-v2, longer"] {
            std::fs::write(&han, bytes).unwrap();
            super::super::cacheability::scope(async {
                let key = apply_context(Some(legacy_key.into()), &context().await.unwrap())
                    .expect("a complete retry set is keyed on its models");
                assert_ne!(key, legacy_key);
                assert_ne!(key, missing_key);
                keys.push(key);
                let plain_context = fingerprint(std::slice::from_ref(&plain), None).await.unwrap();
                assert_eq!(
                    apply_context(Some("warm".into()), &plain_context).as_deref(),
                    Some("warm")
                );
                assert!(
                    super::super::cacheability::is_cacheable(),
                    "the inner cache can still be used"
                );
            })
            .await;
        }
        assert_ne!(keys[0], keys[1], "the Han pack's bytes are part of the key");

        let mut no_retry = config.clone();
        no_retry.ocr.as_mut().unwrap().language = vec!["chi_sim".into()];
        let mut no_retry = CacheDependency::for_config(&no_retry, Some("image/png"));
        no_retry.tessdata.clear();
        assert_eq!(fingerprint(&[no_retry], None).await.unwrap().as_deref(), Some(""));

        let present_key = &keys[1];
        let retry_result = "汉字 read while the retry set was present".as_bytes().to_vec();
        cache.set_default(present_key, retry_result.clone(), None).unwrap();

        std::fs::remove_file(han).unwrap();
        let after_removal = context().await.unwrap();
        assert_eq!(after_removal, missing);
        let current_key = apply_context(Some(legacy_key.into()), &after_removal)
            .expect("an image without the retry models remains cacheable");
        assert_eq!(cache.get_default(legacy_key, None).unwrap(), Some(legacy_result));
        assert_eq!(cache.get_default(present_key, None).unwrap(), Some(retry_result));
        assert_eq!(
            cache.get_default(&current_key, None).unwrap(),
            None,
            "an entry stored with the retry set is not served once its packs are removed"
        );
    }

    #[tokio::test]
    async fn image_osd_identity_observes_equal_length_revisions_without_pdf_support() {
        let root = tempfile::tempdir().unwrap();
        let language = "xberg_osd_cache_fixture";
        std::fs::write(root.path().join(format!("{language}.traineddata")), b"language pack").unwrap();
        let osd = root.path().join("osd.traineddata");
        for psm in [0, 1, 12] {
            let mut config = config(Some(psm));
            let ocr = config.ocr.as_mut().unwrap();
            ocr.language = vec![language.into()];
            ocr.tessdata_path = Some(root.path().into());
            let dependency = CacheDependency::for_config(&config, Some("image/png"));
            std::fs::write(&osd, b"revision one").unwrap();
            let first = fingerprint(std::slice::from_ref(&dependency), None).await.unwrap();
            std::fs::write(&osd, b"revision two").unwrap();
            let second = fingerprint(std::slice::from_ref(&dependency), None).await.unwrap();
            assert_ne!(first, second);
            assert_eq!(second, fingerprint(&[dependency], None).await.unwrap());
        }
    }

    #[tokio::test]
    async fn non_osd_image_modes_keep_empty_context_without_model_io() {
        for psm in [None, Some(3), Some(6)] {
            let mut config = config(psm);
            let ocr = config.ocr.as_mut().unwrap();
            ocr.tesseract_config.as_mut().unwrap().output_format = crate::types::TesseractOutputFormat::Hocr;
            ocr.tessdata_path = Some("unavailable-model-root".into());
            let mut dependency = CacheDependency::for_config(&config, Some("image/png"));
            assert!(dependency.model.is_none());
            dependency.tessdata.clear();
            assert_eq!(fingerprint(&[dependency], None).await.unwrap().as_deref(), Some(""));
        }
    }

    #[test]
    fn explicit_osd_modes_apply_to_pdf_and_images_but_not_other_backends() {
        for psm in [0, 1, 12] {
            let mut config = config(Some(psm));
            for mime in ["application/pdf", "image/png", "IMAGE/JPEG; subtype=baseline"] {
                assert!(CacheDependency::for_config(&config, Some(mime)).model.is_some());
            }
            config.ocr.as_mut().unwrap().language = vec!["jpn_vert".into()];
            assert!(CacheDependency::for_config(&config, Some("image/png")).model.is_some());
            config.ocr.as_mut().unwrap().backend = "paddleocr".into();
            assert!(CacheDependency::for_config(&config, Some("image/png")).model.is_none());
        }
        let mut vertical = config(None);
        vertical.ocr.as_mut().unwrap().language = vec!["jpn_vert".into()];
        assert!(
            CacheDependency::for_config(&vertical, Some("image/png"))
                .model
                .is_none()
        );
        let config = config(Some(1));
        assert!(CacheDependency::for_config(&config, Some("text/plain")).model.is_none());
    }
}

#[cfg(all(test, feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
#[path = "cache_context/stage_tests.rs"]
mod stage_tests;
