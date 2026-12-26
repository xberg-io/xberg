//! The shared-bytes hand-off reaches the extractor through the real bytes route.
//!
//! An upload is an `ExtractInput` holding `Bytes`; the engine takes the extractor candidates from
//! the global registry, which wraps each (and, with `otel`, wraps it again). Each test here goes
//! through that selection, so a wrapper that drops `extract_shared` or a call site that borrows the buffer
//! changes the recorded entry point.

use crate::core::config::{ExtractInput, ExtractionConfig};
use crate::plugins::set::PluginSet;
use crate::plugins::{DocumentExtractor, InternalDocumentExtractor, Plugin};
use crate::types::ExtractedDocument;
use crate::types::internal::InternalDocument;
use async_trait::async_trait;
use serial_test::serial;
use std::borrow::Cow;
use std::sync::{Arc, Mutex};

/// An alias, so the probes are registered under its canonical type and outrank the built-in.
const MIME: &str = "application/x-quarto";

#[derive(Default)]
struct Entries {
    /// (borrowed-entry calls, shared-entry calls, pointer the extractor saw last)
    seen: Mutex<(usize, usize, usize)>,
}

struct Internal(Arc<Entries>);
struct Public(Arc<Entries>);

macro_rules! plugin {
    ($ty:ty, $name:literal) => {
        impl Plugin for $ty {
            fn name(&self) -> &str {
                $name
            }
        }
    };
}
plugin!(Internal, "shared-route-internal-probe");
plugin!(Public, "shared-route-public-probe");

#[async_trait]
impl InternalDocumentExtractor for Internal {
    async fn extract_content(
        &self,
        content: &[u8],
        mime: &str,
        _: &ExtractionConfig,
    ) -> crate::Result<InternalDocument> {
        let mut seen = self.0.seen.lock().unwrap();
        *seen = (seen.0 + 1, seen.1, content.as_ptr() as usize);
        Ok(InternalDocument::new(mime))
    }
    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime: &str,
        _: &ExtractionConfig,
    ) -> crate::Result<InternalDocument> {
        let mut seen = self.0.seen.lock().unwrap();
        *seen = (seen.0, seen.1 + 1, content.as_ptr() as usize);
        Ok(InternalDocument::new(mime))
    }
    fn supported_mime_types(&self) -> &[&str] {
        &[MIME]
    }
    fn priority(&self) -> i32 {
        100
    }
}

#[async_trait]
impl DocumentExtractor for Public {
    async fn extract(&self, input: ExtractInput, _: &ExtractionConfig) -> crate::Result<ExtractedDocument> {
        let bytes = input.bytes.expect("bytes input");
        let mut seen = self.0.seen.lock().unwrap();
        *seen = (0, seen.1 + 1, bytes.as_ptr() as usize);
        Ok(ExtractedDocument {
            content: "probe".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        })
    }
    fn supported_mime_types(&self) -> &[&str] {
        &[MIME]
    }
    fn priority(&self) -> i32 {
        100
    }
}

/// A set of its own with the built-in extractors, so a probe stays private to its test.
fn extractor_set() -> Arc<PluginSet> {
    let plugins = PluginSet::isolated();
    crate::extractors::ensure_initialized_in(&plugins).unwrap();
    plugins
}

async fn upload(payload: bytes::Bytes, plugins: &Arc<PluginSet>) -> crate::Result<()> {
    let input = ExtractInput::from_bytes(payload, MIME, None);
    let config = ExtractionConfig::default().with_plugin_set(Arc::clone(plugins));
    crate::extract(input, &config).await.map(|_| ())
}

#[tokio::test]
async fn an_upload_reaches_a_native_extractors_shared_entry_not_the_borrowed_one() {
    let plugins = extractor_set();
    let entries = Arc::new(Entries::default());
    plugins
        .extractors()
        .write()
        .register_internal(Arc::new(Internal(Arc::clone(&entries))))
        .unwrap();

    let payload = bytes::Bytes::from(vec![b'a'; 4096]);
    let pointer = payload.as_ptr() as usize;
    upload(payload, &plugins).await.unwrap();

    let (borrowed, shared, seen_pointer) = *entries.seen.lock().unwrap();
    assert_eq!(
        (shared, borrowed),
        (1, 0),
        "the shared entry point must run, not the copying one"
    );
    assert_eq!(seen_pointer, pointer, "the extractor must see the caller's buffer");
}

#[tokio::test]
async fn an_upload_hands_a_public_plugin_the_callers_buffer() {
    let plugins = extractor_set();
    let entries = Arc::new(Entries::default());
    plugins
        .extractors()
        .write()
        .register(Arc::new(Public(Arc::clone(&entries))))
        .unwrap();

    let payload = bytes::Bytes::from(vec![b'b'; 4096]);
    let pointer = payload.as_ptr() as usize;
    upload(payload, &plugins).await.unwrap();

    let (_, calls, seen_pointer) = *entries.seen.lock().unwrap();
    assert_eq!(calls, 1);
    assert_eq!(
        seen_pointer, pointer,
        "a public plugin must not receive a copy of the upload"
    );
}

const FAILING: &str = "bytes-route-failing-probe";

/// A public plugin that outranks the built-in for [`MIME`] and always fails.
struct Failing(fn() -> crate::XbergError);

impl Plugin for Failing {
    fn name(&self) -> &str {
        FAILING
    }
}

#[async_trait]
impl DocumentExtractor for Failing {
    async fn extract(&self, _: ExtractInput, _: &ExtractionConfig) -> crate::Result<ExtractedDocument> {
        Err((self.0)())
    }
    fn supported_mime_types(&self) -> &[&str] {
        &[MIME]
    }
    fn priority(&self) -> i32 {
        100
    }
}

const FALLBACK_PAYLOAD: &[u8] = b"# Title\n\nbody text\n";

fn register_failing(plugins: &PluginSet, error: fn() -> crate::XbergError) {
    plugins.extractors().write().register(Arc::new(Failing(error))).unwrap();
}

#[tokio::test]
async fn bytes_fall_back_to_the_built_in_when_the_first_extractor_cannot_handle_them() {
    let plugins = extractor_set();
    let built_in = plugins
        .extractors()
        .read()
        .get_registered(MIME)
        .unwrap()
        .name()
        .to_string();
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    }
    .with_plugin_set(Arc::clone(&plugins));
    let expected = crate::core::extractor::extract_bytes(FALLBACK_PAYLOAD, MIME, &config)
        .await
        .unwrap();
    register_failing(&plugins, || crate::XbergError::UnsupportedFormat("probe".to_string()));

    let result = crate::core::extractor::extract_bytes(FALLBACK_PAYLOAD, MIME, &config)
        .await
        .unwrap();

    assert_eq!(result.content, expected.content);
    let fallbacks: Vec<&str> = result
        .processing_warnings
        .iter()
        .filter(|warning| warning.source == "extractor-fallback")
        .map(|warning| warning.message.as_ref())
        .collect();
    assert_eq!(fallbacks.len(), 1, "got: {fallbacks:?}");
    assert!(fallbacks[0].contains(&format!("'{built_in}'")), "got: {fallbacks:?}");
}

#[tokio::test]
async fn a_hard_failure_on_bytes_is_returned_without_trying_the_built_in() {
    let plugins = extractor_set();
    register_failing(&plugins, || crate::XbergError::validation("probe"));
    let config = ExtractionConfig::default().with_plugin_set(plugins);

    let result = crate::core::extractor::extract_bytes(FALLBACK_PAYLOAD, MIME, &config).await;

    match result {
        Err(crate::XbergError::Validation { message, .. }) => assert_eq!(message, "probe"),
        other => panic!("expected the probe's own error, got: {other:?}"),
    }
}

/// Hop copies made for a payload of exactly `len` bytes.
fn copies_of(len: usize) -> usize {
    crate::core::io::COPIED_PAYLOAD_LENS
        .lock()
        .unwrap()
        .iter()
        .filter(|copied| **copied == len)
        .count()
}

/// A payload over the offload threshold, of a length no other test uses.
fn large_payload(unique: usize, line: &str) -> bytes::Bytes {
    // Above every extractor's offload threshold (the largest, CSV's, is 256 KiB).
    let target = 256 * 1024 + unique;
    let mut text = String::new();
    while text.len() < target {
        text.push_str(line);
    }
    text.truncate(target);
    bytes::Bytes::from(text.into_bytes())
}

/// Run `mime` bytes through the real engine and count the hop copies made for them. The borrowed
/// route is the control (it must copy, or the extractor did not offload and the check is empty);
/// the shared route must not.
fn assert_upload_makes_no_hop_copy(mime: &'static str, unique: usize, line: &'static str) {
    // The blocking hop is taken only on the shared runtime, as in a served request.
    crate::core::runtime::block_on_shared_runtime(upload_makes_no_hop_copy(mime, unique, line, true)).unwrap();
}

/// `parses` is false for a format whose payload cannot be built by repeating a line: the parse
/// then fails, after the hop whose copy is counted.
async fn upload_makes_no_hop_copy(mime: &str, unique: usize, line: &str, parses: bool) {
    crate::extractors::ensure_initialized().unwrap();
    let config = ExtractionConfig::default();

    let control = large_payload(unique, line);
    let len = control.len();
    let outcome = crate::core::extractor::extract_bytes(&control, mime, &config).await;
    assert_eq!(outcome.is_ok(), parses, "{mime}: unexpected control outcome");
    assert_eq!(
        copies_of(len),
        1,
        "{mime}: the borrowed route copies once, so the hop is observable"
    );

    let upload = large_payload(unique + 1, line);
    let len = upload.len();
    let input = ExtractInput::from_bytes(upload, mime, None);
    let outcome = crate::extract(input, &config).await;
    if parses {
        outcome.unwrap();
    }
    assert_eq!(
        copies_of(len),
        0,
        "{mime}: an upload must reach the blocking task without a copy"
    );
}

#[test]
#[serial]
fn a_large_markdown_upload_makes_no_hop_copy() {
    assert_upload_makes_no_hop_copy("text/markdown", 11, "# heading\n\nsome *markdown* text\n");
}

#[test]
#[serial]
fn a_large_csv_upload_makes_no_hop_copy() {
    assert_upload_makes_no_hop_copy("text/csv", 13, "a,b,c\n");
}

#[cfg(feature = "email")]
#[test]
#[serial]
fn a_large_email_upload_makes_no_hop_copy() {
    assert_upload_makes_no_hop_copy("message/rfc822", 19, "Subject: hop copy\n\nbody line\n");
}

#[cfg(feature = "email")]
#[test]
#[serial]
fn a_large_pst_upload_makes_no_hop_copy() {
    crate::core::runtime::block_on_shared_runtime(upload_makes_no_hop_copy(
        "application/vnd.ms-outlook-pst",
        23,
        "!BDN filler\n",
        false,
    ))
    .unwrap();
}

#[cfg(feature = "html")]
#[test]
#[serial]
fn a_large_html_upload_makes_no_hop_copy() {
    assert_upload_makes_no_hop_copy("text/html", 17, "<p>paragraph</p>\n");
}

#[cfg(any(feature = "pdf", feature = "office"))]
const CHILD_ROOT: &str = "XBERG_SHARED_ROUTE_CHILD";

/// The copy log is process-wide and other tests copy these fixtures, which share their lengths with
/// the upload, so a test that counts a fixture's length runs in its own process. ~keep
#[cfg(any(feature = "pdf", feature = "office"))]
fn run_isolated(child: &str) {
    let module = module_path!().split_once("::").expect("crate module prefix").1;
    crate::utils::test_support::run_child_test(&format!("{module}::{child}"), CHILD_ROOT, child, |_| {});
}

#[cfg(feature = "pdf")]
#[test]
fn a_pdf_upload_makes_no_source_copy() {
    run_isolated("a_pdf_upload_makes_no_source_copy_child");
}

#[cfg(feature = "pdf")]
#[test]
#[ignore = "run in an isolated subprocess by a_pdf_upload_makes_no_source_copy"]
fn a_pdf_upload_makes_no_source_copy_child() {
    if crate::utils::test_support::child_test_root(CHILD_ROOT).is_none() {
        return;
    }
    const PDF: &[u8] = include_bytes!("../../../tests/fixtures/ocr/rotated_financial_table.pdf");
    crate::core::runtime::block_on_shared_runtime(async {
        crate::extractors::ensure_initialized().unwrap();
        let config = ExtractionConfig::default();
        let control: Vec<u8> = PDF.to_vec();
        crate::core::extractor::extract_bytes(&control, "application/pdf", &config)
            .await
            .unwrap();
        assert!(
            copies_of(control.len()) >= 1,
            "the borrowed route copies the source, so the copy is observable"
        );
        let upload = bytes::Bytes::from(PDF.to_vec());
        let len = upload.len();
        let before = copies_of(len);
        crate::extract(ExtractInput::from_bytes(upload, "application/pdf", None), &config)
            .await
            .unwrap();
        // The control run above used the same length, so compare against what it left.
        assert_eq!(copies_of(len), before, "a PDF upload must not copy its source");
    })
    .unwrap();
}

#[cfg(feature = "office")]
#[test]
fn a_docx_upload_makes_no_source_copy() {
    run_isolated("a_docx_upload_makes_no_source_copy_child");
}

#[cfg(feature = "office")]
#[test]
#[ignore = "run in an isolated subprocess by a_docx_upload_makes_no_source_copy"]
fn a_docx_upload_makes_no_source_copy_child() {
    if crate::utils::test_support::child_test_root(CHILD_ROOT).is_none() {
        return;
    }
    const DOCX: &[u8] = include_bytes!("../../../tests/fixtures/office/merged_cells.docx");
    const MIME: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
    crate::core::runtime::block_on_shared_runtime(async {
        crate::extractors::ensure_initialized().unwrap();
        let config = ExtractionConfig::default();
        let control = DOCX.to_vec();
        crate::core::extractor::extract_bytes(&control, MIME, &config)
            .await
            .unwrap();
        assert!(
            copies_of(DOCX.len()) >= 1,
            "the borrowed route copies, so the copy is observable"
        );
        let before = copies_of(DOCX.len());
        let upload = bytes::Bytes::from(DOCX.to_vec());
        crate::extract(ExtractInput::from_bytes(upload, MIME, None), &config)
            .await
            .unwrap();
        assert_eq!(copies_of(DOCX.len()), before, "a DOCX upload must not copy its package");
    })
    .unwrap();
}

#[cfg(feature = "office")]
#[tokio::test]
async fn bytes_and_paths_are_sniffed_under_the_configured_limits() {
    use super::mime_resolution::{MimeSource, resolve_mime};
    use crate::core::config::MimeDetectionPolicy;
    use crate::core::mime::{DOCX_MIME_TYPE, docx_only_package_inspection_recognises};
    use crate::extractors::security::SecurityLimits;

    let docx = docx_only_package_inspection_recognises();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("package.bin");
    std::fs::write(&path, &docx).unwrap();
    let one_file = SecurityLimits {
        max_files_in_archive: 1,
        ..Default::default()
    };

    for (security_limits, expected) in [(None, DOCX_MIME_TYPE), (Some(one_file), "application/zip")] {
        let config = ExtractionConfig {
            security_limits,
            mime_detection_policy: MimeDetectionPolicy::ContentOnly,
            ..Default::default()
        };
        let from_bytes = resolve_mime(MimeSource::Bytes(&docx), Some("application/octet-stream"), &config)
            .await
            .unwrap();
        let from_path = resolve_mime(MimeSource::Path(&path), None, &config).await.unwrap();

        assert_eq!((from_bytes.as_str(), from_path.as_str()), (expected, expected));
    }
}
