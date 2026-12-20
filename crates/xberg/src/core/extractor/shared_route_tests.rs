//! The shared-bytes hand-off reaches the extractor through the real bytes route.
//!
//! An upload is an `ExtractInput` holding `Bytes`; the engine selects an extractor from the global
//! registry, which wraps it (and, with `otel`, wraps it again). Each test here goes through that
//! selection, so a wrapper that drops `extract_shared` or a call site that borrows the buffer
//! changes the recorded entry point.

use crate::core::config::{ExtractInput, ExtractionConfig};
use crate::plugins::{DocumentExtractor, InternalDocumentExtractor, Plugin};
use crate::types::ExtractedDocument;
use crate::types::internal::InternalDocument;
use async_trait::async_trait;
use serial_test::serial;
use std::borrow::Cow;
use std::sync::{Arc, Mutex};

/// Claimed by no built-in extractor (an alias the format table accepts but nothing registers).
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

struct Registered(&'static str);

impl Drop for Registered {
    fn drop(&mut self) {
        let _ = crate::plugins::registry::get_document_extractor_registry()
            .write()
            .remove(self.0);
    }
}

async fn upload(payload: bytes::Bytes) -> crate::Result<()> {
    crate::extractors::ensure_initialized()?;
    let input = ExtractInput::from_bytes(payload, MIME, None);
    crate::extract(input, &ExtractionConfig::default()).await.map(|_| ())
}

#[tokio::test]
#[serial]
async fn an_upload_reaches_a_native_extractors_shared_entry_not_the_borrowed_one() {
    crate::extractors::ensure_initialized().unwrap();
    let entries = Arc::new(Entries::default());
    crate::plugins::registry::get_document_extractor_registry()
        .write()
        .register_internal(Arc::new(Internal(Arc::clone(&entries))))
        .unwrap();
    let _registered = Registered("shared-route-internal-probe");

    let payload = bytes::Bytes::from(vec![b'a'; 4096]);
    let pointer = payload.as_ptr() as usize;
    upload(payload).await.unwrap();

    let (borrowed, shared, seen_pointer) = *entries.seen.lock().unwrap();
    assert_eq!(
        (shared, borrowed),
        (1, 0),
        "the shared entry point must run, not the copying one"
    );
    assert_eq!(seen_pointer, pointer, "the extractor must see the caller's buffer");
}

#[tokio::test]
#[serial]
async fn an_upload_hands_a_public_plugin_the_callers_buffer() {
    crate::extractors::ensure_initialized().unwrap();
    let entries = Arc::new(Entries::default());
    crate::plugins::registry::get_document_extractor_registry()
        .write()
        .register(Arc::new(Public(Arc::clone(&entries))))
        .unwrap();
    let _registered = Registered("shared-route-public-probe");

    let payload = bytes::Bytes::from(vec![b'b'; 4096]);
    let pointer = payload.as_ptr() as usize;
    upload(payload).await.unwrap();

    let (_, calls, seen_pointer) = *entries.seen.lock().unwrap();
    assert_eq!(calls, 1);
    assert_eq!(
        seen_pointer, pointer,
        "a public plugin must not receive a copy of the upload"
    );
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
    crate::core::runtime::block_on_shared_runtime(upload_makes_no_hop_copy(mime, unique, line), None).unwrap();
}

async fn upload_makes_no_hop_copy(mime: &str, unique: usize, line: &str) {
    crate::extractors::ensure_initialized().unwrap();
    let config = ExtractionConfig::default();

    let control = large_payload(unique, line);
    let len = control.len();
    crate::core::extractor::extract_bytes(&control, mime, &config)
        .await
        .unwrap();
    assert_eq!(
        copies_of(len),
        1,
        "{mime}: the borrowed route copies once, so the hop is observable"
    );

    let upload = large_payload(unique + 1, line);
    let len = upload.len();
    let input = ExtractInput::from_bytes(upload, mime, None);
    crate::extract(input, &config).await.unwrap();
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

#[cfg(feature = "html")]
#[test]
#[serial]
fn a_large_html_upload_makes_no_hop_copy() {
    assert_upload_makes_no_hop_copy("text/html", 17, "<p>paragraph</p>\n");
}

#[cfg(feature = "pdf")]
#[test]
#[serial]
fn a_pdf_upload_makes_no_source_copy() {
    const PDF: &[u8] = include_bytes!("../../../tests/fixtures/ocr/rotated_financial_table.pdf");
    crate::core::runtime::block_on_shared_runtime(
        async {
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
        },
        None,
    )
    .unwrap();
}

#[cfg(feature = "office")]
#[test]
#[serial]
fn a_docx_upload_makes_no_source_copy() {
    const DOCX: &[u8] = include_bytes!("../../../tests/fixtures/office/merged_cells.docx");
    const MIME: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
    crate::core::runtime::block_on_shared_runtime(
        async {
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
        },
        None,
    )
    .unwrap();
}
