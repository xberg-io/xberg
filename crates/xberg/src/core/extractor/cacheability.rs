//! Private cache retention state shared only within one extraction operation (ADR 0008).

use std::cell::RefCell;
#[cfg(any(
    all(test, feature = "tokio-runtime", not(target_arch = "wasm32")),
    all(feature = "ocr", not(target_arch = "wasm32"))
))]
use std::collections::HashMap;
use std::future::Future;
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
use std::path::Path;
#[cfg(any(
    all(test, feature = "tokio-runtime", not(target_arch = "wasm32")),
    all(feature = "ocr", not(target_arch = "wasm32"))
))]
use std::path::PathBuf;
use std::sync::Arc;
#[cfg(any(
    all(test, feature = "tokio-runtime", not(target_arch = "wasm32")),
    all(feature = "ocr", not(target_arch = "wasm32"))
))]
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(any(
    all(test, feature = "tokio-runtime", not(target_arch = "wasm32")),
    all(feature = "ocr", not(target_arch = "wasm32"))
))]
const MAX_MODEL_ROOTS: usize = 64;

#[derive(Clone, Default)]
pub(crate) struct Cacheability(
    Arc<Operation>,
    Arc<StageFailure>,
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))] Option<crate::cancellation::CancellationToken>,
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))] Option<Arc<request_models::RequestModels>>,
);

#[cfg(any(
    all(test, feature = "tokio-runtime", not(target_arch = "wasm32")),
    all(feature = "ocr", not(target_arch = "wasm32"))
))]
#[derive(Eq, Hash, PartialEq)]
enum ModelObservation {
    Osd(PathBuf),
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    VerticalJapanese(Vec<String>),
    /// The candidate directories and the `+`-joined list the Han retry reads with.
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    HanRetry(Vec<String>, String),
    /// The orientation model of a directory as the outer key saw it; the engine's own reading is
    /// observed under [`Self::Osd`].
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    OsdIdentity(PathBuf),
    /// The canonical directory and the `+`-joined languages of the primary model files.
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    PrimaryPacks(PathBuf, String),
    /// The canonical directory a wildcard (`all`/`*`) was listed in; its revision is the list.
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    WildcardLanguages(PathBuf),
}

#[derive(Default)]
struct Operation {
    invalidated: AtomicBool,
    /// The outer key does not describe what was read: an OCR retry whose model identity only the
    /// OCR cache carries, a read from a model directory the key never resolved, or OCR that
    /// stopped early. A failed stage is recorded in [`StageFailure`] instead.
    outer_publication_blocked: AtomicBool,
    #[cfg(any(
        all(test, feature = "tokio-runtime", not(target_arch = "wasm32")),
        all(feature = "ocr", not(target_arch = "wasm32"))
    ))]
    revisions: Mutex<HashMap<ModelObservation, blake3::Hash>>,
    /// Per tessdata selection and `+`-joined primary language list, the directories the key
    /// resolved it to and those the engine read it from.
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    primary_directories: Mutex<HashMap<PrimaryKey, PrimaryDirectories>>,
}

/// Whether a stage failed and left the result without its output. Each item of a batch has its
/// own, so one failed item does not keep the others out of the cache. A failure also marks the
/// operation the batch runs in, whose outer result includes that item.
#[derive(Default)]
struct StageFailure {
    failed: AtomicBool,
    batch: Option<Arc<StageFailure>>,
}

impl Cacheability {
    /// The same operation with its own [`StageFailure`], which also marks this one.
    fn for_batch_item(mut self) -> Self {
        self.1 = Arc::new(StageFailure {
            failed: AtomicBool::new(false),
            batch: Some(self.1),
        });
        self
    }
}

impl StageFailure {
    fn record(&self) {
        self.failed.store(true, Ordering::Release);
        if let Some(batch) = &self.batch {
            batch.record();
        }
    }
}

/// A primary language list as one tessdata selection (model set and configured directory)
/// resolves it, so a list two selections key to different directories is checked per selection.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
#[derive(Eq, Hash, PartialEq)]
struct PrimaryKey {
    languages: String,
    model: crate::core::config::TessdataModel,
    directory: Option<PathBuf>,
}

/// The tessdata selection a primary language list is keyed or read under. A wildcard list
/// (`all` or `*`) is recorded under the `*` sentinel.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) struct PrimarySelection<'a> {
    pub(crate) model: crate::core::config::TessdataModel,
    pub(crate) directory: Option<&'a Path>,
    pub(crate) languages: &'a [&'a str],
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
#[derive(Default)]
struct PrimaryDirectories {
    keyed: Vec<PathBuf>,
    read: Vec<PathBuf>,
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
enum PrimarySide {
    Key,
    Engine,
}

#[cfg(feature = "tokio-runtime")]
tokio::task_local! {
    static ASYNC_CONTEXT: Cacheability;
}

thread_local! {
    static BLOCKING_CONTEXT: RefCell<Option<Cacheability>> = const { RefCell::new(None) };
}

impl Cacheability {
    pub(crate) fn is_cacheable(&self) -> bool {
        !self.0.invalidated.load(Ordering::Acquire)
    }

    #[cfg(all(
        not(target_arch = "wasm32"),
        any(feature = "tokio-runtime", feature = "ocr-pipeline")
    ))]
    pub(crate) fn invalidate(&self) {
        self.0.invalidated.store(true, Ordering::Release);
    }

    #[cfg(any(
        all(test, feature = "tokio-runtime", not(target_arch = "wasm32")),
        all(feature = "ocr", not(target_arch = "wasm32"))
    ))]
    fn observe(&self, root: PathBuf, revision: blake3::Hash) {
        self.observe_model(ModelObservation::Osd(root), revision);
    }

    #[cfg(any(
        all(test, feature = "tokio-runtime", not(target_arch = "wasm32")),
        all(feature = "ocr", not(target_arch = "wasm32"))
    ))]
    fn observe_model(&self, model: ModelObservation, revision: blake3::Hash) {
        let Ok(mut revisions) = self.0.revisions.lock() else {
            self.invalidate();
            tracing::warn!("Model observation state was poisoned; bypassing operation caches");
            return;
        };
        match revisions.get(&model) {
            Some(previous) if *previous != revision => self.invalidate(),
            Some(_) => {}
            None if revisions.len() >= MAX_MODEL_ROOTS => {
                self.invalidate();
                tracing::warn!("Model observation bound reached; bypassing operation caches");
            }
            None => {
                revisions.insert(model, revision);
            }
        }
    }
}

pub(crate) fn current() -> Option<Cacheability> {
    let blocking = BLOCKING_CONTEXT.with(|context| context.borrow().clone());
    #[cfg(feature = "tokio-runtime")]
    {
        blocking.or_else(|| ASYNC_CONTEXT.try_with(Clone::clone).ok())
    }
    #[cfg(not(feature = "tokio-runtime"))]
    {
        blocking
    }
}

pub(crate) fn is_cacheable() -> bool {
    current().is_none_or(|context| context.is_cacheable())
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) fn invalidate_current() {
    if let Some(context) = current() {
        context.invalidate();
    }
}

/// A failed optional reread affects this input, even when the native batch runs sequentially.
#[cfg(all(
    feature = "ocr-pipeline",
    not(feature = "tokio-runtime"),
    not(target_arch = "wasm32")
))]
pub(crate) fn invalidate_after_optional_ocr_failure() {
    if let Some(context) = current() {
        if context.1.batch.is_some() {
            context.1.record();
        } else {
            context.invalidate();
        }
    }
}

pub(crate) fn can_publish_outer_result() -> bool {
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    if ocr_stop_requested() {
        return false;
    }
    current().is_none_or(|context| {
        context.is_cacheable()
            && !context.0.outer_publication_blocked.load(Ordering::Acquire)
            && !context.1.failed.load(Ordering::Acquire)
    })
}

/// Keep the current result out of the extraction cache because its key does not describe it.
// Callers are feature-gated, so a narrow build has none. ~keep
#[allow(dead_code)]
pub(crate) fn block_outer_result_publication() {
    if let Some(context) = current() {
        context.0.outer_publication_blocked.store(true, Ordering::Release);
    }
}

/// Keep the current result out of the extraction cache because a stage failed and the document is
/// returned without its output. For failures without a typed error; with one, use
/// [`block_publication_after_stage_failure`].
pub(crate) fn block_publication_after_untyped_stage_failure() {
    if let Some(context) = current() {
        context.1.record();
    }
}

/// Keep a result out of the extraction cache when a stage failed and the document was returned
/// without its output: a provider outage or a failed model download would otherwise be served
/// until the entry expires.
///
/// One failure still caches: a provider rejection the provider repeats for the same request (bad
/// request, context window, content policy, not found), found through the error's source chain. No
/// other error proves that the next run fails the same way.
/// [`MissingDependency`](crate::XbergError::MissingDependency) clears once the runtime library is
/// installed; `Validation` also covers a tokenizer download, an unreadable credential file and a
/// malformed model reply; authentication, rate limit, quota and server errors clear on their own.
#[cfg_attr(not(feature = "liter-llm"), allow(unused_variables))]
pub(crate) fn block_publication_after_stage_failure(error: &crate::XbergError) {
    #[cfg(feature = "liter-llm")]
    if crate::llm::provider_failure::is_permanent_provider_failure(error) {
        return;
    }
    block_publication_after_untyped_stage_failure();
}

#[cfg(all(test, feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) async fn with_ocr_cancellation<F: Future>(
    token: Option<&crate::cancellation::CancellationToken>,
    future: F,
) -> F::Output {
    scoped_ocr(token, false, future).await
}

/// Like [`with_ocr_cancellation`], and when `use_cache` is false no OCR result is read from or
/// written to the persistent OCR cache for the whole operation, whatever a backend option says.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) async fn with_ocr_request<F: Future>(
    token: Option<&crate::cancellation::CancellationToken>,
    use_cache: bool,
    future: F,
) -> F::Output {
    scoped_ocr(token, !use_cache, future).await
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
async fn scoped_ocr<F: Future>(
    token: Option<&crate::cancellation::CancellationToken>,
    disable_result_cache: bool,
    future: F,
) -> F::Output {
    let mut context = current().unwrap_or_default();
    if let Some(token) = token {
        context.2 = Some(token.clone());
    }
    // A nested scope never re-enables caching a caller already turned off. ~keep
    let disable_result_cache = disable_result_cache || ocr_result_cache_disabled();
    let models = Arc::new(request_models::RequestModels::new(disable_result_cache));
    context.3 = Some(Arc::clone(&models));
    ASYNC_CONTEXT
        .scope(context, async {
            let result = future.await;
            if let Err(error) = tokio::task::spawn_blocking(blocking(move || models.finish())).await {
                tracing::warn!(%error, "Could not finish OCR model validation");
                invalidate_current();
            }
            // The engine checks the shared operation after this per-input token leaves scope. ~keep
            if ocr_stop_requested() {
                block_outer_result_publication();
            }
            result
        })
        .await
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn ocr_result_cache_disabled() -> bool {
    current()
        .and_then(|context| context.3)
        .is_some_and(|models| models.result_cache_disabled())
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn ocr_stop_token() -> Option<crate::cancellation::CancellationToken> {
    current().and_then(|context| context.2)
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn ocr_stop_requested() -> bool {
    ocr_stop_token().is_some_and(|token| token.is_cancelled() || token.time_limit_reached())
}

#[cfg(all(feature = "ocr", target_arch = "wasm32"))]
pub(crate) fn ocr_stop_token() -> Option<crate::cancellation::CancellationToken> {
    None
}

#[cfg(all(feature = "ocr", target_arch = "wasm32"))]
pub(crate) fn ocr_stop_requested() -> bool {
    false
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn check_ocr_cancelled() -> crate::Result<()> {
    if current()
        .and_then(|context| context.2)
        .is_some_and(|token| token.is_cancelled())
    {
        return Err(crate::XbergError::Cancelled);
    }
    Ok(())
}

pub(crate) async fn scope<F: Future>(future: F) -> F::Output {
    scope_with(current().unwrap_or_default(), future).await
}

/// [`scope`] for one item of a batch read on the batch's own task.
#[cfg(any(test, not(feature = "tokio-runtime"), target_arch = "wasm32"))]
pub(crate) async fn scope_batch_item<F: Future>(future: F) -> F::Output {
    scope_with(current().unwrap_or_default().for_batch_item(), future).await
}

async fn scope_with<F: Future>(context: Cacheability, future: F) -> F::Output {
    #[cfg(feature = "tokio-runtime")]
    {
        ASYNC_CONTEXT.scope(context, future).await
    }
    // Without task-locals the context is installed around each poll instead.
    #[cfg(not(feature = "tokio-runtime"))]
    {
        let mut future = std::pin::pin!(future);
        std::future::poll_fn(|task| {
            let _restore = BlockingScope(BLOCKING_CONTEXT.with(|slot| slot.replace(Some(context.clone()))));
            future.as_mut().poll(task)
        })
        .await
    }
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) fn inherit<F: Future>(future: F) -> impl Future<Output = F::Output> {
    run_in(current(), future)
}

/// [`inherit`] for one item of a batch, which gets its own [`StageFailure`].
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) fn inherit_batch_item<F: Future>(future: F) -> impl Future<Output = F::Output> {
    run_in(current().map(Cacheability::for_batch_item), future)
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn run_in<F: Future>(context: Option<Cacheability>, future: F) -> impl Future<Output = F::Output> {
    use tracing::instrument::WithSubscriber;

    #[cfg(feature = "liter-llm")]
    let future = crate::llm::transport::inherit(future);
    // A spawned task runs on a worker with no thread-local dispatcher, so a caller scoped with
    // `with_default` / `set_default` would lose the spans of every spawned batch or OCR task.
    async move {
        match context {
            Some(context) => ASYNC_CONTEXT.scope(context, future).await,
            None => future.await,
        }
    }
    .with_current_subscriber()
}

#[cfg(any(
    not(feature = "tokio-runtime"),
    all(
        feature = "tokio-runtime",
        any(test, feature = "ocr", feature = "pdf"),
        not(target_arch = "wasm32")
    )
))]
struct BlockingScope(Option<Cacheability>);

#[cfg(any(
    not(feature = "tokio-runtime"),
    all(
        feature = "tokio-runtime",
        any(test, feature = "ocr", feature = "pdf"),
        not(target_arch = "wasm32")
    )
))]
impl Drop for BlockingScope {
    fn drop(&mut self) {
        BLOCKING_CONTEXT.with(|context| {
            context.replace(self.0.take());
        });
    }
}

#[cfg(all(
    feature = "tokio-runtime",
    any(test, feature = "ocr", feature = "pdf"),
    not(target_arch = "wasm32")
))]
pub(crate) fn blocking<F: FnOnce() -> T, T>(operation: F) -> impl FnOnce() -> T {
    let inherited = current();
    let tracing_context = crate::core::worker_context::WorkerContext::capture();
    #[cfg(feature = "liter-llm")]
    let operation = crate::llm::transport::blocking(operation);
    move || {
        let _restore = BlockingScope(BLOCKING_CONTEXT.with(|slot| slot.replace(inherited)));
        tracing_context.run(operation)
    }
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
mod request_models;

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) use request_models::request_model_digest;

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn defer_ocr_cache_write(write: impl FnOnce() + Send + 'static) {
    if ocr_stop_requested() {
        return;
    }
    if let Some(models) = current().and_then(|context| context.3) {
        models.defer(write);
    } else {
        write();
    }
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn observe_vertical_model(directories: &[String], revision: Option<blake3::Hash>) {
    if let Some(context) = current() {
        context.observe_model(
            ModelObservation::VerticalJapanese(directories.to_vec()),
            revision.unwrap_or_else(|| blake3::hash(b"missing-vertical-japanese")),
        );
    }
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn observe_han_retry_models(directories: &[String], languages: &str, revision: Option<blake3::Hash>) {
    if let Some(context) = current() {
        context.observe_model(
            ModelObservation::HanRetry(directories.to_vec(), languages.to_owned()),
            revision.unwrap_or_else(|| blake3::hash(b"missing-han-retry")),
        );
    }
}

/// Record the identity of the primary packs of `languages` in `directory` as the request's key and
/// engine saw them, so a pack swapped and swapped back between the two cannot publish text read
/// from the other one under the key of the first.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn observe_primary_packs(directory: &Path, languages: &[&str], identity: blake3::Hash) {
    if let Some(context) = current() {
        context.observe_model(
            ModelObservation::PrimaryPacks(directory.to_path_buf(), languages.join("+")),
            identity,
        );
    }
}

/// Record the `+`-joined list a wildcard was expanded to in `directory`, as the key listed it and
/// as the engine read it: text read with a pack added or removed in between would otherwise be
/// published under a key that never saw it, since each side observes its packs under its own list.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn observe_wildcard_languages(directory: &Path, languages: &str) {
    if let Some(context) = current() {
        context.observe_model(
            ModelObservation::WildcardLanguages(directory.to_path_buf()),
            blake3::hash(languages.as_bytes()),
        );
    }
}

/// Record that the outer key resolved the primary packs of `selection` to `directory`.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn bind_primary_directory(selection: &PrimarySelection<'_>, directory: &Path) {
    record_primary_directory(selection, directory, PrimarySide::Key);
}

/// Record that the engine read the primary packs of `selection` from `directory`.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn read_primary_directory(selection: &PrimarySelection<'_>, directory: &Path) {
    record_primary_directory(selection, directory, PrimarySide::Engine);
}

/// Block the outer write once the engine read a language list from a directory the key never
/// resolved it to: a directory that stopped serving the packs between the key and the read, and
/// served them again before the publish check, would otherwise store text read from the fallback
/// directory under its key. The pack observations cannot tell, since each directory is keyed on
/// its own packs. Either side may come first, as the key is computed again before the write.
///
/// A read is checked against the directories its own selection keyed, so it cannot pass on the
/// directory another selection keyed the same list to; a read under a selection the key never
/// bound is checked against every directory the list was keyed to.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn record_primary_directory(selection: &PrimarySelection<'_>, directory: &Path, side: PrimarySide) {
    let Some(context) = current() else {
        return;
    };
    let Ok(mut directories) = context.0.primary_directories.lock() else {
        context.invalidate();
        tracing::warn!("Model observation state was poisoned; bypassing operation caches");
        return;
    };
    let wildcard = matches!(selection.languages, [all] if *all == "*" || all.eq_ignore_ascii_case("all"));
    let key = PrimaryKey {
        languages: if wildcard {
            "*".to_owned()
        } else {
            selection.languages.join("+")
        },
        model: selection.model,
        directory: selection.directory.map(Path::to_path_buf),
    };
    if !directories.contains_key(&key) && directories.len() >= MAX_MODEL_ROOTS {
        drop(directories);
        context.invalidate();
        tracing::warn!("Model observation bound reached; bypassing operation caches");
        return;
    }
    let list = key.languages.clone();
    let entry = directories.entry(key).or_default();
    let seen = match side {
        PrimarySide::Key => &mut entry.keyed,
        PrimarySide::Engine => &mut entry.read,
    };
    if !seen.iter().any(|seen| seen == directory) {
        if seen.len() >= MAX_MODEL_ROOTS {
            drop(directories);
            context.invalidate();
            tracing::warn!("Model observation bound reached; bypassing operation caches");
            return;
        }
        seen.push(directory.to_path_buf());
    }
    let unkeyed = unkeyed_read(&directories, &list);
    drop(directories);
    if unkeyed {
        block_outer_result_publication();
    }
}

/// Whether a selection read `list` from a directory it is not keyed to: its own keyed
/// directories when the key bound that selection, else any directory the list was keyed to.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn unkeyed_read(directories: &HashMap<PrimaryKey, PrimaryDirectories>, list: &str) -> bool {
    let mut entries = directories.iter().filter(|(key, _)| key.languages == list);
    let keyed_anywhere: Vec<&PathBuf> = entries.clone().flat_map(|(_, entry)| &entry.keyed).collect();
    !keyed_anywhere.is_empty()
        && entries.any(|(_, entry)| {
            entry.read.iter().any(|read| {
                if entry.keyed.is_empty() {
                    !keyed_anywhere.contains(&read)
                } else {
                    !entry.keyed.contains(read)
                }
            })
        })
}

/// The `+`-joined lists (`*` for a wildcard) the engine has read under in this operation, sorted.
#[cfg(all(test, feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn primary_read_lists_for_tests() -> Vec<String> {
    let Some(context) = current() else {
        return Vec::new();
    };
    let directories = context.0.primary_directories.lock().unwrap();
    let mut lists: Vec<String> = directories
        .iter()
        .filter(|(_, entry)| !entry.read.is_empty())
        .map(|(key, _)| key.languages.clone())
        .collect();
    lists.sort();
    lists.dedup();
    lists
}

#[cfg(all(test, feature = "ocr", unix))]
pub(crate) fn osd_revision(directory: &Path) -> crate::Result<blake3::Hash> {
    osd_revision_with(directory, crate::cache::blake3_hash_file)
}

/// What the outer key sees of the orientation model in `directory`: its content digest through
/// the per-file memo ([`content_sha256`](crate::ocr::tessdata_download::content_sha256)), so on
/// Unix a file already read costs a `stat`. Observed like [`osd_revision`], but under its own key
/// (`OsdIdentity`); the engine calls it too, beside its own reading, so a swap between the key and
/// the engine meets here. A file the memo cannot answer for (cold, under a run that may not read)
/// is an error that also invalidates the operation, which such a run discards.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn osd_identity(directory: &Path) -> crate::Result<blake3::Hash> {
    let result = read_osd_revision(directory, |path| {
        crate::ocr::tessdata_download::content_sha256(path)
            .ok_or_else(|| crate::XbergError::cache(format!("Cannot identify '{}'", path.display())))
    });
    match &result {
        Ok((root, revision)) => {
            if let Some(context) = current() {
                context.observe_model(ModelObservation::OsdIdentity(root.clone()), *revision);
            }
        }
        Err(_) => invalidate_current(),
    }
    result.map(|(_, revision)| revision)
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn osd_revision_with(
    directory: &Path,
    read_hash: impl FnOnce(&Path) -> crate::Result<String>,
) -> crate::Result<blake3::Hash> {
    let result = read_osd_revision(directory, read_hash);
    match &result {
        Ok((root, revision)) => {
            if let Some(context) = current() {
                context.observe(root.clone(), *revision);
            }
        }
        Err(_) => invalidate_current(),
    }
    result.map(|(_, revision)| revision)
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn read_osd_revision(
    directory: &Path,
    read_hash: impl FnOnce(&Path) -> crate::Result<String>,
) -> crate::Result<(PathBuf, blake3::Hash)> {
    let root = std::fs::canonicalize(directory)?;
    let path = root.join("osd.traineddata");
    let revision = fingerprint_osd_file(&path, read_hash)?;
    Ok((root, revision))
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn fingerprint_osd_file(
    path: &Path,
    read_hash: impl FnOnce(&Path) -> crate::Result<String>,
) -> crate::Result<blake3::Hash> {
    let mut hash = blake3::Hasher::new();
    match std::fs::metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            hash.update(b"missing-osd");
        }
        Err(error) => return Err(error.into()),
        Ok(metadata) if !metadata.is_file() => {
            hash.update(b"osd-is-not-file");
        }
        Ok(_) => {
            let resolved = std::fs::canonicalize(path)?;
            hash.update(b"present-osd");
            let name = resolved.as_os_str().as_encoded_bytes();
            hash.update(&(name.len() as u64).to_le_bytes());
            hash.update(name);
            hash.update(read_hash(&resolved)?.as_bytes());
        }
    }
    Ok(hash.finalize())
}

#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[path = "cacheability/tests.rs"]
mod tests;

#[cfg(test)]
mod stage_failure_tests;

#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod blocking_hop_tests {
    use std::sync::{Arc, Mutex};
    use std::thread::{self, ThreadId};

    use async_trait::async_trait;

    use crate::Result;
    use crate::cancellation::CancellationToken;
    use crate::core::config::ExtractionConfig;
    use crate::core::extractor::document_slot::scoped;
    use crate::core::runtime::{OFFLOAD_MIN_TEXT_BYTES, block_on_shared_runtime};
    use crate::plugins::registry::DocumentExtractorRegistry;
    use crate::plugins::{InternalDocumentExtractor, Plugin};
    use crate::types::internal::InternalDocument;

    const PROBE_MIME: &str = "application/x-slot-probe";

    /// Records where it ran and whether it was inside a document slot there.
    #[derive(Default)]
    struct SlotProbe {
        seen: Mutex<Option<(ThreadId, bool)>>,
    }

    impl Plugin for SlotProbe {
        fn name(&self) -> &str {
            "slot-probe"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
    }

    #[async_trait]
    impl InternalDocumentExtractor for SlotProbe {
        async fn extract_content(&self, _: &[u8], mime_type: &str, _: &ExtractionConfig) -> Result<InternalDocument> {
            // A nested call inside a slot runs at once. Outside one it waits for a permit, and a
            // cancelled token turns that wait into an error.
            let token = CancellationToken::new();
            token.cancel();
            let mut cancelled = ExtractionConfig::default();
            cancelled.runtime.cancel_token = Some(token);
            let held = scoped(&cancelled, async { Ok(()) }).await.is_ok();
            *self.seen.lock().unwrap() = Some((thread::current().id(), held));
            Ok(InternalDocument::new(mime_type))
        }

        fn supported_mime_types(&self) -> &[&str] {
            &[PROBE_MIME]
        }

        fn is_cpu_bound(&self) -> bool {
            true
        }
    }

    /// Whether the probe left the calling thread, and whether it was inside a slot.
    fn run(inside_slot: bool) -> (bool, bool) {
        let probe = Arc::new(SlotProbe::default());
        let mut registry = DocumentExtractorRegistry::new();
        registry.register_internal(Arc::clone(&probe)).unwrap();
        let entry = registry.get_registered(PROBE_MIME).unwrap();
        let content = vec![b'a'; OFFLOAD_MIN_TEXT_BYTES];
        let config = ExtractionConfig::default();

        let caller = block_on_shared_runtime(async {
            let extraction = entry.extract_content(&content, PROBE_MIME, &config);
            if inside_slot {
                scoped(&config, extraction).await.unwrap();
            } else {
                extraction.await.unwrap();
            }
            thread::current().id()
        })
        .unwrap();
        let (ran_on, held) = probe.seen.lock().unwrap().expect("the probe ran");
        (ran_on != caller, held)
    }

    #[test]
    fn the_blocking_hop_keeps_the_document_slot_of_its_caller() {
        assert_eq!(run(true), (true, true));
        assert_eq!(run(false), (true, false));
    }
}
