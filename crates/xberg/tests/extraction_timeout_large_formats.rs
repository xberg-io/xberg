//! Regression tests: `extraction_timeout_secs` must bound
//! large DOCX, HTML and plain-text extraction on the bytes, file and batch routes.

use std::io::Write;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use xberg::plugins::{Plugin, Validator, register_validator};
use xberg::{ExtractInput, ExtractedDocument, ExtractionConfig, XbergError, extract, extract_batch};

const TIMEOUT_SECS: u64 = 1;
// A shared macOS runner needed 8.2 s for a 1 s limit while the three formats ran at once.
const MAX_RETURN: Duration = Duration::from_secs(15);
const FAILSAFE: Duration = Duration::from_secs(30);
/// Each case measures wall-clock time and parses a large file, so the cases take turns.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const HOLD_VALIDATOR: &str = "extraction-timeout-large-formats-hold";

/// A host fast enough to finish parsing the fixtures before the limit would otherwise return
/// `Ok` without ever exercising the timeout path. A validator that never completes keeps the
/// extraction in flight until the deadline cancels it; unlike a post-processor it is not
/// skipped once the deadline has passed, so the outer timeout still returns `Timeout` rather
/// than a partial document.
struct HoldValidator;

impl Plugin for HoldValidator {
    fn name(&self) -> &str {
        HOLD_VALIDATOR
    }

    fn version(&self) -> String {
        "1.0.0".to_string()
    }
}

#[async_trait]
impl Validator for HoldValidator {
    async fn validate(&self, _result: &ExtractedDocument, _config: &ExtractionConfig) -> xberg::Result<()> {
        std::future::pending::<()>().await;
        Ok(())
    }
}

fn ensure_hold_validator() {
    static REGISTERED: OnceLock<()> = OnceLock::new();
    REGISTERED.get_or_init(|| {
        register_validator(Arc::new(HoldValidator)).expect("register the timeout hold validator");
    });
}

fn timed_config() -> ExtractionConfig {
    ensure_hold_validator();
    ExtractionConfig {
        extraction_timeout_secs: TIMEOUT_SECS,
        use_cache: false,
        ..Default::default()
    }
}

fn build_docx(paragraphs: usize) -> Vec<u8> {
    use zip::write::SimpleFileOptions;

    let mut body = String::with_capacity(paragraphs * 80);
    body.push_str(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>"#,
    );
    for i in 0..paragraphs {
        body.push_str(&format!(
            r#"<w:p><w:r><w:t>Paragraph {i} lorem ipsum dolor sit amet.</w:t></w:r></w:p>"#
        ));
    }
    body.push_str("</w:body></w:document>");
    let content_types = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#;

    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zip.start_file("[Content_Types].xml", options).unwrap();
    zip.write_all(content_types.as_bytes()).unwrap();
    zip.start_file("word/document.xml", options).unwrap();
    zip.write_all(body.as_bytes()).unwrap();
    zip.finish().unwrap().into_inner()
}

fn build_html(paragraphs: usize) -> Vec<u8> {
    let mut html = String::with_capacity(paragraphs * 120);
    html.push_str("<html><body>");
    for i in 0..paragraphs {
        html.push_str(&format!(
            "<p>Paragraph {i} lorem ipsum dolor sit amet, consectetur adipiscing elit sed do eiusmod tempor.</p>\n"
        ));
    }
    html.push_str("</body></html>");
    html.into_bytes()
}

fn build_text(paragraphs: usize) -> Vec<u8> {
    let mut text = String::with_capacity(paragraphs * 110);
    for i in 0..paragraphs {
        text.push_str(&format!(
            "Paragraph {i} lorem ipsum dolor sit amet, consectetur adipiscing elit sed do eiusmod tempor.\n\n"
        ));
    }
    text.into_bytes()
}

async fn assert_extract_times_out(label: &str, input: ExtractInput) {
    let started = Instant::now();
    let result = tokio::time::timeout(FAILSAFE, extract(input, &timed_config()))
        .await
        .unwrap_or_else(|_| panic!("{label}: extraction did not return within {FAILSAFE:?}"));
    let elapsed = started.elapsed();

    match result {
        Err(XbergError::Timeout { limit_ms, .. }) if limit_ms == TIMEOUT_SECS * 1000 => {}
        Err(error) => panic!("{label}: expected Timeout, got {error:?}"),
        Ok(output) => panic!("{label}: expected Timeout, got {} result(s)", output.results.len()),
    }
    assert!(
        elapsed >= Duration::from_secs(TIMEOUT_SECS),
        "{label}: returned after {elapsed:?}, before the {TIMEOUT_SECS}s limit"
    );
    assert!(
        elapsed <= MAX_RETURN,
        "{label}: returned after {elapsed:?} for a {TIMEOUT_SECS}s limit"
    );
}

async fn assert_batch_times_out(label: &str, input: ExtractInput) {
    let started = Instant::now();
    let result = tokio::time::timeout(FAILSAFE, extract_batch(vec![input], &timed_config()))
        .await
        .unwrap_or_else(|_| panic!("{label}: batch did not return within {FAILSAFE:?}"));
    let elapsed = started.elapsed();

    let output = result.unwrap_or_else(|error| panic!("{label}: expected a batch error entry, got {error:?}"));
    assert!(
        output.results.is_empty(),
        "{label}: a timed-out item must not produce results, got {}",
        output.results.len()
    );
    assert_eq!(
        output.errors.len(),
        1,
        "{label}: expected one batch error entry, got {:?}",
        output.errors
    );
    assert_eq!(
        output.errors[0].error_type, "timeout",
        "{label}: expected the timeout error type, got {:?}",
        output.errors[0]
    );
    assert!(
        elapsed >= Duration::from_secs(TIMEOUT_SECS),
        "{label}: returned after {elapsed:?}, before the {TIMEOUT_SECS}s limit"
    );
    assert!(
        elapsed <= MAX_RETURN,
        "{label}: returned after {elapsed:?} for a {TIMEOUT_SECS}s limit"
    );
}

async fn probe_format(label: &str, bytes: bytes::Bytes, mime: &str, filename: &str, dir: &tempfile::TempDir) {
    let make_bytes = |bytes: &bytes::Bytes| ExtractInput::from_bytes(bytes.clone(), mime, Some(filename.to_string()));
    assert_extract_times_out(&format!("{label} bytes extract"), make_bytes(&bytes)).await;

    let path = dir.path().join(filename);
    std::fs::write(&path, &bytes).unwrap();
    let uri = path.to_string_lossy().into_owned();
    assert_extract_times_out(&format!("{label} file extract"), ExtractInput::from_uri(uri.clone())).await;
    assert_batch_times_out(&format!("{label} bytes batch"), make_bytes(&bytes)).await;
    assert_batch_times_out(&format!("{label} file batch"), ExtractInput::from_uri(uri)).await;
}

#[tokio::test]
async fn large_docx_honours_extraction_timeout() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let bytes = bytes::Bytes::from(build_docx(300_000));
    assert!(
        bytes.len() > 500_000,
        "expected a large DOCX fixture, got {} bytes",
        bytes.len()
    );
    let dir = tempfile::tempdir().unwrap();
    probe_format(
        "DOCX",
        bytes,
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "large.docx",
        &dir,
    )
    .await;
}

#[tokio::test]
async fn large_html_honours_extraction_timeout() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let bytes = bytes::Bytes::from(build_html(340_000));
    assert!(
        bytes.len() > 30_000_000,
        "expected a large HTML fixture, got {} bytes",
        bytes.len()
    );
    let dir = tempfile::tempdir().unwrap();
    probe_format("HTML", bytes, "text/html", "large.html", &dir).await;
}

#[tokio::test]
async fn large_text_honours_extraction_timeout() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let bytes = bytes::Bytes::from(build_text(340_000));
    assert!(
        bytes.len() > 30_000_000,
        "expected a large text fixture, got {} bytes",
        bytes.len()
    );
    let dir = tempfile::tempdir().unwrap();
    probe_format("text", bytes, "text/plain", "large.txt", &dir).await;
}
