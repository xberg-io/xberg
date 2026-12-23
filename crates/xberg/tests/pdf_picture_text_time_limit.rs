//! A document whose pages only the send rule of #4790 reads by OCR returns its native text when the
//! reads do not fit in the time limit. A document with a page the structure checks send keeps the limit
//! as it was.
#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

use std::sync::Arc;
use std::time::Duration;
use xberg::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};
use xberg::{ExtractInput, ExtractionConfig, OcrConfig};

const BACKEND: &str = "slow-picture-text-backend";
const NATIVE: &str = "Admission is free today";
const PAGES: usize = 2;
/// The warning of a read the caller did not ask for, when the time limit cuts it.
const KEPT_PAGES: &str = "so the text layer of 2 pages is kept";
/// The warning of an extraction that the time limit cuts without that read.
const FINISHED_PAGES: &str = "returned the pages it finished";
/// Half a letter page, so that a debug build judges the pages well inside the time limit.
const WIDTH: usize = 306;
const HEIGHT: usize = 396;
/// Ordinary prose under the first line, so that the document does not read as an empty text layer.
const BODY: [&str; 3] = [
    "The museum opens at nine and closes at five on every day of the week.",
    "Members of the public are welcome to visit all the rooms on each floor.",
    "A guide meets each group at the main door and leads it through the halls.",
];

/// Takes longer than the time limit for each page.
struct Slow;

impl Plugin for Slow {
    fn name(&self) -> &str {
        BACKEND
    }
    fn version(&self) -> String {
        "1.0.0".to_owned()
    }
    fn initialize(&self) -> xberg::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> xberg::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl OcrBackend for Slow {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> xberg::Result<xberg::ExtractedDocument> {
        tokio::time::sleep(Duration::from_secs(20)).await;
        Ok(xberg::ExtractedDocument::default())
    }
}

struct Registered;
impl Drop for Registered {
    fn drop(&mut self) {
        let _ = unregister_ocr_backend(BACKEND);
    }
}

/// A picture of a page as hex: twenty rows of hollow glyph-sized boxes, twenty-six to a row.
fn scan() -> String {
    let mut hex = String::new();
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let (column, row) = (x.wrapping_sub(20), y.wrapping_sub(80));
            let inside = column < 260 && row < 260 && column % 10 < 6 && row % 13 < 9;
            let edge = column % 10 == 0 || column % 10 == 5 || row % 13 == 0 || row % 13 == 8;
            hex += if inside && edge { "00" } else { "ff" };
        }
    }
    hex += ">";
    hex
}

/// The content of a page: the picture of [`scan`] under `NATIVE` and then `lines` as native text, in text
/// render mode `mode`: 0 paints the text, 3 makes it a hidden layer over the picture.
fn content(lines: &[&str], mode: u8) -> String {
    let body: String = lines.iter().map(|line| format!("0 -8 Td ({line}) Tj\n")).collect();
    let text =
        format!("q {WIDTH} 0 0 {HEIGHT} 0 0 cm /Im0 Do Q\nBT {mode} Tr /F1 6 Tf 20 380 Td ({NATIVE}) Tj\n{body}ET\n");
    format!("<< /Length {} >>\nstream\n{text}\nendstream", text.len())
}

/// `PAGES` pages over the picture of [`scan`]. The structure checks leave a page with `NATIVE` and `BODY`
/// to its text layer, and send a page that holds `NATIVE` alone. The first `short` pages are of that kind.
fn pdf(short: usize, mode: u8) -> Vec<u8> {
    let picture = scan();
    let kids: String = (0..PAGES).map(|page| format!("{} 0 R ", 7 + page)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {PAGES} >>"),
        content(&BODY, mode),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        format!(
            "<< /Type /XObject /Subtype /Image /Width {WIDTH} /Height {HEIGHT} /ColorSpace /DeviceGray /BitsPerComponent 8 \
             /Filter /ASCIIHexDecode /Length {} >>\nstream\n{picture}\nendstream",
            picture.len()
        ),
        content(&[], mode),
    ];
    objects.extend((0..PAGES).map(|page| {
        let stream = if page < short { 6 } else { 3 };
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {WIDTH} {HEIGHT}] \
             /Resources << /Font << /F1 4 0 R >> /XObject << /Im0 5 0 R >> >> /Contents {stream} 0 R >>"
        )
    }));
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
    for offset in &offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    let size = offsets.len() + 1;
    bytes.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    bytes
}

/// Extracts `pdf` with the slow backend and a time limit of five seconds.
async fn extract_within_limit(pdf: Vec<u8>) -> xberg::Result<xberg::ExtractionResult> {
    register_ocr_backend(Arc::new(Slow)).unwrap();
    let _registered = Registered;
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND.to_owned(),
            ..Default::default()
        }),
        use_cache: false,
        extraction_timeout_secs: Some(5),
        ..Default::default()
    };
    xberg::extract(ExtractInput::from_bytes(pdf, "application/pdf", None), &config).await
}

#[tokio::test]
#[serial_test::serial]
async fn reads_that_do_not_fit_in_the_time_limit_leave_the_native_text() {
    let output = extract_within_limit(pdf(0, 0))
        .await
        .expect("the time limit is not an error for the native text");
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    let warnings = timeout_warnings(&output);
    assert!(
        warnings.iter().any(|warning| warning.contains(KEPT_PAGES)),
        "the pages are sent to OCR and the limit cuts the read: {warnings:?}"
    );
    assert_eq!(output.results[0].content.matches(NATIVE).count(), PAGES);
}

/// The hidden-layer probe does not run with this backend, so it replaces no layer: the pages still go to it.
#[tokio::test]
#[serial_test::serial]
async fn a_hidden_layer_over_a_scan_that_the_probe_does_not_read_still_goes_to_ocr() {
    let output = extract_within_limit(pdf(0, 3))
        .await
        .expect("the time limit is not an error for the native text");
    let warnings = timeout_warnings(&output);
    assert!(
        warnings.iter().any(|warning| warning.contains(KEPT_PAGES)),
        "the pages are sent to OCR: {warnings:?}"
    );
}

#[tokio::test]
#[serial_test::serial]
async fn a_page_the_structure_checks_send_keeps_the_time_limit() {
    let output = extract_within_limit(pdf(1, 0))
        .await
        .expect("the extraction returns the pages it finished");
    let warnings = timeout_warnings(&output);
    assert!(
        warnings.iter().any(|warning| warning.contains(FINISHED_PAGES))
            && !warnings.iter().any(|warning| warning.contains(KEPT_PAGES)),
        "the time limit acts as it does without the new read: {warnings:?}"
    );
}

/// The messages of the time-limit warnings.
fn timeout_warnings(output: &xberg::ExtractionResult) -> Vec<&str> {
    output.results[0]
        .processing_warnings
        .iter()
        .filter(|warning| warning.source == "timeout")
        .map(|warning| warning.message.as_ref())
        .collect()
}
