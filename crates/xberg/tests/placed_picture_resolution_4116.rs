//! A picture placed on a PDF page is read at the resolution the page gives it.
//!
//! The PDF states the placed size of each picture, so the pixel size over the placed size is the
//! resolution of the picture. Before the fix the read of an embedded picture took the bytes alone:
//! a JPEG or a raw raster states no usable resolution, and the engine assumed 72 ppi. The read now
//! takes the placed resolution as the `source_dpi` of the picture, in every config.
//!
//! A stub registered as `tesseract` records the `source_dpi` of each call. The page holds native
//! text, so no page is read by OCR and every call is the read of an embedded picture.

#![allow(deprecated)]
#![cfg(all(feature = "pdf", feature = "ocr"))]

mod helpers;

use async_trait::async_trait;
use helpers::extract_bytes_document_blocking;
use std::sync::{Arc, Mutex};
use xberg::ExtractedDocument;
use xberg::core::config::{ExtractionConfig, OcrConfig};
use xberg::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};
use xberg::types::{ImagePreprocessingConfig, TesseractConfig};

const PAGE_PT: u32 = 400;
const RASTER_WIDTH_PX: u32 = 300;
const RASTER_HEIGHT_PX: u32 = 420;
/// A placement as (width, height) in points, drawn at the origin.
type Placement = (u32, u32);
/// 300 x 420 pixels over 150 x 210 points.
const PLACED_AT_144: Placement = (150, 210);
/// 300 x 420 pixels over 100 x 140 points.
const PLACED_AT_216: Placement = (100, 140);
/// 300 x 420 pixels over 150 x 150 points: the two axes disagree.
const STRETCHED: Placement = (150, 150);

struct RecordingBackend {
    dpis: Arc<Mutex<Vec<Option<f64>>>>,
}

impl Plugin for RecordingBackend {
    fn name(&self) -> &str {
        "tesseract"
    }
    fn version(&self) -> String {
        "1.0.0".to_string()
    }
    fn initialize(&self) -> xberg::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> xberg::Result<()> {
        Ok(())
    }
}

#[async_trait]
impl OcrBackend for RecordingBackend {
    async fn process_image(&self, _image_bytes: &[u8], config: &OcrConfig) -> xberg::Result<ExtractedDocument> {
        let dpi = config
            .backend_options
            .as_ref()
            .and_then(|options| options.get("source_dpi"))
            .and_then(serde_json::Value::as_f64);
        self.dpis.lock().expect("calls lock").push(dpi);
        Ok(ExtractedDocument::default())
    }
    fn supports_language(&self, _language: &str) -> bool {
        true
    }
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
}

/// A one-page PDF with a line of native text and one grey raster, painted once for each placement.
fn pdf_with_pictures(placements: &[Placement]) -> Vec<u8> {
    let raster = vec![0xA0u8; (RASTER_WIDTH_PX * RASTER_HEIGHT_PX) as usize];
    let mut content = String::from("BT /F1 14 Tf 20 380 Td (The quick brown fox jumps over the lazy dog) Tj ET\n");
    for (width, height) in placements {
        content.push_str(&format!("q {width} 0 0 {height} 20 20 cm /Im0 Do Q\n"));
    }

    let mut buf = Vec::<u8>::new();
    buf.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = Vec::new();
    offsets.push(buf.len());
    buf.extend_from_slice(b"1 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n");
    offsets.push(buf.len());
    buf.extend_from_slice(b"2 0 obj\n<</Type /Pages /Kids [3 0 R] /Count 1>>\nendobj\n");
    offsets.push(buf.len());
    buf.extend_from_slice(
        format!(
            "3 0 obj\n<</Type /Page /MediaBox [0 0 {PAGE_PT} {PAGE_PT}] /Parent 2 0 R /Contents 4 0 R \
             /Resources <</XObject <</Im0 5 0 R>> /Font <</F1 6 0 R>> >> >>\nendobj\n"
        )
        .as_bytes(),
    );
    offsets.push(buf.len());
    buf.extend_from_slice(
        format!(
            "4 0 obj\n<</Length {}>>\nstream\n{content}\nendstream\nendobj\n",
            content.len() + 1
        )
        .as_bytes(),
    );
    offsets.push(buf.len());
    buf.extend_from_slice(
        format!(
            "5 0 obj\n<</Type /XObject /Subtype /Image /Width {RASTER_WIDTH_PX} /Height {RASTER_HEIGHT_PX} \
             /ColorSpace /DeviceGray /BitsPerComponent 8 /Length {}>>\nstream\n",
            raster.len()
        )
        .as_bytes(),
    );
    buf.extend_from_slice(&raster);
    buf.extend_from_slice(b"\nendstream\nendobj\n");
    offsets.push(buf.len());
    buf.extend_from_slice(b"6 0 obj\n<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>\nendobj\n");

    let xref_offset = buf.len();
    buf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
    for offset in &offsets {
        buf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    buf.extend_from_slice(format!("trailer\n<</Size {} /Root 1 0 R>>\n", offsets.len() + 1).as_bytes());
    buf.extend_from_slice(format!("startxref\n{xref_offset}\n%%EOF\n").as_bytes());
    buf
}

fn config(ocr: OcrConfig) -> ExtractionConfig {
    ExtractionConfig {
        ocr: Some(ocr),
        ocr_embedded_images: Some(true),
        use_cache: false,
        ..Default::default()
    }
}

fn tesseract() -> OcrConfig {
    OcrConfig {
        backend: "tesseract".to_string(),
        ..Default::default()
    }
}

/// The `source_dpi` of each embedded-picture read, sorted, with `None` for a read without one.
fn recorded_dpis(pdf: &[u8], config: &ExtractionConfig) -> Vec<Option<f64>> {
    assert!(
        std::str::from_utf8(pdf).is_err(),
        "the fixture must carry the binary raster stream"
    );
    let dpis = Arc::new(Mutex::new(Vec::new()));
    let _ = unregister_ocr_backend("tesseract");
    register_ocr_backend(Arc::new(RecordingBackend { dpis: dpis.clone() })).expect("the stub backend registers");
    let result = extract_bytes_document_blocking(pdf, "application/pdf", config);
    unregister_ocr_backend("tesseract").expect("the stub backend unregisters");
    result.expect("extraction of the fixture must not error");

    let mut dpis = dpis.lock().expect("calls lock").clone();
    dpis.sort_by(|a, b| a.partial_cmp(b).expect("no NaN resolution"));
    dpis
}

fn preprocessing() -> TesseractConfig {
    TesseractConfig {
        preprocessing: Some(ImagePreprocessingConfig::default()),
        ..Default::default()
    }
}

/// The picture covers 14 percent of the page, far under the page-covering filter of the scan
/// route, and still takes its placed resolution.
#[test]
#[serial_test::serial]
fn a_picture_that_does_not_cover_the_page_takes_its_placed_resolution() {
    let dpis = recorded_dpis(&pdf_with_pictures(&[PLACED_AT_144]), &config(tesseract()));
    assert_eq!(dpis, vec![Some(144.0)]);
}

/// `preprocessing` decides how the picture is prepared, not what its resolution is.
#[test]
#[serial_test::serial]
fn the_placed_resolution_does_not_depend_on_the_preprocessing_setting() {
    let ocr = OcrConfig {
        tesseract_config: Some(preprocessing()),
        ..tesseract()
    };
    let dpis = recorded_dpis(&pdf_with_pictures(&[PLACED_AT_144]), &config(ocr));
    assert_eq!(dpis, vec![Some(144.0)]);
}

/// One raster painted at two sizes is two pictures with two resolutions, so it is read twice.
#[test]
#[serial_test::serial]
fn one_raster_placed_at_two_sizes_is_read_at_each_resolution() {
    let dpis = recorded_dpis(
        &pdf_with_pictures(&[PLACED_AT_144, PLACED_AT_216]),
        &config(tesseract()),
    );
    assert_eq!(dpis, vec![Some(144.0), Some(216.0)]);
}

/// A placement whose two axes disagree proves nothing, so the read keeps today's behaviour.
#[test]
#[serial_test::serial]
fn a_stretched_picture_keeps_an_unknown_resolution() {
    let dpis = recorded_dpis(&pdf_with_pictures(&[STRETCHED]), &config(tesseract()));
    assert_eq!(dpis, vec![None]);
}

/// A resolution the caller states stays the resolution of the read.
#[test]
#[serial_test::serial]
fn a_resolution_the_caller_states_wins_over_the_placement() {
    let ocr = OcrConfig {
        backend_options: Some(serde_json::json!({ "source_dpi": 96.0 })),
        ..tesseract()
    };
    let dpis = recorded_dpis(&pdf_with_pictures(&[PLACED_AT_144]), &config(ocr));
    assert_eq!(dpis, vec![Some(96.0)]);
}
