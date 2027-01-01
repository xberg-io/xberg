//! Shared test helpers for integration tests.
//!
//! This module provides common utilities for loading test files,
//! making assertions, and setting up test environments.

#![allow(dead_code)]

pub mod one_thread;

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use xberg::cancellation::ExtractOptions;
use xberg::{
    ExtractInput, ExtractedDocument, ExtractionConfig, ExtractionErrorItem, FileExtractionConfig, Metadata, Result,
    XbergError, extract, extract_batch, extract_with_options,
};

const ERROR_TYPE_KEY: &str = "test_error_type";
const ERROR_MESSAGE_KEY: &str = "test_error_message";

/// Batch URI input used by integration tests.
#[derive(Debug, Clone)]
pub struct UriBatchInput {
    pub path: PathBuf,
    pub config: Option<FileExtractionConfig>,
}

/// In-memory bytes input used by integration tests.
#[derive(Debug, Clone)]
pub struct BytesInput {
    pub content: Vec<u8>,
    pub mime_type: String,
    pub config: Option<FileExtractionConfig>,
}

/// Extract a URI-backed document through the public unified API and return the single result.
pub async fn extract_uri_document(
    path: impl AsRef<Path>,
    mime_type: Option<&str>,
    config: &ExtractionConfig,
) -> Result<ExtractedDocument> {
    let mut input = ExtractInput::from_uri(path.as_ref().to_string_lossy().into_owned());
    input.mime_type = mime_type.map(str::to_string);
    single_result(extract(input, config).await)
}

/// Extract bytes through the public unified API and return the single result.
pub async fn extract_bytes_document(
    content: &[u8],
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<ExtractedDocument> {
    single_result(extract(ExtractInput::from_bytes(content.to_vec(), mime_type, None), config).await)
}

/// [`extract_bytes_document_blocking`] with per-call [`ExtractOptions`].
pub fn extract_bytes_document_with_options_blocking(
    content: &[u8],
    mime_type: &str,
    config: &ExtractionConfig,
    options: &ExtractOptions,
) -> Result<ExtractedDocument> {
    let input = ExtractInput::from_bytes(content.to_vec(), mime_type, None);
    single_result(runtime()?.block_on(extract_with_options(input, config, options)))
}

/// Blocking URI-backed extraction adapter for synchronous integration tests.
pub fn extract_uri_document_blocking(
    path: impl AsRef<Path>,
    mime_type: Option<&str>,
    config: &ExtractionConfig,
) -> Result<ExtractedDocument> {
    runtime()?.block_on(extract_uri_document(path, mime_type, config))
}

/// [`extract_uri_document_blocking`] with per-call [`ExtractOptions`].
pub fn extract_uri_document_with_options_blocking(
    path: impl AsRef<Path>,
    mime_type: Option<&str>,
    config: &ExtractionConfig,
    options: &ExtractOptions,
) -> Result<ExtractedDocument> {
    let mut input = ExtractInput::from_uri(path.as_ref().to_string_lossy().into_owned());
    input.mime_type = mime_type.map(Into::into);
    single_result(runtime()?.block_on(extract_with_options(input, config, options)))
}

/// Blocking bytes extraction adapter for synchronous integration tests.
pub fn extract_bytes_document_blocking(
    content: &[u8],
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<ExtractedDocument> {
    runtime()?.block_on(extract_bytes_document(content, mime_type, config))
}

/// Extract URI-backed inputs through the public unified batch API and return result-shaped items.
pub async fn extract_uri_documents(
    items: Vec<UriBatchInput>,
    config: &ExtractionConfig,
) -> Result<Vec<ExtractedDocument>> {
    let inputs = items
        .into_iter()
        .map(|item| {
            let mut input = ExtractInput::from_uri(item.path.to_string_lossy().into_owned());
            input.config = item.config;
            input
        })
        .collect::<Vec<_>>();
    let input_count = inputs.len();
    batch_results(extract_batch(inputs, config).await?, input_count)
}

/// Extract byte inputs through the public unified batch API and return result-shaped items.
pub async fn extract_bytes_documents(
    items: Vec<BytesInput>,
    config: &ExtractionConfig,
) -> Result<Vec<ExtractedDocument>> {
    let inputs = items
        .into_iter()
        .map(|item| {
            let mut input = ExtractInput::from_bytes(item.content, item.mime_type, None);
            input.config = item.config;
            input
        })
        .collect::<Vec<_>>();
    let input_count = inputs.len();
    batch_results(extract_batch(inputs, config).await?, input_count)
}

/// Blocking URI-backed batch extraction adapter for synchronous integration tests.
pub fn extract_uri_documents_blocking(
    items: Vec<UriBatchInput>,
    config: &ExtractionConfig,
) -> Result<Vec<ExtractedDocument>> {
    runtime()?.block_on(extract_uri_documents(items, config))
}

/// Blocking bytes batch extraction adapter for synchronous integration tests.
pub fn extract_bytes_documents_blocking(
    items: Vec<BytesInput>,
    config: &ExtractionConfig,
) -> Result<Vec<ExtractedDocument>> {
    runtime()?.block_on(extract_bytes_documents(items, config))
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(XbergError::from)
}

fn single_result(output: Result<xberg::ExtractionResult>) -> Result<ExtractedDocument> {
    let mut output = output?;
    if let Some(error) = output.errors.into_iter().next() {
        return Err(XbergError::Other(error.message));
    }
    if output.results.len() != 1 {
        return Err(XbergError::Other(format!(
            "expected one extraction result, got {}",
            output.results.len()
        )));
    }
    Ok(output.results.remove(0))
}

fn batch_results(output: xberg::ExtractionResult, input_count: usize) -> Result<Vec<ExtractedDocument>> {
    let mut slots = vec![None; input_count];
    for result in output.results {
        let index = source_index(&result).unwrap_or_else(|| first_empty_slot(&slots));
        if let Some(slot) = slots.get_mut(index) {
            *slot = Some(result);
        }
    }
    for error in output.errors {
        if let Some(slot) = slots.get_mut(error.index) {
            *slot = Some(error_extraction_result(&error, None));
        }
    }
    Ok(slots.into_iter().flatten().collect())
}

fn source_index(result: &ExtractedDocument) -> Option<usize> {
    result
        .metadata
        .source
        .as_ref()
        .and_then(|source| usize::try_from(source.index).ok())
}

fn first_empty_slot(slots: &[Option<ExtractedDocument>]) -> usize {
    slots.iter().position(Option::is_none).unwrap_or(slots.len())
}

// `ExtractedDocument` is non-exhaustive, so an integration test cannot write it as a literal. ~keep
#[allow(clippy::field_reassign_with_default)]
fn error_extraction_result(error: &ExtractionErrorItem, elapsed_ms: Option<u64>) -> ExtractedDocument {
    let mut metadata = Metadata {
        extraction_duration_ms: elapsed_ms,
        ..Default::default()
    };
    metadata
        .additional
        .insert(Cow::Borrowed(ERROR_TYPE_KEY), error.error_type.into());
    metadata
        .additional
        .insert(Cow::Borrowed(ERROR_MESSAGE_KEY), error.message.clone().into());

    let mut result = ExtractedDocument::default();
    result.content = format!("Error: {}", error.message);
    result.mime_type = Cow::Borrowed("text/plain");
    result.metadata = metadata;
    result
}

/// The error type and message of a batch input that failed, `None` for an extracted document.
pub fn batch_error(document: &ExtractedDocument) -> Option<(&str, &str)> {
    let additional = &document.metadata.additional;
    Some((
        additional.get(ERROR_TYPE_KEY)?.as_str()?,
        additional.get(ERROR_MESSAGE_KEY)?.as_str()?,
    ))
}

/// Get the test_documents directory path.
///
/// This assumes the test is running from the workspace root.
pub fn get_test_documents_dir() -> PathBuf {
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();

    workspace_root.join("test_documents")
}

/// Get the full path to a test file.
///
/// # Arguments
///
/// * `relative_path` - Path relative to test_documents/
pub fn get_test_file_path(relative_path: &str) -> PathBuf {
    get_test_documents_dir().join(relative_path)
}

/// Assert that extraction result contains non-empty content.
///
/// This is a common assertion for most extraction tests - we want
/// to verify that *something* was extracted, even if we don't know
/// the exact content.
pub fn assert_non_empty_content(result: &ExtractedDocument) {
    assert!(
        !result.content.trim().is_empty(),
        "Extraction result should have non-empty content, got: '{}'",
        result.content
    );
}

/// Assert that extraction result has expected MIME type.
pub fn assert_mime_type(result: &ExtractedDocument, expected: &str) {
    assert_eq!(
        result.mime_type, expected,
        "Expected MIME type '{}', got '{}'",
        expected, result.mime_type
    );
}

/// Skip a missing local corpus fixture. When CI requires the corpus, an unavailable
/// fixture fails the test with the path and the filesystem error.
pub fn skip_if_missing(relative_path: &str) -> bool {
    !fixture_available(&get_test_file_path(relative_path), require_test_fixtures())
}

pub fn require_test_fixtures() -> bool {
    env_requires("XBERG_REQUIRE_TEST_FIXTURES")
}

fn env_requires(env_var: &str) -> bool {
    std::env::var_os(env_var).is_some_and(|value| value == "1")
}

/// Report a test whose input is absent. Panics when `env_var` is `1`; otherwise
/// logs and returns `false`.
pub fn require_or_skip(env_var: &str, what: &str) -> bool {
    require_or_skip_when(env_requires(env_var), env_var, what)
}

#[allow(clippy::print_stderr)]
pub fn require_or_skip_when(required: bool, env_var: &str, what: &str) -> bool {
    assert!(!required, "{env_var}=1 but {what} is unavailable");
    eprintln!("SKIP: {what} is unavailable (set {env_var}=1 to fail instead)");
    false
}

#[allow(clippy::print_stderr)]
fn fixture_available(path: &Path, required: bool) -> bool {
    let opened = std::fs::metadata(path).and_then(|metadata| {
        if !metadata.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "expected a regular file",
            ));
        }
        std::fs::File::open(path)
    });
    match opened {
        Ok(_) => true,
        Err(error) if required => panic!("required test fixture unavailable at {}: {error}", path.display()),
        Err(error) => {
            eprintln!("SKIP: fixture {} not available ({error})", path.display());
            false
        }
    }
}

/// Check whether the corpus is present. In required runs, a missing corpus manifest
/// fails instead of letting callers return before they reach their per-fixture checks.
#[allow(clippy::print_stderr)]
pub fn test_documents_available() -> bool {
    let dir = get_test_documents_dir();
    if require_test_fixtures() {
        return fixture_available(&dir.join("corpus.lock.json"), true);
    }
    let available = dir.exists() && dir.read_dir().map(|mut d| d.next().is_some()).unwrap_or(false);
    if !available {
        eprintln!("SKIP: test corpus not present at {}", dir.display());
    }
    available
}

/// Assert that content length is above a minimum threshold.
///
/// This is useful for smoke testing - ensuring substantial content
/// was extracted without needing to verify exact text.
pub fn assert_min_content_length(result: &ExtractedDocument, min_length: usize) {
    assert!(
        result.content.len() >= min_length,
        "Expected content length >= {}, got {}. Content preview: '{}'",
        min_length,
        result.content.len(),
        result.content.chars().take(200).collect::<String>()
    );
}

/// Assert that content contains at least one of the given substrings.
pub fn assert_content_contains_any(result: &ExtractedDocument, substrings: &[&str]) {
    let found = substrings.iter().any(|s| result.content.contains(s));
    assert!(
        found,
        "Expected content to contain at least one of {:?}, but found none",
        substrings
    );
}

/// Assert that extraction result has at least one table.
pub fn assert_has_tables(result: &ExtractedDocument) {
    assert!(
        !result.tables.is_empty(),
        "Expected result to have tables, but found none"
    );
}

/// Create a test configuration with OCR enabled.
pub fn test_config_with_ocr() -> xberg::core::config::ExtractionConfig {
    use xberg::core::config::{ExtractionConfig, OcrConfig};

    ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "tesseract".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[cfg(feature = "pdf")]
pub mod pdf_helpers {
    use xberg::core::config::ExtractionConfig;
    use xberg::pdf::hierarchy::BoundingBox;

    /// Create a bounding box with simple coordinates.
    pub fn create_bounding_box(left: f32, top: f32, right: f32, bottom: f32) -> BoundingBox {
        BoundingBox {
            left,
            top,
            right,
            bottom,
        }
    }

    /// Create a default extraction configuration for testing hierarchy extraction.
    ///
    /// # Returns
    ///
    /// A new ExtractionConfig with PDF hierarchy options enabled
    pub fn create_hierarchy_extraction_config() -> ExtractionConfig {
        ExtractionConfig::default()
    }
}

/// A custom renderer whose output is one fixed line for every document.
///
/// Register it with `register_renderer` and ask for `OutputFormat::Custom(name)`: `content` is
/// then `line`, so a test sees what a custom renderer's output does and does not carry.
pub struct FixedLineRenderer {
    pub name: &'static str,
    pub line: &'static str,
}

impl xberg::plugins::Plugin for FixedLineRenderer {
    fn name(&self) -> &str {
        self.name
    }
}

impl xberg::plugins::Renderer for FixedLineRenderer {
    fn render_result(&self, _result: &ExtractedDocument) -> Result<String> {
        Ok(self.line.to_string())
    }

    fn capabilities(&self) -> xberg::RendererCapabilities {
        xberg::RendererCapabilities {
            paragraph_text: false,
            picture_text: false,
            page_content: false,
        }
    }
}

/// A custom renderer whose output is the pages of the document it receives.
///
/// Register it with `register_renderer` and ask for `OutputFormat::Custom(name)`: `content` is
/// then [`pages_written`] for the pages the renderer received, so a test sees the page content a
/// registered renderer reads.
pub struct PageWritingRenderer {
    pub name: &'static str,
}

/// One line per page, `page <number>: <content>`, with the content in its Rust debug form.
pub fn pages_written(pages: &[xberg::types::PageContent]) -> String {
    pages
        .iter()
        .map(|page| format!("page {}: {:?}", page.page_number, page.content))
        .collect::<Vec<_>>()
        .join("\n")
}

impl xberg::plugins::Plugin for PageWritingRenderer {
    fn name(&self) -> &str {
        self.name
    }
}

impl xberg::plugins::Renderer for PageWritingRenderer {
    fn render_result(&self, result: &ExtractedDocument) -> Result<String> {
        Ok(pages_written(result.pages.as_slice()))
    }
}

const BUNDLED_ENGLISH_CHILD: &str = "XBERG_TEST_BUNDLED_ENGLISH_CHILD";

/// Whether this process is the child [`run_with_bundled_english_tessdata_only`] started for `test`.
pub fn is_bundled_english_tessdata_child(test: &str) -> bool {
    std::env::var(BUNDLED_ENGLISH_CHILD).as_deref() == Ok(test)
}

/// Run `test`, given by its exact libtest name, in a child of this test binary whose tessdata
/// search sees only the bundled English model, and fail unless that one test ran and passed.
///
/// The languages installed on the host decide whether script retry may run, and a possible retry
/// bypasses the outer extraction cache, so a cache assertion is only deterministic with the system
/// tessdata directories switched off. The caller runs its body when
/// [`is_bundled_english_tessdata_child`] holds and calls this otherwise.
#[cfg(all(feature = "ocr", feature = "bundle-tessdata-eng", not(target_arch = "wasm32")))]
pub fn run_with_bundled_english_tessdata_only(test: &str) {
    use sha2::{Digest, Sha256};

    let root = tempfile::tempdir().expect("isolated OCR data and cache");
    let tessdata = root.path().join("tessdata");
    std::fs::create_dir(&tessdata).expect("create isolated tessdata");
    let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English fixture");
    assert_eq!(
        hex::encode(Sha256::digest(english)),
        "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2"
    );
    std::fs::write(tessdata.join("eng.traineddata"), english).expect("write bundled English fixture");
    let output = std::process::Command::new(std::env::current_exe().expect("test executable"))
        .args(["--exact", test, "--nocapture"])
        .env(BUNDLED_ENGLISH_CHILD, test)
        .env("TESSDATA_PREFIX", &tessdata)
        .env("XBERG_CACHE_DIR", root.path().join("cache"))
        .env("XBERG_TESSDATA_SYSTEM_PATHS", "0")
        .output()
        .expect("run isolated OCR test");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success()
            && stdout
                .lines()
                .any(|line| line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;")),
        "isolated OCR test {test} failed: {stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

const PRIVATE_CACHE_CHILD: &str = "XBERG_TEST_PRIVATE_CACHE_CHILD";

/// Whether this process is the child [`run_with_private_cache`] started for `test`.
pub fn is_private_cache_child(test: &str) -> bool {
    std::env::var(PRIVATE_CACHE_CHILD).as_deref() == Ok(test)
}

/// Run `test`, given by its exact libtest name, in a child of this test binary with an empty
/// `XBERG_CACHE_DIR`, so that no entry of an earlier run can answer a read that must be cold.
pub fn run_with_private_cache(test: &str) {
    let cache = tempfile::tempdir().expect("isolated cache");
    let output = std::process::Command::new(std::env::current_exe().expect("test executable"))
        .args(["--exact", test, "--nocapture"])
        .env(PRIVATE_CACHE_CHILD, test)
        .env("XBERG_CACHE_DIR", cache.path())
        .output()
        .expect("run isolated cache test");
    if std::env::var_os("XBERG_PROOF_5725_CACHE").is_some() {
        eprintln!("proof5725 child=begin");
        for line in String::from_utf8_lossy(&output.stderr).lines() {
            if line.starts_with("proof5725 ") {
                eprintln!("{line}");
            }
        }
        let passed = output.status.success()
            && String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter(|line| line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;"))
                .count()
                == 1;
        eprintln!("proof5725 child=end passed={}", u8::from(passed));
        assert!(passed, "isolated OCR proof child failed");
        return;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success()
            && stdout
                .lines()
                .any(|line| line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;")),
        "isolated cache test {test} failed: {stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// What a process logged about the OCR result cache: whether each lookup hit, and how many reads
/// asked for region hOCR capture.
#[derive(Clone, Default)]
pub struct OcrCacheTrace {
    lookups: std::sync::Arc<std::sync::Mutex<Vec<bool>>>,
    region_captures: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl OcrCacheTrace {
    /// Collect from every thread of this process. Call it only in an isolated child.
    pub fn install() -> Self {
        use tracing_subscriber::layer::SubscriberExt as _;
        let trace = Self::default();
        tracing::subscriber::set_global_default(tracing_subscriber::registry().with(trace.clone()))
            .expect("the child process installs one subscriber");
        trace
    }

    /// The lookups since the last call, `true` for a hit.
    pub fn take_lookups(&self) -> Vec<bool> {
        std::mem::take(&mut self.lookups.lock().unwrap())
    }

    /// The region capture reads since the last call.
    pub fn take_region_captures(&self) -> usize {
        self.region_captures.swap(0, std::sync::atomic::Ordering::SeqCst)
    }

    /// Read with the cache off, then cold, then warm, and require one result of all three. The
    /// warm read counts only if every OCR cache lookup it made was a hit.
    pub async fn assert_identical_cold_warm_and_off<T>(&self, read: impl AsyncFn(bool) -> T)
    where
        T: PartialEq + std::fmt::Debug,
    {
        self.take_lookups();
        let proof = std::env::var_os("XBERG_PROOF_5725_CACHE").is_some();
        let observe = |phase: &str, hits: &[bool]| {
            if proof {
                eprintln!(
                    "proof5725 lookups round={phase} total={} hits={}",
                    hits.len(),
                    hits.iter().filter(|&&hit| hit).count()
                );
            }
        };
        if proof {
            eprintln!("proof5725 round=off");
        }
        let uncached = read(false).await;
        let off = self.take_lookups();
        observe("off", &off);
        if proof {
            eprintln!("proof5725 round=cold");
        }
        let cold_payload = read(true).await;
        let cold = self.take_lookups();
        observe("cold", &cold);
        if proof {
            eprintln!("proof5725 round=warm");
        }
        let warm_payload = read(true).await;
        let warm = self.take_lookups();
        observe("warm", &warm);
        assert_eq!(off, Vec::<bool>::new(), "a read with the cache off looked it up");
        assert_eq!(cold_payload, uncached, "cold");
        assert!(cold.contains(&false), "the cold read missed nothing: {cold:?}");
        assert_eq!(warm_payload, uncached, "warm");
        assert!(
            !warm.is_empty() && warm.iter().all(|&hit| hit),
            "the warm read was not answered by the OCR cache: {warm:?}"
        );
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for OcrCacheTrace {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        let mut fields = OcrCacheFields::default();
        event.record(&mut fields);
        if event.metadata().target() == "xberg::ocr::cache"
            && let Some(hit) = fields.hit
        {
            self.lookups.lock().unwrap().push(hit);
        }
        if fields.region_capture {
            self.region_captures.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

#[derive(Default)]
struct OcrCacheFields {
    hit: Option<bool>,
    region_capture: bool,
}

impl tracing::field::Visit for OcrCacheFields {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" && format!("{value:?}") == "hOCR region capture requested" {
            self.region_capture = true;
        }
    }

    fn record_bool(&mut self, field: &tracing::field::Field, value: bool) {
        if field.name() == "xberg.cache.hit" {
            self.hit = Some(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_get_test_documents_dir() {
        let dir = get_test_documents_dir();
        assert!(dir.to_string_lossy().ends_with("test_documents"));
    }

    #[test]
    fn test_test_documents_available() {
        let available = test_documents_available();
        if !available {
            tracing::debug!("Warning: test_documents directory not available");
            tracing::debug!("This is expected in CI without git submodules initialized");
        }
    }
}

#[cfg(feature = "pdf")]
pub mod pdf_artifact_pages;

#[cfg(feature = "pdf")]
pub mod pdf_panels;

#[cfg(feature = "pdf")]
pub mod pdf_picture;

/// Load `source` and keep only its page `number`, dropping every object no remaining page uses.
///
/// Returns the kept page's object id so a caller can amend the page before saving.
#[cfg(feature = "pdf-native")]
pub fn isolate_pdf_page(source: &[u8], number: u32) -> (lopdf::Document, lopdf::ObjectId) {
    let mut document = lopdf::Document::load_mem(source).expect("load source PDF");
    let pages = document.get_pages();
    let selected = pages[&number];
    document.delete_pages(&pages.into_keys().filter(|page| *page != number).collect::<Vec<_>>());
    assert_eq!(document.get_pages().into_values().collect::<Vec<_>>(), [selected]);
    document.prune_objects();
    (document, selected)
}
